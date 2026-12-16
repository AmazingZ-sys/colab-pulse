import { useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  ArrowUpCircle,
  Cable,
  Cloud,
  Cpu,
  Crosshair,
  Loader2,
  Settings,
  TerminalSquare,
  Users,
  X,
} from "lucide-react";
import { useTauriEvent } from "./hooks/useTauriEvent";
import { api } from "./lib/api";
import {
  isLifecycleRunActive,
  LifecycleLogDrawer,
} from "./components/LifecycleLogDrawer";
import { AccountsPage } from "./pages/AccountsPage";
import { DriveBackupPage } from "./pages/DriveBackupPage";
import { InstancesPage } from "./pages/InstancesPage";
import { LifecyclePage } from "./pages/LifecyclePage";
import { SettingsDiagnosticsPage } from "./pages/SettingsDiagnosticsPage";
import { SniperPage } from "./pages/SniperPage";
import { TunnelsPage } from "./pages/TunnelsPage";
import type {
  AccountProfile,
  AppConfig,
  AppDiagnostics,
  AppVersionInfo,
  BackupProfile,
  CliEnvironmentInfo,
  ColabSession,
  DriveMountState,
  LifecycleRunState,
  LogEntry,
  SessionMonitorState,
  SniperTaskState,
  TransferJobState,
  TunnelRuntimeState,
  UpdateCheckResult,
  UpdateProgressEvent,
} from "./types/colab";

const MAX_FRONTEND_LOGS = 500;
const MAX_MEM_HISTORY = 45;

interface ToastItem {
  id: number;
  type: "info" | "success" | "error";
  msg: string;
}

const NAV_ITEMS = [
  { id: "accounts", label: "多账号控制", icon: Users },
  { id: "instances", label: "实例 & 监控", icon: Cpu },
  { id: "sniper", label: "抢机轮询", icon: Crosshair },
  { id: "drive", label: "Drive & 备份", icon: Cloud },
  { id: "tunnels", label: "SSH 隧道保活", icon: Cable },
  { id: "lifecycle", label: "开/关机命令", icon: TerminalSquare },
  { id: "settings", label: "设置 & 更新诊断", icon: Settings },
];

export default function App() {
  const [activeTab, setActiveTab] = useState("accounts");
  const [initialLoading, setInitialLoading] = useState(true);
  const [envLoading, setEnvLoading] = useState(true);
  const [sessionsLoading, setSessionsLoading] = useState(false);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [envInfo, setEnvInfo] = useState<CliEnvironmentInfo | null>(null);
  const [versionInfo, setVersionInfo] = useState<AppVersionInfo | null>(null);
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgressEvent | null>(null);
  const [bannerDismissed, setBannerDismissed] = useState(false);

  const [accounts, setAccounts] = useState<AccountProfile[]>([]);
  const [sessions, setSessions] = useState<ColabSession[]>([]);
  const [sniperTasks, setSniperTasks] = useState<SniperTaskState[]>([]);
  const [driveMounts, setDriveMounts] = useState<DriveMountState[]>([]);
  const [backupProfiles, setBackupProfiles] = useState<BackupProfile[]>([]);
  const [transferJobs, setTransferJobs] = useState<TransferJobState[]>([]);
  const [lifecycleRuns, setLifecycleRuns] = useState<LifecycleRunState[]>([]);
  const [logDrawerOpen, setLogDrawerOpen] = useState(false);
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const seenRunIdsRef = useRef<Set<string>>(new Set());
  const refreshedSniperStageRef = useRef<Set<string>>(new Set());
  const [tunnels, setTunnels] = useState<TunnelRuntimeState[]>([]);
  const [monitors, setMonitors] = useState<Record<string, SessionMonitorState>>({});
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [diagnostics, setDiagnostics] = useState<AppDiagnostics | null>(null);
  const [memHistory, setMemHistory] = useState<number[]>([]);
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const pushToast = useCallback((type: "info" | "success" | "error", msg: string) => {
    const id = Date.now() + Math.floor(Math.random() * 1000);
    setToasts((prev) => [...prev.slice(-3), { id, type, msg }]);
    window.setTimeout(() => {
      setToasts((prev) => prev.filter((t) => t.id !== id));
    }, 4200);
  }, []);

  const refreshAccounts = useCallback(async () => {
    try {
      setAccounts(await api.listAccounts());
    } catch {}
  }, []);

  const refreshSessions = useCallback(async () => {
    setSessionsLoading(true);
    try {
      setSessions(await api.listSessions());
    } catch {
    } finally {
      setSessionsLoading(false);
    }
  }, []);

  const refreshEnv = useCallback(async () => {
    setEnvLoading(true);
    try {
      setEnvInfo(await api.getCliEnvironment());
    } catch {
    } finally {
      setEnvLoading(false);
    }
  }, []);

  const refreshDiag = useCallback(async () => {
    try {
      const d = await api.getAppDiagnostics();
      setDiagnostics(d);
      setMemHistory((prev) => {
        const next = [...prev, d.memoryRssMb];
        return next.length > MAX_MEM_HISTORY
          ? next.slice(next.length - MAX_MEM_HISTORY)
          : next;
      });
    } catch {}
  }, []);

  const refreshSniper = useCallback(async () => {
    try {
      setSniperTasks(await api.listSniperTasks());
    } catch {}
  }, []);

  const refreshProfiles = useCallback(async () => {
    try {
      setBackupProfiles(await api.listBackupProfiles());
    } catch {}
  }, []);

  const refreshTunnels = useCallback(async () => {
    try {
      setTunnels(await api.listTunnels());
    } catch {}
  }, []);

  const checkUpdates = useCallback(
    async (silent = false, includePre?: boolean) => {
      try {
        const res = await api.checkAppUpdates(includePre);
        setUpdateInfo(res);
        if (!silent) {
          if (res.hasUpdate) {
            pushToast("success", `发现新版本 v${res.latestVersion}！`);
          } else {
            pushToast("info", `当前已是最新版本 v${res.currentVersion}`);
          }
        }
        return res;
      } catch (e) {
        if (!silent) pushToast("error", String(e));
        return null;
      }
    },
    [pushToast]
  );

  // Initial hydration: fast local state first (never blocked by slow CLI/network probe)
  useEffect(() => {
    let alive = true;
    let updateTimer: number | undefined;

    (async () => {
      try {
        const [cfg, ver, accs, snipers, mounts, profs, jobs, lcRuns, tuns, mons, glLogs] =
          await Promise.all([
            api.getAppConfig(),
            api.getAppVersionInfo(),
            api.listAccounts(),
            api.listSniperTasks(),
            api.listDriveMounts(),
            api.listBackupProfiles(),
            api.listTransferJobs(),
            api.listLifecycleRuns(),
            api.listTunnels(),
            api.listSessionMonitors(),
            api.getGlobalLogs(),
          ]);
        if (!alive) return;
        setConfig(cfg);
        setVersionInfo(ver);
        setAccounts(accs);
        setSniperTasks(snipers);
        setDriveMounts(mounts);
        setBackupProfiles(profs);
        setTransferJobs(jobs);
        for (const r of lcRuns) seenRunIdsRef.current.add(r.runId);
        setLifecycleRuns(lcRuns);
        setTunnels(tuns);
        const monMap: Record<string, SessionMonitorState> = {};
        for (const m of mons) monMap[m.key] = m;
        setMonitors(monMap);
        setLogs(glLogs.slice(-MAX_FRONTEND_LOGS));

        if (accs.length > 0) {
          setSessionsLoading(true);
          api
            .listSessions()
            .then((s) => {
              if (alive) setSessions(s);
            })
            .catch(() => {})
            .finally(() => {
              if (alive) setSessionsLoading(false);
            });
        }

        if (cfg.autoCheckUpdates) {
          updateTimer = window.setTimeout(() => {
            if (alive) {
              checkUpdates(true, cfg.includePrereleases);
            }
          }, 3000);
        }
      } catch {
      } finally {
        if (alive) setInitialLoading(false);
      }
    })();

    // Asynchronous CLI & proxy detection (spawns colab CLI; runs independently in background)
    setEnvLoading(true);
    api
      .getCliEnvironment()
      .then((env) => {
        if (alive) setEnvInfo(env);
      })
      .catch(() => {})
      .finally(() => {
        if (alive) setEnvLoading(false);
      });

    refreshDiag();
    return () => {
      alive = false;
      if (updateTimer !== undefined) window.clearTimeout(updateTimer);
    };
  }, [refreshDiag, checkUpdates]);

  // Lightweight periodic diagnostics sampling (every 8s, properly cleared on unmount)
  useEffect(() => {
    const id = window.setInterval(() => {
      refreshDiag();
    }, 8000);
    return () => window.clearInterval(id);
  }, [refreshDiag]);

  // Leak-proof Tauri real-time event subscriptions
  useTauriEvent<LogEntry>("app-log", (entry) => {
    setLogs((prev) => {
      const next = [...prev, entry];
      return next.length > MAX_FRONTEND_LOGS
        ? next.slice(next.length - MAX_FRONTEND_LOGS)
        : next;
    });
  });

  useTauriEvent<UpdateProgressEvent>("update-download-progress", (ev) => {
    setUpdateProgress(ev);
  });

  useTauriEvent<AccountProfile>("account-updated", (acc) => {
    setAccounts((prev) => {
      const exists = prev.some((a) => a.id === acc.id);
      return exists ? prev.map((a) => (a.id === acc.id ? acc : a)) : [...prev, acc];
    });
  });

  useTauriEvent<SniperTaskState>("sniper-updated", (task) => {
    setSniperTasks((prev) => {
      const exists = prev.some((t) => t.config.id === task.config.id);
      return exists
        ? prev.map((t) => (t.config.id === task.config.id ? task : t))
        : [task, ...prev];
    });
    if (task.status === "post_processing" || task.status === "succeeded") {
      const stageKey = `${task.config.id}:${task.status}`;
      if (!refreshedSniperStageRef.current.has(stageKey)) {
        refreshedSniperStageRef.current.add(stageKey);
        if (refreshedSniperStageRef.current.size > 40) {
          refreshedSniperStageRef.current = new Set(
            Array.from(refreshedSniperStageRef.current).slice(-20)
          );
        }
        refreshSessions();
      }
    }
  });

  useTauriEvent<DriveMountState>("drive-mount-updated", (mount) => {
    setDriveMounts((prev) => {
      const filtered = prev.filter((m) => m.mountId !== mount.mountId);
      return [mount, ...filtered].slice(0, 20);
    });
  });

  useTauriEvent<TransferJobState>("transfer-progress", (job) => {
    setTransferJobs((prev) => {
      const exists = prev.some((j) => j.jobId === job.jobId);
      const next = exists
        ? prev.map((j) => (j.jobId === job.jobId ? job : j))
        : [job, ...prev];
      return next.slice(0, 40);
    });
  });

  useTauriEvent<LifecycleRunState>("lifecycle-updated", (run) => {
    const isNew = !seenRunIdsRef.current.has(run.runId);
    seenRunIdsRef.current.add(run.runId);
    if (seenRunIdsRef.current.size > 60) {
      seenRunIdsRef.current = new Set(Array.from(seenRunIdsRef.current).slice(-30));
    }
    setLifecycleRuns((prev) => {
      const exists = prev.some((r) => r.runId === run.runId);
      const next = exists
        ? prev.map((r) => (r.runId === run.runId ? run : r))
        : [run, ...prev];
      return next.slice(0, 20);
    });
    if (isNew) {
      setSelectedRunId(run.runId);
      setLogDrawerOpen(true);
    }
  });

  useTauriEvent<TunnelRuntimeState>("tunnel-updated", (tun) => {
    setTunnels((prev) => {
      const exists = prev.some((t) => t.config.id === tun.config.id);
      return exists
        ? prev.map((t) => (t.config.id === tun.config.id ? tun : t))
        : [...prev, tun];
    });
  });

  useTauriEvent<SessionMonitorState>("telemetry-updated", (mon) => {
    setMonitors((prev) => ({ ...prev, [mon.key]: mon }));
  });

  const handleSaveConfig = async (cfg: AppConfig) => {
    await api.saveAppConfig(cfg);
    setConfig(cfg);
  };

  const handleClearLogs = async () => {
    await api.clearGlobalLogs();
    setLogs([]);
  };

  const handleForceStopFromDrawer = useCallback(
    async (accountId: string, sessionName: string) => {
      try {
        await api.stopSession(accountId, sessionName, false);
        await refreshSessions();
        pushToast("success", `会话 ${sessionName} 已强制停机并结束计费`);
      } catch (e) {
        pushToast("error", String(e));
      }
    },
    [refreshSessions, pushToast]
  );

  const handleMountDriveFromDrawer = useCallback(
    async (accountId: string, sessionName: string) => {
      try {
        await api.mountGoogleDrive(accountId, sessionName, "/content/drive");
        pushToast("info", `已为会话 ${sessionName} 重新发起 Google Drive 挂载`);
      } catch (e) {
        pushToast("error", String(e));
      }
    },
    [pushToast]
  );

  const handleConfirmDriveFromDrawer = useCallback(
    async (mountId: string) => {
      try {
        await api.confirmDriveMountAuth(mountId);
        pushToast("info", "已发送继续挂载信号...");
      } catch (e) {
        pushToast("error", String(e));
      }
    },
    [pushToast]
  );

  const activeSnipersCount = sniperTasks.filter(
    (t) => t.status === "polling" || t.status === "post_processing"
  ).length;
  const activeTunnelsCount = tunnels.filter(
    (t) => t.status === "connected" || t.status === "reconnecting"
  ).length;
  const activeTransfersCount = transferJobs.filter(
    (j) => !["completed", "failed", "cancelled"].includes(j.phase)
  ).length;
  const activeLifecycleRun = lifecycleRuns.find(isLifecycleRunActive) ?? null;

  const openLifecycleLogs = (runId?: string) => {
    if (runId) {
      setSelectedRunId(runId);
    } else if (lifecycleRuns[0]) {
      setSelectedRunId(lifecycleRuns[0].runId);
    }
    setLogDrawerOpen(true);
  };

  const hasVisibleUpdate =
    Boolean(updateInfo?.hasUpdate) &&
    updateInfo?.latestVersion !== config?.ignoredUpdateVersion;

  return (
    <div className="h-screen w-screen flex flex-col bg-[#0b0e14] text-slate-100 select-none overflow-hidden">
      {/* Optional Auto-Update Banner */}
      {hasVisibleUpdate && !bannerDismissed && updateInfo && (
        <div className="shrink-0 bg-gradient-to-r from-amber-500/20 via-orange-500/15 to-cyan-500/20 border-b border-amber-500/35 px-4 py-2 flex items-center justify-between gap-3 text-xs">
          <div className="flex items-center gap-2 text-amber-200 min-w-0">
            <ArrowUpCircle className="w-4 h-4 text-amber-400 shrink-0" />
            <span className="truncate">
              发现新版本 <b className="font-mono text-white">v{updateInfo.latestVersion}</b>
              （当前 v{updateInfo.currentVersion}）
              {updateInfo.canAutoInstall ? " · 支持应用内一键自动更新" : " · 支持下载三端安装包"}
            </span>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              onClick={() => setActiveTab("settings")}
              className="px-2.5 py-1 rounded-md text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110"
            >
              查看并更新
            </button>
            <button
              onClick={() => setBannerDismissed(true)}
              className="p-1 text-slate-400 hover:text-white"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>
      )}

      {/* Body split */}
      <div className="flex-1 flex min-h-0">
        {/* Sidebar */}
        <aside className="w-56 shrink-0 bg-[#0e131d] border-r border-white/8 flex flex-col justify-between">
          <div>
            {/* Brand */}
            <div className="px-4 py-4 flex items-center gap-3 border-b border-white/6">
              <img
                src="/logo.svg"
                alt="ColabPulse"
                className="w-9 h-9 rounded-xl shadow-lg shadow-amber-500/15"
              />
              <div className="min-w-0">
                <div className="font-bold text-sm tracking-tight text-white">
                  ColabPulse
                </div>
                <div className="text-[10px] font-mono text-amber-400/90">
                  CLI 桌面控制台 {versionInfo ? `v${versionInfo.version}` : ""}
                </div>
              </div>
            </div>

            {/* Navigation */}
            <nav className="p-2.5 space-y-1">
              {NAV_ITEMS.map((item) => {
                const Icon = item.icon;
                const active = activeTab === item.id;
                let badge: number | string | null = null;
                if (item.id === "accounts" && accounts.length > 0) badge = accounts.length;
                if (item.id === "instances" && sessions.length > 0) badge = sessions.length;
                if (item.id === "sniper" && activeSnipersCount > 0) badge = activeSnipersCount;
                if (item.id === "drive" && activeTransfersCount > 0) badge = activeTransfersCount;
                if (item.id === "tunnels" && activeTunnelsCount > 0) badge = activeTunnelsCount;
                if (item.id === "settings" && hasVisibleUpdate) badge = "NEW";

                return (
                  <button
                    key={item.id}
                    onClick={() => setActiveTab(item.id)}
                    className={`w-full flex items-center justify-between px-3 py-2.5 rounded-xl text-xs font-medium transition ${
                      active
                        ? "bg-amber-500/15 text-amber-300 border border-amber-500/30 shadow-sm"
                        : "text-slate-400 hover:text-slate-100 hover:bg-white/5 border border-transparent"
                    }`}
                  >
                    <span className="flex items-center gap-2.5">
                      <Icon className="w-4 h-4 shrink-0" />
                      {item.label}
                    </span>
                    {badge !== null && (
                      <span
                        className={`px-1.5 py-0.5 rounded-md text-[10px] font-mono font-semibold ${
                          badge === "NEW"
                            ? "bg-emerald-500 text-slate-950"
                            : active
                            ? "bg-amber-500 text-slate-950"
                            : "bg-slate-800 text-slate-300"
                        }`}
                      >
                        {badge}
                      </span>
                    )}
                  </button>
                );
              })}
            </nav>
          </div>

          {/* Sidebar Footer: CLI, Proxy & Version status */}
          <div className="p-3 border-t border-white/6 space-y-1.5 text-[11px] font-mono">
            <div className="flex items-center justify-between">
              <span className="text-slate-500">colab CLI</span>
              {envLoading && !envInfo ? (
                <span className="inline-flex items-center gap-1 text-slate-400">
                  <Loader2 className="w-3 h-3 animate-spin text-amber-400" />
                  检测中...
                </span>
              ) : (
                <span className={envInfo?.colabFound ? "text-emerald-400" : "text-rose-400"}>
                  {envInfo?.colabFound ? `v${envInfo.colabVersion ?? "ok"}` : "未安装"}
                </span>
              )}
            </div>
            <div className="flex items-center justify-between">
              <span className="text-slate-500">网络代理</span>
              {envLoading && !envInfo ? (
                <span className="text-slate-500">检测中...</span>
              ) : (
                <span className="text-cyan-400 truncate max-w-[110px]">
                  {envInfo?.effectiveProxy
                    ? envInfo.effectiveProxy.replace(/^https?:\/\//, "")
                    : "直连"}
                </span>
              )}
            </div>
            {hasVisibleUpdate && updateInfo && (
              <button
                onClick={() => setActiveTab("settings")}
                className="w-full mt-1 py-1 px-2 rounded-lg bg-emerald-500/15 border border-emerald-500/30 text-emerald-300 text-[10px] hover:bg-emerald-500/25 transition"
              >
                ↑ 发现新版 v{updateInfo.latestVersion}
              </button>
            )}
          </div>
        </aside>

        {/* Main Scrollable Content */}
        <main className="flex-1 overflow-y-auto p-6 select-text">
          <div className="max-w-6xl mx-auto">
            {activeTab === "accounts" && (
              <AccountsPage
                accounts={accounts}
                sessions={sessions}
                envInfo={envInfo}
                loading={initialLoading}
                sessionsLoading={sessionsLoading}
                onRefreshAccounts={refreshAccounts}
                onRefreshSessions={refreshSessions}
                onToast={pushToast}
                onNavigate={setActiveTab}
              />
            )}
            {activeTab === "instances" && (
              <InstancesPage
                accounts={accounts}
                sessions={sessions}
                monitors={monitors}
                config={config}
                lifecycleRuns={lifecycleRuns}
                loading={initialLoading || sessionsLoading}
                onRefreshSessions={refreshSessions}
                onOpenLifecycleLogs={openLifecycleLogs}
                onToast={pushToast}
                onNavigate={setActiveTab}
              />
            )}
            {activeTab === "sniper" && (
              <SniperPage
                accounts={accounts}
                tasks={sniperTasks}
                onRefreshTasks={refreshSniper}
                onRefreshSessions={refreshSessions}
                onToast={pushToast}
              />
            )}
            {activeTab === "drive" && (
              <DriveBackupPage
                sessions={sessions}
                mounts={driveMounts}
                profiles={backupProfiles}
                jobs={transferJobs}
                onRefreshProfiles={refreshProfiles}
                onToast={pushToast}
              />
            )}
            {activeTab === "tunnels" && (
              <TunnelsPage
                accounts={accounts}
                sessions={sessions}
                tunnels={tunnels}
                loading={initialLoading}
                onRefreshTunnels={refreshTunnels}
                onToast={pushToast}
              />
            )}
            {activeTab === "lifecycle" && (
              <LifecyclePage
                config={config}
                accounts={accounts}
                sessions={sessions}
                onSaveConfig={handleSaveConfig}
                onToast={pushToast}
              />
            )}
            {activeTab === "settings" && (
              <SettingsDiagnosticsPage
                config={config}
                envInfo={envInfo}
                envLoading={envLoading}
                versionInfo={versionInfo}
                updateInfo={updateInfo}
                updateProgress={updateProgress}
                diagnostics={diagnostics}
                memHistory={memHistory}
                logs={logs}
                onSaveConfig={handleSaveConfig}
                onRefreshEnv={refreshEnv}
                onRefreshDiag={refreshDiag}
                onCheckUpdates={checkUpdates}
                onClearLogs={handleClearLogs}
                onToast={pushToast}
              />
            )}
          </div>
        </main>
      </div>

      {/* Persistent Bottom Status & Memory Health Bar */}
      <footer className="h-7 shrink-0 bg-[#080b10] border-t border-white/8 px-4 flex items-center justify-between text-[11px] font-mono text-slate-400">
        <div className="flex items-center gap-4">
          <span className="inline-flex items-center gap-1.5 text-emerald-400">
            <Activity className="w-3 h-3" />
            RSS {diagnostics ? `${diagnostics.memoryRssMb.toFixed(1)} MB` : "--"}
          </span>
          <span>任务: {diagnostics?.activeTasksCount ?? 0}</span>
          <span>子进程: {diagnostics?.activeChildPids.length ?? 0}</span>
          <span>隧道: {activeTunnelsCount}</span>
          <span className="text-slate-500">
            {versionInfo ? `v${versionInfo.version}` : ""}
          </span>
        </div>
        <div className="flex items-center gap-3">
          {activeLifecycleRun ? (
            <button
              onClick={() => openLifecycleLogs(activeLifecycleRun.runId)}
              className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md bg-cyan-500/20 border border-cyan-500/40 text-cyan-200 hover:bg-cyan-500/30 transition animate-pulse"
            >
              <Loader2 className="w-3 h-3 animate-spin text-cyan-300" />
              <span className="max-w-[240px] truncate">
                {activeLifecycleRun.kind === "startup" ? "开机脚本" : "关机脚本"} ·{" "}
                {activeLifecycleRun.stageLabel}
              </span>
            </button>
          ) : (
            <button
              onClick={() => openLifecycleLogs()}
              className="inline-flex items-center gap-1 text-slate-300 hover:text-cyan-300 transition"
            >
              <TerminalSquare className="w-3 h-3" />
              脚本日志{lifecycleRuns.length > 0 ? ` (${lifecycleRuns.length})` : ""}
            </button>
          )}
          <span className="truncate max-w-sm text-slate-500">
            {logs.length > 0 ? logs[logs.length - 1].message : "就绪"}
          </span>
          <button
            onClick={() => setActiveTab("settings")}
            className="text-amber-400/90 hover:text-amber-300"
          >
            更新与诊断
          </button>
        </div>
      </footer>

      {/* Live Startup / Shutdown Script Execution Log Drawer */}
      <LifecycleLogDrawer
        open={logDrawerOpen}
        runs={lifecycleRuns}
        driveMounts={driveMounts}
        selectedRunId={selectedRunId}
        onSelectRun={setSelectedRunId}
        onForceStop={handleForceStopFromDrawer}
        onRemountDrive={handleMountDriveFromDrawer}
        onConfirmDriveAuth={handleConfirmDriveFromDrawer}
        onClose={() => setLogDrawerOpen(false)}
        onToast={pushToast}
      />

      {/* Floating Toasts */}
      {toasts.length > 0 && (
        <div className="fixed bottom-10 right-5 z-50 space-y-2 max-w-sm">
          {toasts.map((t) => (
            <div
              key={t.id}
              className={`px-3.5 py-2.5 rounded-xl border text-xs shadow-xl backdrop-blur-md ${
                t.type === "error"
                  ? "bg-rose-950/90 border-rose-500/40 text-rose-200"
                  : t.type === "success"
                  ? "bg-emerald-950/90 border-emerald-500/40 text-emerald-200"
                  : "bg-slate-900/95 border-white/15 text-slate-200"
              }`}
            >
              {t.msg}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
