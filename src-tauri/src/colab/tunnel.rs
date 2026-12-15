use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::colab::cli::{find_colab_binary, which_binary};
use crate::colab::models::{
    AccountAuthMode, AccountProfile, TunnelConfig, TunnelRuntimeState, TunnelStatus,
};
use crate::colab::process::{configure_command, kill_process_tree, run_bounded_command};
use crate::colab::proxy::{apply_proxy_env, resolve_effective_proxy};
use crate::colab::state::{set_owner_only_permissions, AppState, MAX_TASK_LOG_LINES};

/// Ensure a dedicated Ed25519 SSH keypair exists inside ColabPulse's data dir
/// (never touches or overwrites the user's personal ~/.ssh/id_rsa or id_ed25519).
pub async fn ensure_managed_ssh_key(state: &AppState) -> Result<PathBuf, String> {
    let key_path = state.data_dir.join("ssh").join("colabpulse_ed25519");
    let pub_path = state.data_dir.join("ssh").join("colabpulse_ed25519.pub");
    if key_path.is_file() && pub_path.is_file() {
        set_owner_only_permissions(&key_path);
        return Ok(key_path);
    }

    let ssh_keygen = which_binary("ssh-keygen")
        .ok_or_else(|| "未找到 ssh-keygen，请先安装 OpenSSH 客户端。".to_string())?;

    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建 SSH 密钥目录失败: {e}"))?;
    }

    let mut cmd = Command::new(ssh_keygen);
    cmd.args([
        "-t",
        "ed25519",
        "-N",
        "",
        "-f",
        &key_path.to_string_lossy(),
        "-C",
        "colabpulse-managed",
    ]);

    let res = run_bounded_command(cmd, None, Duration::from_secs(15), None, &state.children).await?;
    if res.exit_code != 0 {
        return Err(format!("生成专用 Ed25519 SSH 密钥失败: {}", res.stderr.trim()));
    }
    set_owner_only_permissions(&key_path);
    Ok(key_path)
}

/// Check if a local TCP port is free to bind on 127.0.0.1.
pub fn is_local_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

pub fn upsert_tunnel_config(
    state: &Arc<AppState>,
    mut cfg: TunnelConfig,
) -> Result<TunnelRuntimeState, String> {
    if cfg.id.trim().is_empty() {
        cfg.id = format!("tun_{}", &Uuid::new_v4().simple().to_string()[..8]);
    }
    if cfg.forwards.is_empty() {
        return Err("至少需要配置一条端口转发规则（例如 8188 -> 8188）".to_string());
    }
    cfg.server_alive_interval = cfg.server_alive_interval.clamp(5, 120);
    cfg.server_alive_count_max = cfg.server_alive_count_max.clamp(1, 10);

    let snapshot = {
        let mut map = state
            .tunnels
            .lock()
            .map_err(|_| "Tunnels lock poisoned".to_string())?;
        let entry = map.entry(cfg.id.clone()).or_insert_with(|| TunnelRuntimeState {
            config: cfg.clone(),
            status: TunnelStatus::Stopped,
            pid: None,
            connected_since: None,
            last_probe_at: None,
            latency_ms: None,
            reconnect_count: 0,
            last_error: None,
            recent_logs: Vec::new(),
        });
        entry.config = cfg;
        entry.clone()
    };
    state.persist_tunnels()?;
    Ok(snapshot)
}

pub fn delete_tunnel(app: &AppHandle, state: &Arc<AppState>, tunnel_id: &str) -> Result<(), String> {
    stop_tunnel(app, state, tunnel_id)?;
    if let Ok(mut map) = state.tunnels.lock() {
        map.remove(tunnel_id);
        map.shrink_to_fit();
    }
    state.persist_tunnels()?;
    Ok(())
}

/// Start a managed, keepalive SSH port-forwarding tunnel with automatic reconnect,
/// TCP loopback health probing, and automatic `--force` recovery on HTTP 429 stale sshd!
pub async fn start_tunnel(
    app: AppHandle,
    state: Arc<AppState>,
    tunnel_id: String,
) -> Result<TunnelRuntimeState, String> {
    let tunnel_cfg = {
        state
            .tunnels
            .lock()
            .map_err(|_| "Tunnels lock poisoned".to_string())?
            .get(&tunnel_id)
            .map(|t| t.config.clone())
            .ok_or_else(|| format!("隧道 '{tunnel_id}' 不存在"))?
    };

    let account = state.find_account(&tunnel_cfg.account_id)?;
    let ssh_bin =
        which_binary("ssh").ok_or_else(|| "未找到 OpenSSH 客户端 (`ssh`)".to_string())?;
    let app_cfg = state.get_config();
    let colab_bin = find_colab_binary(app_cfg.colab_bin_override.as_deref())
        .ok_or_else(|| "未找到 Google Colab CLI (`colab`)".to_string())?;

    // Check port conflicts before spawning
    for rule in &tunnel_cfg.forwards {
        if !is_local_port_free(rule.local_port) {
            return Err(format!(
                "本地端口 127.0.0.1:{} 已被占用，请先关闭旧隧道或更换本地端口。",
                rule.local_port
            ));
        }
    }

    let key_path = ensure_managed_ssh_key(&state).await?;
    let task_key = format!("tunnel:{tunnel_id}");
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();

    update_tunnel_state(&app, &state, &tunnel_id, |st| {
        st.status = TunnelStatus::Connecting;
        st.last_error = None;
        st.reconnect_count = 0;
        push_tunnel_log(st, "[tunnel] 正在建立压缩 SSH 保活隧道...");
    });

    let app_bg = app.clone();
    let state_bg = state.clone();
    let tunnel_id_bg = tunnel_id.clone();

    let handle = tokio::spawn(async move {
        let mut attempt: u32 = 0;
        let mut use_force_next = false;

        loop {
            if cancel_bg.is_cancelled() {
                break;
            }

            let current_cfg = match state_bg
                .tunnels
                .lock()
                .ok()
                .and_then(|m| m.get(&tunnel_id_bg).map(|t| t.config.clone()))
            {
                Some(c) => c,
                None => break,
            };

            let app_cfg = state_bg.get_config();
            let proxy = resolve_effective_proxy(&app_cfg);

            let proxy_cmd = build_proxy_command(
                &colab_bin,
                &account,
                &current_cfg.session_name,
                &key_path,
                use_force_next,
            );
            use_force_next = false;

            let mut cmd = Command::new(&ssh_bin);
            configure_command(&mut cmd, false);
            apply_proxy_env(&mut cmd, proxy.as_deref());
            cmd.env("PYTHONUNBUFFERED", "1");
            if account.auth_mode == AccountAuthMode::IsolatedAdc {
                if let Some(ref cred) = account.credentials_path {
                    cmd.env("GOOGLE_APPLICATION_CREDENTIALS", cred);
                }
            } else {
                cmd.env_remove("GOOGLE_APPLICATION_CREDENTIALS");
            }

            if current_cfg.compression {
                cmd.arg("-C");
            }
            cmd.arg("-N");
            for rule in &current_cfg.forwards {
                cmd.arg("-L");
                cmd.arg(format!(
                    "127.0.0.1:{}:127.0.0.1:{}",
                    rule.local_port, rule.remote_port
                ));
            }
            cmd.args([
                "-i",
                &key_path.to_string_lossy(),
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "BatchMode=yes",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                &format!("UserKnownHostsFile={}", ssh_null_device(&ssh_bin)),
                "-o",
                "TCPKeepAlive=yes",
                "-o",
                &format!("ServerAliveInterval={}", current_cfg.server_alive_interval),
                "-o",
                &format!("ServerAliveCountMax={}", current_cfg.server_alive_count_max),
                "-o",
                "LogLevel=ERROR",
                "-o",
                &format!("ProxyCommand={proxy_cmd}"),
                "root@colab-runtime",
            ]);
            cmd.stdin(Stdio::null());
            cmd.stdout(Stdio::null());
            cmd.stderr(Stdio::piped());

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                        st.status = TunnelStatus::Error;
                        st.last_error = Some(format!("启动 ssh 失败: {e}"));
                        push_tunnel_log(st, &format!("[error] 启动 ssh 失败: {e}"));
                    });
                    break;
                }
            };

            let pid = child.id().unwrap_or(0);
            if pid > 0 {
                state_bg.children.register(pid);
            }
            update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                st.pid = if pid > 0 { Some(pid) } else { None };
                st.status = if attempt == 0 {
                    TunnelStatus::Connecting
                } else {
                    TunnelStatus::Reconnecting
                };
            });

            let saw_429 = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let saw_429_reader = saw_429.clone();
            let stderr = child.stderr.take();
            let app_err = app_bg.clone();
            let state_err = state_bg.clone();
            let tid_err = tunnel_id_bg.clone();

            let err_reader = tokio::spawn(async move {
                if let Some(err) = stderr {
                    let mut lines = BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let clean = line.trim().to_string();
                        if clean.is_empty() {
                            continue;
                        }
                        if clean.contains("429") || clean.to_lowercase().contains("already-active") {
                            saw_429_reader.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        update_tunnel_state(&app_err, &state_err, &tid_err, |st| {
                            st.last_error = Some(clean.clone());
                            push_tunnel_log(st, &format!("[ssh] {clean}"));
                        });
                    }
                }
            });

            // Health & keepalive probe loop alongside `child.wait()`
            let primary_port = current_cfg.forwards[0].local_port;
            let mut probe_interval = tokio::time::interval(Duration::from_secs(4));
            let mut ever_connected = false;

            let exit_code: Option<i32> = loop {
                tokio::select! {
                    biased;
                    _ = cancel_bg.cancelled() => {
                        if pid > 0 {
                            kill_process_tree(pid);
                        }
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        break None;
                    }
                    status = child.wait() => {
                        break Some(status.ok().and_then(|s| s.code()).unwrap_or(-1));
                    }
                    _ = probe_interval.tick() => {
                        if let Some(rtt_ms) = probe_local_forward(primary_port).await {
                            let just_connected = !ever_connected;
                            ever_connected = true;
                            update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                                st.status = TunnelStatus::Connected;
                                st.latency_ms = Some(rtt_ms);
                                st.last_probe_at = Some(Utc::now().to_rfc3339());
                                st.last_error = None;
                                if st.connected_since.is_none() || just_connected {
                                    st.connected_since = Some(Utc::now().to_rfc3339());
                                }
                                if just_connected {
                                    push_tunnel_log(
                                        st,
                                        &format!(
                                            "[tunnel] 隧道已就绪 (127.0.0.1:{primary_port}, 保活探测 {rtt_ms}ms)"
                                        ),
                                    );
                                }
                            });
                            if just_connected {
                                state_bg.push_log(
                                    Some(&app_bg),
                                    "success",
                                    "tunnel",
                                    format!(
                                        "SSH 保活隧道 [{}] 已连接（{} 条端口映射）",
                                        current_cfg.name,
                                        current_cfg.forwards.len()
                                    ),
                                );
                            }
                        }
                    }
                }
            };

            err_reader.abort();
            if pid > 0 {
                kill_process_tree(pid);
                state_bg.children.unregister(pid);
            }

            if cancel_bg.is_cancelled() || exit_code.is_none() {
                update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                    st.status = TunnelStatus::Stopped;
                    st.pid = None;
                    st.connected_since = None;
                    st.latency_ms = None;
                    push_tunnel_log(st, "[tunnel] 隧道已停止。");
                });
                break;
            }

            // Tunnel exited unexpectedly — decide whether to auto-reconnect!
            let hit_429 = saw_429.load(std::sync::atomic::Ordering::Relaxed);
            if hit_429 && current_cfg.force_on_429 {
                use_force_next = true;
            }

            if !current_cfg.auto_reconnect {
                update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                    st.status = TunnelStatus::Error;
                    st.pid = None;
                    st.connected_since = None;
                    push_tunnel_log(
                        st,
                        &format!("[tunnel] 隧道已断开 (退出码 {:?})，自动重连未开启。", exit_code),
                    );
                });
                break;
            }

            attempt += 1;
            if ever_connected {
                // Reset backoff quickly after a stable connection drops (e.g. laptop wake)
                attempt = 1;
            }
            let backoff_sec = (2u64 << (attempt.min(4) - 1)).min(30);

            update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                st.status = TunnelStatus::Reconnecting;
                st.pid = None;
                st.connected_since = None;
                st.latency_ms = None;
                st.reconnect_count = st.reconnect_count.saturating_add(1);
                push_tunnel_log(
                    st,
                    &format!(
                        "[keepalive] 连接断开 (code {:?}){}，{} 秒后自动重连 (累计重连 {} 次)...",
                        exit_code,
                        if use_force_next {
                            "，检测到 HTTP 429 将附加 --force 清理僵死 sshd"
                        } else {
                            ""
                        },
                        backoff_sec,
                        st.reconnect_count
                    ),
                );
            });

            tokio::select! {
                biased;
                _ = cancel_bg.cancelled() => {
                    update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                        st.status = TunnelStatus::Stopped;
                        st.pid = None;
                    });
                    break;
                }
                _ = tokio::time::sleep(Duration::from_secs(backoff_sec)) => {}
            }
        }
    });

    state.tasks.register_replace(
        task_key,
        format!("SSH 保活隧道 ({})", tunnel_cfg.name),
        cancel,
        handle.abort_handle(),
    );

    Ok(state
        .tunnels
        .lock()
        .ok()
        .and_then(|m| m.get(&tunnel_id).cloned())
        .ok_or_else(|| "无法读取隧道状态".to_string())?)
}

pub fn stop_tunnel(app: &AppHandle, state: &Arc<AppState>, tunnel_id: &str) -> Result<(), String> {
    let key = format!("tunnel:{tunnel_id}");
    state.tasks.cancel(&key);

    let pid_opt = state
        .tunnels
        .lock()
        .ok()
        .and_then(|m| m.get(tunnel_id).and_then(|t| t.pid));
    if let Some(pid) = pid_opt {
        kill_process_tree(pid);
        state.children.unregister(pid);
    }

    update_tunnel_state(app, state, tunnel_id, |st| {
        st.status = TunnelStatus::Stopped;
        st.pid = None;
        st.connected_since = None;
        st.latency_ms = None;
        push_tunnel_log(st, "[tunnel] 用户已手动停止隧道。");
    });
    Ok(())
}

pub fn stop_tunnels_for_session(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
) {
    let ids: Vec<String> = state
        .tunnels
        .lock()
        .map(|m| {
            m.values()
                .filter(|t| {
                    t.config.account_id == account_id && t.config.session_name == session_name
                })
                .map(|t| t.config.id.clone())
                .collect()
        })
        .unwrap_or_default();

    for id in ids {
        let _ = stop_tunnel(app, state, &id);
    }
}

async fn probe_local_forward(local_port: u16) -> Option<u64> {
    tokio::task::spawn_blocking(move || {
        let addr: SocketAddr = ([127, 0, 0, 1], local_port).into();
        let started = Instant::now();
        TcpStream::connect_timeout(&addr, Duration::from_millis(800))
            .ok()
            .map(|_| started.elapsed().as_millis() as u64)
    })
    .await
    .ok()
    .flatten()
}

fn build_proxy_command(
    colab_bin: &PathBuf,
    account: &AccountProfile,
    session_name: &str,
    key_path: &PathBuf,
    force: bool,
) -> String {
    let fmt_arg = |s: &str| -> String {
        #[cfg(target_os = "windows")]
        let normalized = s.replace('\\', "/");
        #[cfg(not(target_os = "windows"))]
        let normalized = s.to_string();

        if normalized.contains(char::is_whitespace) || normalized.contains('"') {
            format!("\"{}\"", normalized.replace('"', "\\\""))
        } else {
            normalized
        }
    };

    let mut parts = vec![fmt_arg(&colab_bin.to_string_lossy())];
    match account.auth_mode {
        AccountAuthMode::IsolatedAdc => {
            parts.push("--auth=adc".to_string());
            parts.push("--config".to_string());
            parts.push(fmt_arg(&account.sessions_config_path));
        }
        AccountAuthMode::DefaultOauth2 => {
            parts.push("--auth=oauth2".to_string());
            if !account.sessions_config_path.is_empty() {
                parts.push("--config".to_string());
                parts.push(fmt_arg(&account.sessions_config_path));
            }
        }
    }
    parts.push("ssh".to_string());
    parts.push("--proxy-mode".to_string());
    parts.push("-s".to_string());
    parts.push(fmt_arg(session_name));
    parts.push("--identity".to_string());
    parts.push(fmt_arg(&key_path.to_string_lossy()));
    if force {
        parts.push("--force".to_string());
    }
    parts.join(" ")
}

fn ssh_null_device(ssh_bin: &PathBuf) -> &'static str {
    #[cfg(target_os = "windows")]
    {
        if let Some(dir) = ssh_bin.parent() {
            if dir.join("msys-2.0.dll").exists() || dir.join("cygwin1.dll").exists() {
                return "/dev/null";
            }
        }
        "NUL"
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = ssh_bin;
        "/dev/null"
    }
}

fn push_tunnel_log(st: &mut TunnelRuntimeState, line: &str) {
    if st.recent_logs.len() >= MAX_TASK_LOG_LINES {
        let drop_n = st.recent_logs.len() - MAX_TASK_LOG_LINES + 1;
        st.recent_logs.drain(0..drop_n);
    }
    st.recent_logs.push(line.to_string());
}

fn update_tunnel_state<F>(app: &AppHandle, state: &AppState, tunnel_id: &str, f: F)
where
    F: FnOnce(&mut TunnelRuntimeState),
{
    let snapshot = {
        if let Ok(mut map) = state.tunnels.lock() {
            if let Some(st) = map.get_mut(tunnel_id) {
                f(st);
                Some(st.clone())
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some(st) = snapshot {
        let _ = app.emit("tunnel-updated", &st);
    }
}
