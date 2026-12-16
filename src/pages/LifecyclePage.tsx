import React, { useEffect, useState } from "react";
import {
  Laptop,
  Play,
  RotateCcw,
  Save,
  Sparkles,
  TerminalSquare,
} from "lucide-react";
import { api } from "../lib/api";
import type {
  AccountProfile,
  AppConfig,
  ColabSession,
  ExecResult,
  LifecyclePreset,
} from "../types/colab";

interface LifecyclePageProps {
  config: AppConfig | null;
  accounts: AccountProfile[];
  sessions: ColabSession[];
  onSaveConfig: (cfg: AppConfig) => Promise<void>;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
}

export const LifecyclePage: React.FC<LifecyclePageProps> = ({
  config,
  accounts,
  sessions,
  onSaveConfig,
  onToast,
}) => {
  const [presets, setPresets] = useState<LifecyclePreset[]>([]);
  const [draft, setDraft] = useState<AppConfig | null>(config);
  const [scopeAccountId, setScopeAccountId] = useState<string>("__global__");
  const [testSessionKey, setTestSessionKey] = useState<string>("");
  const [testing, setTesting] = useState<string | null>(null);
  const [testResult, setTestResult] = useState<ExecResult | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setDraft(config);
  }, [config]);

  useEffect(() => {
    api.getLifecyclePresets().then(setPresets).catch(() => {});
  }, []);

  if (!draft) return null;

  const currentStartup =
    scopeAccountId === "__global__"
      ? draft.defaultStartupCommand
      : draft.accountOverrides[scopeAccountId]?.startupCommand ?? "";

  const currentShutdown =
    scopeAccountId === "__global__"
      ? draft.defaultShutdownCommand
      : draft.accountOverrides[scopeAccountId]?.shutdownCommand ?? "";

  const setStartup = (val: string) => {
    if (scopeAccountId === "__global__") {
      setDraft({ ...draft, defaultStartupCommand: val });
    } else {
      const existing = draft.accountOverrides[scopeAccountId] ?? {
        startupCommand: null,
        shutdownCommand: null,
      };
      setDraft({
        ...draft,
        accountOverrides: {
          ...draft.accountOverrides,
          [scopeAccountId]: {
            ...existing,
            startupCommand: val.trim() ? val : null,
          },
        },
      });
    }
  };

  const setShutdown = (val: string) => {
    if (scopeAccountId === "__global__") {
      setDraft({ ...draft, defaultShutdownCommand: val });
    } else {
      const existing = draft.accountOverrides[scopeAccountId] ?? {
        startupCommand: null,
        shutdownCommand: null,
      };
      setDraft({
        ...draft,
        accountOverrides: {
          ...draft.accountOverrides,
          [scopeAccountId]: {
            ...existing,
            shutdownCommand: val.trim() ? val : null,
          },
        },
      });
    }
  };

  const applyPreset = (p: LifecyclePreset) => {
    const hasLocalHooks = Boolean(
      p.localPreBootCommand.trim() ||
        p.localBeforeStopCommand.trim() ||
        p.localAfterStopCommand.trim()
    );
    if (scopeAccountId === "__global__") {
      setDraft({
        ...draft,
        defaultStartupCommand: p.startupCommand,
        defaultShutdownCommand: p.shutdownCommand,
        localPreBootCommand: p.localPreBootCommand,
        localBeforeStopCommand: p.localBeforeStopCommand,
        localAfterStopCommand: p.localAfterStopCommand,
        enableLocalHooks: hasLocalHooks,
        abortStopOnShutdownFailure: hasLocalHooks ? true : draft.abortStopOnShutdownFailure,
      });
    } else {
      setDraft({
        ...draft,
        accountOverrides: {
          ...draft.accountOverrides,
          [scopeAccountId]: {
            startupCommand: p.startupCommand,
            shutdownCommand: p.shutdownCommand,
          },
        },
      });
    }
    onToast("info", `已载入预设模板：${p.name}（点击右上角「保存配置」生效）`);
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      await onSaveConfig(draft);
      onToast("success", "开/关机终端命令及本机联动钩子已保存");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setSaving(false);
    }
  };

  const selectedSession =
    sessions.find((s) => `${s.accountId}::${s.name}` === testSessionKey) ??
    sessions[0] ??
    null;

  const handleTestRun = async (which: "startup" | "shutdown") => {
    if (!selectedSession) {
      onToast("error", "当前没有运行中的实例可供试跑");
      return;
    }
    setTesting(which);
    setTestResult(null);
    try {
      const script =
        which === "startup"
          ? currentStartup || draft.defaultStartupCommand
          : currentShutdown || draft.defaultShutdownCommand;
      const res =
        which === "startup"
          ? await api.runStartupCommandNow(
              selectedSession.accountId,
              selectedSession.name,
              script
            )
          : await api.runShutdownCommandNow(
              selectedSession.accountId,
              selectedSession.name,
              script
            );
      setTestResult(res);
      onToast(
        res.exitCode === 0 ? "success" : "error",
        `${which === "startup" ? "开机" : "关机"}命令试跑完成 (Exit=${res.exitCode})`
      );
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setTesting(null);
    }
  };

  const handleTestLocalHook = async (label: string, script: string) => {
    if (!script.trim()) {
      onToast("info", "该本机命令为空");
      return;
    }
    setTesting(label);
    setTestResult(null);
    try {
      const res = await api.runLocalHookNow(script);
      setTestResult(res);
      onToast(
        res.exitCode === 0 ? "success" : "error",
        `本机命令「${label}」执行完成 (Exit=${res.exitCode})`
      );
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setTesting(null);
    }
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold text-white tracking-tight">
            开机 & 关机自定义终端命令（含本机双端同步钩子）
          </h1>
          <p className="text-xs text-slate-400 mt-1">
            支持配置云端 Colab VM 开/关机命令与本机同步钩子（开机推送本机 Toonflow → 远端 restore_all.sh；关机远端 backup_all.sh → 核验 BACKUP_MARKER 落盘后再停机 → 回拉本机）
          </p>
        </div>
        <button
          onClick={handleSave}
          disabled={saving}
          className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-gradient-to-r from-amber-500 to-orange-500 text-slate-950 hover:brightness-110 disabled:opacity-50"
        >
          <Save className="w-3.5 h-3.5" />
          {saving ? "保存中..." : "保存配置"}
        </button>
      </div>

      {/* Presets Strip */}
      {presets.length > 0 && (
        <div className="space-y-2">
          <div className="text-xs text-slate-400 flex items-center gap-1.5">
            <Sparkles className="w-3.5 h-3.5 text-amber-400" />
            一键载入预设命令模板：
          </div>
          <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-4 gap-3">
            {presets.map((p) => (
              <button
                key={p.id}
                onClick={() => applyPreset(p)}
                className="text-left rounded-xl bg-[#121722] border border-white/8 hover:border-amber-500/45 p-3.5 transition"
              >
                <div className="text-xs font-semibold text-white">{p.name}</div>
                <div className="text-[11px] text-slate-400 mt-1 line-clamp-2">
                  {p.description}
                </div>
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Scope & Global Toggles */}
      <div className="rounded-xl bg-[#121722] border border-white/8 p-4 flex flex-wrap items-center justify-between gap-4 text-xs">
        <div className="flex items-center gap-2.5">
          <span className="text-slate-400">配置作用域:</span>
          <select
            value={scopeAccountId}
            onChange={(e) => setScopeAccountId(e.target.value)}
            className="px-3 py-1.5 rounded-lg bg-slate-950 border border-white/10 text-white"
          >
            <option value="__global__">全局默认（所有账号生效）</option>
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                账号覆盖：{a.alias} ({a.email})
              </option>
            ))}
          </select>
          {scopeAccountId !== "__global__" && (
            <span className="text-[11px] text-slate-500">留空则自动继承全局默认命令</span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-4 text-slate-300">
          <label className="inline-flex items-center gap-1.5 cursor-pointer">
            <input
              type="checkbox"
              checked={draft.autoRunStartupOnBoot}
              onChange={(e) =>
                setDraft({ ...draft, autoRunStartupOnBoot: e.target.checked })
              }
              className="accent-amber-500"
            />
            开机自动执行
          </label>
          <label className="inline-flex items-center gap-1.5 cursor-pointer">
            <input
              type="checkbox"
              checked={draft.waitDriveBeforeStartup}
              onChange={(e) =>
                setDraft({ ...draft, waitDriveBeforeStartup: e.target.checked })
              }
              className="accent-cyan-400"
            />
            等待 Drive 挂载完成后再开机恢复
          </label>
          <label className="inline-flex items-center gap-1.5 cursor-pointer">
            <input
              type="checkbox"
              checked={draft.autoRunShutdownBeforeStop}
              onChange={(e) =>
                setDraft({ ...draft, autoRunShutdownBeforeStop: e.target.checked })
              }
              className="accent-amber-500"
            />
            关机前自动执行
          </label>
          <label className="inline-flex items-center gap-1.5 cursor-pointer">
            <input
              type="checkbox"
              checked={draft.abortStopOnShutdownFailure}
              onChange={(e) =>
                setDraft({
                  ...draft,
                  abortStopOnShutdownFailure: e.target.checked,
                })
              }
              className="accent-rose-500"
            />
            备份/校验失败时中止停机（防丢数据）
          </label>
          <label className="inline-flex items-center gap-1.5">
            超时(秒)
            <input
              type="number"
              min={30}
              max={3600}
              value={draft.lifecycleTimeoutSec}
              onChange={(e) =>
                setDraft({ ...draft, lifecycleTimeoutSec: Number(e.target.value) })
              }
              className="w-20 px-2 py-1 rounded bg-slate-950 border border-white/10 font-mono text-white text-center"
            />
          </label>
        </div>
      </div>

      {/* Dual Remote VM Editors */}
      <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
        <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
          <div className="flex items-center justify-between">
            <div className="text-xs font-semibold text-emerald-300 flex items-center gap-1.5">
              <TerminalSquare className="w-4 h-4" />
              远端 Colab VM 开机命令 (Bash)
            </div>
            {presets[0] && (
              <button
                onClick={() => setStartup(presets[0].startupCommand)}
                className="inline-flex items-center gap-1 text-[11px] text-slate-400 hover:text-white"
              >
                <RotateCcw className="w-3 h-3" /> 载入默认
              </button>
            )}
          </div>
          <textarea
            rows={11}
            value={currentStartup}
            onChange={(e) => setStartup(e.target.value)}
            placeholder={
              scopeAccountId === "__global__"
                ? "输入开机后在 Colab VM 上执行的 Bash 脚本..."
                : "留空将自动继承全局默认开机命令"
            }
            className="w-full p-3 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-slate-100 leading-relaxed focus:outline-none focus:border-emerald-500/50"
          />
        </div>

        <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-2.5">
          <div className="flex items-center justify-between">
            <div className="text-xs font-semibold text-rose-300 flex items-center gap-1.5">
              <TerminalSquare className="w-4 h-4" />
              远端 Colab VM 关机命令 (Bash)
            </div>
            {presets[0] && (
              <button
                onClick={() => setShutdown(presets[0].shutdownCommand)}
                className="inline-flex items-center gap-1 text-[11px] text-slate-400 hover:text-white"
              >
                <RotateCcw className="w-3 h-3" /> 载入默认
              </button>
            )}
          </div>
          <textarea
            rows={11}
            value={currentShutdown}
            onChange={(e) => setShutdown(e.target.value)}
            placeholder={
              scopeAccountId === "__global__"
                ? "输入停机前在 Colab VM 上执行的 Bash 备份/刷盘脚本..."
                : "留空将自动继承全局默认关机命令"
            }
            className="w-full p-3 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-slate-100 leading-relaxed focus:outline-none focus:border-rose-500/50"
          />
        </div>
      </div>

      {/* Local Host Companion Hooks */}
      <div className="rounded-xl bg-[#121722] border border-cyan-500/25 p-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div className="text-xs font-semibold text-cyan-300 flex items-center gap-1.5">
              <Laptop className="w-4 h-4" />
              本机双端联动命令（macOS / Linux Bash / Windows PowerShell）
            </div>
            <p className="text-[11px] text-slate-400 mt-0.5">
              在开机/关机流程中自动联动本机脚本（如 <code className="text-cyan-300">sync_toonflow_drive.sh push / wait-local / pull</code>）。若开机前置输出含 <code className="text-emerald-300">SYNC_MARKER=...</code>，后端会自动用当前账号轮询远端 DriveFS 确认最新文件落盘后再执行恢复（主/副号共享快捷方式通用）；关机自动注入 <code className="text-amber-300">$COLAB_BACKUP_MARKER</code>、<code className="text-amber-300">$COLAB_SESSION</code>。
            </p>
          </div>
          <label className="inline-flex items-center gap-2 text-xs text-slate-200 cursor-pointer">
            <input
              type="checkbox"
              checked={draft.enableLocalHooks}
              onChange={(e) =>
                setDraft({ ...draft, enableLocalHooks: e.target.checked })
              }
              className="accent-cyan-400"
            />
            启用本机双端联动钩子
          </label>
        </div>

        <div className="grid grid-cols-1 lg:grid-cols-3 gap-3.5">
          <div className="space-y-1.5">
            <div className="flex items-center justify-between text-[11px]">
              <span className="text-emerald-300 font-medium">1. 本机开机前置命令 (Push)</span>
              <button
                onClick={() => handleTestLocalHook("本机开机推送", draft.localPreBootCommand)}
                disabled={testing !== null}
                className="text-cyan-300 hover:text-cyan-200"
              >
                试跑
              </button>
            </div>
            <textarea
              rows={5}
              value={draft.localPreBootCommand}
              onChange={(e) =>
                setDraft({ ...draft, localPreBootCommand: e.target.value })
              }
              placeholder="例如：sync_toonflow_drive.sh push"
              className="w-full p-2.5 rounded-lg bg-slate-950 border border-white/10 text-[11px] font-mono text-slate-200"
            />
          </div>

          <div className="space-y-1.5">
            <div className="flex items-center justify-between text-[11px]">
              <span className="text-amber-300 font-medium">2. 停机前落盘核验 (Wait-Local)</span>
              <button
                onClick={() => handleTestLocalHook("本机落盘核验", draft.localBeforeStopCommand)}
                disabled={testing !== null}
                className="text-cyan-300 hover:text-cyan-200"
              >
                试跑
              </button>
            </div>
            <textarea
              rows={5}
              value={draft.localBeforeStopCommand}
              onChange={(e) =>
                setDraft({ ...draft, localBeforeStopCommand: e.target.value })
              }
              placeholder="在 colab stop 之前校验 BACKUP_MARKER"
              className="w-full p-2.5 rounded-lg bg-slate-950 border border-white/10 text-[11px] font-mono text-slate-200"
            />
          </div>

          <div className="space-y-1.5">
            <div className="flex items-center justify-between text-[11px]">
              <span className="text-cyan-300 font-medium">3. 停机后回拉本机 (Pull)</span>
              <button
                onClick={() => handleTestLocalHook("本机回拉同步", draft.localAfterStopCommand)}
                disabled={testing !== null}
                className="text-cyan-300 hover:text-cyan-200"
              >
                试跑
              </button>
            </div>
            <textarea
              rows={5}
              value={draft.localAfterStopCommand}
              onChange={(e) =>
                setDraft({ ...draft, localAfterStopCommand: e.target.value })
              }
              placeholder="停机后将 Drive 最新数据拉回本机项目"
              className="w-full p-2.5 rounded-lg bg-slate-950 border border-white/10 text-[11px] font-mono text-slate-200"
            />
          </div>
        </div>
      </div>

      {/* Live Test Sandbox */}
      <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="text-xs font-semibold text-white">
            远端 VM 在线试跑测试（不会真的关闭 VM）
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <select
              value={selectedSession ? `${selectedSession.accountId}::${selectedSession.name}` : ""}
              onChange={(e) => setTestSessionKey(e.target.value)}
              className="px-3 py-1.5 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
            >
              {sessions.length === 0 ? (
                <option value="">暂无运行中实例</option>
              ) : (
                sessions.map((s) => (
                  <option key={`${s.accountId}::${s.name}`} value={`${s.accountId}::${s.name}`}>
                    {s.name} ({s.hardware})
                  </option>
                ))
              )}
            </select>
            <button
              onClick={() => handleTestRun("startup")}
              disabled={!selectedSession || testing !== null}
              className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-500/20 text-emerald-300 border border-emerald-500/35 hover:bg-emerald-500/30 disabled:opacity-45"
            >
              <Play className="w-3 h-3" />
              {testing === "startup" ? "试跑中..." : "试跑开机命令"}
            </button>
            <button
              onClick={() => handleTestRun("shutdown")}
              disabled={!selectedSession || testing !== null}
              className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-rose-500/20 text-rose-300 border border-rose-500/35 hover:bg-rose-500/30 disabled:opacity-45"
            >
              <Play className="w-3 h-3" />
              {testing === "shutdown" ? "试跑中..." : "试跑关机命令"}
            </button>
          </div>
        </div>

        {testResult && (
          <div className="rounded-lg bg-slate-950 border border-white/8 p-3 space-y-1">
            <div className="text-[11px] font-mono text-slate-400">
              Exit Code:{" "}
              <b className={testResult.exitCode === 0 ? "text-emerald-400" : "text-rose-400"}>
                {testResult.exitCode}
              </b>{" "}
              · 耗时 {testResult.durationMs} ms
            </div>
            <pre className="text-[11px] font-mono text-slate-200 whitespace-pre-wrap max-h-56 overflow-y-auto">
              {testResult.stdout || testResult.stderr || "(无输出)"}
            </pre>
          </div>
        )}
      </div>
    </div>
  );
};
