import React, { useMemo, useState } from "react";
import {
  Activity,
  Cpu,
  ExternalLink,
  HardDrive,
  Loader2,
  MemoryStick,
  Network,
  OctagonX,
  Play,
  Plus,
  Power,
  RefreshCw,
  RotateCcw,
  Square,
  Terminal,
  Thermometer,
  Zap,
} from "lucide-react";
import { Sparkline } from "../components/Sparkline";
import { isLifecycleRunActive } from "../components/LifecycleLogDrawer";
import { api, formatDuration } from "../lib/api";
import {
  ACCELERATOR_SPECS,
  type AccountProfile,
  type AppConfig,
  type ColabSession,
  type ExecResult,
  type LifecycleRunState,
  type PortForwardRule,
  type SessionMonitorState,
} from "../types/colab";

interface InstancesPageProps {
  accounts: AccountProfile[];
  sessions: ColabSession[];
  monitors: Record<string, SessionMonitorState>;
  config: AppConfig | null;
  lifecycleRuns?: LifecycleRunState[];
  loading?: boolean;
  onRefreshSessions: () => Promise<void>;
  onOpenLifecycleLogs?: (runId?: string) => void;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
  onNavigate: (tab: string) => void;
}

export const InstancesPage: React.FC<InstancesPageProps> = ({
  accounts,
  sessions,
  monitors,
  config,
  lifecycleRuns = [],
  loading = false,
  onRefreshSessions,
  onOpenLifecycleLogs,
  onToast,
  onNavigate,
}) => {
  const [selectedKey, setSelectedKey] = useState<string>("");
  const [refreshing, setRefreshing] = useState(false);
  const [showCreate, setShowCreate] = useState(false);
  const [creating, setCreating] = useState(false);

  // Create form state
  const [createAccountId, setCreateAccountId] = useState<string>(accounts[0]?.id ?? "");
  const [createSessionName, setCreateSessionName] = useState("comfyui");
  const [createAccel, setCreateAccel] = useState("L4");
  const [createHighMem, setCreateHighMem] = useState(false);
  const [createAutoDrive, setCreateAutoDrive] = useState(true);
  const [createAutoStartup, setCreateAutoStartup] = useState(true);
  const [createAutoTunnel, setCreateAutoTunnel] = useState(true);
  const [createTunnelPorts, setCreateTunnelPorts] = useState<PortForwardRule[]>([
    { label: "ComfyUI", localPort: 8188, remotePort: 8188 },
    { label: "Toonflow Web", localPort: 13000, remotePort: 3000 },
    { label: "Toonflow MCP", localPort: 10589, remotePort: 10588 },
  ]);

  // Monitor controls
  const [intervalSec, setIntervalSec] = useState<number>(config?.telemetryIntervalSec ?? 5);
  const [probing, setProbing] = useState(false);
  const [stoppingGraceful, setStoppingGraceful] = useState(false);
  const [stoppingForce, setStoppingForce] = useState(false);

  // Quick remote terminal
  const [cmdMode, setCmdMode] = useState<"bash" | "python">("bash");
  const [cmdInput, setCmdInput] = useState("nvidia-smi; df -h / /content");
  const [cmdRunning, setCmdRunning] = useState(false);
  const [cmdOutput, setCmdOutput] = useState<ExecResult | null>(null);

  const effectiveAccountId = createAccountId || accounts[0]?.id || "";

  const activeSession = useMemo(() => {
    if (!sessions.length) return null;
    const found = sessions.find((s) => `${s.accountId}::${s.name}` === selectedKey);
    return found ?? sessions[0];
  }, [sessions, selectedKey]);

  const activeKey = activeSession
    ? `${activeSession.accountId}::${activeSession.name}`
    : "";
  const activeMonitor = activeKey ? monitors[activeKey] : undefined;
  const latest = activeMonitor?.latest;
  const history = activeMonitor?.history ?? [];

  const handleRefresh = async () => {
    setRefreshing(true);
    try {
      await onRefreshSessions();
    } finally {
      setRefreshing(false);
    }
  };

  const handleCreate = async () => {
    if (!effectiveAccountId) {
      onToast("error", "请先在账号页面添加一个 Google 账号");
      return;
    }
    setCreating(true);
    try {
      await api.createSession({
        accountId: effectiveAccountId,
        sessionName: createSessionName.trim() || "colab-vm",
        acceleratorType: createAccel,
        highMem: createHighMem,
        autoMountDrive: createAutoDrive,
        driveMountPath: "/content/drive",
        autoRunStartup: createAutoStartup,
        autoStartTunnel: createAutoTunnel,
        tunnelPorts: createAutoTunnel ? createTunnelPorts : [],
      });
      await onRefreshSessions();
      setSelectedKey(`${effectiveAccountId}::${createSessionName.trim() || "colab-vm"}`);
      setShowCreate(false);
      onToast("success", `实例 ${createSessionName} (${createAccel}) 已创建成功！`);
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setCreating(false);
    }
  };

  const handleToggleMonitor = async () => {
    if (!activeSession) return;
    try {
      if (activeMonitor?.active) {
        await api.stopMonitor(activeSession.accountId, activeSession.name, false);
        onToast("info", `已暂停 ${activeSession.name} 的系统监控`);
      } else {
        await api.startMonitor(activeSession.accountId, activeSession.name, intervalSec);
        onToast("success", `已开启 ${activeSession.name} 实时系统监控 (${intervalSec}s)`);
      }
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleProbeOnce = async () => {
    if (!activeSession) return;
    setProbing(true);
    try {
      await api.probeMonitorOnce(activeSession.accountId, activeSession.name);
      onToast("success", "已完成一次实时采样");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setProbing(false);
    }
  };

  const handleStopSession = async (withShutdownScript: boolean) => {
    if (!activeSession) return;
    const confirmMsg = withShutdownScript
      ? `确定对会话 [${activeSession.name}] 执行优雅关机（远端备份 → 本机核验 → 停机 → 回拉）？`
      : `确定对会话 [${activeSession.name}] 立即【强制关机】？\n将中断正在执行的开机/关机脚本，跳过所有备份直接调用 colab stop 停止计费，临时盘未保存数据将丢失！`;
    if (!window.confirm(confirmMsg)) {
      return;
    }
    if (withShutdownScript) {
      setStoppingGraceful(true);
    } else {
      setStoppingForce(true);
    }
    try {
      await api.stopSession(activeSession.accountId, activeSession.name, withShutdownScript);
      await onRefreshSessions();
      onToast(
        "success",
        withShutdownScript
          ? `会话 ${activeSession.name} 已优雅关机并结束计费`
          : `会话 ${activeSession.name} 已强制停机并结束计费`
      );
    } catch (e) {
      onToast("error", String(e));
    } finally {
      if (withShutdownScript) {
        setStoppingGraceful(false);
      } else {
        setStoppingForce(false);
      }
    }
  };

  const handleOpenColabWeb = async () => {
    if (!activeSession) return;
    try {
      const url = await api.getSessionUrl(activeSession.accountId, activeSession.name);
      await api.openExternalUrl(url);
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleRestartKernel = async () => {
    if (!activeSession) return;
    try {
      await api.restartSessionKernel(activeSession.accountId, activeSession.name);
      onToast("success", `会话 ${activeSession.name} 内核已重启`);
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleRunRemoteCmd = async () => {
    if (!activeSession || !cmdInput.trim()) return;
    setCmdRunning(true);
    try {
      const res = await api.runRemoteCommand(
        activeSession.accountId,
        activeSession.name,
        cmdInput,
        cmdMode,
        60
      );
      setCmdOutput(res);
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setCmdRunning(false);
    }
  };

  const gpuHistory = history.map((h) => h.gpus[0]?.utilizationPercent ?? 0);
  const vramHistory = history.map((h) => {
    const g = h.gpus[0];
    return g && g.memoryTotalMb > 0 ? (g.memoryUsedMb / g.memoryTotalMb) * 100 : 0;
  });
  const cpuHistory = history.map((h) => h.cpuPercent);
  const ramHistory = history.map((h) => h.ramPercent);
  const netHistory = history.map((h) => (h.netRxKbps + h.netTxKbps) / 1024);

  return (
    <div className="space-y-5">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold text-white tracking-tight">
            实例管理 & 实时系统监控
          </h1>
          <p className="text-xs text-slate-400 mt-1">
            实时采集运行中 Colab 机器的 GPU / 显存 / 温度 / CPU / 内存 / 磁盘 / Drive 挂载与进程负载（60 帧环形缓冲防泄露）
          </p>
        </div>
        <div className="flex items-center gap-2">
          {onOpenLifecycleLogs && (
            <button
              onClick={() => onOpenLifecycleLogs(lifecycleRuns[0]?.runId)}
              className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-slate-800/90 text-cyan-300 border border-cyan-500/25 hover:bg-slate-700"
            >
              <Terminal className="w-3.5 h-3.5" />
              开/关机日志{lifecycleRuns.length > 0 ? ` (${lifecycleRuns.length})` : ""}
            </button>
          )}
          <button
            onClick={handleRefresh}
            disabled={refreshing}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-slate-800 text-slate-200 border border-white/10 hover:bg-slate-700"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${refreshing ? "animate-spin" : ""}`} />
            刷新实例
          </button>
          <button
            onClick={() => setShowCreate((v) => !v)}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-gradient-to-r from-amber-500 to-orange-500 text-slate-950 hover:brightness-110"
          >
            <Plus className="w-3.5 h-3.5" />
            新建机器实例
          </button>
        </div>
      </div>

      {/* Latest Boot / Shutdown Script Execution Banner */}
      {lifecycleRuns.length > 0 && onOpenLifecycleLogs && (() => {
        const latestRun = lifecycleRuns[0];
        const running = isLifecycleRunActive(latestRun);
        const ok = latestRun.stage === "succeeded";
        return (
          <div
            className={`rounded-xl border px-4 py-3 flex flex-wrap items-center justify-between gap-3 text-xs ${
              running
                ? "bg-cyan-500/10 border-cyan-500/35"
                : ok
                ? "bg-emerald-500/8 border-emerald-500/25"
                : "bg-rose-500/10 border-rose-500/30"
            }`}
          >
            <div className="flex items-center gap-2.5 min-w-0">
              {running ? (
                <Loader2 className="w-4 h-4 animate-spin text-cyan-400 shrink-0" />
              ) : (
                <Terminal
                  className={`w-4 h-4 shrink-0 ${ok ? "text-emerald-400" : "text-rose-400"}`}
                />
              )}
              <div className="min-w-0">
                <div className="flex items-center gap-2 flex-wrap">
                  <span className="font-semibold text-white">
                    [{latestRun.sessionName}]{" "}
                    {latestRun.kind === "startup" ? "开机同步/恢复脚本" : "优雅关机备份脚本"}
                  </span>
                  <span
                    className={`px-1.5 py-0.5 rounded text-[10px] font-mono ${
                      running
                        ? "bg-cyan-500/20 text-cyan-200"
                        : ok
                        ? "bg-emerald-500/20 text-emerald-200"
                        : "bg-rose-500/20 text-rose-200"
                    }`}
                  >
                    {latestRun.stageLabel}
                  </span>
                </div>
                <div className="text-[11px] font-mono text-slate-300/90 truncate max-w-2xl mt-0.5">
                  {latestRun.logs[latestRun.logs.length - 1] ?? latestRun.message}
                </div>
              </div>
            </div>
            <button
              onClick={() => onOpenLifecycleLogs(latestRun.runId)}
              className="shrink-0 px-3 py-1.5 rounded-lg text-xs font-semibold bg-slate-900/90 text-cyan-300 border border-cyan-500/30 hover:bg-slate-800 transition"
            >
              查看实时日志窗口 →
            </button>
          </div>
        );
      })()}

      {/* Create Instance Panel */}
      {showCreate && (
        <div className="rounded-2xl bg-[#121722] border border-amber-500/30 p-5 space-y-4">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold text-white">创建新的 Colab GPU / TPU / CPU 实例</h2>
            <span className="text-[11px] text-slate-400">如需自动轮询抢卡，可使用「抢机轮询」页面</span>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
            <div>
              <label className="block text-[11px] text-slate-400 mb-1">归属账号</label>
              <select
                value={effectiveAccountId}
                onChange={(e) => setCreateAccountId(e.target.value)}
                className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs text-white"
              >
                {accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.alias} ({a.email})
                  </option>
                ))}
              </select>
            </div>
            <div>
              <label className="block text-[11px] text-slate-400 mb-1">会话名称 (-s)</label>
              <input
                value={createSessionName}
                onChange={(e) => setCreateSessionName(e.target.value)}
                placeholder="例如：comfyui / train-01"
                className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
              />
            </div>
            <div className="flex items-end pb-1.5">
              <label className="inline-flex items-center gap-2 text-xs text-slate-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={createHighMem}
                  onChange={(e) => setCreateHighMem(e.target.checked)}
                  className="accent-amber-500 rounded"
                />
                申请高内存规格 (--high-mem)
              </label>
            </div>
          </div>

          {/* 8 Accelerator cards */}
          <div className="grid grid-cols-2 md:grid-cols-4 gap-2.5">
            {ACCELERATOR_SPECS.map((spec) => {
              const selected = createAccel === spec.id;
              return (
                <button
                  key={spec.id}
                  onClick={() => setCreateAccel(spec.id)}
                  className={`text-left p-2.5 rounded-xl border transition ${
                    selected
                      ? "bg-amber-500/15 border-amber-500/60"
                      : "bg-slate-950/60 border-white/8 hover:border-white/20"
                  }`}
                >
                  <div className="flex items-center justify-between">
                    <span className={`text-xs font-bold font-mono ${spec.badgeColor}`}>
                      {spec.id}
                    </span>
                    <span className="text-[10px] font-mono text-slate-400">{spec.cuPerHr}</span>
                  </div>
                  <div className="text-[11px] text-slate-200 mt-0.5 truncate">{spec.chip}</div>
                  <div className="text-[10px] text-slate-500 font-mono">显存: {spec.vram}</div>
                </button>
              );
            })}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-white/6">
            <div className="flex flex-wrap items-center gap-4 text-xs text-slate-300">
              <label className="inline-flex items-center gap-1.5 cursor-pointer">
                <input
                  type="checkbox"
                  checked={createAutoDrive}
                  onChange={(e) => setCreateAutoDrive(e.target.checked)}
                  className="accent-amber-500"
                />
                开机后自动挂载 Drive
              </label>
              <label className="inline-flex items-center gap-1.5 cursor-pointer">
                <input
                  type="checkbox"
                  checked={createAutoStartup}
                  onChange={(e) => setCreateAutoStartup(e.target.checked)}
                  className="accent-amber-500"
                />
                执行自定义开机命令
              </label>
              <label className="inline-flex items-center gap-1.5 cursor-pointer">
                <input
                  type="checkbox"
                  checked={createAutoTunnel}
                  onChange={(e) => setCreateAutoTunnel(e.target.checked)}
                  className="accent-amber-500"
                />
                自动建立多端口 SSH 隧道 ({createTunnelPorts.length} 个端口)
              </label>
            </div>
            <div className="flex items-center gap-2">
              <button
                onClick={() => setShowCreate(false)}
                className="px-3 py-1.5 rounded-lg text-xs text-slate-400 hover:text-white"
              >
                取消
              </button>
              <button
                onClick={handleCreate}
                disabled={creating}
                className="px-4 py-2 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110 disabled:opacity-50"
              >
                {creating ? "正在向 Google 申请实例..." : `立即创建 ${createAccel}`}
              </button>
            </div>
          </div>

          {createAutoTunnel && (
            <div className="rounded-xl bg-slate-950/60 border border-white/8 p-3 space-y-2 text-xs">
              <div className="flex items-center justify-between">
                <span className="text-[11px] text-slate-400">
                  开机自动映射端口（可自由增删自定义端口）
                </span>
                <button
                  onClick={() =>
                    setCreateTunnelPorts((prev) => [
                      ...prev,
                      {
                        label: `自定义 ${prev.length + 1}`,
                        localPort: 9000 + prev.length,
                        remotePort: 9000 + prev.length,
                      },
                    ])
                  }
                  className="text-[11px] text-cyan-300 hover:text-cyan-200"
                >
                  + 添加自定义端口
                </button>
              </div>
              <div className="flex flex-wrap gap-2">
                {createTunnelPorts.map((r, i) => (
                  <div
                    key={i}
                    className="inline-flex items-center gap-1.5 bg-slate-900 border border-white/10 rounded-lg px-2 py-1 font-mono text-[11px]"
                  >
                    <input
                      value={r.label}
                      onChange={(e) => {
                        const next = [...createTunnelPorts];
                        next[i] = { ...r, label: e.target.value };
                        setCreateTunnelPorts(next);
                      }}
                      className="w-24 bg-transparent text-slate-200 focus:outline-none"
                    />
                    <input
                      type="number"
                      value={r.localPort}
                      onChange={(e) => {
                        const next = [...createTunnelPorts];
                        next[i] = { ...r, localPort: Number(e.target.value) };
                        setCreateTunnelPorts(next);
                      }}
                      className="w-14 bg-slate-950 px-1 rounded text-cyan-300 text-center"
                    />
                    <span className="text-slate-500">→</span>
                    <input
                      type="number"
                      value={r.remotePort}
                      onChange={(e) => {
                        const next = [...createTunnelPorts];
                        next[i] = { ...r, remotePort: Number(e.target.value) };
                        setCreateTunnelPorts(next);
                      }}
                      className="w-14 bg-slate-950 px-1 rounded text-amber-300 text-center"
                    />
                    {createTunnelPorts.length > 1 && (
                      <button
                        onClick={() =>
                          setCreateTunnelPorts((prev) => prev.filter((_, idx) => idx !== i))
                        }
                        className="text-slate-500 hover:text-rose-300 ml-0.5"
                      >
                        ×
                      </button>
                    )}
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      {/* Main Split: Session List + Live Monitor */}
      {loading && sessions.length === 0 ? (
        <div className="rounded-2xl bg-[#121722] border border-white/8 p-12 text-center">
          <div className="w-12 h-12 mx-auto rounded-2xl bg-cyan-500/12 border border-cyan-500/25 flex items-center justify-center mb-4">
            <Loader2 className="w-6 h-6 text-cyan-400 animate-spin" />
          </div>
          <p className="text-sm text-slate-200 font-medium">正在同步运行中的 Colab 实例...</p>
          <p className="text-xs text-slate-500 mt-1">
            正在并发拉取已托管账号的活跃会话与系统监控状态，请稍候
          </p>
        </div>
      ) : sessions.length === 0 ? (
        <div className="rounded-2xl bg-[#121722] border border-dashed border-white/12 p-12 text-center">
          <Activity className="w-8 h-8 text-slate-500 mx-auto mb-3" />
          <p className="text-sm text-slate-300 font-medium">当前没有正在运行的 Colab 实例</p>
          <p className="text-xs text-slate-500 mt-1">
            点击上方「新建机器实例」立即开机，或前往「抢机轮询」自动抢占紧缺 GPU（A100 / G4 / H100）。
          </p>
          <div className="mt-4 flex justify-center gap-2.5">
            <button
              onClick={() => setShowCreate(true)}
              className="px-4 py-2 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950"
            >
              立即开机
            </button>
            <button
              onClick={() => onNavigate("sniper")}
              className="px-4 py-2 rounded-lg text-xs font-medium bg-slate-800 text-slate-200 border border-white/10"
            >
              前往抢机轮询
            </button>
          </div>
        </div>
      ) : (
        <div className="grid grid-cols-1 xl:grid-cols-12 gap-4">
          {/* Session selector column */}
          <div className="xl:col-span-3 space-y-2.5">
            <div className="text-[11px] font-medium uppercase tracking-wider text-slate-500 px-1">
              活跃机器 ({sessions.length})
            </div>
            {sessions.map((s) => {
              const key = `${s.accountId}::${s.name}`;
              const isSelected = key === activeKey;
              const mon = monitors[key];
              return (
                <button
                  key={key}
                  onClick={() => setSelectedKey(key)}
                  className={`w-full text-left rounded-xl p-3 border transition ${
                    isSelected
                      ? "bg-amber-500/12 border-amber-500/50 shadow-md shadow-amber-500/5"
                      : "bg-[#121722] border-white/8 hover:border-white/20"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-mono font-semibold text-xs text-white truncate">
                      {s.isOrphan ? `[孤儿] ${s.name}` : s.name}
                    </span>
                    <span className="px-1.5 py-0.5 rounded bg-emerald-500/15 text-emerald-300 text-[10px] font-mono font-semibold">
                      {s.hardware}
                    </span>
                  </div>
                  <div className="text-[11px] text-slate-400 truncate mt-1">{s.accountEmail}</div>
                  <div className="flex items-center justify-between mt-2 text-[10px] font-mono text-slate-500">
                    <span>{s.shape}</span>
                    <span className={mon?.active ? "text-cyan-400" : "text-slate-500"}>
                      {mon?.active ? "● 监控中" : s.status}
                    </span>
                  </div>
                </button>
              );
            })}
          </div>

          {/* Live Monitor & Controls */}
          {activeSession && (
            <div className="xl:col-span-9 space-y-4">
              {/* Session Toolbar */}
              <div className="rounded-xl bg-[#121722] border border-white/8 p-4 flex flex-wrap items-center justify-between gap-3">
                <div>
                  <div className="flex items-center gap-2">
                    <span className="text-base font-bold font-mono text-white">
                      {activeSession.name}
                    </span>
                    <span className="px-2 py-0.5 rounded-md bg-amber-500/15 border border-amber-500/30 text-amber-300 text-xs font-mono font-semibold">
                      {activeSession.hardware} · {activeSession.shape}
                    </span>
                    {latest?.driveMounted && (
                      <span className="px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[11px]">
                        Drive 已挂载
                      </span>
                    )}
                  </div>
                  <div className="text-[11px] font-mono text-slate-400 mt-1">
                    {activeSession.accountEmail} · Endpoint: {activeSession.endpoint}
                    {latest ? ` · 运行 ${formatDuration(latest.uptimeSeconds)} · Python ${latest.pythonVersion}` : ""}
                    {latest?.cudaVersion ? ` · CUDA ${latest.cudaVersion}` : ""}
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  <select
                    value={intervalSec}
                    onChange={(e) => setIntervalSec(Number(e.target.value))}
                    className="px-2 py-1.5 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-slate-200"
                  >
                    <option value={3}>3s 采样</option>
                    <option value={5}>5s 采样</option>
                    <option value={10}>10s 采样</option>
                    <option value={20}>20s 采样</option>
                  </select>
                  <button
                    onClick={handleToggleMonitor}
                    className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold transition ${
                      activeMonitor?.active
                        ? "bg-cyan-500/20 text-cyan-300 border border-cyan-500/40"
                        : "bg-cyan-500 text-slate-950 hover:brightness-110"
                    }`}
                  >
                    {activeMonitor?.active ? (
                      <>
                        <Square className="w-3 h-3" /> 暂停监控
                      </>
                    ) : (
                      <>
                        <Play className="w-3 h-3" /> 开启实时监控
                      </>
                    )}
                  </button>
                  <button
                    onClick={handleProbeOnce}
                    disabled={probing}
                    title="单次采样"
                    className="p-1.5 rounded-lg bg-slate-800 text-slate-200 hover:bg-slate-700"
                  >
                    <RefreshCw className={`w-3.5 h-3.5 ${probing ? "animate-spin" : ""}`} />
                  </button>
                  <button
                    onClick={handleOpenColabWeb}
                    title="在浏览器打开 Colab"
                    className="p-1.5 rounded-lg bg-slate-800 text-slate-200 hover:bg-slate-700"
                  >
                    <ExternalLink className="w-3.5 h-3.5" />
                  </button>
                  <button
                    onClick={handleRestartKernel}
                    title="重启 Jupyter 内核"
                    className="p-1.5 rounded-lg bg-slate-800 text-slate-200 hover:bg-slate-700"
                  >
                    <RotateCcw className="w-3.5 h-3.5" />
                  </button>
                  <button
                    onClick={() => handleStopSession(true)}
                    disabled={stoppingGraceful || stoppingForce}
                    title="执行关机备份、落盘核验并安全停机"
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-amber-500/15 text-amber-300 border border-amber-500/35 hover:bg-amber-500/25 disabled:opacity-50"
                  >
                    <Power className="w-3.5 h-3.5" />
                    {stoppingGraceful ? "优雅关机中..." : "优雅关机"}
                  </button>
                  <button
                    onClick={() => handleStopSession(false)}
                    disabled={stoppingForce}
                    title="跳过备份直接中断关联任务并强制 colab stop 停机（可打断卡住的优雅关机）"
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-rose-600/25 text-rose-200 border border-rose-500/45 hover:bg-rose-600/40 disabled:opacity-50"
                  >
                    <OctagonX className="w-3.5 h-3.5" />
                    {stoppingForce ? "强制停机中..." : "强制关机"}
                  </button>
                </div>
              </div>

              {activeMonitor?.lastError && (
                <div className="rounded-lg bg-rose-500/10 border border-rose-500/25 px-3.5 py-2 text-xs text-rose-300 font-mono">
                  监控提示：{activeMonitor.lastError}
                </div>
              )}

              {/* Telemetry Grid */}
              <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3.5">
                {/* GPU Card */}
                <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-slate-400 flex items-center gap-1.5">
                      <Zap className="w-3.5 h-3.5 text-amber-400" /> GPU 算力负载
                    </span>
                    <span className="text-sm font-mono font-bold text-amber-400">
                      {latest?.gpus[0] ? `${latest.gpus[0].utilizationPercent.toFixed(0)}%` : "N/A"}
                    </span>
                  </div>
                  <Sparkline
                    data={gpuHistory}
                    max={100}
                    stroke="#f59e0b"
                    fillStart="#f59e0b"
                    unit="%"
                  />
                  <div className="flex items-center justify-between text-[11px] font-mono text-slate-400">
                    <span className="truncate">{latest?.gpus[0]?.name ?? "未检测到 NVIDIA GPU"}</span>
                    {latest?.gpus[0]?.temperatureC != null && (
                      <span className="inline-flex items-center gap-0.5 text-orange-300 shrink-0">
                        <Thermometer className="w-3 h-3" />
                        {latest.gpus[0].temperatureC.toFixed(0)}°C
                      </span>
                    )}
                  </div>
                </div>

                {/* VRAM Card */}
                <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-slate-400 flex items-center gap-1.5">
                      <MemoryStick className="w-3.5 h-3.5 text-orange-400" /> GPU 显存 (VRAM)
                    </span>
                    <span className="text-sm font-mono font-bold text-orange-400">
                      {latest?.gpus[0]
                        ? `${(latest.gpus[0].memoryUsedMb / 1024).toFixed(1)} / ${(latest.gpus[0].memoryTotalMb / 1024).toFixed(1)} GB`
                        : "N/A"}
                    </span>
                  </div>
                  <Sparkline
                    data={vramHistory}
                    max={100}
                    stroke="#f97316"
                    fillStart="#f97316"
                    unit="%"
                  />
                  <div className="flex items-center justify-between text-[11px] font-mono text-slate-400">
                    <span>驱动: {latest?.gpus[0]?.driverVersion ?? "--"}</span>
                    <span>
                      功耗:{" "}
                      {latest?.gpus[0]?.powerDrawW != null
                        ? `${latest.gpus[0].powerDrawW.toFixed(0)}W / ${latest.gpus[0].powerLimitW?.toFixed(0) ?? "--"}W`
                        : "--"}
                    </span>
                  </div>
                </div>

                {/* CPU Card */}
                <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-slate-400 flex items-center gap-1.5">
                      <Cpu className="w-3.5 h-3.5 text-cyan-400" /> CPU 利用率
                    </span>
                    <span className="text-sm font-mono font-bold text-cyan-400">
                      {latest ? `${latest.cpuPercent.toFixed(1)}%` : "--"}
                    </span>
                  </div>
                  <Sparkline
                    data={cpuHistory}
                    max={100}
                    stroke="#06b6d4"
                    fillStart="#06b6d4"
                    unit="%"
                  />
                  <div className="flex items-center justify-between text-[11px] font-mono text-slate-400">
                    <span>{latest ? `${latest.cpuCores} vCPU` : "--"}</span>
                    <span>
                      Load:{" "}
                      {latest ? latest.loadAvg.map((x) => x.toFixed(2)).join(" ") : "--"}
                    </span>
                  </div>
                </div>

                {/* RAM Card */}
                <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-slate-400 flex items-center gap-1.5">
                      <Activity className="w-3.5 h-3.5 text-emerald-400" /> 系统内存 (RAM)
                    </span>
                    <span className="text-sm font-mono font-bold text-emerald-400">
                      {latest
                        ? `${latest.ramUsedGb.toFixed(1)} / ${latest.ramTotalGb.toFixed(1)} GB`
                        : "--"}
                    </span>
                  </div>
                  <Sparkline
                    data={ramHistory}
                    max={100}
                    stroke="#10b981"
                    fillStart="#10b981"
                    unit="%"
                  />
                  <div className="text-[11px] font-mono text-slate-400">
                    占用率: {latest ? `${latest.ramPercent.toFixed(1)}%` : "--"}
                  </div>
                </div>

                {/* Network Card */}
                <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-slate-400 flex items-center gap-1.5">
                      <Network className="w-3.5 h-3.5 text-violet-400" /> VM 网络吞吐
                    </span>
                    <span className="text-xs font-mono font-semibold text-violet-300">
                      {latest
                        ? `↓${(latest.netRxKbps / 1024).toFixed(2)} ↑${(latest.netTxKbps / 1024).toFixed(2)} MB/s`
                        : "--"}
                    </span>
                  </div>
                  <Sparkline
                    data={netHistory}
                    stroke="#8b5cf6"
                    fillStart="#8b5cf6"
                    unit=" MB/s"
                  />
                  <div className="text-[11px] font-mono text-slate-400">
                    Host: {latest?.hostname ?? "--"}
                  </div>
                </div>

                {/* Disks Card */}
                <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
                  <div className="text-xs text-slate-400 flex items-center gap-1.5">
                    <HardDrive className="w-3.5 h-3.5 text-sky-400" /> 磁盘与 Google Drive 空间
                  </div>
                  <div className="space-y-2">
                    {latest?.disks.length ? (
                      latest.disks.map((d) => (
                        <div key={d.mountPoint} className="space-y-1">
                          <div className="flex items-center justify-between text-[11px] font-mono">
                            <span className="text-slate-300 truncate">{d.mountPoint}</span>
                            <span className="text-slate-400">
                              {d.usedGb.toFixed(1)}/{d.totalGb.toFixed(1)} GB ({d.percent}%)
                            </span>
                          </div>
                          <div className="h-1.5 rounded-full bg-slate-800 overflow-hidden">
                            <div
                              className={`h-full rounded-full ${
                                d.percent > 85 ? "bg-rose-500" : "bg-sky-400"
                              }`}
                              style={{ width: `${Math.min(100, d.percent)}%` }}
                            />
                          </div>
                        </div>
                      ))
                    ) : (
                      <div className="text-[11px] text-slate-500 py-4 text-center">
                        点击「开启实时监控」获取磁盘详情
                      </div>
                    )}
                  </div>
                </div>
              </div>

              {/* Top Processes */}
              {latest && latest.topProcesses.length > 0 && (
                <div className="rounded-xl bg-[#121722] border border-white/8 p-4">
                  <div className="text-xs font-medium text-slate-300 mb-2.5">
                    远端 Top 内存占用进程
                  </div>
                  <div className="overflow-x-auto">
                    <table className="w-full text-left text-xs font-mono">
                      <thead className="text-[11px] text-slate-500 border-b border-white/6">
                        <tr>
                          <th className="pb-2">PID</th>
                          <th className="pb-2">进程名</th>
                          <th className="pb-2 text-right">CPU %</th>
                          <th className="pb-2 text-right">MEM %</th>
                          <th className="pb-2 text-right">RSS (MB)</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-white/5 text-slate-300">
                        {latest.topProcesses.map((p) => (
                          <tr key={p.pid}>
                            <td className="py-1.5 text-slate-500">{p.pid}</td>
                            <td className="py-1.5 text-white">{p.name}</td>
                            <td className="py-1.5 text-right text-cyan-300">
                              {p.cpuPercent.toFixed(1)}%
                            </td>
                            <td className="py-1.5 text-right text-emerald-300">
                              {p.memPercent.toFixed(1)}%
                            </td>
                            <td className="py-1.5 text-right">{p.rssMb.toFixed(1)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}

              {/* Quick Remote Command Runner */}
              <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-3">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-medium text-slate-200 flex items-center gap-1.5">
                    <Terminal className="w-3.5 h-3.5 text-amber-400" /> 快捷远端命令执行 (`colab exec`)
                  </span>
                  <div className="flex items-center gap-1 bg-slate-950 p-0.5 rounded-lg border border-white/8 text-[11px]">
                    <button
                      onClick={() => setCmdMode("bash")}
                      className={`px-2 py-0.5 rounded ${
                        cmdMode === "bash" ? "bg-amber-500 text-slate-950 font-semibold" : "text-slate-400"
                      }`}
                    >
                      Bash
                    </button>
                    <button
                      onClick={() => setCmdMode("python")}
                      className={`px-2 py-0.5 rounded ${
                        cmdMode === "python" ? "bg-amber-500 text-slate-950 font-semibold" : "text-slate-400"
                      }`}
                    >
                      Python
                    </button>
                  </div>
                </div>
                <div className="flex gap-2">
                  <input
                    value={cmdInput}
                    onChange={(e) => setCmdInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !cmdRunning) handleRunRemoteCmd();
                    }}
                    placeholder={cmdMode === "bash" ? "输入 Bash 命令，回车执行..." : "输入 Python 代码..."}
                    className="flex-1 px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
                  />
                  <button
                    onClick={handleRunRemoteCmd}
                    disabled={cmdRunning}
                    className="px-4 py-2 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110 disabled:opacity-50"
                  >
                    {cmdRunning ? "执行中..." : "执行"}
                  </button>
                </div>
                {cmdOutput && (
                  <div className="rounded-lg bg-slate-950 border border-white/8 p-3 space-y-1">
                    <div className="flex items-center justify-between text-[10px] font-mono text-slate-500">
                      <span>
                        Exit: <b className={cmdOutput.exitCode === 0 ? "text-emerald-400" : "text-rose-400"}>{cmdOutput.exitCode}</b>
                        {" · "}{cmdOutput.durationMs}ms
                      </span>
                      {cmdOutput.truncated && <span className="text-amber-400">输出已截断(防溢出)</span>}
                    </div>
                    <pre className="text-[11px] font-mono text-slate-200 whitespace-pre-wrap max-h-56 overflow-y-auto">
                      {cmdOutput.stdout || cmdOutput.stderr || "(无输出)"}
                    </pre>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
};
