mod colab;

use std::sync::Arc;

use tauri::{AppHandle, Manager, RunEvent, State};
use tokio_util::sync::CancellationToken;

use crate::colab::accounts::{
    build_manual_oauth_url, complete_manual_oauth_login, import_adc_json_account,
    import_default_system_account, list_account_sessions, refresh_account_status, remove_account,
    scan_and_import_local_adc_accounts, start_loopback_oauth_login, ManualOAuthStartResult,
};
use crate::colab::backup::{cancel_drive_transfer, start_drive_transfer};
use crate::colab::cli::{
    build_new_session_args, check_drive_mounted, detect_cli_environment, get_session_browser_url,
    install_or_upgrade_cli, run_colab_for_account, run_colab_for_account_with_env,
};
use crate::colab::drive::{cancel_drive_mount, confirm_drive_mount, start_auto_drive_mount};
use crate::colab::lifecycle::{
    builtin_lifecycle_presets, execute_startup_command, execute_startup_command_with_options,
    graceful_stop_session, resolve_shutdown_command, run_local_shell_script,
    run_remote_shell_script, StartupOptions,
};
use crate::colab::models::{
    AccountProfile, AppConfig, AppDiagnostics, AppVersionInfo, BackupProfile, CliEnvironmentInfo,
    ColabSession, CreateSessionRequest, DriveMountState, ExecResult, LifecyclePreset,
    LifecycleRunState, LogEntry, PortForwardRule, SessionMonitorState, SniperTaskConfig,
    SniperTaskState, SystemMetricsSnapshot, TransferDirection, TransferJobState, TunnelConfig,
    TunnelRuntimeState, UpdateCheckResult,
};
use crate::colab::monitor::{
    probe_session_metrics_and_store, start_session_monitor, stop_session_monitor,
};
use crate::colab::sniper::{delete_sniper_task, start_sniper_task, stop_sniper_task};
use crate::colab::state::AppState;
use crate::colab::tunnel::{
    delete_tunnel, is_local_port_free, reconcile_orphan_tunnels_on_startup, start_tunnel,
    stop_tunnel, upsert_tunnel_config,
};
use crate::colab::updater::{
    check_for_updates, download_and_install_update, get_version_info, ignore_update_version,
};

type SharedState = Arc<AppState>;

// ─── Environment & Settings ──────────────────────────────────────────────────

#[tauri::command]
async fn get_cli_environment(state: State<'_, SharedState>) -> Result<CliEnvironmentInfo, String> {
    Ok(detect_cli_environment(&state).await)
}

#[tauri::command]
async fn install_colab_cli(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<ExecResult, String> {
    state.push_log(Some(&app), "info", "cli", "开始安装/升级 Google Colab CLI...");
    let res = install_or_upgrade_cli(&state).await?;
    if res.exit_code == 0 {
        state.push_log(Some(&app), "success", "cli", "Google Colab CLI 安装/升级完成！");
    } else {
        state.push_log(
            Some(&app),
            "error",
            "cli",
            format!("安装失败 (退出码 {}): {}", res.exit_code, res.stderr.trim()),
        );
    }
    Ok(res)
}

#[tauri::command]
fn get_app_config(state: State<'_, SharedState>) -> AppConfig {
    state.get_config()
}

#[tauri::command]
fn save_app_config(
    app: AppHandle,
    state: State<'_, SharedState>,
    config: AppConfig,
) -> Result<(), String> {
    state.save_config(config)?;
    state.push_log(Some(&app), "info", "settings", "应用配置已保存");
    Ok(())
}

#[tauri::command]
fn get_lifecycle_presets() -> Vec<LifecyclePreset> {
    builtin_lifecycle_presets()
}

#[tauri::command]
fn get_app_diagnostics(state: State<'_, SharedState>) -> AppDiagnostics {
    state.diagnostics()
}

#[tauri::command]
fn trim_app_memory(app: AppHandle, state: State<'_, SharedState>) -> AppDiagnostics {
    state.trim_memory_buffers();
    state.push_log(Some(&app), "info", "memory", "已手动清理并收缩内存环形缓冲区");
    state.diagnostics()
}

#[tauri::command]
fn get_global_logs(state: State<'_, SharedState>) -> Vec<LogEntry> {
    state
        .global_logs
        .lock()
        .map(|l| l.to_vec())
        .unwrap_or_default()
}

#[tauri::command]
fn clear_global_logs(state: State<'_, SharedState>) {
    if let Ok(mut l) = state.global_logs.lock() {
        l.clear();
    }
}

// ─── Version Management & Auto-Update ────────────────────────────────────────

#[tauri::command]
fn get_app_version_info() -> AppVersionInfo {
    get_version_info()
}

#[tauri::command]
async fn check_app_updates(
    app: AppHandle,
    state: State<'_, SharedState>,
    include_prereleases: Option<bool>,
) -> Result<UpdateCheckResult, String> {
    check_for_updates(&app, state.inner(), include_prereleases).await
}

#[tauri::command]
async fn install_app_update(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<(), String> {
    download_and_install_update(app, state.inner().clone()).await
}

#[tauri::command]
fn ignore_app_update(state: State<'_, SharedState>, version: String) -> Result<(), String> {
    ignore_update_version(state.inner(), version)
}

// ─── Multi-Account Control ───────────────────────────────────────────────────

#[tauri::command]
fn list_accounts(state: State<'_, SharedState>) -> Vec<AccountProfile> {
    state
        .accounts
        .lock()
        .map(|a| a.clone())
        .unwrap_or_default()
}

#[tauri::command]
async fn start_oauth_loopback_login(
    app: AppHandle,
    state: State<'_, SharedState>,
    alias: String,
    reauth_account_id: Option<String>,
) -> Result<AccountProfile, String> {
    start_loopback_oauth_login(app, state.inner().clone(), alias, reauth_account_id).await
}

#[tauri::command]
fn cancel_oauth_login(state: State<'_, SharedState>) -> bool {
    state.tasks.cancel("oauth_loopback")
}

#[tauri::command]
fn get_manual_oauth_url() -> ManualOAuthStartResult {
    build_manual_oauth_url()
}

#[tauri::command]
async fn complete_manual_oauth(
    app: AppHandle,
    state: State<'_, SharedState>,
    auth_code: String,
    alias: String,
    reauth_account_id: Option<String>,
) -> Result<AccountProfile, String> {
    complete_manual_oauth_login(
        app,
        state.inner().clone(),
        auth_code,
        alias,
        reauth_account_id,
    )
    .await
}

#[tauri::command]
async fn import_default_colab_account(
    app: AppHandle,
    state: State<'_, SharedState>,
    alias: Option<String>,
) -> Result<AccountProfile, String> {
    import_default_system_account(&app, state.inner(), alias).await
}

#[tauri::command]
async fn import_adc_account(
    app: AppHandle,
    state: State<'_, SharedState>,
    json_file_path: String,
    alias: String,
) -> Result<AccountProfile, String> {
    import_adc_json_account(&app, state.inner(), json_file_path, alias).await
}

#[tauri::command]
async fn scan_local_adc_accounts(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<Vec<AccountProfile>, String> {
    scan_and_import_local_adc_accounts(&app, state.inner()).await
}

#[tauri::command]
fn update_account_alias(
    state: State<'_, SharedState>,
    account_id: String,
    alias: String,
) -> Result<AccountProfile, String> {
    let updated = {
        let mut guard = state
            .accounts
            .lock()
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        let acc = guard
            .iter_mut()
            .find(|a| a.id == account_id)
            .ok_or_else(|| "账号不存在".to_string())?;
        acc.alias = alias.trim().to_string();
        acc.clone()
    };
    state.persist_accounts()?;
    Ok(updated)
}

#[tauri::command]
async fn refresh_account(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
) -> Result<AccountProfile, String> {
    refresh_account_status(&app, state.inner(), &account_id).await
}

#[tauri::command]
async fn refresh_all_accounts(
    app: AppHandle,
    state: State<'_, SharedState>,
) -> Result<Vec<AccountProfile>, String> {
    let ids: Vec<String> = state
        .accounts
        .lock()
        .map(|a| a.iter().map(|x| x.id.clone()).collect())
        .unwrap_or_default();

    // Bounded concurrent refresh (max 4 at a time) to avoid spiking processes/memory
    let sem = Arc::new(tokio::sync::Semaphore::new(4));
    let mut handles = Vec::with_capacity(ids.len());
    for id in ids {
        let sem_c = sem.clone();
        let app_c = app.clone();
        let st_c = state.inner().clone();
        handles.push(tokio::spawn(async move {
            let _permit = sem_c.acquire().await;
            let _ = refresh_account_status(&app_c, &st_c, &id).await;
        }));
    }
    for h in handles {
        let _ = h.await;
    }

    Ok(state
        .accounts
        .lock()
        .map(|a| a.clone())
        .unwrap_or_default())
}

#[tauri::command]
fn delete_account(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
) -> Result<(), String> {
    remove_account(state.inner(), &account_id)?;
    state.push_log(
        Some(&app),
        "info",
        "accounts",
        format!("已移除账号 {account_id} 并清理所有关联后台任务"),
    );
    Ok(())
}

// ─── Sessions & Remote Execution ─────────────────────────────────────────────

#[tauri::command]
async fn list_sessions(
    state: State<'_, SharedState>,
    account_id: Option<String>,
) -> Result<Vec<ColabSession>, String> {
    if let Some(acc_id) = account_id {
        return list_account_sessions(state.inner(), &acc_id).await;
    }

    let ids: Vec<String> = state
        .accounts
        .lock()
        .map(|a| a.iter().map(|x| x.id.clone()).collect())
        .unwrap_or_default();

    let sem = Arc::new(tokio::sync::Semaphore::new(4));
    let mut handles = Vec::with_capacity(ids.len());
    for id in ids {
        let sem_c = sem.clone();
        let st_c = state.inner().clone();
        handles.push(tokio::spawn(async move {
            let _permit = sem_c.acquire().await;
            list_account_sessions(&st_c, &id).await.unwrap_or_default()
        }));
    }

    let mut all = Vec::new();
    for h in handles {
        if let Ok(mut list) = h.await {
            all.append(&mut list);
        }
    }
    Ok(all)
}

#[tauri::command]
async fn create_session(
    app: AppHandle,
    state: State<'_, SharedState>,
    request: CreateSessionRequest,
) -> Result<ExecResult, String> {
    let account = state.find_account(&request.account_id)?;
    let args_owned = build_new_session_args(
        &request.session_name,
        &request.accelerator_type,
        request.high_mem,
    );
    let arg_refs: Vec<&str> = args_owned.iter().map(String::as_str).collect();

    state.push_log(
        Some(&app),
        "info",
        "session",
        format!(
            "[{}] 正在创建 {} 实例 '{}'...",
            account.email, request.accelerator_type, request.session_name
        ),
    );

    let res = run_colab_for_account_with_env(
        &state,
        &account,
        &arg_refs,
        Some(b""),
        &[
            ("COLAB_CLI_ASSIGN_RETRIES", "1"),
            ("COLAB_CLI_REQUEST_TIMEOUT", "60"),
        ],
        120,
        None,
    )
    .await?;
    if res.exit_code != 0 {
        let err_msg = format!(
            "创建实例失败: {} {}",
            res.stdout.trim(),
            res.stderr.trim()
        );
        state.push_log(Some(&app), "error", "session", &err_msg);
        return Err(err_msg);
    }

    state.push_log(
        Some(&app),
        "success",
        "session",
        format!(
            "[{}] 实例 '{}' ({}) 已就绪！",
            account.email, request.session_name, request.accelerator_type
        ),
    );

    // Optional post-boot pipeline
    let drive_mount_id = if request.auto_mount_drive {
        start_auto_drive_mount(
            app.clone(),
            state.inner().clone(),
            request.account_id.clone(),
            request.session_name.clone(),
            request.drive_mount_path.clone(),
        )
        .await
        .ok()
        .map(|m| m.mount_id)
    } else {
        None
    };

    if request.auto_run_startup {
        let app_c = app.clone();
        let st_c = state.inner().clone();
        let acc_id = request.account_id.clone();
        let sess = request.session_name.clone();
        let mount_path = request.drive_mount_path.clone();
        let wait_drive = request.auto_mount_drive && st_c.get_config().wait_drive_before_startup;
        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        let task_key = format!("startup:{acc_id}::{sess}");
        let task_key_bg = task_key.clone();
        let label = format!("开机同步与恢复 ({sess})");
        let run_id_cell = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let run_id_bg = run_id_cell.clone();
        let handle = tokio::spawn(async move {
            if let Err(e) = execute_startup_command_with_options(
                &app_c,
                &st_c,
                &acc_id,
                &sess,
                StartupOptions {
                    custom_override: None,
                    drive_mount_id,
                    drive_mount_path: mount_path,
                    wait_for_drive: wait_drive,
                    cancel: Some(cancel_bg),
                },
            )
            .await
            {
                st_c.push_log(
                    Some(&app_c),
                    "error",
                    "lifecycle",
                    format!("会话 {sess} 自动开机同步/恢复未完成：{e}"),
                );
            }
            let rid = run_id_bg.load(std::sync::atomic::Ordering::SeqCst);
            if rid > 0 {
                st_c.tasks.finish(&task_key_bg, rid);
            }
        });
        let run_id = state
            .tasks
            .register_replace(task_key, label, cancel, handle.abort_handle());
        run_id_cell.store(run_id, std::sync::atomic::Ordering::SeqCst);
    }

    if request.auto_start_tunnel {
        let forwards = if request.tunnel_ports.is_empty() {
            vec![
                PortForwardRule {
                    label: "ComfyUI".to_string(),
                    local_port: 8188,
                    remote_port: 8188,
                },
                PortForwardRule {
                    label: "Toonflow Web".to_string(),
                    local_port: 13000,
                    remote_port: 3000,
                },
                PortForwardRule {
                    label: "Toonflow MCP".to_string(),
                    local_port: 10589,
                    remote_port: 10588,
                },
            ]
        } else {
            request.tunnel_ports.clone()
        };
        let tun_cfg = TunnelConfig {
            id: format!("tun_{}_{}", request.account_id, request.session_name),
            name: format!("{} 隧道", request.session_name),
            account_id: request.account_id.clone(),
            session_name: request.session_name.clone(),
            forwards,
            server_alive_interval: 15,
            server_alive_count_max: 2,
            auto_reconnect: true,
            force_on_429: true,
            compression: true,
        };
        if upsert_tunnel_config(state.inner(), tun_cfg.clone()).is_ok() {
            let app_t = app.clone();
            let st_t = state.inner().clone();
            let tun_id = tun_cfg.id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let _ = start_tunnel(app_t, st_t, tun_id).await;
            });
        }
    }

    let _ = refresh_account_status(&app, state.inner(), &request.account_id).await;
    Ok(res)
}

#[tauri::command]
async fn stop_session(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    run_shutdown_script: Option<bool>,
) -> Result<ExecResult, String> {
    let run_script =
        run_shutdown_script.unwrap_or_else(|| state.get_config().auto_run_shutdown_before_stop);
    let res = graceful_stop_session(&app, state.inner(), &account_id, &session_name, run_script)
        .await?;
    let _ = refresh_account_status(&app, state.inner(), &account_id).await;
    Ok(res)
}

#[tauri::command]
async fn restart_session_kernel(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
) -> Result<ExecResult, String> {
    let account = state.find_account(&account_id)?;
    let res = run_colab_for_account(
        &state,
        &account,
        &["restart-kernel", "-s", &session_name],
        Some(b""),
        40,
        None,
    )
    .await?;
    state.push_log(
        Some(&app),
        if res.exit_code == 0 { "success" } else { "error" },
        "session",
        format!("会话 {session_name} 重启内核完成 (exit={})", res.exit_code),
    );
    Ok(res)
}

#[tauri::command]
async fn get_session_url(
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
) -> Result<String, String> {
    let account = state.find_account(&account_id)?;
    get_session_browser_url(&state, &account, &session_name).await
}

#[tauri::command]
async fn run_remote_command(
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    command: String,
    mode: String, // "bash" | "python"
    timeout_sec: Option<u64>,
) -> Result<ExecResult, String> {
    let timeout = timeout_sec.unwrap_or(60).clamp(5, 600);
    if mode == "python" {
        let account = state.find_account(&account_id)?;
        return run_colab_for_account(
            &state,
            &account,
            &["exec", "-s", &session_name, "--timeout", &timeout.to_string()],
            Some(command.as_bytes()),
            timeout + 15,
            None,
        )
        .await;
    }
    run_remote_shell_script(state.inner(), &account_id, &session_name, &command, timeout).await
}

#[tauri::command]
async fn run_startup_command_now(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    custom_override: Option<String>,
) -> Result<ExecResult, String> {
    execute_startup_command(&app, state.inner(), &account_id, &session_name, custom_override).await
}

#[tauri::command]
async fn run_shutdown_command_now(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    custom_override: Option<String>,
) -> Result<ExecResult, String> {
    let script = custom_override
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| resolve_shutdown_command(&state, &account_id));
    let timeout = state.get_config().lifecycle_timeout_sec;
    state.push_log(
        Some(&app),
        "info",
        "lifecycle",
        format!("手动试跑关机命令 ({session_name})..."),
    );
    run_remote_shell_script(state.inner(), &account_id, &session_name, &script, timeout).await
}

#[tauri::command]
fn list_lifecycle_runs(state: State<'_, SharedState>) -> Vec<LifecycleRunState> {
    state
        .lifecycle_runs
        .lock()
        .map(|q| q.iter().cloned().collect())
        .unwrap_or_default()
}

#[tauri::command]
async fn run_local_hook_now(
    app: AppHandle,
    state: State<'_, SharedState>,
    script: String,
) -> Result<ExecResult, String> {
    let timeout = state.get_config().lifecycle_timeout_sec;
    state.push_log(Some(&app), "info", "lifecycle", "手动试跑本机联动脚本...");
    run_local_shell_script(state.inner(), &script, &[], timeout).await
}

// ─── Sniper / Polling ────────────────────────────────────────────────────────

#[tauri::command]
fn list_sniper_tasks(state: State<'_, SharedState>) -> Vec<SniperTaskState> {
    state
        .sniper_tasks
        .lock()
        .map(|m| {
            let mut list: Vec<SniperTaskState> = m.values().cloned().collect();
            list.sort_by(|a, b| b.started_at.cmp(&a.started_at));
            list
        })
        .unwrap_or_default()
}

#[tauri::command]
async fn start_sniper(
    app: AppHandle,
    state: State<'_, SharedState>,
    config: SniperTaskConfig,
) -> Result<SniperTaskState, String> {
    start_sniper_task(app, state.inner().clone(), config).await
}

#[tauri::command]
fn stop_sniper(
    app: AppHandle,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<(), String> {
    stop_sniper_task(&app, state.inner(), &task_id)
}

#[tauri::command]
fn delete_sniper(
    app: AppHandle,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<(), String> {
    delete_sniper_task(&app, state.inner(), &task_id)
}

// ─── Google Drive Auto-Mount ─────────────────────────────────────────────────

#[tauri::command]
fn list_drive_mounts(state: State<'_, SharedState>) -> Vec<DriveMountState> {
    state
        .drive_mounts
        .lock()
        .map(|m| {
            let mut list: Vec<DriveMountState> = m.values().cloned().collect();
            list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            list
        })
        .unwrap_or_default()
}

#[tauri::command]
async fn check_session_drive_status(
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    mount_path: Option<String>,
) -> Result<bool, String> {
    let account = state.find_account(&account_id)?;
    let path = mount_path.unwrap_or_else(|| "/content/drive".to_string());
    check_drive_mounted(&state, &account, &session_name, &path).await
}

#[tauri::command]
async fn mount_google_drive(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    mount_path: Option<String>,
) -> Result<DriveMountState, String> {
    start_auto_drive_mount(app, state.inner().clone(), account_id, session_name, mount_path).await
}

#[tauri::command]
async fn confirm_drive_mount_auth(
    state: State<'_, SharedState>,
    mount_id: String,
) -> Result<(), String> {
    confirm_drive_mount(state.inner(), &mount_id).await
}

#[tauri::command]
fn cancel_drive_mount_task(
    state: State<'_, SharedState>,
    mount_id: String,
) -> Result<(), String> {
    cancel_drive_mount(state.inner(), &mount_id)
}

// ─── Google Drive Backup & Restore Progress ──────────────────────────────────

#[tauri::command]
fn list_backup_profiles(state: State<'_, SharedState>) -> Vec<BackupProfile> {
    state
        .backup_profiles
        .lock()
        .map(|p| p.clone())
        .unwrap_or_default()
}

#[tauri::command]
fn save_backup_profile(
    state: State<'_, SharedState>,
    mut profile: BackupProfile,
) -> Result<BackupProfile, String> {
    if profile.id.trim().is_empty() {
        profile.id = format!("bp_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    }
    {
        let mut guard = state
            .backup_profiles
            .lock()
            .map_err(|_| "Backup profiles lock poisoned".to_string())?;
        if let Some(slot) = guard.iter_mut().find(|p| p.id == profile.id) {
            *slot = profile.clone();
        } else {
            guard.push(profile.clone());
        }
    }
    state.persist_backup_profiles()?;
    Ok(profile)
}

#[tauri::command]
fn delete_backup_profile(state: State<'_, SharedState>, profile_id: String) -> Result<(), String> {
    {
        let mut guard = state
            .backup_profiles
            .lock()
            .map_err(|_| "Backup profiles lock poisoned".to_string())?;
        guard.retain(|p| p.id != profile_id);
    }
    state.persist_backup_profiles()?;
    Ok(())
}

#[tauri::command]
fn list_transfer_jobs(state: State<'_, SharedState>) -> Vec<TransferJobState> {
    state
        .transfer_jobs
        .lock()
        .map(|q| q.iter().cloned().collect())
        .unwrap_or_default()
}

#[tauri::command]
async fn start_transfer_job(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    profile_id: String,
    direction: TransferDirection,
) -> Result<TransferJobState, String> {
    start_drive_transfer(
        app,
        state.inner().clone(),
        account_id,
        session_name,
        profile_id,
        direction,
    )
    .await
}

#[tauri::command]
fn cancel_transfer_job(state: State<'_, SharedState>, job_id: String) -> Result<(), String> {
    cancel_drive_transfer(state.inner(), &job_id)
}

// ─── Live System Telemetry Monitor ───────────────────────────────────────────

#[tauri::command]
fn list_session_monitors(state: State<'_, SharedState>) -> Vec<SessionMonitorState> {
    state.get_session_monitors()
}

#[tauri::command]
async fn start_monitor(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    interval_sec: Option<u64>,
) -> Result<SessionMonitorState, String> {
    start_session_monitor(app, state.inner().clone(), account_id, session_name, interval_sec).await
}

#[tauri::command]
fn stop_monitor(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
    purge_history: Option<bool>,
) -> Result<(), String> {
    stop_session_monitor(
        &app,
        state.inner(),
        &account_id,
        &session_name,
        purge_history.unwrap_or(false),
    )
}

#[tauri::command]
async fn probe_monitor_once(
    app: AppHandle,
    state: State<'_, SharedState>,
    account_id: String,
    session_name: String,
) -> Result<SystemMetricsSnapshot, String> {
    probe_session_metrics_and_store(&app, state.inner(), &account_id, &session_name).await
}

// ─── SSH Keepalive Tunnels ───────────────────────────────────────────────────

#[tauri::command]
fn list_tunnels(state: State<'_, SharedState>) -> Vec<TunnelRuntimeState> {
    state
        .tunnels
        .lock()
        .map(|m| {
            let mut list: Vec<TunnelRuntimeState> = m.values().cloned().collect();
            list.sort_by(|a, b| a.config.name.cmp(&b.config.name));
            list
        })
        .unwrap_or_default()
}

#[tauri::command]
fn save_tunnel(
    state: State<'_, SharedState>,
    config: TunnelConfig,
) -> Result<TunnelRuntimeState, String> {
    upsert_tunnel_config(state.inner(), config)
}

#[tauri::command]
fn remove_tunnel(
    app: AppHandle,
    state: State<'_, SharedState>,
    tunnel_id: String,
) -> Result<(), String> {
    delete_tunnel(&app, state.inner(), &tunnel_id)
}

#[tauri::command]
async fn launch_tunnel(
    app: AppHandle,
    state: State<'_, SharedState>,
    tunnel_id: String,
) -> Result<TunnelRuntimeState, String> {
    start_tunnel(app, state.inner().clone(), tunnel_id).await
}

#[tauri::command]
fn halt_tunnel(
    app: AppHandle,
    state: State<'_, SharedState>,
    tunnel_id: String,
) -> Result<(), String> {
    stop_tunnel(&app, state.inner(), &tunnel_id)
}

#[tauri::command]
fn check_local_port(port: u16) -> bool {
    is_local_port_free(port)
}

// ─── Tauri App Entrypoint ────────────────────────────────────────────────────

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("Failed to resolve app data dir: {e}"))?;
            let state = Arc::new(AppState::init(data_dir)?);
            state.push_log(
                Some(app.handle()),
                "info",
                "system",
                "ColabPulse 引擎初始化完成（任务注册表、环形缓冲区与进程树守护已就绪）",
            );
            // Reconcile any leftover ColabPulse SSH tunnels from a previous crash/force-quit
            let app_reconcile = app.handle().clone();
            let state_reconcile = state.clone();
            tauri::async_runtime::spawn(async move {
                reconcile_orphan_tunnels_on_startup(app_reconcile, state_reconcile).await;
            });
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_cli_environment,
            install_colab_cli,
            get_app_config,
            save_app_config,
            get_lifecycle_presets,
            get_app_diagnostics,
            trim_app_memory,
            get_global_logs,
            clear_global_logs,
            get_app_version_info,
            check_app_updates,
            install_app_update,
            ignore_app_update,
            list_accounts,
            start_oauth_loopback_login,
            cancel_oauth_login,
            get_manual_oauth_url,
            complete_manual_oauth,
            import_default_colab_account,
            import_adc_account,
            scan_local_adc_accounts,
            update_account_alias,
            refresh_account,
            refresh_all_accounts,
            delete_account,
            list_sessions,
            create_session,
            stop_session,
            restart_session_kernel,
            get_session_url,
            run_remote_command,
            run_startup_command_now,
            run_shutdown_command_now,
            run_local_hook_now,
            list_lifecycle_runs,
            list_sniper_tasks,
            start_sniper,
            stop_sniper,
            delete_sniper,
            list_drive_mounts,
            check_session_drive_status,
            mount_google_drive,
            confirm_drive_mount_auth,
            cancel_drive_mount_task,
            list_backup_profiles,
            save_backup_profile,
            delete_backup_profile,
            list_transfer_jobs,
            start_transfer_job,
            cancel_transfer_job,
            list_session_monitors,
            start_monitor,
            stop_monitor,
            probe_monitor_once,
            list_tunnels,
            save_tunnel,
            remove_tunnel,
            launch_tunnel,
            halt_tunnel,
            check_local_port,
        ])
        .build(tauri::generate_context!())
        .expect("error while building ColabPulse application");

    // Guaranteed clean teardown of all Tokio tasks, SSH tunnels, and child process trees on exit!
    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<SharedState>() {
                state.shutdown_all();
            }
        }
    });
}
