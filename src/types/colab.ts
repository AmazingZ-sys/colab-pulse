export type ProxyMode = "auto" | "custom" | "none";
export type AccountAuthMode = "isolated_adc" | "default_oauth2";
export type AccountHealth = "unknown" | "active" | "auth_expired" | "error";

export interface AccountLifecycleOverride {
  startupCommand: string | null;
  shutdownCommand: string | null;
}

export interface AppConfig {
  colabBinOverride: string | null;
  proxyMode: ProxyMode;
  customProxyUrl: string;
  defaultStartupCommand: string;
  defaultShutdownCommand: string;
  localPreBootCommand: string;
  localBeforeStopCommand: string;
  localAfterStopCommand: string;
  enableLocalHooks: boolean;
  autoRunStartupOnBoot: boolean;
  waitDriveBeforeStartup: boolean;
  autoRunShutdownBeforeStop: boolean;
  abortStopOnShutdownFailure: boolean;
  lifecycleTimeoutSec: number;
  telemetryIntervalSec: number;
  theme: string;
  autoCheckUpdates: boolean;
  includePrereleases: boolean;
  ignoredUpdateVersion: string | null;
  accountOverrides: Record<string, AccountLifecycleOverride>;
}

export interface AccountProfile {
  id: string;
  alias: string;
  email: string;
  authMode: AccountAuthMode;
  credentialsPath: string | null;
  sessionsConfigPath: string;
  createdAt: string;
  lastCheckedAt: string | null;
  balanceCu: number | null;
  usageRateHr: number | null;
  activeAssignments: number;
  health: AccountHealth;
  lastError: string | null;
}

export interface ColabSession {
  accountId: string;
  accountEmail: string;
  name: string;
  endpoint: string;
  hardware: string;
  shape: string;
  variant: string;
  status: string;
  isOrphan: boolean;
  driveMounted: boolean | null;
  lastExecution: string | null;
}

export interface CreateSessionRequest {
  accountId: string;
  sessionName: string;
  acceleratorType: string;
  highMem: boolean;
  autoMountDrive: boolean;
  driveMountPath: string | null;
  autoRunStartup: boolean;
  autoStartTunnel: boolean;
  tunnelPorts: PortForwardRule[];
}

export interface PortForwardRule {
  label: string;
  localPort: number;
  remotePort: number;
}

export type SniperStatus =
  | "idle"
  | "polling"
  | "post_processing"
  | "succeeded"
  | "failed"
  | "cancelled";

export interface SniperTaskConfig {
  id: string;
  name: string;
  accountIds: string[];
  sessionName: string;
  acceleratorPriority: string[];
  highMem: boolean;
  intervalSec: number;
  jitterPercent: number;
  maxAttempts: number;
  autoMountDrive: boolean;
  driveMountPath: string;
  autoRunStartup: boolean;
  autoStartTunnel: boolean;
  tunnelPorts: PortForwardRule[];
}

export interface SniperAttemptLog {
  attempt: number;
  timestamp: string;
  accountEmail: string;
  accelerator: string;
  resultCode: string;
  message: string;
}

export interface SniperTaskState {
  config: SniperTaskConfig;
  status: SniperStatus;
  attempts: number;
  currentAccountEmail: string | null;
  currentAccelerator: string | null;
  nextRetryAt: string | null;
  matchedAccountId: string | null;
  matchedAccelerator: string | null;
  matchedSessionName: string | null;
  lastError: string | null;
  startedAt: string | null;
  finishedAt: string | null;
  recentLogs: SniperAttemptLog[];
}

export type DriveMountStatus =
  | "idle"
  | "checking"
  | "starting"
  | "awaiting_browser_auth"
  | "propagating"
  | "mounted"
  | "failed"
  | "cancelled";

export interface DriveMountState {
  mountId: string;
  accountId: string;
  accountEmail: string;
  sessionName: string;
  mountPath: string;
  status: DriveMountStatus;
  authUrl: string | null;
  autoPollingAuth: boolean;
  message: string;
  updatedAt: string;
  logs: string[];
}

export type TransferMode = "incremental" | "archive" | "custom_script";
export type TransferDirection = "backup" | "restore";
export type TransferPhase =
  | "queued"
  | "scanning"
  | "transferring"
  | "verifying"
  | "syncing_drivefs"
  | "completed"
  | "failed"
  | "cancelled";

export interface BackupProfile {
  id: string;
  name: string;
  vmPath: string;
  drivePath: string;
  mode: TransferMode;
  excludePatterns: string[];
  verifyDriveFlush: boolean;
  customBackupScript: string | null;
  customRestoreScript: string | null;
}

export interface TransferJobState {
  jobId: string;
  profileId: string;
  profileName: string;
  accountId: string;
  sessionName: string;
  direction: TransferDirection;
  mode: TransferMode;
  sourcePath: string;
  targetPath: string;
  phase: TransferPhase;
  percent: number;
  transferredBytes: number;
  totalBytes: number;
  transferredFiles: number;
  skippedFiles: number;
  totalFiles: number;
  speedBps: number;
  etaSeconds: number | null;
  currentFile: string;
  elapsedSeconds: number;
  startedAt: string;
  updatedAt: string;
  error: string | null;
  speedHistory: number[];
}

export type TunnelStatus =
  | "stopped"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "error";

export interface TunnelConfig {
  id: string;
  name: string;
  accountId: string;
  sessionName: string;
  forwards: PortForwardRule[];
  serverAliveInterval: number;
  serverAliveCountMax: number;
  autoReconnect: boolean;
  forceOn429: boolean;
  compression: boolean;
}

export interface TunnelRuntimeState {
  config: TunnelConfig;
  status: TunnelStatus;
  pid: number | null;
  connectedSince: string | null;
  lastProbeAt: string | null;
  latencyMs: number | null;
  reconnectCount: number;
  lastError: string | null;
  recentLogs: string[];
}

export interface GpuMetrics {
  name: string;
  driverVersion: string;
  utilizationPercent: number;
  memoryUsedMb: number;
  memoryTotalMb: number;
  temperatureC: number | null;
  powerDrawW: number | null;
  powerLimitW: number | null;
}

export interface DiskMetrics {
  mountPoint: string;
  usedGb: number;
  totalGb: number;
  freeGb: number;
  percent: number;
}

export interface ProcessMetric {
  pid: number;
  name: string;
  cpuPercent: number;
  memPercent: number;
  rssMb: number;
}

export interface SystemMetricsSnapshot {
  timestamp: string;
  hostname: string;
  uptimeSeconds: number;
  cpuCores: number;
  cpuPercent: number;
  loadAvg: [number, number, number];
  ramUsedGb: number;
  ramTotalGb: number;
  ramPercent: number;
  netRxKbps: number;
  netTxKbps: number;
  driveMounted: boolean;
  pythonVersion: string;
  cudaVersion: string | null;
  gpus: GpuMetrics[];
  disks: DiskMetrics[];
  topProcesses: ProcessMetric[];
}

export interface SessionMonitorState {
  key: string;
  accountId: string;
  sessionName: string;
  active: boolean;
  intervalSec: number;
  lastError: string | null;
  latest: SystemMetricsSnapshot | null;
  history: SystemMetricsSnapshot[];
}

export interface CliEnvironmentInfo {
  colabFound: boolean;
  colabPath: string | null;
  colabVersion: string | null;
  sshFound: boolean;
  sshPath: string | null;
  sshKeygenFound: boolean;
  detectedProxy: string | null;
  effectiveProxy: string | null;
  osPlatform: string;
  osArch: string;
  defaultColabLoggedIn: boolean;
  defaultColabEmail: string | null;
}

export interface ExecResult {
  exitCode: number;
  stdout: string;
  stderr: string;
  durationMs: number;
  truncated: boolean;
}

export interface LogEntry {
  id: number;
  timestamp: string;
  level: "info" | "warn" | "error" | "success" | string;
  source: string;
  message: string;
}

export interface ActiveTaskInfo {
  key: string;
  label: string;
  startedAt: string;
}

export interface AppDiagnostics {
  processPid: number;
  memoryRssMb: number;
  activeTasksCount: number;
  activeTasks: ActiveTaskInfo[];
  activeChildPids: number[];
  globalLogsLen: number;
  globalLogsCap: number;
  telemetrySessionsCount: number;
  telemetryTotalSamples: number;
  sniperTasksCount: number;
  transferJobsCount: number;
  activeTunnelsCount: number;
  uptimeSeconds: number;
}

export interface LifecyclePreset {
  id: string;
  name: string;
  description: string;
  startupCommand: string;
  shutdownCommand: string;
  localPreBootCommand: string;
  localBeforeStopCommand: string;
  localAfterStopCommand: string;
}

export type LifecycleRunKind = "startup" | "shutdown";

export type LifecycleRunStage =
  | "queued"
  | "local_push"
  | "waiting_drive"
  | "waiting_sync"
  | "remote_running"
  | "local_verify"
  | "stopping_vm"
  | "local_pull"
  | "succeeded"
  | "failed"
  | "cancelled";

export interface LifecycleRunState {
  runId: string;
  kind: LifecycleRunKind;
  accountId: string;
  accountEmail: string;
  sessionName: string;
  stage: LifecycleRunStage;
  stageLabel: string;
  message: string;
  startedAt: string;
  updatedAt: string;
  finishedAt: string | null;
  exitCode: number | null;
  logs: string[];
}

export interface AppVersionInfo {
  version: string;
  repoUrl: string;
  releasesUrl: string;
  platform: string;
  arch: string;
  updaterEndpoint: string;
}

export interface ReleaseAssetInfo {
  name: string;
  downloadUrl: string;
  sizeBytes: number;
  recommended: boolean;
}

export interface UpdateCheckResult {
  currentVersion: string;
  latestVersion: string;
  hasUpdate: boolean;
  canAutoInstall: boolean;
  isPrerelease: boolean;
  publishedAt: string | null;
  releaseNotes: string;
  releaseUrl: string;
  assets: ReleaseAssetInfo[];
  source: "tauri_updater" | "github_releases" | "up_to_date" | string;
  checkedAt: string;
}

export interface UpdateProgressEvent {
  stage: "downloading" | "verifying" | "installing" | "ready_to_restart" | "error" | string;
  downloadedBytes: number;
  totalBytes: number | null;
  percent: number | null;
  message: string;
}

export interface AcceleratorSpec {
  id: string;
  label: string;
  chip: string;
  vram: string;
  cuPerHr: string;
  supportsHighMem: boolean;
  badgeColor: string;
}

export const ACCELERATOR_SPECS: AcceleratorSpec[] = [
  { id: "L4", label: "L4 (甜点推荐)", chip: "NVIDIA L4 Ada", vram: "24 GB", cuPerHr: "~2.33 CU/h", supportsHighMem: false, badgeColor: "text-emerald-400" },
  { id: "T4", label: "T4 (入门)", chip: "NVIDIA T4 Turing", vram: "16 GB", cuPerHr: "~1.1-1.6 CU/h", supportsHighMem: true, badgeColor: "text-sky-400" },
  { id: "A100", label: "A100 (主力训练)", chip: "NVIDIA A100", vram: "40/80 GB", cuPerHr: "~5.4-10.6 CU/h", supportsHighMem: true, badgeColor: "text-amber-400" },
  { id: "G4", label: "G4 (96G 显存王)", chip: "RTX PRO 6000", vram: "96 GB", cuPerHr: "~6.7-10.0 CU/h", supportsHighMem: true, badgeColor: "text-orange-400" },
  { id: "H100", label: "H100 (旗舰)", chip: "NVIDIA H100", vram: "80 GB HBM3", cuPerHr: "~18.05 CU/h", supportsHighMem: true, badgeColor: "text-rose-400" },
  { id: "V5E1", label: "TPU v5e-1", chip: "Google TPU v5e", vram: "16 GB HBM", cuPerHr: "~2.92 CU/h", supportsHighMem: false, badgeColor: "text-violet-400" },
  { id: "V6E1", label: "TPU v6e-1", chip: "Google TPU v6e", vram: "32 GB HBM", cuPerHr: "~4.08 CU/h", supportsHighMem: false, badgeColor: "text-purple-400" },
  { id: "CPU", label: "CPU 通用实例", chip: "Intel Xeon", vram: "无 GPU", cuPerHr: "~0.08 CU/h", supportsHighMem: true, badgeColor: "text-slate-400" },
];
