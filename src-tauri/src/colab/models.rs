use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const DEFAULT_STARTUP_COMMAND: &str = r#"echo "=== ColabPulse Startup ==="
nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader 2>/dev/null || echo "CPU / TPU Runtime"
uname -srm && df -h / /content
mkdir -p /content/workspace
if [ -d /content/drive/MyDrive ]; then
  echo "[startup] Google Drive is mounted at /content/drive/MyDrive"
fi"#;

pub const DEFAULT_SHUTDOWN_COMMAND: &str = r#"echo "=== ColabPulse Graceful Shutdown ==="
sync
if [ -d /content/drive/MyDrive ]; then
  echo "[shutdown] Flushing Google Drive buffers..."
  sync /content/drive/MyDrive 2>/dev/null || true
fi
echo "[shutdown] Cleanup finished, safe to terminate VM.""#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    Auto,
    Custom,
    None,
}

impl Default for ProxyMode {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountLifecycleOverride {
    pub startup_command: Option<String>,
    pub shutdown_command: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub colab_bin_override: Option<String>,
    pub proxy_mode: ProxyMode,
    pub custom_proxy_url: String,
    pub default_startup_command: String,
    pub default_shutdown_command: String,
    #[serde(default)]
    pub local_pre_boot_command: String,
    #[serde(default)]
    pub local_before_stop_command: String,
    #[serde(default)]
    pub local_after_stop_command: String,
    #[serde(default)]
    pub enable_local_hooks: bool,
    pub auto_run_startup_on_boot: bool,
    pub wait_drive_before_startup: bool,
    pub auto_run_shutdown_before_stop: bool,
    pub abort_stop_on_shutdown_failure: bool,
    pub lifecycle_timeout_sec: u64,
    pub telemetry_interval_sec: u64,
    pub theme: String,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub include_prereleases: bool,
    #[serde(default)]
    pub ignored_update_version: Option<String>,
    #[serde(default)]
    pub account_overrides: HashMap<String, AccountLifecycleOverride>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            colab_bin_override: None,
            proxy_mode: ProxyMode::Auto,
            custom_proxy_url: String::new(),
            default_startup_command: DEFAULT_STARTUP_COMMAND.to_string(),
            default_shutdown_command: DEFAULT_SHUTDOWN_COMMAND.to_string(),
            local_pre_boot_command: String::new(),
            local_before_stop_command: String::new(),
            local_after_stop_command: String::new(),
            enable_local_hooks: false,
            auto_run_startup_on_boot: true,
            wait_drive_before_startup: true,
            auto_run_shutdown_before_stop: true,
            abort_stop_on_shutdown_failure: false,
            lifecycle_timeout_sec: 2400,
            telemetry_interval_sec: 5,
            theme: "dark".to_string(),
            auto_check_updates: true,
            include_prereleases: false,
            ignored_update_version: None,
            account_overrides: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccountAuthMode {
    IsolatedAdc,
    DefaultOauth2,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccountHealth {
    Unknown,
    Active,
    AuthExpired,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfile {
    pub id: String,
    pub alias: String,
    pub email: String,
    pub auth_mode: AccountAuthMode,
    pub credentials_path: Option<String>,
    pub sessions_config_path: String,
    pub created_at: String,
    pub last_checked_at: Option<String>,
    pub balance_cu: Option<f64>,
    pub usage_rate_hr: Option<f64>,
    pub active_assignments: u32,
    pub health: AccountHealth,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColabSession {
    pub account_id: String,
    pub account_email: String,
    pub name: String,
    pub endpoint: String,
    pub hardware: String,
    pub shape: String,
    pub variant: String,
    pub status: String,
    pub is_orphan: bool,
    pub drive_mounted: Option<bool>,
    pub last_execution: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionRequest {
    pub account_id: String,
    pub session_name: String,
    pub accelerator_type: String, // "CPU", "T4", "L4", "A100", "G4", "H100", "V5E1", "V6E1"
    pub high_mem: bool,
    pub auto_mount_drive: bool,
    pub drive_mount_path: Option<String>,
    pub auto_run_startup: bool,
    pub auto_start_tunnel: bool,
    #[serde(default)]
    pub tunnel_ports: Vec<PortForwardRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SniperTaskConfig {
    pub id: String,
    pub name: String,
    pub account_ids: Vec<String>,
    pub session_name: String,
    pub accelerator_priority: Vec<String>,
    pub high_mem: bool,
    pub interval_sec: u64,
    pub jitter_percent: u8,
    pub max_attempts: u32, // 0 = unlimited
    pub auto_mount_drive: bool,
    pub drive_mount_path: String,
    pub auto_run_startup: bool,
    pub auto_start_tunnel: bool,
    pub tunnel_ports: Vec<PortForwardRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SniperStatus {
    Idle,
    Polling,
    PostProcessing,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SniperAttemptLog {
    pub attempt: u32,
    pub timestamp: String,
    pub account_email: String,
    pub accelerator: String,
    pub result_code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SniperTaskState {
    pub config: SniperTaskConfig,
    pub status: SniperStatus,
    pub attempts: u32,
    pub current_account_email: Option<String>,
    pub current_accelerator: Option<String>,
    pub next_retry_at: Option<String>,
    pub matched_account_id: Option<String>,
    pub matched_accelerator: Option<String>,
    pub matched_session_name: Option<String>,
    pub last_error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub recent_logs: Vec<SniperAttemptLog>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DriveMountStatus {
    Idle,
    Checking,
    Starting,
    AwaitingBrowserAuth,
    Propagating,
    Mounted,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveMountState {
    pub mount_id: String,
    pub account_id: String,
    pub account_email: String,
    pub session_name: String,
    pub mount_path: String,
    pub status: DriveMountStatus,
    pub auth_url: Option<String>,
    pub auto_polling_auth: bool,
    pub message: String,
    pub updated_at: String,
    pub logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferMode {
    Incremental,
    Archive,
    CustomScript,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Backup,
    Restore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProfile {
    pub id: String,
    pub name: String,
    pub vm_path: String,
    pub drive_path: String,
    pub mode: TransferMode,
    pub exclude_patterns: Vec<String>,
    pub verify_drive_flush: bool,
    pub custom_backup_script: Option<String>,
    pub custom_restore_script: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferPhase {
    Queued,
    Scanning,
    Transferring,
    Verifying,
    SyncingDrivefs,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferJobState {
    pub job_id: String,
    pub profile_id: String,
    pub profile_name: String,
    pub account_id: String,
    pub session_name: String,
    pub direction: TransferDirection,
    pub mode: TransferMode,
    pub source_path: String,
    pub target_path: String,
    pub phase: TransferPhase,
    pub percent: f64,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub transferred_files: u64,
    pub skipped_files: u64,
    pub total_files: u64,
    pub speed_bps: f64,
    pub eta_seconds: Option<f64>,
    pub current_file: String,
    pub elapsed_seconds: f64,
    pub started_at: String,
    pub updated_at: String,
    pub error: Option<String>,
    pub speed_history: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortForwardRule {
    pub label: String,
    pub local_port: u16,
    pub remote_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelConfig {
    pub id: String,
    pub name: String,
    pub account_id: String,
    pub session_name: String,
    pub forwards: Vec<PortForwardRule>,
    pub server_alive_interval: u16,
    pub server_alive_count_max: u16,
    pub auto_reconnect: bool,
    pub force_on_429: bool,
    pub compression: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TunnelStatus {
    Stopped,
    Connecting,
    Connected,
    Reconnecting,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelRuntimeState {
    pub config: TunnelConfig,
    pub status: TunnelStatus,
    pub pid: Option<u32>,
    pub connected_since: Option<String>,
    pub last_probe_at: Option<String>,
    pub latency_ms: Option<u64>,
    pub reconnect_count: u32,
    pub last_error: Option<String>,
    pub recent_logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuMetrics {
    pub name: String,
    pub driver_version: String,
    pub utilization_percent: f64,
    pub memory_used_mb: f64,
    pub memory_total_mb: f64,
    pub temperature_c: Option<f64>,
    pub power_draw_w: Option<f64>,
    pub power_limit_w: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskMetrics {
    pub mount_point: String,
    pub used_gb: f64,
    pub total_gb: f64,
    pub free_gb: f64,
    pub percent: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMetric {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f64,
    pub mem_percent: f64,
    pub rss_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMetricsSnapshot {
    pub timestamp: String,
    pub hostname: String,
    pub uptime_seconds: u64,
    pub cpu_cores: u32,
    pub cpu_percent: f64,
    pub load_avg: [f64; 3],
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub ram_percent: f64,
    pub net_rx_kbps: f64,
    pub net_tx_kbps: f64,
    pub drive_mounted: bool,
    pub python_version: String,
    pub cuda_version: Option<String>,
    pub gpus: Vec<GpuMetrics>,
    pub disks: Vec<DiskMetrics>,
    pub top_processes: Vec<ProcessMetric>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMonitorState {
    pub key: String, // "{account_id}::{session_name}"
    pub account_id: String,
    pub session_name: String,
    pub active: bool,
    pub interval_sec: u64,
    pub last_error: Option<String>,
    pub latest: Option<SystemMetricsSnapshot>,
    pub history: Vec<SystemMetricsSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliEnvironmentInfo {
    pub colab_found: bool,
    pub colab_path: Option<String>,
    pub colab_version: Option<String>,
    pub ssh_found: bool,
    pub ssh_path: Option<String>,
    pub ssh_keygen_found: bool,
    pub detected_proxy: Option<String>,
    pub effective_proxy: Option<String>,
    pub os_platform: String,
    pub os_arch: String,
    pub default_colab_logged_in: bool,
    pub default_colab_email: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: u64,
    pub timestamp: String,
    pub level: String, // "info" | "warn" | "error" | "success"
    pub source: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveTaskInfo {
    pub key: String,
    pub label: String,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppDiagnostics {
    pub process_pid: u32,
    pub memory_rss_mb: f64,
    pub active_tasks_count: usize,
    pub active_tasks: Vec<ActiveTaskInfo>,
    pub active_child_pids: Vec<u32>,
    pub global_logs_len: usize,
    pub global_logs_cap: usize,
    pub telemetry_sessions_count: usize,
    pub telemetry_total_samples: usize,
    pub sniper_tasks_count: usize,
    pub transfer_jobs_count: usize,
    pub active_tunnels_count: usize,
    pub uptime_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecyclePreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub startup_command: String,
    pub shutdown_command: String,
    #[serde(default)]
    pub local_pre_boot_command: String,
    #[serde(default)]
    pub local_before_stop_command: String,
    #[serde(default)]
    pub local_after_stop_command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppVersionInfo {
    pub version: String,
    pub repo_url: String,
    pub releases_url: String,
    pub platform: String,
    pub arch: String,
    pub updater_endpoint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseAssetInfo {
    pub name: String,
    pub download_url: String,
    pub size_bytes: u64,
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub can_auto_install: bool,
    pub is_prerelease: bool,
    pub published_at: Option<String>,
    pub release_notes: String,
    pub release_url: String,
    pub assets: Vec<ReleaseAssetInfo>,
    pub source: String, // "tauri_updater" | "github_releases" | "up_to_date"
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub stage: String, // "downloading" | "verifying" | "installing" | "ready_to_restart" | "error"
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<f64>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleRunKind {
    Startup,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleRunStage {
    Queued,
    LocalPush,
    WaitingDrive,
    WaitingSync,
    RemoteRunning,
    LocalVerify,
    StoppingVm,
    LocalPull,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleRunState {
    pub run_id: String,
    pub kind: LifecycleRunKind,
    pub account_id: String,
    pub account_email: String,
    pub session_name: String,
    pub stage: LifecycleRunStage,
    pub stage_label: String,
    pub message: String,
    pub started_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub logs: Vec<String>,
}
