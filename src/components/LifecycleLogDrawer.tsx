import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDown,
  CheckCircle2,
  Copy,
  Loader2,
  OctagonX,
  PlayCircle,
  Power,
  TerminalSquare,
  X,
  XCircle,
} from "lucide-react";
import { formatShortTime } from "../lib/api";
import type { LifecycleRunStage, LifecycleRunState } from "../types/colab";

interface LifecycleLogDrawerProps {
  open: boolean;
  runs: LifecycleRunState[];
  selectedRunId: string | null;
  onSelectRun: (runId: string) => void;
  onForceStop?: (accountId: string, sessionName: string) => Promise<void>;
  onClose: () => void;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
}

const STARTUP_STEPS: { stage: LifecycleRunStage; label: string }[] = [
  { stage: "local_push", label: "1. 本机 Push" },
  { stage: "waiting_drive", label: "2. 挂载 Drive" },
  { stage: "waiting_sync", label: "3. 远端同步校验" },
  { stage: "remote_running", label: "4. 远端开机脚本" },
];

const SHUTDOWN_STEPS: { stage: LifecycleRunStage; label: string }[] = [
  { stage: "remote_running", label: "1. 远端备份" },
  { stage: "local_verify", label: "2. 本机落盘校验" },
  { stage: "stopping_vm", label: "3. 停止 VM" },
  { stage: "local_pull", label: "4. 回拉本机" },
];

export function isLifecycleRunActive(run: LifecycleRunState): boolean {
  return !["succeeded", "failed", "cancelled"].includes(run.stage);
}

export const LifecycleLogDrawer: React.FC<LifecycleLogDrawerProps> = ({
  open,
  runs,
  selectedRunId,
  onSelectRun,
  onForceStop,
  onClose,
  onToast,
}) => {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [autoFollow, setAutoFollow] = useState(true);
  const [forcingStop, setForcingStop] = useState(false);

  const activeRun = useMemo(() => {
    if (!runs.length) return null;
    return runs.find((r) => r.runId === selectedRunId) ?? runs[0];
  }, [runs, selectedRunId]);

  useEffect(() => {
    if (!open || !autoFollow) return;
    const el = scrollRef.current;
    if (el) {
      el.scrollTop = el.scrollHeight;
    }
  }, [open, autoFollow, activeRun?.logs.length, activeRun?.runId]);

  if (!open) return null;

  const steps = activeRun?.kind === "shutdown" ? SHUTDOWN_STEPS : STARTUP_STEPS;
  const currentStepIdx = activeRun
    ? steps.findIndex((s) => s.stage === activeRun.stage)
    : -1;
  const finishedOk = activeRun?.stage === "succeeded";
  const finishedErr = activeRun?.stage === "failed" || activeRun?.stage === "cancelled";

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
    setAutoFollow(nearBottom);
  };

  const handleCopy = async () => {
    if (!activeRun) return;
    try {
      await navigator.clipboard.writeText(activeRun.logs.join("\n"));
      onToast("success", "已复制当前脚本执行日志");
    } catch {
      onToast("error", "复制失败");
    }
  };

  const lineColor = (line: string) => {
    if (line.startsWith("── ") || line.startsWith("=== ")) {
      return "text-cyan-300 font-semibold";
    }
    if (
      line.includes("ERROR") ||
      line.includes("FAILED") ||
      line.includes("失败") ||
      line.includes("异常")
    ) {
      return "text-rose-300";
    }
    if (line.includes("[WARN]") || line.includes("WARN:")) {
      return "text-amber-300";
    }
    if (
      line.includes("[OK]") ||
      line.includes("SYNC_MARKER=") ||
      line.includes("BACKUP_MARKER=") ||
      line.includes("RESTORE_ALL_DONE") ||
      line.includes("BACKUP_ALL_DONE")
    ) {
      return "text-emerald-300";
    }
    return "text-slate-200";
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/65 backdrop-blur-sm flex items-end sm:items-center justify-center p-3 sm:p-6">
      <div className="w-full max-w-4xl h-[82vh] rounded-2xl bg-[#0f141f] border border-white/12 shadow-2xl flex flex-col overflow-hidden">
        {/* Header */}
        <div className="shrink-0 px-5 py-3.5 border-b border-white/8 flex items-center justify-between gap-3 bg-[#121826]">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="w-8 h-8 rounded-xl bg-amber-500/15 border border-amber-500/30 flex items-center justify-center text-amber-400 shrink-0">
              <TerminalSquare className="w-4 h-4" />
            </div>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold text-white truncate">
                  开机 / 关机脚本实时执行日志
                </h2>
                {activeRun && (
                  <span
                    className={`px-2 py-0.5 rounded-full text-[10px] font-medium border ${
                      isLifecycleRunActive(activeRun)
                        ? "bg-cyan-500/15 text-cyan-300 border-cyan-500/35"
                        : activeRun.stage === "succeeded"
                        ? "bg-emerald-500/15 text-emerald-300 border-emerald-500/35"
                        : "bg-rose-500/15 text-rose-300 border-rose-500/35"
                    }`}
                  >
                    {activeRun.stageLabel}
                  </span>
                )}
              </div>
              {activeRun && (
                <div className="text-[11px] font-mono text-slate-400 truncate mt-0.5">
                  会话: <span className="text-slate-200">{activeRun.sessionName}</span> ·{" "}
                  {activeRun.accountEmail} · 开始于 {formatShortTime(activeRun.startedAt)}
                  {activeRun.exitCode !== null ? ` · Exit ${activeRun.exitCode}` : ""}
                </div>
              )}
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {activeRun && isLifecycleRunActive(activeRun) && onForceStop && (
              <button
                disabled={forcingStop}
                onClick={async () => {
                  if (
                    !window.confirm(
                      `确定中断当前任务并对会话 [${activeRun.sessionName}] 立即强制关机？将跳过备份直接停机止损。`
                    )
                  ) {
                    return;
                  }
                  setForcingStop(true);
                  try {
                    await onForceStop(activeRun.accountId, activeRun.sessionName);
                  } finally {
                    setForcingStop(false);
                  }
                }}
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-rose-600/25 text-rose-200 border border-rose-500/45 hover:bg-rose-600/40 disabled:opacity-50 transition"
              >
                <OctagonX className="w-3.5 h-3.5" />
                {forcingStop ? "强制停机中..." : "打断并强制关机"}
              </button>
            )}
            {activeRun && (
              <button
                onClick={handleCopy}
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs bg-slate-800 text-slate-200 hover:bg-slate-700 transition"
              >
                <Copy className="w-3.5 h-3.5" /> 复制日志
              </button>
            )}
            <button
              onClick={onClose}
              title="最小化到状态栏（后台继续运行）"
              className="p-1.5 rounded-lg text-slate-400 hover:text-white hover:bg-white/10 transition"
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>

        {/* Run Selector Tabs (when > 1 run exists) */}
        {runs.length > 1 && (
          <div className="shrink-0 px-4 py-2 border-b border-white/6 bg-[#0d111a] flex items-center gap-1.5 overflow-x-auto">
            {runs.slice(0, 10).map((r) => {
              const selected = activeRun?.runId === r.runId;
              const running = isLifecycleRunActive(r);
              return (
                <button
                  key={r.runId}
                  onClick={() => {
                    onSelectRun(r.runId);
                    setAutoFollow(true);
                  }}
                  className={`shrink-0 inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-mono border transition ${
                    selected
                      ? "bg-amber-500/15 border-amber-500/40 text-amber-200"
                      : "bg-slate-900/70 border-white/8 text-slate-400 hover:text-slate-200"
                  }`}
                >
                  {running ? (
                    <Loader2 className="w-3 h-3 animate-spin text-cyan-400" />
                  ) : r.kind === "startup" ? (
                    <PlayCircle className="w-3 h-3 text-emerald-400" />
                  ) : (
                    <Power className="w-3 h-3 text-rose-400" />
                  )}
                  <span>
                    {r.kind === "startup" ? "开机" : "关机"} · {r.sessionName}
                  </span>
                  <span className="text-[10px] opacity-70">{formatShortTime(r.startedAt)}</span>
                </button>
              );
            })}
          </div>
        )}

        {!activeRun ? (
          <div className="flex-1 flex flex-col items-center justify-center text-center p-10 text-slate-400">
            <TerminalSquare className="w-8 h-8 text-slate-600 mb-3" />
            <p className="text-sm text-slate-300">暂无开机或关机脚本执行记录</p>
            <p className="text-xs text-slate-500 mt-1">
              新建实例、抢机成功、点击「优雅关机」或在「开/关机命令」手动试跑时，这里会自动实时输出全部日志。
            </p>
          </div>
        ) : (
          <>
            {/* 4-Step Visual Progress Strip */}
            <div className="shrink-0 px-5 py-3 border-b border-white/6 bg-[#111622] space-y-2.5">
              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                {steps.map((step, idx) => {
                  const isDone =
                    finishedOk || (currentStepIdx > idx && currentStepIdx !== -1);
                  const isCurrent =
                    isLifecycleRunActive(activeRun) && activeRun.stage === step.stage;
                  return (
                    <div
                      key={step.stage}
                      className={`px-2.5 py-1.5 rounded-lg border text-[11px] flex items-center gap-1.5 ${
                        isCurrent
                          ? "bg-cyan-500/15 border-cyan-500/40 text-cyan-200 font-medium"
                          : isDone
                          ? "bg-emerald-500/10 border-emerald-500/30 text-emerald-300"
                          : "bg-slate-950/60 border-white/6 text-slate-500"
                      }`}
                    >
                      {isCurrent ? (
                        <Loader2 className="w-3 h-3 animate-spin text-cyan-400 shrink-0" />
                      ) : isDone ? (
                        <CheckCircle2 className="w-3 h-3 text-emerald-400 shrink-0" />
                      ) : (
                        <span className="w-2 h-2 rounded-full bg-slate-700 shrink-0" />
                      )}
                      <span className="truncate">{step.label}</span>
                    </div>
                  );
                })}
              </div>

              <div className="flex items-center gap-2 text-xs">
                {isLifecycleRunActive(activeRun) ? (
                  <Loader2 className="w-3.5 h-3.5 animate-spin text-cyan-400 shrink-0" />
                ) : finishedOk ? (
                  <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
                ) : finishedErr ? (
                  <XCircle className="w-3.5 h-3.5 text-rose-400 shrink-0" />
                ) : null}
                <span
                  className={
                    finishedErr
                      ? "text-rose-300"
                      : finishedOk
                      ? "text-emerald-300"
                      : "text-slate-200"
                  }
                >
                  {activeRun.message}
                </span>
              </div>
            </div>

            {/* Streaming Log Terminal */}
            <div className="relative flex-1 min-h-0 bg-[#070a0f]">
              <div
                ref={scrollRef}
                onScroll={handleScroll}
                className="h-full overflow-y-auto p-4 font-mono text-[11px] leading-relaxed space-y-0.5 select-text"
              >
                {activeRun.logs.map((line, idx) => (
                  <div key={idx} className={`whitespace-pre-wrap break-all ${lineColor(line)}`}>
                    {line}
                  </div>
                ))}
                {isLifecycleRunActive(activeRun) && (
                  <div className="pt-2 flex items-center gap-1.5 text-cyan-400/80">
                    <Loader2 className="w-3 h-3 animate-spin" />
                    <span>实时接收输出中...</span>
                  </div>
                )}
              </div>

              {!autoFollow && (
                <button
                  onClick={() => {
                    setAutoFollow(true);
                    if (scrollRef.current) {
                      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
                    }
                  }}
                  className="absolute bottom-3 right-4 inline-flex items-center gap-1 px-2.5 py-1 rounded-full text-[11px] font-medium bg-cyan-500 text-slate-950 shadow-lg hover:brightness-110"
                >
                  <ArrowDown className="w-3 h-3" /> 滚动到底部
                </button>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
};
