use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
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

#[derive(Debug, Clone)]
struct ManagedSshProc {
    pid: u32,
    local_ports: Vec<u16>,
    session_name: Option<String>,
}

fn parse_managed_ssh_args(args: &[String]) -> Option<(Vec<u16>, Option<String>)> {
    let joined = args.join(" ");
    if !joined.contains("colabpulse_ed25519") || !joined.contains("root@colab-runtime") {
        return None;
    }

    let mut local_ports = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let spec_opt = if args[i] == "-L" && i + 1 < args.len() {
            i += 1;
            Some(args[i].as_str())
        } else if let Some(rest) = args[i].strip_prefix("-L") {
            if !rest.is_empty() {
                Some(rest)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(spec) = spec_opt {
            let parts: Vec<&str> = spec.split(':').collect();
            let port_opt = match parts.len() {
                4 => parts[1].parse::<u16>().ok(),
                3 => parts[0].parse::<u16>().ok(),
                _ => None,
            };
            if let Some(p) = port_opt {
                if !local_ports.contains(&p) {
                    local_ports.push(p);
                }
            }
        }
        i += 1;
    }

    let mut session_name = None;
    for arg in args {
        if let Some(proxy_val) = arg.strip_prefix("ProxyCommand=") {
            let tokens: Vec<&str> = proxy_val.split_whitespace().collect();
            for pair in tokens.windows(2) {
                if pair[0] == "-s" {
                    let s = pair[1].trim_matches('"').trim_matches('\'');
                    if !s.is_empty() {
                        session_name = Some(s.to_string());
                        break;
                    }
                }
            }
        }
    }

    Some((local_ports, session_name))
}

/// Discover all currently running SSH processes that were created by ColabPulse
/// (uniquely identified by our dedicated `colabpulse_ed25519` key and `root@colab-runtime` target).
fn find_managed_ssh_processes() -> Vec<ManagedSshProc> {
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    let my_pid = std::process::id();
    let mut found = Vec::new();
    for (pid, proc_info) in sys.processes() {
        let p = pid.as_u32();
        if p == my_pid || p == 0 {
            continue;
        }
        let args: Vec<String> = proc_info
            .cmd()
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        if let Some((local_ports, session_name)) = parse_managed_ssh_args(&args) {
            found.push(ManagedSshProc {
                pid: p,
                local_ports,
                session_name,
            });
        }
    }
    found
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let mut sys = System::new();
    let spid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[spid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    sys.process(spid).is_some()
}

/// Kill any leftover ColabPulse-managed SSH process holding `port` and wait briefly for OS port release.
async fn cleanup_managed_ssh_on_port(
    app: &AppHandle,
    state: &Arc<AppState>,
    port: u16,
) -> bool {
    let procs = tokio::task::spawn_blocking(find_managed_ssh_processes)
        .await
        .unwrap_or_default();
    let matching: Vec<u32> = procs
        .into_iter()
        .filter(|p| p.local_ports.contains(&port))
        .map(|p| p.pid)
        .collect();
    if matching.is_empty() {
        return false;
    }

    for pid in &matching {
        state.push_log(
            Some(app),
            "warn",
            "tunnel",
            format!("检测到残留的 ColabPulse SSH 进程 (PID {pid}) 占用端口 {port}，正在自动清理..."),
        );
        let p = *pid;
        let _ = tokio::task::spawn_blocking(move || kill_process_tree(p)).await;
        state.children.unregister(*pid);
    }

    for _ in 0..18 {
        if is_local_port_free(port) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    is_local_port_free(port)
}

/// Reconcile any orphan ColabPulse-managed SSH tunnel processes left over from a prior crash
/// or force-quit:
/// - Healthy tunnels matching a configured tunnel profile are seamlessly ADOPTED (UI shows
///   Connected + PID, keepalive probing & Stop/Auto-reconnect immediately work).
/// - Broken or unmatched orphan SSH processes are cleanly terminated so ports are freed.
pub async fn reconcile_orphan_tunnels_on_startup(app: AppHandle, state: Arc<AppState>) {
    let orphans = tokio::task::spawn_blocking(find_managed_ssh_processes)
        .await
        .unwrap_or_default();
    if orphans.is_empty() {
        return;
    }

    let configs: Vec<TunnelConfig> = state
        .tunnels
        .lock()
        .map(|m| m.values().map(|t| t.config.clone()).collect())
        .unwrap_or_default();

    let mut adopted_tunnel_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for proc_info in orphans {
        // Match against saved tunnels (prefer exact session name + overlapping local ports)
        let matched = configs
            .iter()
            .filter(|cfg| !adopted_tunnel_ids.contains(&cfg.id))
            .max_by_key(|cfg| {
                let port_hits = cfg
                    .forwards
                    .iter()
                    .filter(|r| proc_info.local_ports.contains(&r.local_port))
                    .count();
                if port_hits == 0 {
                    return 0usize;
                }
                let session_bonus = if proc_info.session_name.as_deref() == Some(cfg.session_name.as_str()) {
                    100
                } else {
                    0
                };
                session_bonus + port_hits
            })
            .filter(|cfg| {
                cfg.forwards
                    .iter()
                    .any(|r| proc_info.local_ports.contains(&r.local_port))
            });

        if let Some(cfg) = matched {
            let primary_port = cfg
                .forwards
                .first()
                .map(|r| r.local_port)
                .or_else(|| proc_info.local_ports.first().copied());
            if let Some(port) = primary_port {
                if let Some(rtt_ms) = probe_local_forward(port).await {
                    adopted_tunnel_ids.insert(cfg.id.clone());
                    state.children.register(proc_info.pid);
                    update_tunnel_state(&app, &state, &cfg.id, |st| {
                        st.status = TunnelStatus::Connected;
                        st.pid = Some(proc_info.pid);
                        st.latency_ms = Some(rtt_ms);
                        st.connected_since = Some(Utc::now().to_rfc3339());
                        st.last_probe_at = Some(Utc::now().to_rfc3339());
                        st.last_error = None;
                        push_tunnel_log(
                            st,
                            &format!(
                                "[tunnel] 检测到上次运行残留的健康 SSH 隧道 (PID {}, 127.0.0.1:{port}, RTT {rtt_ms}ms)，已自动接管保活！",
                                proc_info.pid
                            ),
                        );
                    });
                    state.push_log(
                        Some(&app),
                        "success",
                        "tunnel",
                        format!(
                            "已自动接管后台残留的 SSH 隧道 [{}] (PID {})",
                            cfg.name, proc_info.pid
                        ),
                    );
                    if let Err(e) = spawn_tunnel_supervisor(
                        app.clone(),
                        state.clone(),
                        cfg.id.clone(),
                        Some(proc_info.pid),
                    )
                    .await
                    {
                        state.push_log(
                            Some(&app),
                            "warn",
                            "tunnel",
                            format!("接管隧道 [{}] 守护循环失败: {e}", cfg.name),
                        );
                    }
                    continue;
                }
            }
        }

        // Unmatched or dead/unresponsive orphan -> clean up so ports are immediately free!
        let pid = proc_info.pid;
        let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid)).await;
        state.children.unregister(pid);
        state.push_log(
            Some(&app),
            "info",
            "tunnel",
            format!(
                "已自动清理上次异常退出残留的失效 SSH 隧道进程 (PID {pid}，端口 {:?})",
                proc_info.local_ports
            ),
        );
    }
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
/// TCP loopback health probing, orphan port-conflict self-healing, and automatic `--force`
/// recovery on HTTP 429 stale sshd!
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

    // Cancel any existing supervisor/PID for this tunnel before checking ports
    let task_key = format!("tunnel:{tunnel_id}");
    state.tasks.cancel(&task_key);
    let old_pid = state
        .tunnels
        .lock()
        .ok()
        .and_then(|m| m.get(&tunnel_id).and_then(|t| t.pid));
    if let Some(pid) = old_pid {
        let _ = tokio::task::spawn_blocking(move || kill_process_tree(pid)).await;
        state.children.unregister(pid);
    }

    // Check port conflicts before spawning — auto-clean any leftover ColabPulse SSH processes!
    for rule in &tunnel_cfg.forwards {
        if !is_local_port_free(rule.local_port) {
            let freed = cleanup_managed_ssh_on_port(&app, &state, rule.local_port).await;
            if !freed {
                return Err(format!(
                    "本地端口 127.0.0.1:{} 已被其他非 ColabPulse 进程占用，请释放该端口或更换本地映射端口。",
                    rule.local_port
                ));
            }
        }
    }

    update_tunnel_state(&app, &state, &tunnel_id, |st| {
        st.status = TunnelStatus::Connecting;
        st.last_error = None;
        st.reconnect_count = 0;
        push_tunnel_log(st, "[tunnel] 正在建立压缩 SSH 保活隧道...");
    });

    spawn_tunnel_supervisor(app, state, tunnel_id, None).await
}

async fn spawn_tunnel_supervisor(
    app: AppHandle,
    state: Arc<AppState>,
    tunnel_id: String,
    initial_adopted_pid: Option<u32>,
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

    let key_path = ensure_managed_ssh_key(&state).await?;
    let task_key = format!("tunnel:{tunnel_id}");
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();

    let app_bg = app.clone();
    let state_bg = state.clone();
    let tunnel_id_bg = tunnel_id.clone();

    let handle = tokio::spawn(async move {
        // Phase 0: If we adopted a still-healthy orphan SSH process from before a crash/restart,
        // keep probing it cleanly until either the user stops it or the process exits.
        if let Some(adopted_pid) = initial_adopted_pid {
            let primary_port = state_bg
                .tunnels
                .lock()
                .ok()
                .and_then(|m| {
                    m.get(&tunnel_id_bg)
                        .and_then(|t| t.config.forwards.first().map(|f| f.local_port))
                })
                .unwrap_or(8188);

            let mut probe_interval = tokio::time::interval(Duration::from_secs(4));
            let mut missed_probes: u32 = 0;

            loop {
                tokio::select! {
                    biased;
                    _ = cancel_bg.cancelled() => {
                        let _ = tokio::task::spawn_blocking(move || kill_process_tree(adopted_pid)).await;
                        state_bg.children.unregister(adopted_pid);
                        update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                            st.status = TunnelStatus::Stopped;
                            st.pid = None;
                            st.connected_since = None;
                            st.latency_ms = None;
                            push_tunnel_log(st, "[tunnel] 已停止接管的 SSH 隧道。");
                        });
                        return;
                    }
                    _ = probe_interval.tick() => {
                        let alive = tokio::task::spawn_blocking(move || is_pid_alive(adopted_pid))
                            .await
                            .unwrap_or(false);
                        if !alive {
                            state_bg.children.unregister(adopted_pid);
                            break;
                        }
                        if let Some(rtt_ms) = probe_local_forward(primary_port).await {
                            missed_probes = 0;
                            update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                                st.status = TunnelStatus::Connected;
                                st.pid = Some(adopted_pid);
                                st.latency_ms = Some(rtt_ms);
                                st.last_probe_at = Some(Utc::now().to_rfc3339());
                                st.last_error = None;
                            });
                        } else {
                            missed_probes += 1;
                            if missed_probes >= 3 {
                                let _ = tokio::task::spawn_blocking(move || kill_process_tree(adopted_pid)).await;
                                state_bg.children.unregister(adopted_pid);
                                break;
                            }
                        }
                    }
                }
            }

            if cancel_bg.is_cancelled() {
                return;
            }

            let should_reconnect = state_bg
                .tunnels
                .lock()
                .ok()
                .and_then(|m| m.get(&tunnel_id_bg).map(|t| t.config.auto_reconnect))
                .unwrap_or(false);

            if !should_reconnect {
                update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                    st.status = TunnelStatus::Stopped;
                    st.pid = None;
                    st.connected_since = None;
                    st.latency_ms = None;
                    push_tunnel_log(st, "[tunnel] 已接管的 SSH 隧道已退出。");
                });
                return;
            }

            update_tunnel_state(&app_bg, &state_bg, &tunnel_id_bg, |st| {
                st.status = TunnelStatus::Reconnecting;
                st.pid = None;
                st.connected_since = None;
                st.latency_ms = None;
                st.reconnect_count = st.reconnect_count.saturating_add(1);
                push_tunnel_log(st, "[keepalive] 已接管的 SSH 隧道断开，正在自动建立新隧道...");
            });
        }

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

    let (pid_opt, local_ports) = state
        .tunnels
        .lock()
        .ok()
        .and_then(|m| {
            m.get(tunnel_id).map(|t| {
                (
                    t.pid,
                    t.config
                        .forwards
                        .iter()
                        .map(|r| r.local_port)
                        .collect::<Vec<u16>>(),
                )
            })
        })
        .unwrap_or((None, Vec::new()));

    if let Some(pid) = pid_opt {
        kill_process_tree(pid);
        state.children.unregister(pid);
    }

    // Also clean up any leftover ColabPulse-managed SSH processes bound to this tunnel's ports
    if !local_ports.is_empty() {
        for proc_info in find_managed_ssh_processes() {
            if proc_info.local_ports.iter().any(|p| local_ports.contains(p)) {
                kill_process_tree(proc_info.pid);
                state.children.unregister(proc_info.pid);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_managed_ssh_args() {
        let args: Vec<String> = vec![
            "ssh",
            "-C",
            "-N",
            "-L",
            "127.0.0.1:8188:127.0.0.1:8188",
            "-L",
            "127.0.0.1:13000:127.0.0.1:3000",
            "-L",
            "127.0.0.1:10589:127.0.0.1:10588",
            "-i",
            "/Users/zhix/Library/Application Support/dev.colabpulse.desktop/ssh/colabpulse_ed25519",
            "-o",
            "ProxyCommand=/Users/zhix/.local/bin/colab --auth=oauth2 ssh --proxy-mode -s comfyui --identity /path/colabpulse_ed25519",
            "root@colab-runtime",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let parsed = parse_managed_ssh_args(&args).expect("should match managed ssh");
        assert_eq!(parsed.0, vec![8188, 13000, 10589]);
        assert_eq!(parsed.1, Some("comfyui".to_string()));

        // Unrelated user SSH session must NEVER match
        let unrelated: Vec<String> = vec!["ssh", "-L", "8188:127.0.0.1:8188", "user@my-server.com"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_managed_ssh_args(&unrelated).is_none());
    }
}
