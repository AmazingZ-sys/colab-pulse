import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type {
  AccountProfile,
  AppConfig,
  AppDiagnostics,
  AppVersionInfo,
  BackupProfile,
  CliEnvironmentInfo,
  ColabSession,
  CreateSessionRequest,
  DriveMountState,
  ExecResult,
  LifecyclePreset,
  LifecycleRunState,
  LogEntry,
  SessionMonitorState,
  SniperTaskConfig,
  SniperTaskState,
  SystemMetricsSnapshot,
  TransferDirection,
  TransferJobState,
  TunnelConfig,
  TunnelRuntimeState,
  UpdateCheckResult,
} from "../types/colab";

export const api = {
  // Environment & Settings
  getCliEnvironment: () => invoke<CliEnvironmentInfo>("get_cli_environment"),
  installColabCli: () => invoke<ExecResult>("install_colab_cli"),
  getAppConfig: () => invoke<AppConfig>("get_app_config"),
  saveAppConfig: (config: AppConfig) => invoke<void>("save_app_config", { config }),
  getLifecyclePresets: () => invoke<LifecyclePreset[]>("get_lifecycle_presets"),
  getAppDiagnostics: () => invoke<AppDiagnostics>("get_app_diagnostics"),
  trimAppMemory: () => invoke<AppDiagnostics>("trim_app_memory"),
  getGlobalLogs: () => invoke<LogEntry[]>("get_global_logs"),
  clearGlobalLogs: () => invoke<void>("clear_global_logs"),

  // Version & Auto-Update
  getAppVersionInfo: () => invoke<AppVersionInfo>("get_app_version_info"),
  checkAppUpdates: (includePrereleases?: boolean) =>
    invoke<UpdateCheckResult>("check_app_updates", {
      includePrereleases: includePrereleases ?? null,
    }),
  installAppUpdate: () => invoke<void>("install_app_update"),
  ignoreAppUpdate: (version: string) => invoke<void>("ignore_app_update", { version }),

  // Multi-Account Control
  listAccounts: () => invoke<AccountProfile[]>("list_accounts"),
  startOAuthLoopbackLogin: (alias: string, reauthAccountId?: string) =>
    invoke<AccountProfile>("start_oauth_loopback_login", {
      alias,
      reauthAccountId: reauthAccountId ?? null,
    }),
  cancelOAuthLogin: () => invoke<boolean>("cancel_oauth_login"),
  getManualOAuthUrl: () =>
    invoke<{ authUrl: string; redirectUri: string }>("get_manual_oauth_url"),
  completeManualOAuth: (authCode: string, alias: string, reauthAccountId?: string) =>
    invoke<AccountProfile>("complete_manual_oauth", {
      authCode,
      alias,
      reauthAccountId: reauthAccountId ?? null,
    }),
  importDefaultColabAccount: (alias?: string) =>
    invoke<AccountProfile>("import_default_colab_account", {
      alias: alias ?? null,
    }),
  importAdcAccount: (jsonFilePath: string, alias: string) =>
    invoke<AccountProfile>("import_adc_account", { jsonFilePath, alias }),
  scanLocalAdcAccounts: () => invoke<AccountProfile[]>("scan_local_adc_accounts"),
  updateAccountAlias: (accountId: string, alias: string) =>
    invoke<AccountProfile>("update_account_alias", { accountId, alias }),
  refreshAccount: (accountId: string) =>
    invoke<AccountProfile>("refresh_account", { accountId }),
  refreshAllAccounts: () => invoke<AccountProfile[]>("refresh_all_accounts"),
  deleteAccount: (accountId: string) => invoke<void>("delete_account", { accountId }),

  // Sessions & Remote Execution
  listSessions: (accountId?: string) =>
    invoke<ColabSession[]>("list_sessions", { accountId: accountId ?? null }),
  createSession: (request: CreateSessionRequest) =>
    invoke<ExecResult>("create_session", { request }),
  stopSession: (accountId: string, sessionName: string, runShutdownScript?: boolean) =>
    invoke<ExecResult>("stop_session", {
      accountId,
      sessionName,
      runShutdownScript: runShutdownScript ?? null,
    }),
  restartSessionKernel: (accountId: string, sessionName: string) =>
    invoke<ExecResult>("restart_session_kernel", { accountId, sessionName }),
  getSessionUrl: (accountId: string, sessionName: string) =>
    invoke<string>("get_session_url", { accountId, sessionName }),
  runRemoteCommand: (
    accountId: string,
    sessionName: string,
    command: string,
    mode: "bash" | "python",
    timeoutSec?: number
  ) =>
    invoke<ExecResult>("run_remote_command", {
      accountId,
      sessionName,
      command,
      mode,
      timeoutSec: timeoutSec ?? null,
    }),
  runStartupCommandNow: (accountId: string, sessionName: string, customOverride?: string) =>
    invoke<ExecResult>("run_startup_command_now", {
      accountId,
      sessionName,
      customOverride: customOverride ?? null,
    }),
  runShutdownCommandNow: (accountId: string, sessionName: string, customOverride?: string) =>
    invoke<ExecResult>("run_shutdown_command_now", {
      accountId,
      sessionName,
      customOverride: customOverride ?? null,
    }),
  runLocalHookNow: (script: string) =>
    invoke<ExecResult>("run_local_hook_now", { script }),
  listLifecycleRuns: () => invoke<LifecycleRunState[]>("list_lifecycle_runs"),

  // Sniper / Polling
  listSniperTasks: () => invoke<SniperTaskState[]>("list_sniper_tasks"),
  startSniper: (config: SniperTaskConfig) =>
    invoke<SniperTaskState>("start_sniper", { config }),
  stopSniper: (taskId: string) => invoke<void>("stop_sniper", { taskId }),
  deleteSniper: (taskId: string) => invoke<void>("delete_sniper", { taskId }),

  // Drive Auto-Mount
  listDriveMounts: () => invoke<DriveMountState[]>("list_drive_mounts"),
  checkSessionDriveStatus: (accountId: string, sessionName: string, mountPath?: string) =>
    invoke<boolean>("check_session_drive_status", {
      accountId,
      sessionName,
      mountPath: mountPath ?? null,
    }),
  mountGoogleDrive: (accountId: string, sessionName: string, mountPath?: string) =>
    invoke<DriveMountState>("mount_google_drive", {
      accountId,
      sessionName,
      mountPath: mountPath ?? null,
    }),
  confirmDriveMountAuth: (mountId: string) =>
    invoke<void>("confirm_drive_mount_auth", { mountId }),
  cancelDriveMountTask: (mountId: string) =>
    invoke<void>("cancel_drive_mount_task", { mountId }),

  // Drive Backup & Restore Progress
  listBackupProfiles: () => invoke<BackupProfile[]>("list_backup_profiles"),
  saveBackupProfile: (profile: BackupProfile) =>
    invoke<BackupProfile>("save_backup_profile", { profile }),
  deleteBackupProfile: (profileId: string) =>
    invoke<void>("delete_backup_profile", { profileId }),
  listTransferJobs: () => invoke<TransferJobState[]>("list_transfer_jobs"),
  startTransferJob: (
    accountId: string,
    sessionName: string,
    profileId: string,
    direction: TransferDirection
  ) =>
    invoke<TransferJobState>("start_transfer_job", {
      accountId,
      sessionName,
      profileId,
      direction,
    }),
  cancelTransferJob: (jobId: string) =>
    invoke<void>("cancel_transfer_job", { jobId }),

  // Telemetry Monitor
  listSessionMonitors: () => invoke<SessionMonitorState[]>("list_session_monitors"),
  startMonitor: (accountId: string, sessionName: string, intervalSec?: number) =>
    invoke<SessionMonitorState>("start_monitor", {
      accountId,
      sessionName,
      intervalSec: intervalSec ?? null,
    }),
  stopMonitor: (accountId: string, sessionName: string, purgeHistory?: boolean) =>
    invoke<void>("stop_monitor", {
      accountId,
      sessionName,
      purgeHistory: purgeHistory ?? false,
    }),
  probeMonitorOnce: (accountId: string, sessionName: string) =>
    invoke<SystemMetricsSnapshot>("probe_monitor_once", { accountId, sessionName }),

  // SSH Tunnels
  listTunnels: () => invoke<TunnelRuntimeState[]>("list_tunnels"),
  saveTunnel: (config: TunnelConfig) =>
    invoke<TunnelRuntimeState>("save_tunnel", { config }),
  removeTunnel: (tunnelId: string) => invoke<void>("remove_tunnel", { tunnelId }),
  launchTunnel: (tunnelId: string) =>
    invoke<TunnelRuntimeState>("launch_tunnel", { tunnelId }),
  haltTunnel: (tunnelId: string) => invoke<void>("halt_tunnel", { tunnelId }),
  checkLocalPort: (port: number) => invoke<boolean>("check_local_port", { port }),

  // OS Helpers
  openExternalUrl: async (url: string) => {
    try {
      await openUrl(url);
    } catch {
      window.open(url, "_blank");
    }
  },
  pickJsonFile: async (): Promise<string | null> => {
    const selected = await openDialog({
      multiple: false,
      filters: [{ name: "Google ADC JSON", extensions: ["json"] }],
    });
    return typeof selected === "string" ? selected : null;
  },
};

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let idx = 0;
  let val = bytes;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${val.toFixed(val >= 100 ? 0 : val >= 10 ? 1 : 2)} ${units[idx]}`;
}

export function formatDuration(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds < 0) return "--";
  const s = Math.floor(seconds);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h > 0) return `${h}h ${m}m ${sec}s`;
  if (m > 0) return `${m}m ${sec}s`;
  return `${sec}s`;
}

export function formatShortTime(iso: string | null | undefined): string {
  if (!iso) return "--";
  try {
    const d = new Date(iso);
    return d.toLocaleTimeString("zh-CN", { hour12: false });
  } catch {
    return iso;
  }
}
