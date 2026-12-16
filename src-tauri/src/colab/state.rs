use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::Utc;
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sysinfo::{Pid, ProcessesToUpdate, System};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

use crate::colab::models::{
    AccountProfile, ActiveTaskInfo, AppConfig, AppDiagnostics, BackupProfile, DriveMountState,
    LifecycleRunState, LogEntry, SessionMonitorState, SniperTaskState, SystemMetricsSnapshot,
    TransferJobState, TransferMode, TunnelConfig, TunnelRuntimeState, TunnelStatus,
};
use crate::colab::process::ChildProcessTracker;
use crate::colab::proxy::{build_http_client, resolve_effective_proxy};

pub const MAX_GLOBAL_LOGS: usize = 500;
pub const MAX_TELEMETRY_SAMPLES_PER_SESSION: usize = 60;
pub const MAX_TASK_LOG_LINES: usize = 320;
pub const MAX_TRANSFER_HISTORY: usize = 40;
pub const MAX_LIFECYCLE_RUNS: usize = 20;

/// Strict fixed-capacity ring buffer preventing unbounded heap growth.
#[derive(Debug, Clone)]
pub struct BoundedRing<T> {
    buf: VecDeque<T>,
    cap: usize,
}

impl<T> BoundedRing<T> {
    pub fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap.min(128)),
            cap: cap.max(1),
        }
    }

    pub fn push(&mut self, item: T) {
        if self.buf.len() >= self.cap {
            self.buf.pop_front();
        }
        self.buf.push_back(item);
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.buf.shrink_to(self.cap.min(64));
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn to_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.buf.iter().cloned().collect()
    }

    pub fn back(&self) -> Option<&T> {
        self.buf.back()
    }
}

struct RegisteredTask {
    run_id: u64,
    label: String,
    started_at: String,
    token: CancellationToken,
    abort: AbortHandle,
}

/// Centralized task registry: every background loop is tracked here so replacing,
/// cancelling, or shutting down the app never leaks a Tokio task or timer.
#[derive(Default)]
pub struct TaskRegistry {
    next_run_id: AtomicU64,
    tasks: Mutex<HashMap<String, RegisteredTask>>,
}

impl TaskRegistry {
    pub fn register_replace(
        &self,
        key: String,
        label: String,
        token: CancellationToken,
        abort: AbortHandle,
    ) -> u64 {
        let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut guard) = self.tasks.lock() {
            if let Some(prev) = guard.remove(&key) {
                prev.token.cancel();
                prev.abort.abort();
            }
            guard.insert(
                key,
                RegisteredTask {
                    run_id,
                    label,
                    started_at: Utc::now().to_rfc3339(),
                    token,
                    abort,
                },
            );
        }
        run_id
    }

    pub fn cancel(&self, key: &str) -> bool {
        if let Ok(mut guard) = self.tasks.lock() {
            if let Some(prev) = guard.remove(key) {
                prev.token.cancel();
                prev.abort.abort();
                return true;
            }
        }
        false
    }

    pub fn cancel_prefix(&self, prefix: &str) {
        if let Ok(mut guard) = self.tasks.lock() {
            let keys: Vec<String> = guard
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect();
            for k in keys {
                if let Some(prev) = guard.remove(&k) {
                    prev.token.cancel();
                    prev.abort.abort();
                }
            }
        }
    }

    pub fn finish(&self, key: &str, expected_run_id: u64) {
        if let Ok(mut guard) = self.tasks.lock() {
            let should_remove = guard
                .get(key)
                .map(|t| t.run_id == expected_run_id)
                .unwrap_or(false);
            if should_remove {
                guard.remove(key);
            }
        }
    }

    pub fn list(&self) -> Vec<ActiveTaskInfo> {
        self.tasks
            .lock()
            .map(|guard| {
                let mut list: Vec<ActiveTaskInfo> = guard
                    .iter()
                    .map(|(k, v)| ActiveTaskInfo {
                        key: k.clone(),
                        label: v.label.clone(),
                        started_at: v.started_at.clone(),
                    })
                    .collect();
                list.sort_by(|a, b| a.key.cmp(&b.key));
                list
            })
            .unwrap_or_default()
    }

    pub fn cancel_all(&self) {
        if let Ok(mut guard) = self.tasks.lock() {
            for (_, task) in guard.drain() {
                task.token.cancel();
                task.abort.abort();
            }
        }
    }
}

pub struct ActiveDriveMountControl {
    pub confirm_tx: mpsc::Sender<()>,
    pub cancel_token: CancellationToken,
    pub child_pid: Arc<AtomicU32>,
}

pub struct SessionTelemetryStore {
    pub account_id: String,
    pub session_name: String,
    pub active: bool,
    pub interval_sec: u64,
    pub last_error: Option<String>,
    pub history: BoundedRing<SystemMetricsSnapshot>,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub started_at: Instant,
    pub config: Mutex<AppConfig>,
    pub accounts: Mutex<Vec<AccountProfile>>,
    pub backup_profiles: Mutex<Vec<BackupProfile>>,
    pub tunnels: Mutex<HashMap<String, TunnelRuntimeState>>,
    pub sniper_tasks: Mutex<HashMap<String, SniperTaskState>>,
    pub drive_mounts: Mutex<HashMap<String, DriveMountState>>,
    pub drive_controls: Mutex<HashMap<String, ActiveDriveMountControl>>,
    pub transfer_jobs: Mutex<VecDeque<TransferJobState>>,
    pub lifecycle_runs: Mutex<VecDeque<LifecycleRunState>>,
    pub telemetry: Mutex<HashMap<String, SessionTelemetryStore>>,
    pub global_logs: Mutex<BoundedRing<LogEntry>>,
    pub next_log_id: AtomicU64,
    pub tasks: TaskRegistry,
    pub children: ChildProcessTracker,
    http_client_cache: Mutex<Option<(Option<String>, Client)>>,
    sysinfo_cache: Mutex<System>,
}

impl AppState {
    pub fn init(data_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Failed to create app data directory: {e}"))?;
        fs::create_dir_all(data_dir.join("accounts"))
            .map_err(|e| format!("Failed to create accounts directory: {e}"))?;
        fs::create_dir_all(data_dir.join("ssh"))
            .map_err(|e| format!("Failed to create ssh directory: {e}"))?;

        let config: AppConfig =
            load_json_or_default(&data_dir.join("config.json")).unwrap_or_default();
        let accounts: Vec<AccountProfile> =
            load_json_or_default(&data_dir.join("accounts.json")).unwrap_or_default();
        let mut backup_profiles: Vec<BackupProfile> =
            load_json_or_default(&data_dir.join("backup_profiles.json")).unwrap_or_default();
        if backup_profiles.is_empty() {
            backup_profiles = default_backup_profiles();
            let _ = save_json_atomic(&data_dir.join("backup_profiles.json"), &backup_profiles);
        }

        let saved_tunnels: Vec<TunnelConfig> =
            load_json_or_default(&data_dir.join("tunnels.json")).unwrap_or_default();
        let mut tunnels = HashMap::new();
        for cfg in saved_tunnels {
            tunnels.insert(
                cfg.id.clone(),
                TunnelRuntimeState {
                    config: cfg,
                    status: TunnelStatus::Stopped,
                    pid: None,
                    connected_since: None,
                    last_probe_at: None,
                    latency_ms: None,
                    reconnect_count: 0,
                    last_error: None,
                    recent_logs: Vec::new(),
                },
            );
        }

        Ok(Self {
            data_dir,
            started_at: Instant::now(),
            config: Mutex::new(config),
            accounts: Mutex::new(accounts),
            backup_profiles: Mutex::new(backup_profiles),
            tunnels: Mutex::new(tunnels),
            sniper_tasks: Mutex::new(HashMap::new()),
            drive_mounts: Mutex::new(HashMap::new()),
            drive_controls: Mutex::new(HashMap::new()),
            transfer_jobs: Mutex::new(VecDeque::with_capacity(MAX_TRANSFER_HISTORY)),
            lifecycle_runs: Mutex::new(VecDeque::with_capacity(MAX_LIFECYCLE_RUNS)),
            telemetry: Mutex::new(HashMap::new()),
            global_logs: Mutex::new(BoundedRing::new(MAX_GLOBAL_LOGS)),
            next_log_id: AtomicU64::new(1),
            tasks: TaskRegistry::default(),
            children: ChildProcessTracker::new(),
            http_client_cache: Mutex::new(None),
            sysinfo_cache: Mutex::new(System::new()),
        })
    }

    pub fn get_config(&self) -> AppConfig {
        self.config
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default()
    }

    pub fn save_config(&self, cfg: AppConfig) -> Result<(), String> {
        save_json_atomic(&self.data_dir.join("config.json"), &cfg)?;
        if let Ok(mut guard) = self.config.lock() {
            *guard = cfg;
        }
        // Invalidate cached reqwest client so proxy changes take effect immediately.
        if let Ok(mut cache) = self.http_client_cache.lock() {
            *cache = None;
        }
        Ok(())
    }

    pub fn get_http_client(&self) -> Result<(Option<String>, Client), String> {
        let cfg = self.get_config();
        let effective = resolve_effective_proxy(&cfg);
        if let Ok(mut cache) = self.http_client_cache.lock() {
            if let Some((cached_proxy, client)) = cache.as_ref() {
                if cached_proxy == &effective {
                    return Ok((effective, client.clone()));
                }
            }
            let client = build_http_client(effective.as_deref())?;
            *cache = Some((effective.clone(), client.clone()));
            return Ok((effective, client));
        }
        let client = build_http_client(effective.as_deref())?;
        Ok((effective, client))
    }

    pub fn persist_accounts(&self) -> Result<(), String> {
        let snapshot = self
            .accounts
            .lock()
            .map(|a| a.clone())
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        save_json_atomic(&self.data_dir.join("accounts.json"), &snapshot)
    }

    pub fn find_account(&self, account_id: &str) -> Result<AccountProfile, String> {
        let guard = self
            .accounts
            .lock()
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        guard
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
            .ok_or_else(|| format!("Account '{account_id}' not found"))
    }

    pub fn persist_backup_profiles(&self) -> Result<(), String> {
        let snapshot = self
            .backup_profiles
            .lock()
            .map(|p| p.clone())
            .map_err(|_| "Backup profiles lock poisoned".to_string())?;
        save_json_atomic(&self.data_dir.join("backup_profiles.json"), &snapshot)
    }

    pub fn persist_tunnels(&self) -> Result<(), String> {
        let snapshot: Vec<TunnelConfig> = self
            .tunnels
            .lock()
            .map(|m| m.values().map(|v| v.config.clone()).collect())
            .map_err(|_| "Tunnels lock poisoned".to_string())?;
        save_json_atomic(&self.data_dir.join("tunnels.json"), &snapshot)
    }

    pub fn push_log(
        &self,
        app: Option<&AppHandle>,
        level: &str,
        source: &str,
        message: impl Into<String>,
    ) {
        let entry = LogEntry {
            id: self.next_log_id.fetch_add(1, Ordering::Relaxed),
            timestamp: Utc::now().to_rfc3339(),
            level: level.to_string(),
            source: source.to_string(),
            message: message.into(),
        };
        if let Ok(mut logs) = self.global_logs.lock() {
            logs.push(entry.clone());
        }
        if let Some(handle) = app {
            let _ = handle.emit("app-log", &entry);
        }
    }

    pub fn upsert_transfer_job(&self, app: Option<&AppHandle>, job: TransferJobState) {
        if let Ok(mut jobs) = self.transfer_jobs.lock() {
            if let Some(existing) = jobs.iter_mut().find(|j| j.job_id == job.job_id) {
                *existing = job.clone();
            } else {
                if jobs.len() >= MAX_TRANSFER_HISTORY {
                    jobs.pop_back();
                }
                jobs.push_front(job.clone());
            }
        }
        if let Some(handle) = app {
            let _ = handle.emit("transfer-progress", &job);
        }
    }

    pub fn upsert_lifecycle_run(&self, app: Option<&AppHandle>, run: LifecycleRunState) {
        if let Ok(mut runs) = self.lifecycle_runs.lock() {
            if let Some(existing) = runs.iter_mut().find(|r| r.run_id == run.run_id) {
                *existing = run.clone();
            } else {
                if runs.len() >= MAX_LIFECYCLE_RUNS {
                    runs.pop_back();
                }
                runs.push_front(run.clone());
            }
        }
        if let Some(handle) = app {
            let _ = handle.emit("lifecycle-updated", &run);
        }
    }

    pub fn cancel_active_lifecycle_runs(
        &self,
        app: Option<&AppHandle>,
        account_id: &str,
        session_name: &str,
        reason: &str,
    ) {
        let mut updated = Vec::new();
        let now = Utc::now().to_rfc3339();
        if let Ok(mut runs) = self.lifecycle_runs.lock() {
            for r in runs.iter_mut() {
                if r.account_id == account_id
                    && r.session_name == session_name
                    && r.finished_at.is_none()
                {
                    r.stage = crate::colab::models::LifecycleRunStage::Cancelled;
                    r.stage_label = "已中断".to_string();
                    r.message = reason.to_string();
                    r.updated_at = now.clone();
                    r.finished_at = Some(now.clone());
                    if r.logs.len() >= MAX_TASK_LOG_LINES {
                        let drop_n = r.logs.len() - MAX_TASK_LOG_LINES + 1;
                        r.logs.drain(0..drop_n);
                    }
                    r.logs.push(format!("=== [已中断] {reason} ==="));
                    updated.push(r.clone());
                }
            }
        }
        if let Some(handle) = app {
            for r in updated {
                let _ = handle.emit("lifecycle-updated", &r);
            }
        }
    }

    pub fn get_session_monitors(&self) -> Vec<SessionMonitorState> {
        self.telemetry
            .lock()
            .map(|map| {
                let mut list: Vec<SessionMonitorState> = map
                    .iter()
                    .map(|(k, v)| SessionMonitorState {
                        key: k.clone(),
                        account_id: v.account_id.clone(),
                        session_name: v.session_name.clone(),
                        active: v.active,
                        interval_sec: v.interval_sec,
                        last_error: v.last_error.clone(),
                        latest: v.history.back().cloned(),
                        history: v.history.to_vec(),
                    })
                    .collect();
                list.sort_by(|a, b| a.key.cmp(&b.key));
                list
            })
            .unwrap_or_default()
    }

    pub fn trim_memory_buffers(&self) {
        if let Ok(mut logs) = self.global_logs.lock() {
            logs.clear();
        }
        if let Ok(mut telemetry) = self.telemetry.lock() {
            telemetry.retain(|_, v| v.active);
            for store in telemetry.values_mut() {
                if store.history.len() > 20 {
                    let tail = store.history.to_vec();
                    let keep = &tail[tail.len().saturating_sub(20)..];
                    store.history.clear();
                    for item in keep {
                        store.history.push(item.clone());
                    }
                }
            }
            telemetry.shrink_to_fit();
        }
        if let Ok(mut jobs) = self.transfer_jobs.lock() {
            jobs.retain(|j| {
                matches!(
                    j.phase,
                    crate::colab::models::TransferPhase::Queued
                        | crate::colab::models::TransferPhase::Scanning
                        | crate::colab::models::TransferPhase::Transferring
                        | crate::colab::models::TransferPhase::Verifying
                        | crate::colab::models::TransferPhase::SyncingDrivefs
                )
            });
            jobs.shrink_to_fit();
        }
        if let Ok(mut runs) = self.lifecycle_runs.lock() {
            runs.retain(|r| r.finished_at.is_none());
            runs.shrink_to_fit();
        }
        if let Ok(mut mounts) = self.drive_mounts.lock() {
            mounts.retain(|_, m| {
                matches!(
                    m.status,
                    crate::colab::models::DriveMountStatus::Checking
                        | crate::colab::models::DriveMountStatus::Starting
                        | crate::colab::models::DriveMountStatus::AwaitingBrowserAuth
                        | crate::colab::models::DriveMountStatus::Propagating
                )
            });
            mounts.shrink_to_fit();
        }
        if let Ok(mut tunnels) = self.tunnels.lock() {
            for t in tunnels.values_mut() {
                if t.recent_logs.len() > 40 {
                    let keep_from = t.recent_logs.len() - 40;
                    t.recent_logs.drain(0..keep_from);
                    t.recent_logs.shrink_to_fit();
                }
            }
        }
    }

    pub fn diagnostics(&self) -> AppDiagnostics {
        let pid_u32 = std::process::id();
        let memory_rss_mb = self
            .sysinfo_cache
            .lock()
            .map(|mut sys| {
                let pid = Pid::from_u32(pid_u32);
                sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
                sys.process(pid)
                    .map(|p| p.memory() as f64 / (1024.0 * 1024.0))
                    .unwrap_or(0.0)
            })
            .unwrap_or(0.0);

        let active_tasks = self.tasks.list();
        let active_child_pids = self.children.list();
        let (global_logs_len, global_logs_cap) = self
            .global_logs
            .lock()
            .map(|l| (l.len(), l.cap()))
            .unwrap_or((0, MAX_GLOBAL_LOGS));

        let (telemetry_sessions_count, telemetry_total_samples) = self
            .telemetry
            .lock()
            .map(|m| (m.len(), m.values().map(|v| v.history.len()).sum()))
            .unwrap_or((0, 0));

        let sniper_tasks_count = self
            .sniper_tasks
            .lock()
            .map(|m| m.len())
            .unwrap_or(0);
        let transfer_jobs_count = self
            .transfer_jobs
            .lock()
            .map(|q| q.len())
            .unwrap_or(0);
        let active_tunnels_count = self
            .tunnels
            .lock()
            .map(|m| {
                m.values()
                    .filter(|t| {
                        matches!(
                            t.status,
                            TunnelStatus::Connected
                                | TunnelStatus::Connecting
                                | TunnelStatus::Reconnecting
                        )
                    })
                    .count()
            })
            .unwrap_or(0);

        AppDiagnostics {
            process_pid: pid_u32,
            memory_rss_mb: (memory_rss_mb * 100.0).round() / 100.0,
            active_tasks_count: active_tasks.len(),
            active_tasks,
            active_child_pids,
            global_logs_len,
            global_logs_cap,
            telemetry_sessions_count,
            telemetry_total_samples,
            sniper_tasks_count,
            transfer_jobs_count,
            active_tunnels_count,
            uptime_seconds: self.started_at.elapsed().as_secs(),
        }
    }

    /// Invoked on application exit to guarantee zero leaked tasks or orphan child processes.
    pub fn shutdown_all(&self) {
        self.tasks.cancel_all();
        if let Ok(mut controls) = self.drive_controls.lock() {
            for (_, ctrl) in controls.drain() {
                ctrl.cancel_token.cancel();
                let pid = ctrl.child_pid.swap(0, Ordering::SeqCst);
                if pid > 0 {
                    crate::colab::process::kill_process_tree(pid);
                    self.children.unregister(pid);
                }
            }
        }
        self.children.kill_all();
    }
}

fn default_backup_profiles() -> Vec<BackupProfile> {
    vec![
        BackupProfile {
            id: "default-workspace".to_string(),
            name: "Workspace 增量同步".to_string(),
            vm_path: "/content/workspace".to_string(),
            drive_path: "/content/drive/MyDrive/ColabPulse_Backups/workspace".to_string(),
            mode: TransferMode::Incremental,
            exclude_patterns: vec![
                "__pycache__".to_string(),
                "*.tmp".to_string(),
                "*.pyc".to_string(),
                ".ipynb_checkpoints".to_string(),
                "*.db-wal".to_string(),
                "*.db-shm".to_string(),
            ],
            verify_drive_flush: true,
            custom_backup_script: None,
            custom_restore_script: None,
        },
        BackupProfile {
            id: "default-archive".to_string(),
            name: "Workspace 压缩归档 (.tar.gz)".to_string(),
            vm_path: "/content/workspace".to_string(),
            drive_path: "/content/drive/MyDrive/ColabPulse_Backups/workspace_snapshot.tar.gz"
                .to_string(),
            mode: TransferMode::Archive,
            exclude_patterns: vec![
                "__pycache__".to_string(),
                "*.tmp".to_string(),
                ".git".to_string(),
            ],
            verify_drive_flush: true,
            custom_backup_script: None,
            custom_restore_script: None,
        },
    ]
}

fn load_json_or_default<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create dir {}: {e}", parent.display()))?;
    }
    let content =
        serde_json::to_string_pretty(value).map_err(|e| format!("Serialize error: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &content)
        .map_err(|e| format!("Failed to write {}: {e}", tmp.display()))?;
    set_owner_only_permissions(&tmp);
    fs::rename(&tmp, path)
        .map_err(|e| format!("Failed to commit {}: {e}", path.display()))?;
    set_owner_only_permissions(path);
    Ok(())
}

pub fn set_owner_only_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bounded_ring_enforces_hard_cap() {
        let mut ring = BoundedRing::new(5);
        for i in 0..1000 {
            ring.push(i);
            assert!(ring.len() <= 5);
        }
        assert_eq!(ring.to_vec(), vec![995, 996, 997, 998, 999]);
        ring.clear();
        assert_eq!(ring.len(), 0);
    }

    #[tokio::test]
    async fn test_task_registry_cancels_previous_on_replace_and_shutdown() {
        let reg = TaskRegistry::default();
        let tok1 = CancellationToken::new();
        let tok1_check = tok1.clone();
        let h1 = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        reg.register_replace("k1".into(), "first".into(), tok1, h1.abort_handle());

        let tok2 = CancellationToken::new();
        let tok2_check = tok2.clone();
        let h2 = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        reg.register_replace("k1".into(), "second".into(), tok2, h2.abort_handle());

        // Replacing key cancels the previous task immediately (zero task leaks)
        assert!(tok1_check.is_cancelled());
        assert!(!tok2_check.is_cancelled());
        assert_eq!(reg.list().len(), 1);

        reg.cancel_all();
        assert!(tok2_check.is_cancelled());
        assert_eq!(reg.list().len(), 0);
    }
}
