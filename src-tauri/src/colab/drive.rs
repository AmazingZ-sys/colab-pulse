use std::process::Stdio;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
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

const MAX_MOUNT_ATTEMPTS: u32 = 3;
/// If `colab drivemount` produces neither an OAuth URL nor propagation/mount progress within
/// this window, it has likely hit `jupyter_kernel_client`'s cold-start WebSocket timeout or
/// non-daemon thread hang; kill and retry cleanly.
const PRE_AUTH_WATCHDOG_SECS: u64 = 55;
/// Grace window after capturing the OAuth URL before invoking Tauri's native browser opener
/// as fallback (fixes the missing-newline prompt bug where `BufReader::lines()` never saw
/// `"Press Enter after you have granted access... "`).
const BROWSER_FALLBACK_DELAY_MS: u64 = 1200;
/// Periodic direct VM probe interval while waiting for Drive mount in startup pipeline.
const WAIT_VM_PROBE_INTERVAL_SECS: u64 = 14;

/// Cancel and clean up any active (non-terminal) Drive mount tasks & subprocesses for
/// `(account_id, session_name)` so replacing a mount task or stopping a session NEVER leaves
/// zombie `Starting`/`Checking` records or orphan `colab drivemount` child processes behind.
pub fn cancel_drive_mounts_for_session(
    app: Option<&AppHandle>,
    state: &AppState,
    account_id: &str,
    session_name: &str,
    reason: &str,
) {
    let mut updated_states: Vec<DriveMountState> = Vec::new();
    let mut old_ids: Vec<String> = Vec::new();

    if let Ok(mut map) = state.drive_mounts.lock() {
        for (id, st) in map.iter_mut() {
            if st.account_id == account_id
                && st.session_name == session_name
                && is_active_mount_status(&st.status)
            {
                st.status = DriveMountStatus::Cancelled;
                st.auto_polling_auth = false;
                st.message = reason.to_string();
                push_drive_log(st, &format!("[drive] {reason}"));
                old_ids.push(id.clone());
                updated_states.push(st.clone());
            }
        }
    }

    // Cancel tokens & kill child process trees outside any `drive_mounts` lock.
    let mut controls_to_stop = Vec::new();
    if let Ok(mut ctrls) = state.drive_controls.lock() {
        for id in &old_ids {
            if let Some(ctrl) = ctrls.remove(id) {
                controls_to_stop.push(ctrl);
            }
        }
    }
    for ctrl in controls_to_stop {
        ctrl.cancel_token.cancel();
        let pid = ctrl.child_pid.swap(0, Ordering::SeqCst);
        if pid > 0 {
            kill_process_tree(pid);
            state.children.unregister(pid);
        }
    }

    if let Some(handle) = app {
        for st in updated_states {
            let _ = handle.emit("drive-mount-updated", &st);
        }
    }
}

/// Auto-mount Google Drive for a running Colab session:
/// 1. Cleanly supersedes any previous active mount attempt for the same session.
/// 2. Fast-checks if `/content/drive/MyDrive` is already mounted.
/// 3. Launches `colab drivemount -s <session> <mount_path>` detached from `/dev/tty` (`setsid` on Unix),
///    with automatic retry (up to 3 attempts) for cold-start WebSocket timeouts and post-auth
///    `ValueError: mount failed` DriveFS races.
/// 4. Watches output in real time: when `colab` emits the Google Drive consent URL, guarantees
///    browser opens (with a 1.2s Tauri native opener fallback) AND spawns a background auto-poller
///    against Colab's `credentials-propagation?dryrun=true` API (2s interval, works for BOTH
///    `DefaultOauth2` OS keyring and `IsolatedAdc` accounts).
/// 5. Once approved, automatically sends `\n` to `colab drivemount`'s stdin so mounting finishes
///    hands-free. Users can also manually click "我已完成授权，立即继续" anytime.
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

    // Mark any prior active mount attempt for this session as superseded & kill its child tree
    // BEFORE registering the replacement task, so no stale `Starting` entry ever lingers.
    cancel_drive_mounts_for_session(
        Some(&app),
        &state,
        &account.id,
        &session_name,
        "已被新的挂载任务接管",
    );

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
    let child_pid = Arc::new(AtomicU32::new(0));
    let run_id_cell = Arc::new(AtomicU64::new(0));

    {
        if let Ok(mut ctrls) = state.drive_controls.lock() {
            ctrls.insert(
                mount_id.clone(),
                ActiveDriveMountControl {
                    confirm_tx: confirm_tx.clone(),
                    cancel_token: cancel.clone(),
                    child_pid: child_pid.clone(),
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
    let child_pid_bg = child_pid.clone();
    let run_id_bg = run_id_cell.clone();

    let handle = tokio::spawn(async move {
        let mut st = initial;
        let url_re = Regex::new(r"https://[^\s]+").expect("valid url regex");

        let cfg = state_bg.get_config();
        let colab_bin = match find_colab_binary(cfg.colab_bin_override.as_deref()) {
            Some(b) => b,
            None => {
                st.status = DriveMountStatus::Failed;
                st.message = "未找到 colab CLI 可执行文件".to_string();
                save_and_emit(&app_bg, &state_bg, &st);
                cleanup_drive_control(&state_bg, &mount_id_bg);
                finish_drive_task(&state_bg, &task_key_bg, &run_id_bg);
                return;
            }
        };
        let proxy = resolve_effective_proxy(&cfg);

        for attempt in 1..=MAX_MOUNT_ATTEMPTS {
            if cancel_bg.is_cancelled() {
                mark_cancelled(&app_bg, &state_bg, &mut st, "用户已取消挂载流程。");
                break;
            }

            // Fast check if `/content/drive/MyDrive` is already mounted
            if let Ok(true) =
                check_drive_mounted(&state_bg, &account, &session_name, &target_path).await
            {
                mark_mounted(
                    &app_bg,
                    &state_bg,
                    &account,
                    &session_name,
                    &target_path,
                    &mut st,
                    "[drive] 检测到 /MyDrive 已就绪，无需重复授权。",
                );
                break;
            }

            if cancel_bg.is_cancelled() {
                mark_cancelled(&app_bg, &state_bg, &mut st, "用户已取消挂载流程。");
                break;
            }

            // Drain any stale manual confirm signal before starting a new attempt
            while confirm_rx.try_recv().is_ok() {}

            st.status = DriveMountStatus::Starting;
            st.auth_url = None;
            st.auto_polling_auth = false;
            st.message = if attempt == 1 {
                format!("正在启动 `colab drivemount -s {session_name}`...")
            } else {
                format!(
                    "第 {attempt}/{MAX_MOUNT_ATTEMPTS} 次自动重试 `colab drivemount -s {session_name}`..."
                )
            };
            push_drive_log(
                &mut st,
                &format!(
                    "[drive] 启动 colab drivemount -s {session_name} {target_path} (第 {attempt}/{MAX_MOUNT_ATTEMPTS} 次)"
                ),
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
                    break;
                }
            };

            let pid = child.id().unwrap_or(0);
            if pid > 0 {
                child_pid_bg.store(pid, Ordering::SeqCst);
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

            let mut poller_handle: Option<tokio::task::JoinHandle<()>> = None;
            let mut enter_sent = false;
            let mut browser_opened_by_us = false;
            let mut colab_opened_browser = false;
            let mut saw_propagating = false;
            let mut saw_mounted_msg = false;
            let mut saw_mount_failed = false;
            let mut attempt_cancelled = false;
            let mut pre_auth_timed_out = false;

            let mut browser_fallback_deadline: Option<tokio::time::Instant> = None;
            let mut pre_auth_watchdog: Option<tokio::time::Instant> =
                Some(tokio::time::Instant::now() + Duration::from_secs(PRE_AUTH_WATCHDOG_SECS));

            let exit_status = loop {
                tokio::select! {
                    biased;
                    _ = cancel_bg.cancelled() => {
                        attempt_cancelled = true;
                        terminate_mount_child(&state_bg, &child_pid_bg, pid, &mut child).await;
                        mark_cancelled(&app_bg, &state_bg, &mut st, "用户已取消挂载流程。");
                        break None;
                    }
                    Some(_) = confirm_rx.recv() => {
                        if !enter_sent {
                            enter_sent = true;
                            saw_propagating = true;
                            pre_auth_watchdog = None;
                            browser_fallback_deadline = None;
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
                    _ = async {
                        match browser_fallback_deadline {
                            Some(dl) => tokio::time::sleep_until(dl).await,
                            None => std::future::pending::<()>().await,
                        }
                    } => {
                        browser_fallback_deadline = None;
                        if !browser_opened_by_us && !colab_opened_browser {
                            if let Some(ref uri) = st.auth_url {
                                browser_opened_by_us = true;
                                open_in_browser(&app_bg, uri);
                                push_drive_log(&mut st, "[drive] 已通过系统浏览器打开 Google Drive 授权页。");
                                save_and_emit(&app_bg, &state_bg, &st);
                            }
                        }
                    }
                    _ = async {
                        match pre_auth_watchdog {
                            Some(dl) => tokio::time::sleep_until(dl).await,
                            None => std::future::pending::<()>().await,
                        }
                    } => {
                        pre_auth_timed_out = true;
                        push_drive_log(
                            &mut st,
                            &format!("[drive] 第 {attempt}/{MAX_MOUNT_ATTEMPTS} 次等待内核响应超时 ({PRE_AUTH_WATCHDOG_SECS}s)，正在终止当前连接并准备重试..."),
                        );
                        save_and_emit(&app_bg, &state_bg, &st);
                        terminate_mount_child(&state_bg, &child_pid_bg, pid, &mut child).await;
                        break None;
                    }
                    maybe_line = line_rx.recv() => {
                        match maybe_line {
                            Some(line) => {
                                let clean = line.trim().to_string();
                                if clean.is_empty() {
                                    continue;
                                }
                                push_drive_log(&mut st, &clean);

                                if clean.contains("Opened the authorization page") {
                                    colab_opened_browser = true;
                                    browser_fallback_deadline = None;
                                }

                                // Detect auth URL printed by `colab drivemount`
                                if st.auth_url.is_none()
                                    && (clean.contains("accounts.google.com")
                                        || clean.contains("colab.research.google.com"))
                                {
                                    if let Some(m) = url_re.find(&clean) {
                                        let auth_uri = m
                                            .as_str()
                                            .trim_end_matches(&['.', ',', ')'][..])
                                            .to_string();
                                        pre_auth_watchdog = None;
                                        st.auth_url = Some(auth_uri.clone());
                                        st.status = DriveMountStatus::AwaitingBrowserAuth;
                                        st.message = format!(
                                            "请在浏览器中使用 {} 完成 Drive 授权，授权后将自动继续挂载...",
                                            account.email
                                        );
                                        if !colab_opened_browser && !browser_opened_by_us {
                                            browser_fallback_deadline = Some(
                                                tokio::time::Instant::now()
                                                    + Duration::from_millis(BROWSER_FALLBACK_DELAY_MS),
                                            );
                                        }
                                        save_and_emit(&app_bg, &state_bg, &st);

                                        send_drive_auth_notification(&app_bg, &account.email, &session_name);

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
                                                    "[drive] 未解析到会话 endpoint，无法自动探测授权，请在浏览器授权后点击「我已完成授权，立即继续」。",
                                                );
                                                save_and_emit(&app_bg, &state_bg, &st);
                                            }
                                        }
                                    }
                                }

                                if clean.contains("Credentials propagated")
                                    || clean.contains("Authorizing VM")
                                {
                                    saw_propagating = true;
                                    pre_auth_watchdog = None;
                                    browser_fallback_deadline = None;
                                    st.status = DriveMountStatus::Propagating;
                                    st.auto_polling_auth = false;
                                    st.message = "凭据已同步到 VM，正在完成挂载...".to_string();
                                }

                                if clean.contains("Mounted at")
                                    || clean.contains("Drive already mounted")
                                {
                                    saw_mounted_msg = true;
                                    pre_auth_watchdog = None;
                                }

                                if clean.contains("mount failed")
                                    || clean.contains("ValueError")
                                {
                                    saw_mount_failed = true;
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
            let prev_pid = child_pid_bg.swap(0, Ordering::SeqCst);
            if prev_pid > 0 {
                state_bg.children.unregister(prev_pid);
            } else if pid > 0 {
                state_bg.children.unregister(pid);
            }

            if attempt_cancelled || cancel_bg.is_cancelled() {
                break;
            }

            // Verify actual `/content/drive/MyDrive` mount on VM
            let mut mounted = check_drive_mounted(&state_bg, &account, &session_name, &target_path)
                .await
                .unwrap_or(false);

            // DriveFS FUSE sometimes finishes initializing a few seconds after `drive.mount`
            // reports `ValueError: mount failed` (or even `Mounted at`) right after credential propagation.
            if !mounted && (saw_mount_failed || saw_mounted_msg || enter_sent || saw_propagating) {
                push_drive_log(
                    &mut st,
                    "[drive] 凭据已同步，等待 4s 复检 DriveFS 挂载状态...",
                );
                save_and_emit(&app_bg, &state_bg, &st);
                tokio::select! {
                    _ = cancel_bg.cancelled() => {
                        mark_cancelled(&app_bg, &state_bg, &mut st, "用户已取消挂载流程。");
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(4)) => {}
                }
                mounted = check_drive_mounted(&state_bg, &account, &session_name, &target_path)
                    .await
                    .unwrap_or(false);
            }

            if mounted {
                mark_mounted(
                    &app_bg,
                    &state_bg,
                    &account,
                    &session_name,
                    &target_path,
                    &mut st,
                    "[drive] 校验通过：/content/drive/MyDrive 已可读可写！",
                );
                break;
            }

            let had_auth_url = st.auth_url.is_some();
            let should_retry = attempt < MAX_MOUNT_ATTEMPTS
                && (pre_auth_timed_out
                    || (!had_auth_url && !enter_sent)
                    || saw_mount_failed
                    || enter_sent
                    || saw_propagating);

            if should_retry {
                let delay_sec = if enter_sent || saw_propagating || saw_mount_failed {
                    2
                } else if attempt == 1 {
                    3
                } else {
                    5
                };
                let reason = if pre_auth_timed_out {
                    "连接 VM 内核超时（新机冷启动或代理握手较慢）"
                } else if saw_mount_failed || enter_sent || saw_propagating {
                    "授权已通过但首次 DriveFS 挂载未就绪，将免弹窗补挂"
                } else {
                    "连接 VM 内核或 WebSocket 瞬时抖动"
                };
                st.status = DriveMountStatus::Starting;
                st.auto_polling_auth = false;
                st.message = format!(
                    "{reason}，{delay_sec}s 后自动进行第 {}/{MAX_MOUNT_ATTEMPTS} 次重试...",
                    attempt + 1
                );
                push_drive_log(
                    &mut st,
                    &format!(
                        "[drive] 第 {attempt}/{MAX_MOUNT_ATTEMPTS} 次未完成（{reason}），{delay_sec}s 后自动重试..."
                    ),
                );
                save_and_emit(&app_bg, &state_bg, &st);
                tokio::select! {
                    _ = cancel_bg.cancelled() => {
                        mark_cancelled(&app_bg, &state_bg, &mut st, "用户已取消挂载流程。");
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(delay_sec)) => {}
                }
                continue;
            }

            // Exhausted retries
            let code_label = exit_status.and_then(|s| s.code());
            st.status = DriveMountStatus::Failed;
            st.auto_polling_auth = false;
            st.message = format!(
                "挂载未通过校验 (退出码 {code_label:?}，已尝试 {attempt} 次)，请确认网络代理正常及浏览器选择了账号 {} 后点击重新挂载",
                account.email
            );
            state_bg.push_log(
                Some(&app_bg),
                "error",
                "drive",
                format!(
                    "[{}] 会话 {} Drive 挂载失败 (已重试 {} 次)",
                    account.email, session_name, attempt
                ),
            );
            save_and_emit(&app_bg, &state_bg, &st);
            break;
        }

        cleanup_drive_control(&state_bg, &mount_id_bg);
        finish_drive_task(&state_bg, &task_key_bg, &run_id_bg);
    });

    let run_id = state.tasks.register_replace(
        task_key,
        format!("Google Drive 自动挂载 ({session_label})"),
        cancel,
        handle.abort_handle(),
    );
    run_id_cell.store(run_id, Ordering::SeqCst);

    Ok(state
        .drive_mounts
        .lock()
        .ok()
        .and_then(|m| m.get(&mount_id).cloned())
        .unwrap_or(initial_fallback))
}

async fn terminate_mount_child(
    state: &AppState,
    child_pid_cell: &AtomicU32,
    pid: u32,
    child: &mut tokio::process::Child,
) {
    let tracked = child_pid_cell.swap(0, Ordering::SeqCst);
    let kill_pid = if tracked > 0 { tracked } else { pid };
    if kill_pid > 0 {
        kill_process_tree(kill_pid);
        state.children.unregister(kill_pid);
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn finish_drive_task(state: &AppState, task_key: &str, run_id_cell: &AtomicU64) {
    let rid = run_id_cell.load(Ordering::SeqCst);
    if rid > 0 {
        state.tasks.finish(task_key, rid);
    }
}

fn mark_cancelled(app: &AppHandle, state: &AppState, st: &mut DriveMountState, log_msg: &str) {
    st.status = DriveMountStatus::Cancelled;
    st.auto_polling_auth = false;
    st.message = "已取消 Google Drive 挂载".to_string();
    push_drive_log(st, &format!("[drive] {log_msg}"));
    save_and_emit(app, state, st);
}

fn mark_mounted(
    app: &AppHandle,
    state: &AppState,
    account: &AccountProfile,
    session_name: &str,
    target_path: &str,
    st: &mut DriveMountState,
    log_msg: &str,
) {
    st.status = DriveMountStatus::Mounted;
    st.auto_polling_auth = false;
    st.message = format!("Google Drive 挂载成功：{target_path}/MyDrive");
    push_drive_log(st, log_msg);
    state.push_log(
        Some(app),
        "success",
        "drive",
        format!("[{}] 会话 {} Google Drive 挂载成功", account.email, session_name),
    );
    save_and_emit(app, state, st);
}

fn send_drive_auth_notification(app: &AppHandle, email: &str, session_name: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app
        .notification()
        .builder()
        .title("ColabPulse：需要 Google Drive 授权")
        .body(&format!(
            "会话 {session_name} 正在挂载 Drive，请在浏览器中使用 {email} 点击允许，完成后将自动继续开机恢复"
        ))
        .show();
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
            let pid = ctrl.child_pid.swap(0, Ordering::SeqCst);
            if pid > 0 {
                kill_process_tree(pid);
                state.children.unregister(pid);
            }
            return Ok(());
        }
    }
    Ok(())
}

fn is_active_mount_status(status: &DriveMountStatus) -> bool {
    matches!(
        status,
        DriveMountStatus::Checking
            | DriveMountStatus::Starting
            | DriveMountStatus::AwaitingBrowserAuth
            | DriveMountStatus::Propagating
    )
}

/// Find the active Google Drive mount task for `(account_id, session_name)` only if the
/// session's most recent mount record is still in progress (never reviving an older superseded
/// record once a newer mount has already reached `Mounted` / terminal state).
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
        .filter(|m| m.account_id == account_id && m.session_name == session_name)
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .filter(|m| is_active_mount_status(&m.status))
        .map(|m| m.mount_id.clone())
}

/// Select the most authoritative Drive mount record for `(account_id, session_name)` during
/// startup wait:
/// 1. Any `Mounted` record matching `tracked_id` or updated at/after `since_rfc3339` wins immediately!
/// 2. Any newer active mount task (e.g., user manually clicked "自动授权并挂载 Drive" in the Drive
///    page or Lifecycle drawer) seamlessly takes over from an older/cancelled/failed `tracked_id`.
/// 3. Otherwise returns the latest record for `(account_id, session_name)` (falling back to
///    `tracked_id` if present).
pub fn resolve_session_drive_mount_snapshot(
    mounts: &std::collections::HashMap<String, DriveMountState>,
    account_id: &str,
    session_name: &str,
    tracked_id: Option<&str>,
    since_rfc3339: &str,
) -> Option<DriveMountState> {
    let session_mounts: Vec<&DriveMountState> = mounts
        .values()
        .filter(|m| m.account_id == account_id && m.session_name == session_name)
        .collect();

    if session_mounts.is_empty() {
        return tracked_id.and_then(|id| mounts.get(id).cloned());
    }

    // 1. Immediate win: any recent or tracked `Mounted` record for this session
    if let Some(mounted) = session_mounts
        .iter()
        .filter(|m| {
            m.status == DriveMountStatus::Mounted
                && (tracked_id == Some(m.mount_id.as_str())
                    || m.updated_at.as_str() >= since_rfc3339)
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
    {
        return Some((*mounted).clone());
    }

    // 2. Any active mount task for this session (seamless handoff when user clicks manual mount!)
    if let Some(active) = session_mounts
        .iter()
        .filter(|m| is_active_mount_status(&m.status))
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
    {
        return Some((*active).clone());
    }

    // 3. Fall back to the most recently updated record from this boot cycle (or tracked_id),
    //    never mistakenly accepting a stale `Mounted` entry from a previous VM with the same name.
    session_mounts
        .into_iter()
        .filter(|m| {
            tracked_id == Some(m.mount_id.as_str())
                || m.updated_at.as_str() >= since_rfc3339
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .cloned()
}

/// Wait until Google Drive mount finishes (`Mounted`) before running Drive-dependent startup scripts.
/// - Dynamically tracks the latest mount task for `(account_id, session_name)` so manually
///   clicking "自动授权并挂载 Drive" in the Drive page or log drawer seamlessly hands off!
/// - Streams mount status transitions into `on_progress` so the startup log drawer shows live info.
/// - Performs periodic direct VM checks (`/content/drive/MyDrive`) every ~14s as an infallible
///   fallback regardless of how Drive was mounted (manual retry, web notebook, or late DriveFS init).
/// - If an automatic mount attempt fails, stays waiting (with a clear warning) so the user can
///   retry mounting without losing the startup pipeline; cancels cleanly on Force Stop or timeout.
#[allow(clippy::too_many_arguments)]
pub async fn wait_for_drive_mount_ready<F>(
    app: &AppHandle,
    state: &Arc<AppState>,
    mount_id: Option<&str>,
    account_id: &str,
    session_name: &str,
    mount_path: &str,
    pipeline_started_at: &str,
    timeout_sec: u64,
    cancel: Option<&CancellationToken>,
    mut on_progress: F,
) -> Result<bool, String>
where
    F: FnMut(&str),
{
    let account = state.find_account(account_id)?;
    let target_path = if mount_path.trim().is_empty() {
        "/content/drive"
    } else {
        mount_path.trim()
    };

    // If no mount task exists at all for this session, do a quick direct check on the VM first.
    let initial_tracked = mount_id
        .map(|s| s.to_string())
        .or_else(|| find_active_drive_mount_id(state, account_id, session_name));

    if initial_tracked.is_none() {
        return check_drive_mounted(state, &account, session_name, target_path).await;
    }

    let wait_started_rfc3339 = if pipeline_started_at.trim().is_empty() {
        Utc::now().to_rfc3339()
    } else {
        pipeline_started_at.to_string()
    };
    state.push_log(
        Some(app),
        "info",
        "lifecycle",
        format!("等待会话 {session_name} 的 Google Drive 挂载完成再执行开机恢复..."),
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_sec.clamp(30, 600));
    let mut tracked_id = initial_tracked;
    let mut last_seen_signature = String::new();
    let mut last_vm_probe = tokio::time::Instant::now();

    loop {
        if let Some(tok) = cancel {
            if tok.is_cancelled() {
                return Err("已取消等待 Google Drive 挂载".to_string());
            }
        }

        let current_state = state.drive_mounts.lock().ok().and_then(|m| {
            resolve_session_drive_mount_snapshot(
                &m,
                account_id,
                session_name,
                tracked_id.as_deref(),
                &wait_started_rfc3339,
            )
        });

        let mut trigger_immediate_probe = false;

        if let Some(st) = current_state {
            if tracked_id.as_deref() != Some(st.mount_id.as_str()) {
                let prev = tracked_id.replace(st.mount_id.clone());
                if prev.is_some() {
                    let msg = format!(
                        "[drive] 检测到新的挂载任务 ({})，开机流程已自动无缝接管跟踪",
                        st.mount_id
                    );
                    on_progress(&msg);
                    state.push_log(Some(app), "info", "lifecycle", &msg);
                }
            }

            let sig = format!("{}:{:?}:{}", st.mount_id, st.status, st.message);
            let sig_changed = sig != last_seen_signature;

            match st.status {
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
                    if sig_changed {
                        last_seen_signature = sig;
                        trigger_immediate_probe = true;
                        let warn_msg = format!(
                            "[WARN] 自动挂载暂未成功（{}）。您可直接点击上方「重新发起挂载」或在「Drive & 备份」页手动授权，挂载成功后开机流程将自动继续！",
                            st.message
                        );
                        on_progress(&warn_msg);
                        state.push_log(Some(app), "warn", "lifecycle", &warn_msg);
                    }
                }
                DriveMountStatus::Cancelled => {
                    if sig_changed {
                        last_seen_signature = sig;
                        trigger_immediate_probe = true;
                        if st.message.contains("接管") {
                            on_progress("[drive] 旧挂载任务已被新任务接管，等待新挂载状态...");
                        } else {
                            let warn_msg = "[WARN] 当前 Drive 挂载任务已取消，正在继续等待（可点击「重新发起挂载」或强制关机）...";
                            on_progress(warn_msg);
                        }
                    }
                }
                DriveMountStatus::AwaitingBrowserAuth => {
                    if sig_changed {
                        last_seen_signature = sig;
                        let msg = format!(
                            "[drive] 等待浏览器授权：请在浏览器中使用 {} 点击允许，授权后将自动继续（也可点上方按钮手动确认）",
                            account.email
                        );
                        on_progress(&msg);
                        state.push_log(Some(app), "info", "lifecycle", &msg);
                    }
                }
                DriveMountStatus::Propagating => {
                    if sig_changed {
                        last_seen_signature = sig;
                        on_progress(&format!("[drive] {}", st.message));
                    }
                }
                DriveMountStatus::Starting | DriveMountStatus::Checking | DriveMountStatus::Idle => {
                    if sig_changed {
                        last_seen_signature = sig;
                        on_progress(&format!("[drive] {}", st.message));
                    }
                }
            }
        } else {
            trigger_immediate_probe = true;
        }

        // Infallible fallback: periodically probe `/content/drive/MyDrive` directly on the VM
        // so that ANY successful mount (manual button, second retry, late FUSE init, or Colab Web)
        // immediately advances the startup pipeline to Stage 3!
        let probe_due = trigger_immediate_probe
            || last_vm_probe.elapsed() >= Duration::from_secs(WAIT_VM_PROBE_INTERVAL_SECS);

        if probe_due {
            last_vm_probe = tokio::time::Instant::now();
            let probe_fut = check_drive_mounted(state, &account, session_name, target_path);
            let vm_mounted = if let Some(tok) = cancel {
                tokio::select! {
                    biased;
                    _ = tok.cancelled() => return Err("已取消等待 Google Drive 挂载".to_string()),
                    res = probe_fut => res.unwrap_or(false),
                }
            } else {
                probe_fut.await.unwrap_or(false)
            };

            if vm_mounted {
                // Reconcile tracked UI mount state to Mounted so Drive page & drawer stay in sync
                if let Some(ref tid) = tracked_id {
                    let updated = state.drive_mounts.lock().ok().and_then(|mut map| {
                        map.get_mut(tid).and_then(|st| {
                            if st.status != DriveMountStatus::Mounted {
                                st.status = DriveMountStatus::Mounted;
                                st.auto_polling_auth = false;
                                st.message = format!("Google Drive 已挂载：{target_path}/MyDrive");
                                push_drive_log(
                                    st,
                                    "[drive] 远端实测确认 /content/drive/MyDrive 已就绪！",
                                );
                                Some(st.clone())
                            } else {
                                None
                            }
                        })
                    });
                    if let Some(u) = updated {
                        let _ = app.emit("drive-mount-updated", &u);
                    }
                }
                state.push_log(
                    Some(app),
                    "success",
                    "lifecycle",
                    format!("实测确认会话 {session_name} Google Drive 已就绪 ({target_path}/MyDrive)"),
                );
                return Ok(true);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn make_mount(
        mount_id: &str,
        account_id: &str,
        session_name: &str,
        status: DriveMountStatus,
        updated_at: &str,
    ) -> DriveMountState {
        DriveMountState {
            mount_id: mount_id.to_string(),
            account_id: account_id.to_string(),
            account_email: "test@example.com".to_string(),
            session_name: session_name.to_string(),
            mount_path: "/content/drive".to_string(),
            status,
            auth_url: None,
            auto_polling_auth: false,
            message: String::new(),
            updated_at: updated_at.to_string(),
            logs: Vec::new(),
        }
    }

    #[test]
    fn test_resolve_snapshot_switches_to_newer_manual_mount() {
        let mut mounts = HashMap::new();
        // Original auto mount stuck/cancelled
        mounts.insert(
            "drv_old".to_string(),
            make_mount(
                "drv_old",
                "acc1",
                "comfyui",
                DriveMountStatus::Cancelled,
                "2026-12-16T07:01:00Z",
            ),
        );
        // User manually triggered a new mount that is awaiting browser auth
        mounts.insert(
            "drv_new".to_string(),
            make_mount(
                "drv_new",
                "acc1",
                "comfyui",
                DriveMountStatus::AwaitingBrowserAuth,
                "2026-12-16T07:03:00Z",
            ),
        );

        let snap = resolve_session_drive_mount_snapshot(
            &mounts,
            "acc1",
            "comfyui",
            Some("drv_old"),
            "2026-12-16T07:00:00Z",
        )
        .expect("should resolve newer active mount");
        assert_eq!(snap.mount_id, "drv_new");
        assert_eq!(snap.status, DriveMountStatus::AwaitingBrowserAuth);
    }

    #[test]
    fn test_resolve_snapshot_detects_mounted_even_if_old_id_failed_or_stuck() {
        let mut mounts = HashMap::new();
        // Old auto mount stuck in Starting (simulates pre-fix zombie)
        mounts.insert(
            "drv_old".to_string(),
            make_mount(
                "drv_old",
                "acc1",
                "comfyui",
                DriveMountStatus::Starting,
                "2026-12-16T07:00:05Z",
            ),
        );
        // Subsequent manual mount completed!
        mounts.insert(
            "drv_manual_ok".to_string(),
            make_mount(
                "drv_manual_ok",
                "acc1",
                "comfyui",
                DriveMountStatus::Mounted,
                "2026-12-16T07:05:44Z",
            ),
        );

        let snap = resolve_session_drive_mount_snapshot(
            &mounts,
            "acc1",
            "comfyui",
            Some("drv_old"),
            "2026-12-16T06:59:53Z",
        )
        .expect("should immediately detect Mounted record");
        assert_eq!(snap.mount_id, "drv_manual_ok");
        assert_eq!(snap.status, DriveMountStatus::Mounted);
    }

    #[test]
    fn test_resolve_snapshot_ignores_stale_mounted_from_previous_session_run() {
        let mut mounts = HashMap::new();
        // Old mounted record from an earlier VM with the same session name
        mounts.insert(
            "drv_prev_vm".to_string(),
            make_mount(
                "drv_prev_vm",
                "acc1",
                "comfyui",
                DriveMountStatus::Mounted,
                "2026-12-16T02:36:00Z",
            ),
        );
        // New auto mount currently starting for the freshly sniped VM
        mounts.insert(
            "drv_cur".to_string(),
            make_mount(
                "drv_cur",
                "acc1",
                "comfyui",
                DriveMountStatus::Starting,
                "2026-12-16T07:00:04Z",
            ),
        );

        let snap = resolve_session_drive_mount_snapshot(
            &mounts,
            "acc1",
            "comfyui",
            Some("drv_cur"),
            "2026-12-16T06:59:53Z",
        )
        .expect("should track current mount, not stale old VM mount");
        assert_eq!(snap.mount_id, "drv_cur");
        assert_eq!(snap.status, DriveMountStatus::Starting);
    }

    #[test]
    fn test_parse_colab_json_xssi_prefix() {
        let body = ")]}'\n{\"success\": true, \"token\": \"abc123\"}";
        assert_eq!(parse_colab_json_bool(body, "success"), Some(true));
        assert_eq!(
            parse_colab_json_field(body, "token"),
            Some("abc123".to_string())
        );
    }

    #[test]
    fn test_cancel_drive_mounts_for_session_clears_only_active_matching_entries() {
        let dir = std::env::temp_dir().join(format!(
            "colabpulse_test_drive_{}",
            Uuid::new_v4().simple()
        ));
        let state = AppState::init(dir.clone()).expect("init temp state");
        {
            let mut map = state.drive_mounts.lock().unwrap();
            map.insert(
                "drv_active".to_string(),
                make_mount(
                    "drv_active",
                    "acc1",
                    "comfyui",
                    DriveMountStatus::Starting,
                    "2026-12-16T07:00:00Z",
                ),
            );
            map.insert(
                "drv_other_sess".to_string(),
                make_mount(
                    "drv_other_sess",
                    "acc1",
                    "other",
                    DriveMountStatus::Starting,
                    "2026-12-16T07:00:01Z",
                ),
            );
            map.insert(
                "drv_done".to_string(),
                make_mount(
                    "drv_done",
                    "acc1",
                    "comfyui",
                    DriveMountStatus::Mounted,
                    "2026-12-16T06:00:00Z",
                ),
            );
        }

        cancel_drive_mounts_for_session(None, &state, "acc1", "comfyui", "已被新的挂载任务接管");

        let map = state.drive_mounts.lock().unwrap();
        assert_eq!(map["drv_active"].status, DriveMountStatus::Cancelled);
        assert_eq!(map["drv_other_sess"].status, DriveMountStatus::Starting);
        assert_eq!(map["drv_done"].status, DriveMountStatus::Mounted);
        drop(map);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_find_active_drive_mount_ignores_older_active_when_newer_mounted() {
        let dir = std::env::temp_dir().join(format!(
            "colabpulse_test_active_{}",
            Uuid::new_v4().simple()
        ));
        let state = AppState::init(dir.clone()).expect("init temp state");
        {
            let mut map = state.drive_mounts.lock().unwrap();
            map.insert(
                "drv_stale_active".to_string(),
                make_mount(
                    "drv_stale_active",
                    "acc1",
                    "comfyui",
                    DriveMountStatus::Starting,
                    "2026-12-16T07:00:05Z",
                ),
            );
            map.insert(
                "drv_newer_mounted".to_string(),
                make_mount(
                    "drv_newer_mounted",
                    "acc1",
                    "comfyui",
                    DriveMountStatus::Mounted,
                    "2026-12-16T07:05:44Z",
                ),
            );
        }
        assert_eq!(find_active_drive_mount_id(&state, "acc1", "comfyui"), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
