import React, { useEffect, useState } from "react";
import {
  CheckCircle2,
  Crosshair,
  Play,
  Radar,
  Square,
  Trash2,
  XCircle,
} from "lucide-react";
import { api, formatShortTime } from "../lib/api";
import {
  ACCELERATOR_SPECS,
  type AccountProfile,
  type PortForwardRule,
  type SniperTaskState,
} from "../types/colab";

interface SniperPageProps {
  accounts: AccountProfile[];
  tasks: SniperTaskState[];
  onRefreshTasks: () => Promise<void>;
  onRefreshSessions: () => Promise<void>;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
}

export const SniperPage: React.FC<SniperPageProps> = ({
  accounts,
  tasks,
  onRefreshTasks,
  onRefreshSessions,
  onToast,
}) => {
  const [name, setName] = useState("主力抢卡任务");
  const [sessionName, setSessionName] = useState("comfyui");
  const [selectedAccounts, setSelectedAccounts] = useState<string[]>(
    accounts.length > 0 ? accounts.map((a) => a.id) : []
  );
  const [priority, setPriority] = useState<string[]>(["G4", "A100", "L4"]);
  const [highMem, setHighMem] = useState(false);
  const [intervalSec, setIntervalSec] = useState(15);
  const [jitterPercent, setJitterPercent] = useState(20);
  const [maxAttempts, setMaxAttempts] = useState(0);
  const [autoMountDrive, setAutoMountDrive] = useState(true);
  const [autoRunStartup, setAutoRunStartup] = useState(true);
  const [autoStartTunnel, setAutoStartTunnel] = useState(true);
  const [tunnelPorts, setTunnelPorts] = useState<PortForwardRule[]>([
    { label: "ComfyUI", localPort: 8188, remotePort: 8188 },
    { label: "Toonflow Web", localPort: 13000, remotePort: 3000 },
    { label: "Toonflow MCP", localPort: 10589, remotePort: 10588 },
  ]);
  const [submitting, setSubmitting] = useState(false);

  // Live countdown ticker (cleaned up cleanly on unmount!)
  const [nowMs, setNowMs] = useState(() => Date.now());
  const hasPolling = tasks.some((t) => t.status === "polling");
  useEffect(() => {
    if (!hasPolling) return;
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [hasPolling]);

  // Keep default account synced when accounts load
  useEffect(() => {
    if (selectedAccounts.length === 0 && accounts.length > 0) {
      setSelectedAccounts([accounts[0].id]);
    }
  }, [accounts, selectedAccounts.length]);

  const toggleAccount = (id: string) => {
    setSelectedAccounts((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const toggleAccel = (id: string) => {
    setPriority((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const handleStartSniper = async () => {
    if (!selectedAccounts.length) {
      onToast("error", "请至少勾选一个参与抢机的账号");
      return;
    }
    if (!priority.length) {
      onToast("error", "请至少勾选一个目标 GPU/TPU 机型");
      return;
    }
    setSubmitting(true);
    try {
      await api.startSniper({
        id: "",
        name: name.trim() || "GPU 抢机任务",
        accountIds: selectedAccounts,
        sessionName: sessionName.trim() || "gpu-work",
        acceleratorPriority: priority,
        highMem,
        intervalSec,
        jitterPercent,
        maxAttempts,
        autoMountDrive,
        driveMountPath: "/content/drive",
        autoRunStartup,
        autoStartTunnel,
        tunnelPorts: autoStartTunnel ? tunnelPorts : [],
      });
      await onRefreshTasks();
      onToast("success", "抢机轮询任务已启动！");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const handleStop = async (taskId: string) => {
    try {
      await api.stopSniper(taskId);
      await onRefreshTasks();
      onToast("info", "已停止抢机任务");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleDelete = async (taskId: string) => {
    try {
      await api.deleteSniper(taskId);
      await onRefreshTasks();
      await onRefreshSessions();
    } catch (e) {
      onToast("error", String(e));
    }
  };

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-xl font-semibold text-white tracking-tight">
          抢机器轮询引擎 (GPU Sniper)
        </h1>
        <p className="text-xs text-slate-400 mt-1">
          支持多账号轮转容灾 + 多机型优先级阶梯降级（例如 H100 → G4 → A100 → L4），抢到后自动执行 Drive 挂载、开机命令与 SSH 隧道
        </p>
      </div>

      {/* Create Sniper Task Card */}
      <div className="rounded-2xl bg-[#121722] border border-white/8 p-5 space-y-4">
        <div className="grid grid-cols-1 md:grid-cols-3 gap-3.5">
          <div>
            <label className="block text-[11px] text-slate-400 mb-1">任务名称</label>
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs text-white"
            />
          </div>
          <div>
            <label className="block text-[11px] text-slate-400 mb-1">目标会话名 (-s)</label>
            <input
              value={sessionName}
              onChange={(e) => setSessionName(e.target.value)}
              className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
            />
          </div>
          <div className="grid grid-cols-3 gap-2">
            <div>
              <label className="block text-[11px] text-slate-400 mb-1">间隔(秒)</label>
              <input
                type="number"
                min={5}
                max={600}
                value={intervalSec}
                onChange={(e) => setIntervalSec(Number(e.target.value))}
                className="w-full px-2.5 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
              />
            </div>
            <div>
              <label className="block text-[11px] text-slate-400 mb-1">抖动(%)</label>
              <input
                type="number"
                min={0}
                max={50}
                value={jitterPercent}
                onChange={(e) => setJitterPercent(Number(e.target.value))}
                className="w-full px-2.5 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
              />
            </div>
            <div>
              <label className="block text-[11px] text-slate-400 mb-1">上限(0无限)</label>
              <input
                type="number"
                min={0}
                value={maxAttempts}
                onChange={(e) => setMaxAttempts(Number(e.target.value))}
                className="w-full px-2.5 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
              />
            </div>
          </div>
        </div>

        {/* Account pool */}
        <div>
          <div className="text-[11px] text-slate-400 mb-2">
            参与轮询的账号池（可多选，按顺序尝试并自动容灾切换）
          </div>
          {accounts.length === 0 ? (
            <div className="text-xs text-amber-300 bg-amber-500/10 border border-amber-500/20 rounded-lg px-3 py-2">
              暂无可用账号，请先前往「多账号控制」添加 Google 账号。
            </div>
          ) : (
            <div className="flex flex-wrap gap-2">
              {accounts.map((acc) => {
                const checked = selectedAccounts.includes(acc.id);
                return (
                  <button
                    key={acc.id}
                    onClick={() => toggleAccount(acc.id)}
                    className={`px-3 py-1.5 rounded-lg text-xs border transition ${
                      checked
                        ? "bg-amber-500/15 border-amber-500/50 text-amber-200 font-medium"
                        : "bg-slate-950/60 border-white/10 text-slate-400 hover:text-white"
                    }`}
                  >
                    {checked ? "✓ " : ""}
                    {acc.alias} <span className="font-mono opacity-75">({acc.email})</span>
                  </button>
                );
              })}
            </div>
          )}
        </div>

        {/* Accelerator priority */}
        <div>
          <div className="flex items-center justify-between mb-2">
            <span className="text-[11px] text-slate-400">
              机型优先级（按点击顺序依次尝试）：
              <span className="ml-1.5 font-mono text-amber-300">
                {priority.length ? priority.join(" → ") : "未选择"}
              </span>
            </span>
            <label className="inline-flex items-center gap-1.5 text-xs text-slate-300 cursor-pointer">
              <input
                type="checkbox"
                checked={highMem}
                onChange={(e) => setHighMem(e.target.checked)}
                className="accent-amber-500"
              />
              高内存 (--high-mem)
            </label>
          </div>
          <div className="flex flex-wrap gap-2">
            {ACCELERATOR_SPECS.map((spec) => {
              const idx = priority.indexOf(spec.id);
              return (
                <button
                  key={spec.id}
                  onClick={() => toggleAccel(spec.id)}
                  className={`px-3 py-1.5 rounded-lg text-xs font-mono border transition ${
                    idx >= 0
                      ? "bg-orange-500/20 border-orange-500/60 text-orange-200 font-semibold"
                      : "bg-slate-950/60 border-white/10 text-slate-400 hover:text-white"
                  }`}
                >
                  {idx >= 0 && (
                    <span className="inline-block w-4 h-4 rounded-full bg-orange-500 text-slate-950 text-[10px] text-center leading-4 mr-1.5 font-bold">
                      {idx + 1}
                    </span>
                  )}
                  {spec.id} <span className="text-[10px] opacity-70">{spec.vram}</span>
                </button>
              );
            })}
          </div>
        </div>

        {/* Post-grab automation */}
        <div className="flex flex-wrap items-center justify-between gap-3 pt-3 border-t border-white/6">
          <div className="flex flex-wrap items-center gap-4 text-xs text-slate-300">
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="checkbox"
                checked={autoMountDrive}
                onChange={(e) => setAutoMountDrive(e.target.checked)}
                className="accent-amber-500"
              />
              抢到后自动挂载 Google Drive
            </label>
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="checkbox"
                checked={autoRunStartup}
                onChange={(e) => setAutoRunStartup(e.target.checked)}
                className="accent-amber-500"
              />
              自动执行开机命令
            </label>
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="checkbox"
                checked={autoStartTunnel}
                onChange={(e) => setAutoStartTunnel(e.target.checked)}
                className="accent-amber-500"
              />
              自动启动多端口 SSH 隧道 ({tunnelPorts.length} 个端口)
            </label>
          </div>

          <button
            onClick={handleStartSniper}
            disabled={submitting || accounts.length === 0}
            className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-gradient-to-r from-amber-500 to-orange-500 text-slate-950 hover:brightness-110 disabled:opacity-50 shadow-lg shadow-amber-500/15"
          >
            <Play className="w-3.5 h-3.5" />
            {submitting ? "正在启动..." : "开始抢机轮询"}
          </button>
        </div>

        {autoStartTunnel && (
          <div className="rounded-xl bg-slate-950/60 border border-white/8 p-3 space-y-2 text-xs">
            <div className="flex items-center justify-between">
              <span className="text-[11px] text-slate-400">
                抢机成功后自动转发端口（支持自定义添加）
              </span>
              <button
                onClick={() =>
                  setTunnelPorts((prev) => [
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
              {tunnelPorts.map((r, i) => (
                <div
                  key={i}
                  className="inline-flex items-center gap-1.5 bg-slate-900 border border-white/10 rounded-lg px-2 py-1 font-mono text-[11px]"
                >
                  <input
                    value={r.label}
                    onChange={(e) => {
                      const next = [...tunnelPorts];
                      next[i] = { ...r, label: e.target.value };
                      setTunnelPorts(next);
                    }}
                    className="w-24 bg-transparent text-slate-200 focus:outline-none"
                  />
                  <input
                    type="number"
                    value={r.localPort}
                    onChange={(e) => {
                      const next = [...tunnelPorts];
                      next[i] = { ...r, localPort: Number(e.target.value) };
                      setTunnelPorts(next);
                    }}
                    className="w-14 bg-slate-950 px-1 rounded text-cyan-300 text-center"
                  />
                  <span className="text-slate-500">→</span>
                  <input
                    type="number"
                    value={r.remotePort}
                    onChange={(e) => {
                      const next = [...tunnelPorts];
                      next[i] = { ...r, remotePort: Number(e.target.value) };
                      setTunnelPorts(next);
                    }}
                    className="w-14 bg-slate-950 px-1 rounded text-amber-300 text-center"
                  />
                  {tunnelPorts.length > 1 && (
                    <button
                      onClick={() =>
                        setTunnelPorts((prev) => prev.filter((_, idx) => idx !== i))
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

      {/* Active & Recent Sniper Tasks */}
      <div className="space-y-3.5">
        {tasks.length === 0 ? (
          <div className="rounded-xl bg-[#121722] border border-dashed border-white/10 p-10 text-center text-xs text-slate-500">
            <Crosshair className="w-7 h-7 mx-auto mb-2.5 opacity-50" />
            尚无抢机任务。配置上方参数后即可一键启动后台自动轮询。
          </div>
        ) : (
          tasks.map((task) => {
            const isPolling = task.status === "polling" || task.status === "post_processing";
            const countdownSec = task.nextRetryAt
              ? Math.max(0, Math.ceil((new Date(task.nextRetryAt).getTime() - nowMs) / 1000))
              : null;

            return (
              <div
                key={task.config.id}
                className={`rounded-xl bg-[#121722] border p-4 space-y-3 ${
                  isPolling
                    ? "border-amber-500/40"
                    : task.status === "succeeded"
                    ? "border-emerald-500/40"
                    : "border-white/8"
                }`}
              >
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex items-center gap-3">
                    <div
                      className={`w-9 h-9 rounded-xl flex items-center justify-center ${
                        isPolling
                          ? "bg-amber-500/15 text-amber-400"
                          : task.status === "succeeded"
                          ? "bg-emerald-500/15 text-emerald-400"
                          : "bg-slate-800 text-slate-400"
                      }`}
                    >
                      {isPolling ? (
                        <Radar className="w-5 h-5 animate-spin" />
                      ) : task.status === "succeeded" ? (
                        <CheckCircle2 className="w-5 h-5" />
                      ) : (
                        <XCircle className="w-5 h-5" />
                      )}
                    </div>
                    <div>
                      <div className="flex items-center gap-2">
                        <span className="text-sm font-semibold text-white">
                          {task.config.name}
                        </span>
                        <span className="text-[11px] font-mono px-2 py-0.5 rounded bg-slate-800 text-amber-300">
                          {task.config.acceleratorPriority.join(" → ")}
                        </span>
                        <span className="text-[11px] font-mono text-slate-400">
                          会话: {task.config.sessionName}
                        </span>
                      </div>
                      <div className="text-[11px] text-slate-400 font-mono mt-0.5">
                        已尝试 <b className="text-white">{task.attempts}</b> 次
                        {task.currentAccountEmail && isPolling
                          ? ` · 当前探测 ${task.currentAccountEmail} [${task.currentAccelerator}]`
                          : ""}
                        {countdownSec !== null && isPolling
                          ? ` · ${countdownSec}s 后下次轮询`
                          : ""}
                      </div>
                    </div>
                  </div>

                  <div className="flex items-center gap-2">
                    {isPolling ? (
                      <button
                        onClick={() => handleStop(task.config.id)}
                        className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-rose-500/20 text-rose-300 border border-rose-500/35 hover:bg-rose-500/30"
                      >
                        <Square className="w-3 h-3" /> 停止轮询
                      </button>
                    ) : (
                      <button
                        onClick={() => handleDelete(task.config.id)}
                        className="p-1.5 rounded-lg bg-slate-800 text-slate-400 hover:text-rose-300"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    )}
                  </div>
                </div>

                {task.status === "succeeded" && (
                  <div className="rounded-lg bg-emerald-500/12 border border-emerald-500/30 px-3.5 py-2 text-xs text-emerald-300">
                    🎉 抢机成功！已分配 <b>{task.matchedAccelerator}</b>，会话名{" "}
                    <code className="font-mono">{task.matchedSessionName}</code>
                  </div>
                )}

                {task.recentLogs.length > 0 && (
                  <div className="rounded-lg bg-slate-950/70 border border-white/5 p-2.5 max-h-40 overflow-y-auto space-y-1">
                    {task.recentLogs
                      .slice()
                      .reverse()
                      .map((entry) => (
                        <div
                          key={`${entry.attempt}-${entry.timestamp}`}
                          className="flex items-start gap-2 text-[11px] font-mono"
                        >
                          <span className="text-slate-500 shrink-0">
                            #{entry.attempt} {formatShortTime(entry.timestamp)}
                          </span>
                          <span
                            className={`px-1.5 rounded text-[10px] shrink-0 ${
                              entry.resultCode === "SUCCESS"
                                ? "bg-emerald-500/20 text-emerald-300"
                                : entry.resultCode === "CAPACITY_UNAVAILABLE"
                                ? "bg-amber-500/15 text-amber-300"
                                : "bg-rose-500/15 text-rose-300"
                            }`}
                          >
                            {entry.resultCode}
                          </span>
                          <span className="text-cyan-300 shrink-0">[{entry.accelerator}]</span>
                          <span className="text-slate-300 truncate">{entry.message}</span>
                        </div>
                      ))}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
};
