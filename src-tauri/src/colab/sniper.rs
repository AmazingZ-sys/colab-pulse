use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tauri::{AppHandle, Emitter};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::colab::cli::{
    build_new_session_args, find_colab_binary, parse_sessions_output, run_colab_raw_with_env,
};
use crate::colab::drive::start_auto_drive_mount;
use crate::colab::lifecycle::{execute_startup_command_with_options, StartupOptions};
use crate::colab::models::{
    SniperAttemptLog, SniperStatus, SniperTaskConfig, SniperTaskState, TunnelConfig,
};
use crate::colab::proxy::resolve_effective_proxy;
use crate::colab::state::AppState;
use crate::colab::tunnel::{start_tunnel, upsert_tunnel_config};

const MAX_SNIPER_LOGS: usize = 80;

/// Launch a GPU/Machine Sniper polling task across 1..N accounts and an ordered accelerator priority list.
/// Supports jittered intervals, error classification, automatic multi-account failover,
/// and post-grab automation (auto Drive mount -> auto startup command -> auto SSH tunnel).
pub async fn start_sniper_task(
    app: AppHandle,
    state: Arc<AppState>,
    mut config: SniperTaskConfig,
) -> Result<SniperTaskState, String> {
    if config.id.trim().is_empty() {
        config.id = format!("snipe_{}", Uuid::new_v4().simple());
    }
    if config.account_ids.is_empty() {
        return Err("请至少选择一个参与抢机的 Google 账号".to_string());
    }
    if config.accelerator_priority.is_empty() {
        return Err("请至少选择一个目标机型（例如 L4 / A100 / G4 / H100 / T4）".to_string());
    }
    if config.session_name.trim().is_empty() {
        config.session_name = format!("gpu-{}", &Uuid::new_v4().simple().to_string()[..6]);
    }
    config.interval_sec = config.interval_sec.clamp(5, 600);
    config.jitter_percent = config.jitter_percent.min(50);

    // Validate all accounts exist upfront
    for acc_id in &config.account_ids {
        state.find_account(acc_id)?;
    }

    let task_id = config.id.clone();
    let task_key = format!("sniper:{task_id}");

    let initial = SniperTaskState {
        config: config.clone(),
        status: SniperStatus::Polling,
        attempts: 0,
        current_account_email: None,
        current_accelerator: None,
        next_retry_at: None,
        matched_account_id: None,
        matched_accelerator: None,
        matched_session_name: None,
        last_error: None,
        started_at: Some(Utc::now().to_rfc3339()),
        finished_at: None,
        recent_logs: Vec::new(),
    };
    save_and_emit(&app, &state, &initial);

    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let app_bg = app.clone();
    let state_bg = state.clone();
    let task_key_bg = task_key.clone();
    let run_id_cell = Arc::new(AtomicU64::new(0));
    let run_id_bg = run_id_cell.clone();

    let handle = tokio::spawn(async move {
        let mut st = initial;
        let mut attempt: u32 = 0;
        let mut consecutive_rate_limits: u32 = 0;

        state_bg.push_log(
            Some(&app_bg),
            "info",
            "sniper",
            format!(
                "抢机任务 [{}] 已启动：优先级 {:?}，间隔 {}s",
                st.config.name, st.config.accelerator_priority, st.config.interval_sec
            ),
        );

        'outer: loop {
            if cancel_bg.is_cancelled() {
                st.status = SniperStatus::Cancelled;
                st.next_retry_at = None;
                st.finished_at = Some(Utc::now().to_rfc3339());
                save_and_emit(&app_bg, &state_bg, &st);
                break;
            }

            let app_cfg = state_bg.get_config();
            let colab_bin = match find_colab_binary(app_cfg.colab_bin_override.as_deref()) {
                Some(b) => b,
                None => {
                    st.status = SniperStatus::Failed;
                    st.last_error = Some("未找到 colab CLI 可执行文件".to_string());
                    st.finished_at = Some(Utc::now().to_rfc3339());
                    save_and_emit(&app_bg, &state_bg, &st);
                    break;
                }
            };
            let proxy = resolve_effective_proxy(&app_cfg);

            // Iterate account pool × accelerator priority waterfall
            let acc_ids = st.config.account_ids.clone();
            let accel_list = st.config.accelerator_priority.clone();

            for acc_id in &acc_ids {
                let account = match state_bg.find_account(acc_id) {
                    Ok(a) => a,
                    Err(_) => continue,
                };

                for accel in &accel_list {
                    if cancel_bg.is_cancelled() {
                        st.status = SniperStatus::Cancelled;
                        st.next_retry_at = None;
                        st.finished_at = Some(Utc::now().to_rfc3339());
                        save_and_emit(&app_bg, &state_bg, &st);
                        break 'outer;
                    }

                    attempt += 1;
                    st.attempts = attempt;
                    st.current_account_email = Some(account.email.clone());
                    st.current_accelerator = Some(accel.clone());
                    st.next_retry_at = None;
                    save_and_emit(&app_bg, &state_bg, &st);

                    let args_owned = build_new_session_args(
                        &st.config.session_name,
                        accel,
                        st.config.high_mem,
                    );
                    let arg_refs: Vec<&str> = args_owned.iter().map(String::as_str).collect();

                    // Disable colab-cli's internal 3-retry exponential backoff (up to 190s) so
                    // each attempt performs a single clean POST /tun/m/assign (~30s on 503) and
                    // ColabPulse controls the multi-GPU / multi-account waterfall cleanly without
                    // ever killing an in-flight retry mid-allocation.
                    let res = run_colab_raw_with_env(
                        &colab_bin,
                        &account,
                        &arg_refs,
                        Some(b""),
                        proxy.as_deref(),
                        &[
                            ("COLAB_CLI_ASSIGN_RETRIES", "0"),
                            ("COLAB_CLI_REQUEST_TIMEOUT", "60"),
                        ],
                        95,
                        Some(cancel_bg.clone()),
                        &state_bg.children,
                    )
                    .await;

                    // If the CLI timed out right as Google allocated a VM, verify via `colab sessions`
                    // so we never abandon an already-allocated runtime burning compute units.
                    let mut allocated_after_timeout = false;
                    if let Err(ref e) = res {
                        if e.to_lowercase().contains("timed out") && !cancel_bg.is_cancelled() {
                            if let Ok(chk) = run_colab_raw_with_env(
                                &colab_bin,
                                &account,
                                &["sessions"],
                                Some(b""),
                                proxy.as_deref(),
                                &[],
                                20,
                                Some(cancel_bg.clone()),
                                &state_bg.children,
                            )
                            .await
                            {
                                if chk.exit_code == 0 {
                                    let active = parse_sessions_output(
                                        &account.id,
                                        &account.email,
                                        &chk.stdout,
                                    );
                                    if active.iter().any(|s| {
                                        s.name == st.config.session_name
                                            || (s.is_orphan
                                                && s.hardware.eq_ignore_ascii_case(accel))
                                    }) {
                                        allocated_after_timeout = true;
                                    }
                                }
                            }
                        }
                    }

                    match res {
                        Ok(out) if out.exit_code == 0 => {
                            // SUCCESS!! Machine allocated!
                            let matched_sess = st.config.session_name.clone();
                            st.matched_account_id = Some(account.id.clone());
                            st.matched_accelerator = Some(accel.clone());
                            st.matched_session_name = Some(matched_sess.clone());
                            st.last_error = None;
                            push_attempt_log(
                                &mut st,
                                attempt,
                                &account.email,
                                accel,
                                "SUCCESS",
                                format!(
                                    "成功抢到 {} 机器！会话名称: {}",
                                    accel, matched_sess
                                ),
                            );
                            st.status = SniperStatus::PostProcessing;
                            save_and_emit(&app_bg, &state_bg, &st);

                            state_bg.push_log(
                                Some(&app_bg),
                                "success",
                                "sniper",
                                format!(
                                    "🎉 抢机成功！账号 {} 已分配 {} (会话 {})",
                                    account.email, accel, st.config.session_name
                                ),
                            );
                            send_desktop_notification(
                                &app_bg,
                                "ColabPulse 抢机成功",
                                &format!(
                                    "账号 {} 成功分配 {} (会话: {})",
                                    account.email, accel, st.config.session_name
                                ),
                            );

                            // Post-snipe automation pipeline
                            run_post_snipe_hooks(
                                &app_bg,
                                &state_bg,
                                &account.id,
                                &st.config,
                                &cancel_bg,
                            )
                            .await;

                            st.status = SniperStatus::Succeeded;
                            st.finished_at = Some(Utc::now().to_rfc3339());
                            save_and_emit(&app_bg, &state_bg, &st);
                            break 'outer;
                        }
                        Err(_) if allocated_after_timeout => {
                            let matched_sess = st.config.session_name.clone();
                            st.matched_account_id = Some(account.id.clone());
                            st.matched_accelerator = Some(accel.clone());
                            st.matched_session_name = Some(matched_sess.clone());
                            st.last_error = None;
                            push_attempt_log(
                                &mut st,
                                attempt,
                                &account.email,
                                accel,
                                "SUCCESS",
                                format!(
                                    "超时兜底核验发现 {} 已成功分配！（会话: {}）",
                                    accel, matched_sess
                                ),
                            );
                            st.status = SniperStatus::PostProcessing;
                            save_and_emit(&app_bg, &state_bg, &st);
                            state_bg.push_log(
                                Some(&app_bg),
                                "success",
                                "sniper",
                                format!(
                                    "🎉 抢机成功（超时兜底确认）！账号 {} 已分配 {}",
                                    account.email, accel
                                ),
                            );
                            run_post_snipe_hooks(
                                &app_bg,
                                &state_bg,
                                &account.id,
                                &st.config,
                                &cancel_bg,
                            )
                            .await;
                            st.status = SniperStatus::Succeeded;
                            st.finished_at = Some(Utc::now().to_rfc3339());
                            save_and_emit(&app_bg, &state_bg, &st);
                            break 'outer;
                        }
                        Ok(out) => {
                            let combined =
                                format!("{} {}", out.stdout.trim(), out.stderr.trim());
                            let (code, summary) = classify_allocation_error(&combined);
                            if code == "TOO_MANY_SESSIONS" || code == "RATE_LIMIT" {
                                consecutive_rate_limits = (consecutive_rate_limits + 1).min(5);
                            } else {
                                consecutive_rate_limits = 0;
                            }
                            st.last_error = Some(summary.clone());
                            push_attempt_log(
                                &mut st,
                                attempt,
                                &account.email,
                                accel,
                                code,
                                summary,
                            );
                            save_and_emit(&app_bg, &state_bg, &st);
                        }
                        Err(e) => {
                            if e == "Cancelled" || cancel_bg.is_cancelled() {
                                st.status = SniperStatus::Cancelled;
                                st.next_retry_at = None;
                                st.finished_at = Some(Utc::now().to_rfc3339());
                                save_and_emit(&app_bg, &state_bg, &st);
                                break 'outer;
                            }
                            let (code, summary) = classify_allocation_error(&e);
                            st.last_error = Some(summary.clone());
                            push_attempt_log(
                                &mut st,
                                attempt,
                                &account.email,
                                accel,
                                code,
                                summary,
                            );
                            save_and_emit(&app_bg, &state_bg, &st);
                        }
                    }

                    if st.config.max_attempts > 0 && attempt >= st.config.max_attempts {
                        st.status = SniperStatus::Failed;
                        st.next_retry_at = None;
                        st.last_error = Some(format!(
                            "已达到最大轮询次数 ({} 次)，停止抢机",
                            st.config.max_attempts
                        ));
                        st.finished_at = Some(Utc::now().to_rfc3339());
                        save_and_emit(&app_bg, &state_bg, &st);
                        break 'outer;
                    }

                    // Brief pause between fallback candidates within the same round
                    if accel_list.len() > 1 || acc_ids.len() > 1 {
                        tokio::select! {
                            _ = cancel_bg.cancelled() => {
                                st.status = SniperStatus::Cancelled;
                                st.next_retry_at = None;
                                st.finished_at = Some(Utc::now().to_rfc3339());
                                save_and_emit(&app_bg, &state_bg, &st);
                                break 'outer;
                            }
                            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        }
                    }
                }
            }

            // Compute next polling wait with optional jitter + rate-limit backoff
            let wait_sec = compute_wait_seconds(
                st.config.interval_sec,
                st.config.jitter_percent,
                consecutive_rate_limits,
                attempt,
            );
            let next_at = Utc::now() + chrono::Duration::seconds(wait_sec as i64);
            st.next_retry_at = Some(next_at.to_rfc3339());
            save_and_emit(&app_bg, &state_bg, &st);

            tokio::select! {
                biased;
                _ = cancel_bg.cancelled() => {
                    st.status = SniperStatus::Cancelled;
                    st.next_retry_at = None;
                    st.finished_at = Some(Utc::now().to_rfc3339());
                    save_and_emit(&app_bg, &state_bg, &st);
                    break 'outer;
                }
                _ = tokio::time::sleep(Duration::from_secs(wait_sec)) => {}
            }
        }

        let rid = run_id_bg.load(Ordering::SeqCst);
        if rid > 0 {
            state_bg.tasks.finish(&task_key_bg, rid);
        }
    });

    let run_id = state.tasks.register_replace(
        task_key,
        format!("抢机轮询 ({})", config.name),
        cancel,
        handle.abort_handle(),
    );
    run_id_cell.store(run_id, Ordering::SeqCst);

    Ok(state
        .sniper_tasks
        .lock()
        .ok()
        .and_then(|m| m.get(&task_id).cloned())
        .unwrap_or_else(|| SniperTaskState {
            config,
            status: SniperStatus::Polling,
            attempts: 0,
            current_account_email: None,
            current_accelerator: None,
            next_retry_at: None,
            matched_account_id: None,
            matched_accelerator: None,
            matched_session_name: None,
            last_error: None,
            started_at: Some(Utc::now().to_rfc3339()),
            finished_at: None,
            recent_logs: Vec::new(),
        }))
}

async fn run_post_snipe_hooks(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    config: &SniperTaskConfig,
    cancel: &CancellationToken,
) {
    // Brief cool-down so the freshly allocated Colab VM's Jupyter gateway finishes warming up
    // before we open the initial Drive mount kernel + WebSocket.
    tokio::select! {
        _ = cancel.cancelled() => return,
        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
    }

    let drive_mount_id = if config.auto_mount_drive {
        start_auto_drive_mount(
            app.clone(),
            state.clone(),
            account_id.to_string(),
            config.session_name.clone(),
            Some(config.drive_mount_path.clone()),
        )
        .await
        .ok()
        .map(|m| m.mount_id)
    } else {
        None
    };

    // Stagger SSH tunnel startup by 4s so `colab ssh --proxy-mode` doesn't contend with the
    // initial `colab drivemount` kernel/WebSocket handshake on a brand-new runtime.
    if config.auto_start_tunnel && !config.tunnel_ports.is_empty() {
        let tunnel_cfg = TunnelConfig {
            id: format!("tun_{}_{}", account_id, config.session_name),
            name: format!("{} 自动隧道", config.session_name),
            account_id: account_id.to_string(),
            session_name: config.session_name.clone(),
            forwards: config.tunnel_ports.clone(),
            server_alive_interval: 15,
            server_alive_count_max: 3,
            auto_reconnect: true,
            force_on_429: true,
            compression: true,
        };
        if upsert_tunnel_config(state, tunnel_cfg.clone()).is_ok() {
            let app_t = app.clone();
            let state_t = state.clone();
            let cancel_t = cancel.clone();
            let tun_id = tunnel_cfg.id.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = cancel_t.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(4)) => {}
                }
                let _ = start_tunnel(app_t, state_t, tun_id).await;
            });
        }
    }

    if config.auto_run_startup {
        let wait_drive = config.auto_mount_drive && state.get_config().wait_drive_before_startup;
        // Register under `startup:<acc>::<sess>` as well so Force Stop cancels it immediately!
        let startup_cancel = cancel.child_token();
        let startup_cancel_bg = startup_cancel.clone();
        let startup_key = format!("startup:{account_id}::{}", config.session_name);
        let app_s = app.clone();
        let state_s = state.clone();
        let acc_s = account_id.to_string();
        let sess_s = config.session_name.clone();
        let mount_path_s = config.drive_mount_path.clone();

        let startup_handle = tokio::spawn(async move {
            execute_startup_command_with_options(
                &app_s,
                &state_s,
                &acc_s,
                &sess_s,
                StartupOptions {
                    custom_override: None,
                    drive_mount_id,
                    drive_mount_path: Some(mount_path_s),
                    wait_for_drive: wait_drive,
                    cancel: Some(startup_cancel_bg),
                },
            )
            .await
        });

        let startup_run_id = state.tasks.register_replace(
            startup_key.clone(),
            format!("开机同步与恢复 ({})", config.session_name),
            startup_cancel,
            startup_handle.abort_handle(),
        );

        match startup_handle.await {
            Ok(Err(e)) => {
                state.push_log(
                    Some(app),
                    "error",
                    "lifecycle",
                    format!("抢机后自动开机同步/恢复未完成（{}）：{e}", config.session_name),
                );
            }
            Err(_) => {
                state.push_log(
                    Some(app),
                    "warn",
                    "lifecycle",
                    format!("抢机后开机同步/恢复任务已被中断（{}）", config.session_name),
                );
            }
            Ok(Ok(_)) => {}
        }
        state.tasks.finish(&startup_key, startup_run_id);
    }
}

pub fn stop_sniper_task(app: &AppHandle, state: &Arc<AppState>, task_id: &str) -> Result<(), String> {
    let key = format!("sniper:{task_id}");
    state.tasks.cancel(&key);
    if let Ok(mut map) = state.sniper_tasks.lock() {
        if let Some(st) = map.get_mut(task_id) {
            if matches!(st.status, SniperStatus::Polling | SniperStatus::PostProcessing) {
                st.status = SniperStatus::Cancelled;
                st.next_retry_at = None;
                st.finished_at = Some(Utc::now().to_rfc3339());
                let clone = st.clone();
                drop(map);
                let _ = app.emit("sniper-updated", &clone);
            }
        }
    }
    Ok(())
}

pub fn delete_sniper_task(
    app: &AppHandle,
    state: &Arc<AppState>,
    task_id: &str,
) -> Result<(), String> {
    let _ = stop_sniper_task(app, state, task_id);
    if let Ok(mut map) = state.sniper_tasks.lock() {
        map.remove(task_id);
        map.shrink_to_fit();
    }
    Ok(())
}

fn classify_allocation_error(raw: &str) -> (&'static str, String) {
    let lower = raw.to_lowercase();
    if lower.contains("precondition failed") || lower.contains("too many active sessions") {
        (
            "TOO_MANY_SESSIONS",
            "分配被拒：账号并发实例数已达上限或受临时配额限制".to_string(),
        )
    } else if lower.contains("503")
        || lower.contains("service unavailable")
        || lower.contains("http 502")
        || lower.contains("http 504")
        || lower.contains("capacity")
        || lower.contains("temporarily unavailable")
        || lower.contains("unavailable")
        || lower.contains("assignment request failed")
        || lower.contains("cannot currently connect to a gpu")
    {
        (
            "CAPACITY_UNAVAILABLE",
            "当前目标 GPU 暂无空闲库存（HTTP 503），继续轮询".to_string(),
        )
    } else if lower.contains("rejected accelerator") || lower.contains("entitlement") {
        (
            "NO_QUOTA",
            "该账号暂不支持或无该机型配额（HTTP 400）".to_string(),
        )
    } else if lower.contains("timed out") || lower.contains("timeout") {
        ("TIMEOUT", "分配请求超时，将自动重试".to_string())
    } else if lower.contains("invalid_grant")
        || lower.contains("unauthorized")
        || lower.contains("no valid default credentials")
    {
        ("AUTH_ERROR", "账号登录凭据无效或已过期，请重新授权".to_string())
    } else if lower.contains("429") || lower.contains("rate") {
        ("RATE_LIMIT", "触发限流，已开启退避等待".to_string())
    } else {
        let short: String = raw.trim().chars().take(180).collect();
        (
            "ERROR",
            if short.is_empty() {
                "未知分配错误".to_string()
            } else {
                short
            },
        )
    }
}

fn compute_wait_seconds(
    base: u64,
    jitter_percent: u8,
    consecutive_rate_limits: u32,
    seed: u32,
) -> u64 {
    let backoff_mult = 1u64 << consecutive_rate_limits.min(3);
    let eff = (base.saturating_mul(backoff_mult)).min(300);
    if jitter_percent == 0 {
        return eff.max(3);
    }
    // Lightweight deterministic-ish jitter using current nanos + attempt counter (no rand crate needed).
    let nanos = Utc::now().timestamp_subsec_nanos() as u64 ^ (seed as u64 * 2654435761);
    let span = ((eff as f64) * (jitter_percent as f64 / 100.0)).round() as i64;
    if span <= 0 {
        return eff.max(3);
    }
    let delta = ((nanos % ((span * 2 + 1) as u64)) as i64) - span;
    ((eff as i64) + delta).max(3) as u64
}

fn push_attempt_log(
    st: &mut SniperTaskState,
    attempt: u32,
    email: &str,
    accel: &str,
    code: &str,
    msg: String,
) {
    if st.recent_logs.len() >= MAX_SNIPER_LOGS {
        let drop_n = st.recent_logs.len() - MAX_SNIPER_LOGS + 1;
        st.recent_logs.drain(0..drop_n);
    }
    st.recent_logs.push(SniperAttemptLog {
        attempt,
        timestamp: Utc::now().to_rfc3339(),
        account_email: email.to_string(),
        accelerator: accel.to_string(),
        result_code: code.to_string(),
        message: msg,
    });
}

fn save_and_emit(app: &AppHandle, state: &AppState, st: &SniperTaskState) {
    if let Ok(mut map) = state.sniper_tasks.lock() {
        map.insert(st.config.id.clone(), st.clone());
    }
    let _ = app.emit("sniper-updated", st);
}

fn send_desktop_notification(app: &AppHandle, title: &str, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title(title).body(body).show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_allocation_error() {
        assert_eq!(
            classify_allocation_error("503 Server Error: Service Unavailable for url: https://colab.research.google.com/tun/m/assign").0,
            "CAPACITY_UNAVAILABLE"
        );
        assert_eq!(
            classify_allocation_error("Precondition Failed: too many active sessions").0,
            "TOO_MANY_SESSIONS"
        );
        assert_eq!(
            classify_allocation_error("Command timed out after 95s").0,
            "TIMEOUT"
        );
    }
}
