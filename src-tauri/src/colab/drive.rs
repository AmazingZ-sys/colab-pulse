use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use regex::Regex;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::colab::accounts::{mint_access_token, open_in_browser};
use crate::colab::cli::{
    build_colab_command, check_drive_mounted, find_colab_binary, resolve_session_endpoint,
};
use crate::colab::models::{AccountProfile, DriveMountState, DriveMountStatus};
use crate::colab::process::{configure_command, kill_process_tree};
use crate::colab::proxy::resolve_effective_proxy;
use crate::colab::state::{ActiveDriveMountControl, AppState, MAX_TASK_LOG_LINES};

/// Auto-mount Google Drive for a running Colab session:
/// 1. Fast-checks if `/content/drive/MyDrive` is already mounted.
/// 2. Launches `colab drivemount -s <session> <mount_path>` detached from `/dev/tty` (`setsid` on Unix),
///    so `colab drivemount` reads confirmation cleanly from piped `stdin`.
/// 3. Watches output in real time: when `colab` emits the Google Drive consent URL, ensures browser opens it
///    AND spawns a background auto-poller against Colab's `credentials-propagation?dryrun=true` API.
/// 4. The instant the user approves in the browser, `dryrun=true` returns `success: true`, and our backend
///    AUTOMATICALLY sends `\n` to `colab drivemount`'s stdin so mounting finishes hands-free!
/// 5. Users can also manually click "我已完成授权，继续挂载" (`confirm_drive_mount`) anytime.
pub async fn start_auto_drive_mount(
    app: AppHandle,
    state: Arc<AppState>,
    account_id: String,
    session_name: String,
    mount_path: Option<String>,
) -> Result<DriveMountState, String> {
    let account = state.find_account(&account_id)?;
    let target_path = mount_path
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/content/drive".to_string());

    let mount_id = format!("drv_{}", Uuid::new_v4().simple());
    let task_key = format!("drive:{}::{}", account.id, session_name);

    let initial = DriveMountState {
        mount_id: mount_id.clone(),
        account_id: account.id.clone(),
        account_email: account.email.clone(),
        session_name: session_name.clone(),
        mount_path: target_path.clone(),
        status: DriveMountStatus::Checking,
        auth_url: None,
        auto_polling_auth: false,
        message: "正在检查 Google Drive 是否已挂载...".to_string(),
        updated_at: Utc::now().to_rfc3339(),
        logs: vec!["[drive] 检查当前会话的 Drive 挂载状态...".to_string()],
    };
    save_and_emit(&app, &state, &initial);

    let cancel = CancellationToken::new();
    let (confirm_tx, mut confirm_rx) = mpsc::channel::<()>(4);

    {
        if let Ok(mut ctrls) = state.drive_controls.lock() {
            ctrls.insert(
                mount_id.clone(),
                ActiveDriveMountControl {
                    confirm_tx: confirm_tx.clone(),
                    cancel_token: cancel.clone(),
                },
            );
        }
    }

    let initial_fallback = initial.clone();
    let session_label = session_name.clone();
    let app_bg = app.clone();
    let state_bg = state.clone();
    let mount_id_bg = mount_id.clone();
    let task_key_bg = task_key.clone();
    let cancel_bg = cancel.clone();

    let handle = tokio::spawn(async move {
        let mut st = initial;

        // Step 1: fast check if already mounted
        if let Ok(true) = check_drive_mounted(&state_bg, &account, &session_name, &target_path).await
        {
            st.status = DriveMountStatus::Mounted;
            st.message = format!("Google Drive 已挂载于 {target_path}/MyDrive");
            push_drive_log(&mut st, "[drive] 检测到 /MyDrive 已就绪，无需重复授权。");
            save_and_emit(&app_bg, &state_bg, &st);
            cleanup_drive_control(&state_bg, &mount_id_bg);
            return;
        }

        // Step 2: spawn `colab drivemount`
        let cfg = state_bg.get_config();
        let colab_bin = match find_colab_binary(cfg.colab_bin_override.as_deref()) {
            Some(b) => b,
            None => {
                st.status = DriveMountStatus::Failed;
                st.message = "未找到 colab CLI 可执行文件".to_string();
                save_and_emit(&app_bg, &state_bg, &st);
                cleanup_drive_control(&state_bg, &mount_id_bg);
                return;
            }
        };
        let proxy = resolve_effective_proxy(&cfg);

        st.status = DriveMountStatus::Starting;
        st.message = format!("正在启动 `colab drivemount -s {session_name}`...");
        push_drive_log(
            &mut st,
            &format!("[drive] 启动 colab drivemount -s {session_name} {target_path}"),
        );
        save_and_emit(&app_bg, &state_bg, &st);

        let mut cmd = build_colab_command(
            &colab_bin,
            Some(&account),
            &["drivemount", "-s", &session_name, &target_path],
            proxy.as_deref(),
        );
        // CRITICAL: detach_tty = true calls setsid() on Unix so colab_cli's
        // `open("/dev/tty")` falls back cleanly to piped `sys.stdin.readline()`.
        configure_command(&mut cmd, true);
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                st.status = DriveMountStatus::Failed;
                st.message = format!("启动 colab drivemount 失败: {e}");
                save_and_emit(&app_bg, &state_bg, &st);
                cleanup_drive_control(&state_bg, &mount_id_bg);
                return;
            }
        };

        let pid = child.id().unwrap_or(0);
        if pid > 0 {
            state_bg.children.register(pid);
        }

        let mut child_stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (line_tx, mut line_rx) = mpsc::channel::<String>(128);

        let out_task = tokio::spawn({
            let tx = line_tx.clone();
            async move {
                if let Some(out) = stdout {
                    let mut reader = BufReader::new(out).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        if tx.send(line).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let err_task = tokio::spawn({
            let tx = line_tx.clone();
            async move {
                if let Some(err) = stderr {
                    let mut reader = BufReader::new(err).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        if tx.send(line).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        drop(line_tx);

        let url_re = Regex::new(r"https://[^\s]+").expect("valid url regex");
        let mut poller_handle: Option<tokio::task::JoinHandle<()>> = None;
        let mut enter_sent = false;
        let mut browser_opened_by_us = false;

        let exit_status = loop {
            tokio::select! {
                biased;
                _ = cancel_bg.cancelled() => {
                    if pid > 0 {
                        kill_process_tree(pid);
                    }
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    st.status = DriveMountStatus::Cancelled;
                    st.auto_polling_auth = false;
                    st.message = "已取消 Google Drive 挂载".to_string();
                    push_drive_log(&mut st, "[drive] 用户已取消挂载流程。");
                    save_and_emit(&app_bg, &state_bg, &st);
                    break None;
                }
                Some(_) = confirm_rx.recv() => {
                    if !enter_sent {
                        enter_sent = true;
                        st.status = DriveMountStatus::Propagating;
                        st.auto_polling_auth = false;
                        st.message = "已检测到授权完成，正在向 VM 同步凭据并挂载 Drive...".to_string();
                        push_drive_log(&mut st, "[drive] 发送回车信号，正在向 Colab VM 同步 Drive 凭据...");
                        save_and_emit(&app_bg, &state_bg, &st);
                        if let Some(ref mut stdin) = child_stdin {
                            let _ = stdin.write_all(b"\n").await;
                            let _ = stdin.flush().await;
                        }
                    }
                }
                maybe_line = line_rx.recv() => {
                    match maybe_line {
                        Some(line) => {
                            let clean = line.trim().to_string();
                            if clean.is_empty() {
                                continue;
                            }
                            push_drive_log(&mut st, &clean);

                            // Detect auth URL printed by `colab drivemount`
                            if st.auth_url.is_none() && (clean.contains("accounts.google.com") || clean.contains("colab.research.google.com")) {
                                if let Some(m) = url_re.find(&clean) {
                                    let auth_uri = m.as_str().trim_end_matches(&['.', ',', ')'][..]).to_string();
                                    st.auth_url = Some(auth_uri.clone());
                                    st.status = DriveMountStatus::AwaitingBrowserAuth;
                                    st.message = format!(
                                        "请在浏览器中使用 {} 完成 Drive 授权，授权后将自动继续挂载...",
                                        account.email
                                    );
                                    save_and_emit(&app_bg, &state_bg, &st);

                                    // Start automatic dryrun consent poller (supports both DefaultOauth2 & IsolatedAdc!)
                                    if poller_handle.is_none() {
                                        if let Some(endpoint) = resolve_session_endpoint(&state_bg, &account, &session_name).await {
                                            st.auto_polling_auth = true;
                                            push_drive_log(
                                                &mut st,
                                                "[drive] 已开启浏览器授权自动探测（每 2 秒轮询，点击允许后自动继续挂载）...",
                                            );
                                            save_and_emit(&app_bg, &state_bg, &st);
                                            poller_handle = Some(spawn_drive_consent_poller(
                                                app_bg.clone(),
                                                state_bg.clone(),
                                                mount_id_bg.clone(),
                                                account.clone(),
                                                endpoint,
                                                confirm_tx.clone(),
                                                cancel_bg.clone(),
                                            ));
                                        } else {
                                            push_drive_log(
                                                &mut st,
                                                "[drive] 未解析到会话 endpoint，无法自动探测授权，请在浏览器授权后点击「我已完成授权，继续挂载」。",
                                            );
                                            save_and_emit(&app_bg, &state_bg, &st);
                                        }
                                    }
                                }
                            }

                            // If colab could not launch browser itself, open via Tauri opener.
                            if clean.contains("Press Enter after you have granted access")
                                || clean.contains("REQUIRED: Google Drive Authorization needed")
                            {
                                st.status = DriveMountStatus::AwaitingBrowserAuth;
                                if let Some(ref uri) = st.auth_url {
                                    if !browser_opened_by_us && !st.logs.iter().any(|l| l.contains("Opened the authorization page")) {
                                        browser_opened_by_us = true;
                                        open_in_browser(&app_bg, uri);
                                    }
                                }
                            }

                            if clean.contains("Credentials propagated") || clean.contains("Authorizing VM") {
                                st.status = DriveMountStatus::Propagating;
                                st.auto_polling_auth = false;
                                st.message = "凭据已同步到 VM，正在完成挂载...".to_string();
                            }

                            save_and_emit(&app_bg, &state_bg, &st);
                        }
                        None => {
                            // Both stdout & stderr closed; wait for process exit
                            let status = child.wait().await.ok();
                            break status;
                        }
                    }
                }
            }
        };

        if let Some(ph) = poller_handle {
            ph.abort();
        }
        out_task.abort();
        err_task.abort();
        if pid > 0 {
            state_bg.children.unregister(pid);
        }

        if let Some(status) = exit_status {
            // Verify actual `/content/drive/MyDrive` mount on VM
            let mounted = check_drive_mounted(&state_bg, &account, &session_name, &target_path)
                .await
                .unwrap_or(false);
            if mounted {
                st.status = DriveMountStatus::Mounted;
                st.auto_polling_auth = false;
                st.message = format!("Google Drive 挂载成功：{target_path}/MyDrive");
                push_drive_log(&mut st, "[drive] 校验通过：/content/drive/MyDrive 已可读可写！");
                state_bg.push_log(
                    Some(&app_bg),
                    "success",
                    "drive",
                    format!("[{}] 会话 {} Google Drive 挂载成功", account.email, session_name),
                );
            } else {
                st.status = DriveMountStatus::Failed;
                st.auto_polling_auth = false;
                st.message = format!(
                    "挂载未通过校验 (退出码 {:?})，请确认浏览器中选择了账号 {} 并重试",
                    status.code(),
                    account.email
                );
                state_bg.push_log(
                    Some(&app_bg),
                    "error",
                    "drive",
                    format!("[{}] 会话 {} Drive 挂载失败", account.email, session_name),
                );
            }
            save_and_emit(&app_bg, &state_bg, &st);
        }

        cleanup_drive_control(&state_bg, &mount_id_bg);
        let _ = task_key_bg;
    });

    let _run_id = state.tasks.register_replace(
        task_key,
        format!("Google Drive 自动挂载 ({session_label})"),
        cancel,
        handle.abort_handle(),
    );

    Ok(state
        .drive_mounts
        .lock()
        .ok()
        .and_then(|m| m.get(&mount_id).cloned())
        .unwrap_or(initial_fallback))
}

/// Polls Colab's `credentials-propagation?dryrun=true` endpoint every 2s.
/// Works for BOTH `DefaultOauth2` (OS keyring) AND `IsolatedAdc` (`credentials.json`) accounts.
/// Once the user clicks "Allow" in their browser, `POST dryrun=true` returns `{"success": true}`,
/// immediately signaling `confirm_tx` so `colab drivemount` resumes without manual Enter!
fn spawn_drive_consent_poller(
    app: AppHandle,
    state: Arc<AppState>,
    mount_id: String,
    account: AccountProfile,
    endpoint: String,
    confirm_tx: mpsc::Sender<()>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Give browser 1.5s to open before first poll
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_millis(1500)) => {}
        }

        let mut access_token = match mint_access_token(&state, &account).await {
            Ok(t) => t,
            Err(e) => {
                if let Ok(mut map) = state.drive_mounts.lock() {
                    if let Some(st) = map.get_mut(&mount_id) {
                        st.auto_polling_auth = false;
                        push_drive_log(
                            st,
                            &format!("[drive] 自动授权探测初始化失败（可手动点击确认继续）: {e}"),
                        );
                        let clone = st.clone();
                        drop(map);
                        let _ = app.emit("drive-mount-updated", &clone);
                    }
                }
                return;
            }
        };
        let (_, client) = match state.get_http_client() {
            Ok(c) => c,
            Err(_) => return,
        };

        let url = format!(
            "https://colab.research.google.com/tun/m/credentials-propagation/{endpoint}"
        );
        let params = [
            ("authuser", "0"),
            ("authtype", "dfs_ephemeral"),
            ("version", "2"),
            ("dryrun", "true"),
            ("propagate", "true"),
            ("record", "false"),
        ];

        // Poll up to 240 times (~8 min max), bounded and cancellable.
        for _ in 0..240 {
            if cancel.is_cancelled() {
                return;
            }
            if let Ok(get_resp) = client
                .get(&url)
                .query(&params)
                .bearer_auth(&access_token)
                .send()
                .await
            {
                if get_resp.status().as_u16() == 401 {
                    if let Ok(refreshed) = mint_access_token(&state, &account).await {
                        access_token = refreshed;
                    }
                } else if get_resp.status().is_success() {
                    if let Ok(text) = get_resp.text().await {
                        if let Some(xsrf_token) = parse_colab_json_field(&text, "token") {
                            let form = reqwest::multipart::Form::new()
                                .text("file_id", "empty.ipynb");
                            if let Ok(post_resp) = client
                                .post(&url)
                                .query(&params)
                                .bearer_auth(&access_token)
                                .header("x-goog-colab-token", xsrf_token)
                                .multipart(form)
                                .send()
                                .await
                            {
                                if let Ok(body) = post_resp.text().await {
                                    if parse_colab_json_bool(&body, "success") == Some(true) {
                                        let _ = confirm_tx.send(()).await;
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
        }
    })
}

fn parse_colab_json(body: &str) -> Option<serde_json::Value> {
    for candidate in [
        body.trim(),
        body.split_once('\n').map(|(_, r)| r.trim()).unwrap_or(""),
        body.rsplit_once('\n').map(|(_, r)| r.trim()).unwrap_or(""),
    ] {
        if candidate.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(candidate) {
            if v.is_object() {
                return Some(v);
            }
        }
    }
    None
}

fn parse_colab_json_field(body: &str, key: &str) -> Option<String> {
    parse_colab_json(body)?
        .get(key)?
        .as_str()
        .map(|s| s.to_string())
}

fn parse_colab_json_bool(body: &str, key: &str) -> Option<bool> {
    parse_colab_json(body)?.get(key)?.as_bool()
}

pub async fn confirm_drive_mount(state: &Arc<AppState>, mount_id: &str) -> Result<(), String> {
    let tx = state
        .drive_controls
        .lock()
        .ok()
        .and_then(|m| m.get(mount_id).map(|c| c.confirm_tx.clone()))
        .ok_or_else(|| "当前挂载任务已结束或不存在".to_string())?;
    tx.send(())
        .await
        .map_err(|_| "发送继续挂载信号失败".to_string())
}

pub fn cancel_drive_mount(state: &Arc<AppState>, mount_id: &str) -> Result<(), String> {
    if let Ok(mut m) = state.drive_controls.lock() {
        if let Some(ctrl) = m.remove(mount_id) {
            ctrl.cancel_token.cancel();
            return Ok(());
        }
    }
    Ok(())
}

/// Find the most recent in-progress Google Drive mount task for `(account_id, session_name)`.
pub fn find_active_drive_mount_id(
    state: &AppState,
    account_id: &str,
    session_name: &str,
) -> Option<String> {
    state
        .drive_mounts
        .lock()
        .ok()?
        .values()
        .filter(|m| {
            m.account_id == account_id
                && m.session_name == session_name
                && matches!(
                    m.status,
                    DriveMountStatus::Checking
                        | DriveMountStatus::Starting
                        | DriveMountStatus::AwaitingBrowserAuth
                        | DriveMountStatus::Propagating
                )
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .map(|m| m.mount_id.clone())
}

/// Wait until Google Drive mount finishes (`Mounted`) before running Drive-dependent startup scripts.
/// Supports cancellation via `cancel` so app exit or session stop cleanly aborts waiting.
pub async fn wait_for_drive_mount_ready(
    app: &AppHandle,
    state: &Arc<AppState>,
    mount_id: Option<&str>,
    account_id: &str,
    session_name: &str,
    mount_path: &str,
    timeout_sec: u64,
    cancel: Option<&CancellationToken>,
) -> Result<bool, String> {
    let account = state.find_account(account_id)?;
    let target_path = if mount_path.trim().is_empty() {
        "/content/drive"
    } else {
        mount_path.trim()
    };

    // If no mount task is being tracked, do a quick direct check on the VM.
    let Some(mid) = mount_id else {
        return check_drive_mounted(state, &account, session_name, target_path).await;
    };

    state.push_log(
        Some(app),
        "info",
        "lifecycle",
        format!("等待会话 {session_name} 的 Google Drive 挂载完成再执行开机恢复..."),
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_sec.clamp(30, 600));
    let mut last_logged_status: Option<DriveMountStatus> = None;

    loop {
        if let Some(tok) = cancel {
            if tok.is_cancelled() {
                return Err("已取消等待 Google Drive 挂载".to_string());
            }
        }

        let current_state = state
            .drive_mounts
            .lock()
            .ok()
            .and_then(|m| m.get(mid).cloned());

        match current_state {
            Some(st) => match st.status {
                DriveMountStatus::Mounted => {
                    state.push_log(
                        Some(app),
                        "success",
                        "lifecycle",
                        format!("会话 {session_name} Google Drive 已就绪 ({target_path}/MyDrive)"),
                    );
                    return Ok(true);
                }
                DriveMountStatus::Failed => {
                    return Err(format!("Google Drive 挂载失败，已中止开机恢复：{}", st.message));
                }
                DriveMountStatus::Cancelled => {
                    return Err("Google Drive 挂载已取消，已中止开机恢复".to_string());
                }
                status @ (DriveMountStatus::Idle
                | DriveMountStatus::Checking
                | DriveMountStatus::Starting
                | DriveMountStatus::AwaitingBrowserAuth
                | DriveMountStatus::Propagating) => {
                    if last_logged_status.as_ref() != Some(&status) {
                        if matches!(status, DriveMountStatus::AwaitingBrowserAuth) {
                            state.push_log(
                                Some(app),
                                "info",
                                "lifecycle",
                                format!(
                                    "开机流程已暂停等待：请在浏览器中使用 {} 完成 Drive 授权，完成后自动继续",
                                    account.email
                                ),
                            );
                        }
                        last_logged_status = Some(status);
                    }
                }
            },
            None => {
                // Fallback if mount entry was evicted from history map
                if check_drive_mounted(state, &account, session_name, target_path)
                    .await
                    .unwrap_or(false)
                {
                    return Ok(true);
                }
            }
        }

        if tokio::time::Instant::now() >= deadline {
            if check_drive_mounted(state, &account, session_name, target_path)
                .await
                .unwrap_or(false)
            {
                return Ok(true);
            }
            return Err(format!(
                "等待 Google Drive 挂载超时 ({}s)，请在完成挂载后前往「开/关机命令」手动试跑开机脚本",
                timeout_sec
            ));
        }

        if let Some(tok) = cancel {
            tokio::select! {
                _ = tok.cancelled() => return Err("已取消等待 Google Drive 挂载".to_string()),
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

fn cleanup_drive_control(state: &AppState, mount_id: &str) {
    if let Ok(mut m) = state.drive_controls.lock() {
        m.remove(mount_id);
    }
}

fn push_drive_log(st: &mut DriveMountState, line: &str) {
    if st.logs.len() >= MAX_TASK_LOG_LINES {
        let drop_n = st.logs.len() - MAX_TASK_LOG_LINES + 1;
        st.logs.drain(0..drop_n);
    }
    st.logs.push(line.to_string());
    st.updated_at = Utc::now().to_rfc3339();
}

fn save_and_emit(app: &AppHandle, state: &AppState, st: &DriveMountState) {
    if let Ok(mut map) = state.drive_mounts.lock() {
        // Keep map bounded to latest 20 records
        if map.len() >= 20 && !map.contains_key(&st.mount_id) {
            if let Some(oldest_key) = map
                .iter()
                .filter(|(_, v)| {
                    matches!(
                        v.status,
                        DriveMountStatus::Mounted
                            | DriveMountStatus::Failed
                            | DriveMountStatus::Cancelled
                    )
                })
                .min_by(|a, b| a.1.updated_at.cmp(&b.1.updated_at))
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(st.mount_id.clone(), st.clone());
    }
    let _ = app.emit("drive-mount-updated", st);
}
