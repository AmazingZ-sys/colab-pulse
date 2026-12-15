import React, { useEffect, useState } from "react";
import {
  Activity,
  ArrowUpCircle,
  CheckCircle2,
  Download,
  ExternalLink,
  Globe,
  Loader2,
  RefreshCw,
  Save,
  ShieldCheck,
  Sparkles,
  Trash2,
  Wrench,
  XCircle,
} from "lucide-react";
import { Sparkline } from "../components/Sparkline";
import { api, formatBytes, formatDuration, formatShortTime } from "../lib/api";
import type {
  AppConfig,
  AppDiagnostics,
  AppVersionInfo,
  CliEnvironmentInfo,
  LogEntry,
  ProxyMode,
  UpdateCheckResult,
  UpdateProgressEvent,
} from "../types/colab";

interface SettingsDiagnosticsPageProps {
  config: AppConfig | null;
  envInfo: CliEnvironmentInfo | null;
  envLoading?: boolean;
  versionInfo: AppVersionInfo | null;
  updateInfo: UpdateCheckResult | null;
  updateProgress: UpdateProgressEvent | null;
  diagnostics: AppDiagnostics | null;
  memHistory: number[];
  logs: LogEntry[];
  onSaveConfig: (cfg: AppConfig) => Promise<void>;
  onRefreshEnv: () => Promise<void>;
  onRefreshDiag: () => Promise<void>;
  onCheckUpdates: (silent?: boolean, includePre?: boolean) => Promise<UpdateCheckResult | null>;
  onClearLogs: () => Promise<void>;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
}

export const SettingsDiagnosticsPage: React.FC<SettingsDiagnosticsPageProps> = ({
  config,
  envInfo,
  envLoading = false,
  versionInfo,
  updateInfo,
  updateProgress,
  diagnostics,
  memHistory,
  logs,
  onSaveConfig,
  onRefreshEnv,
  onRefreshDiag,
  onCheckUpdates,
  onClearLogs,
  onToast,
}) => {
  const [draft, setDraft] = useState<AppConfig | null>(config);
  const [installingCli, setInstallingCli] = useState(false);
  const [installOutput, setInstallOutput] = useState<string | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [saving, setSaving] = useState(false);
  const [logFilter, setLogFilter] = useState<string>("all");

  useEffect(() => {
    setDraft(config);
  }, [config]);

  const handleSave = async () => {
    if (!draft) return;
    setSaving(true);
    try {
      await onSaveConfig(draft);
      await onRefreshEnv();
      onToast("success", "系统、代理与更新设置已保存");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setSaving(false);
    }
  };

  const handleInstallCli = async () => {
    setInstallingCli(true);
    setInstallOutput(null);
    try {
      const res = await api.installColabCli();
      setInstallOutput(`${res.stdout}\n${res.stderr}`.trim());
      await onRefreshEnv();
      onToast(
        res.exitCode === 0 ? "success" : "error",
        res.exitCode === 0 ? "Google Colab CLI 安装/升级成功" : "安装失败，请查看输出日志"
      );
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setInstallingCli(false);
    }
  };

  const handleManualCheckUpdate = async () => {
    setCheckingUpdate(true);
    try {
      await onCheckUpdates(false, draft?.includePrereleases ?? false);
    } finally {
      setCheckingUpdate(false);
    }
  };

  const handleInstallAutoUpdate = async () => {
    setInstallingUpdate(true);
    try {
      await api.installAppUpdate();
    } catch (e) {
      onToast("error", String(e));
      setInstallingUpdate(false);
    }
  };

  const handleIgnoreVersion = async (ver: string) => {
    try {
      await api.ignoreAppUpdate(ver);
      if (draft) {
        await onSaveConfig({ ...draft, ignoredUpdateVersion: ver });
      }
      onToast("info", `已忽略版本 v${ver} 的提醒`);
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleTrimMemory = async () => {
    try {
      await api.trimAppMemory();
      await onRefreshDiag();
      onToast("success", "已收缩环形缓冲区与历史缓存");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const filteredLogs = logs
    .filter((l) => logFilter === "all" || l.level === logFilter)
    .slice()
    .reverse();

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold text-white tracking-tight">
            环境配置、版本自动更新 & 防内存泄露诊断
          </h1>
          <p className="text-xs text-slate-400 mt-1">
            统一管理三端版本更新、底层 `colab` CLI、代理配置以及进程内存 / Tokio 任务 / 环形缓冲区监控
          </p>
        </div>
        <button
          onClick={handleSave}
          disabled={saving || !draft}
          className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110 disabled:opacity-50"
        >
          <Save className="w-3.5 h-3.5" />
          保存设置
        </button>
      </div>

      {/* Version Management & Auto-Update Card */}
      <div className="rounded-xl bg-[#121722] border border-amber-500/25 p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="w-10 h-10 rounded-xl bg-amber-500/15 border border-amber-500/30 flex items-center justify-center text-amber-400">
              <Sparkles className="w-5 h-5" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold text-white">版本管理 & 自动更新</h2>
                <span className="px-2 py-0.5 rounded-md bg-amber-500/15 text-amber-300 text-[11px] font-mono font-semibold">
                  {versionInfo ? `v${versionInfo.version}` : "--"}
                </span>
                <span className="text-[11px] font-mono text-slate-500">
                  {versionInfo ? `${versionInfo.platform} / ${versionInfo.arch}` : ""}
                </span>
              </div>
              <p className="text-[11px] text-slate-400 mt-0.5">
                优先通过 Tauri 签名更新源（`latest.json`）应用内自动下载校验并重启；若尚未签名则自动回退 GitHub Releases 提供对应平台安装包下载
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {versionInfo && (
              <button
                onClick={() => api.openExternalUrl(versionInfo.releasesUrl)}
                className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs bg-slate-800 text-slate-200 border border-white/10 hover:bg-slate-700"
              >
                <ExternalLink className="w-3.5 h-3.5" /> GitHub Releases
              </button>
            )}
            <button
              onClick={handleManualCheckUpdate}
              disabled={checkingUpdate}
              className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110 disabled:opacity-50"
            >
              <RefreshCw className={`w-3.5 h-3.5 ${checkingUpdate ? "animate-spin" : ""}`} />
              {checkingUpdate ? "检查中..." : "立即检查更新"}
            </button>
          </div>
        </div>

        {draft && (
          <div className="flex flex-wrap items-center gap-5 text-xs text-slate-300 pt-1">
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.autoCheckUpdates}
                onChange={(e) =>
                  setDraft({ ...draft, autoCheckUpdates: e.target.checked })
                }
                className="accent-amber-500"
              />
              启动应用时自动检查新版本
            </label>
            <label className="inline-flex items-center gap-1.5 cursor-pointer">
              <input
                type="checkbox"
                checked={draft.includePrereleases}
                onChange={(e) =>
                  setDraft({ ...draft, includePrereleases: e.target.checked })
                }
                className="accent-amber-500"
              />
              包含 Pre-release 预览版本
            </label>
            {draft.ignoredUpdateVersion && (
              <button
                onClick={() => setDraft({ ...draft, ignoredUpdateVersion: null })}
                className="text-[11px] text-amber-300 hover:underline"
              >
                已忽略 v{draft.ignoredUpdateVersion}（点击恢复提醒）
              </button>
            )}
          </div>
        )}

        {/* Update Result Panel */}
        {updateInfo && (
          <div
            className={`rounded-xl p-4 border space-y-3 ${
              updateInfo.hasUpdate
                ? "bg-emerald-500/10 border-emerald-500/35"
                : "bg-slate-950/60 border-white/8"
            }`}
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-xs">
                {updateInfo.hasUpdate ? (
                  <ArrowUpCircle className="w-4 h-4 text-emerald-400" />
                ) : (
                  <CheckCircle2 className="w-4 h-4 text-cyan-400" />
                )}
                <span className="font-semibold text-white">
                  {updateInfo.hasUpdate
                    ? `发现新版本 v${updateInfo.latestVersion}（当前 v${updateInfo.currentVersion}）`
                    : `当前已是最新版本 v${updateInfo.currentVersion}`}
                </span>
                <span className="text-[10px] font-mono text-slate-400">
                  检测时间: {formatShortTime(updateInfo.checkedAt)}
                </span>
              </div>

              {updateInfo.hasUpdate && (
                <div className="flex items-center gap-2">
                  {updateInfo.canAutoInstall && (
                    <button
                      onClick={handleInstallAutoUpdate}
                      disabled={installingUpdate}
                      className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-emerald-500 text-slate-950 hover:brightness-110 disabled:opacity-50"
                    >
                      <Download className="w-3.5 h-3.5" />
                      {installingUpdate ? "正在下载并安装..." : "立即自动更新并重启"}
                    </button>
                  )}
                  <button
                    onClick={() => api.openExternalUrl(updateInfo.releaseUrl)}
                    className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs bg-slate-800 text-cyan-300 hover:bg-slate-700"
                  >
                    <ExternalLink className="w-3 h-3" /> 打开 Release
                  </button>
                  <button
                    onClick={() => handleIgnoreVersion(updateInfo.latestVersion)}
                    className="px-2.5 py-1.5 rounded-lg text-xs text-slate-400 hover:text-white"
                  >
                    忽略此版本
                  </button>
                </div>
              )}
            </div>

            {updateProgress && (
              <div className="space-y-1.5">
                <div className="flex items-center justify-between text-[11px] font-mono text-emerald-300">
                  <span>{updateProgress.message}</span>
                  <span>
                    {formatBytes(updateProgress.downloadedBytes)}
                    {updateProgress.totalBytes
                      ? ` / ${formatBytes(updateProgress.totalBytes)}`
                      : ""}
                    {updateProgress.percent != null
                      ? ` (${updateProgress.percent.toFixed(1)}%)`
                      : ""}
                  </span>
                </div>
                <div className="h-2 rounded-full bg-slate-900 overflow-hidden">
                  <div
                    className="h-full bg-gradient-to-r from-emerald-400 to-cyan-400 transition-all"
                    style={{ width: `${Math.min(100, updateProgress.percent ?? 15)}%` }}
                  />
                </div>
              </div>
            )}

            {updateInfo.releaseNotes && (
              <pre className="text-[11px] font-mono text-slate-300 bg-black/30 rounded-lg p-3 max-h-36 overflow-y-auto whitespace-pre-wrap border border-white/5">
                {updateInfo.releaseNotes}
              </pre>
            )}

            {updateInfo.hasUpdate && updateInfo.assets.length > 0 && (
              <div className="space-y-1.5">
                <div className="text-[11px] text-slate-400">各平台安装包直链：</div>
                <div className="flex flex-wrap gap-2">
                  {updateInfo.assets.slice(0, 8).map((a) => (
                    <button
                      key={a.name}
                      onClick={() => api.openExternalUrl(a.downloadUrl)}
                      className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-[11px] font-mono border transition ${
                        a.recommended
                          ? "bg-amber-500/20 border-amber-500/45 text-amber-200 font-semibold"
                          : "bg-slate-900/80 border-white/10 text-slate-300 hover:bg-slate-800"
                      }`}
                    >
                      <Download className="w-3 h-3" />
                      {a.recommended ? "[推荐] " : ""}
                      {a.name} ({formatBytes(a.sizeBytes)})
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
      </div>

      {/* Environment & Proxy Grid */}
      <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
        {/* CLI Environment */}
        <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-3.5">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold text-white flex items-center gap-2">
              <Wrench className="w-4 h-4 text-amber-400" />
              底层 Colab CLI & SSH 环境
            </h2>
            <div className="flex items-center gap-1.5">
              <button
                onClick={onRefreshEnv}
                disabled={envLoading}
                className="p-1.5 rounded-lg bg-slate-800 text-slate-300 hover:bg-slate-700 disabled:opacity-50"
              >
                <RefreshCw className={`w-3.5 h-3.5 ${envLoading ? "animate-spin" : ""}`} />
              </button>
              <button
                onClick={handleInstallCli}
                disabled={installingCli}
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-amber-500/20 text-amber-300 border border-amber-500/35 hover:bg-amber-500/30 disabled:opacity-50"
              >
                <Download className="w-3.5 h-3.5" />
                {installingCli ? "安装中..." : "一键安装/升级 CLI"}
              </button>
            </div>
          </div>

          <div className="space-y-2 text-xs font-mono">
            <div className="flex items-center justify-between bg-slate-950/60 px-3 py-2 rounded-lg border border-white/5">
              <span className="text-slate-400">Colab CLI</span>
              <span className="flex items-center gap-1.5">
                {envLoading && !envInfo ? (
                  <>
                    <Loader2 className="w-3.5 h-3.5 animate-spin text-amber-400" />
                    <span className="text-slate-400">检测中...</span>
                  </>
                ) : envInfo?.colabFound ? (
                  <>
                    <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400" />
                    <span className="text-emerald-300">v{envInfo.colabVersion ?? "?"}</span>
                  </>
                ) : (
                  <>
                    <XCircle className="w-3.5 h-3.5 text-rose-400" />
                    <span className="text-rose-300">未检测到</span>
                  </>
                )}
              </span>
            </div>
            <div className="text-[11px] text-slate-500 px-1 truncate">
              路径: {envInfo?.colabPath ?? "自动搜索 PATH 与 ~/.local/bin"}
            </div>

            <div className="flex items-center justify-between bg-slate-950/60 px-3 py-2 rounded-lg border border-white/5">
              <span className="text-slate-400">OpenSSH (`ssh` / `ssh-keygen`)</span>
              {envLoading && !envInfo ? (
                <span className="text-slate-400">检测中...</span>
              ) : (
                <span
                  className={
                    envInfo?.sshFound && envInfo?.sshKeygenFound
                      ? "text-emerald-300"
                      : "text-rose-300"
                  }
                >
                  {envInfo?.sshFound && envInfo?.sshKeygenFound ? "✓ 已就绪" : "缺失组件"}
                </span>
              )}
            </div>

            <div className="flex items-center justify-between bg-slate-950/60 px-3 py-2 rounded-lg border border-white/5">
              <span className="text-slate-400">运行平台 / 架构</span>
              <span className="text-cyan-300">
                {envInfo?.osPlatform ?? "--"} / {envInfo?.osArch ?? "--"}
              </span>
            </div>
          </div>

          {draft && (
            <div>
              <label className="block text-[11px] text-slate-400 mb-1">
                自定义 `colab` 可执行文件路径（留空则自动探测）
              </label>
              <input
                value={draft.colabBinOverride ?? ""}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    colabBinOverride: e.target.value.trim() || null,
                  })
                }
                placeholder="例如 /Users/you/.local/bin/colab 或 C:\...\colab.exe"
                className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
              />
            </div>
          )}

          {installOutput && (
            <pre className="text-[10px] font-mono text-slate-300 bg-slate-950 p-2.5 rounded-lg max-h-32 overflow-y-auto whitespace-pre-wrap border border-white/6">
              {installOutput}
            </pre>
          )}
        </div>

        {/* Network Proxy Settings */}
        <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-3.5">
          <h2 className="text-sm font-semibold text-white flex items-center gap-2">
            <Globe className="w-4 h-4 text-cyan-400" />
            网络代理配置（解决 TUN / Clash TLS 握手与回环冲突）
          </h2>

          <div className="text-xs space-y-2">
            <div className="flex items-center justify-between bg-slate-950/60 px-3 py-2 rounded-lg border border-white/5 font-mono">
              <span className="text-slate-400">自动探测代理</span>
              <span className="text-cyan-300">{envInfo?.detectedProxy ?? "直连 (无代理)"}</span>
            </div>
            <div className="flex items-center justify-between bg-slate-950/60 px-3 py-2 rounded-lg border border-white/5 font-mono">
              <span className="text-slate-400">当前生效代理</span>
              <span className="text-emerald-300">{envInfo?.effectiveProxy ?? "直连"}</span>
            </div>
          </div>

          {draft && (
            <div className="space-y-3 text-xs">
              <div>
                <label className="block text-[11px] text-slate-400 mb-1">代理模式</label>
                <select
                  value={draft.proxyMode}
                  onChange={(e) =>
                    setDraft({ ...draft, proxyMode: e.target.value as ProxyMode })
                  }
                  className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-white"
                >
                  <option value="auto">自动探测系统代理 / 常用本地端口 (推荐)</option>
                  <option value="custom">自定义代理地址</option>
                  <option value="none">强制直连 (不使用代理)</option>
                </select>
              </div>
              {draft.proxyMode === "custom" && (
                <div>
                  <label className="block text-[11px] text-slate-400 mb-1">
                    自定义代理 URL
                  </label>
                  <input
                    value={draft.customProxyUrl}
                    onChange={(e) =>
                      setDraft({ ...draft, customProxyUrl: e.target.value })
                    }
                    placeholder="http://127.0.0.1:7890"
                    className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                  />
                </div>
              )}
              <p className="text-[11px] text-slate-500 leading-relaxed">
                所有子进程均自动注入 <code className="text-slate-300">NO_PROXY=127.0.0.1,localhost,::1</code>，保证 SSH 本地端口转发不被代理劫持。
              </p>
            </div>
          )}
        </div>
      </div>

      {/* Anti-Memory-Leak Live Diagnostics */}
      <div className="rounded-xl bg-[#121722] border border-emerald-500/25 p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="text-sm font-semibold text-white flex items-center gap-2">
              <ShieldCheck className="w-4 h-4 text-emerald-400" />
              防内存泄露 & 资源健康实时诊断
            </h2>
            <p className="text-[11px] text-slate-400 mt-0.5">
              所有后台任务纳入 TaskRegistry 取消令牌托管，子进程按进程组 (`killpg` / `taskkill /T`) 强回收，日志与监控数据采用固定容量环形缓冲区
            </p>
          </div>
          <div className="flex items-center gap-2">
            <button
              onClick={onRefreshDiag}
              className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs bg-slate-800 text-slate-200 hover:bg-slate-700"
            >
              <RefreshCw className="w-3.5 h-3.5" /> 刷新采样
            </button>
            <button
              onClick={handleTrimMemory}
              className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-500/20 text-emerald-300 border border-emerald-500/35 hover:bg-emerald-500/30"
            >
              <Activity className="w-3.5 h-3.5" /> 立即收缩缓存
            </button>
          </div>
        </div>

        <div className="grid grid-cols-2 lg:grid-cols-5 gap-3 text-xs font-mono">
          <div className="rounded-lg bg-slate-950/60 border border-white/6 p-3">
            <div className="text-[10px] text-slate-500">主进程 RSS 内存</div>
            <div className="text-lg font-bold text-emerald-400 mt-1">
              {diagnostics ? `${diagnostics.memoryRssMb.toFixed(1)} MB` : "--"}
            </div>
            <div className="text-[10px] text-slate-500">
              PID {diagnostics?.processPid ?? "--"}
            </div>
          </div>

          <div className="rounded-lg bg-slate-950/60 border border-white/6 p-3">
            <div className="text-[10px] text-slate-500">活跃 Tokio 任务</div>
            <div className="text-lg font-bold text-cyan-400 mt-1">
              {diagnostics?.activeTasksCount ?? 0}
            </div>
            <div className="text-[10px] text-slate-500">全部带取消令牌</div>
          </div>

          <div className="rounded-lg bg-slate-950/60 border border-white/6 p-3">
            <div className="text-[10px] text-slate-500">托管子进程 PID</div>
            <div className="text-lg font-bold text-amber-300 mt-1">
              {diagnostics?.activeChildPids.length ?? 0}
            </div>
            <div className="text-[10px] text-slate-500 truncate">
              {diagnostics?.activeChildPids.length
                ? diagnostics.activeChildPids.join(", ")
                : "0 残留子进程"}
            </div>
          </div>

          <div className="rounded-lg bg-slate-950/60 border border-white/6 p-3">
            <div className="text-[10px] text-slate-500">日志环形缓冲</div>
            <div className="text-lg font-bold text-slate-200 mt-1">
              {diagnostics?.globalLogsLen ?? 0} / {diagnostics?.globalLogsCap ?? 500}
            </div>
            <div className="text-[10px] text-slate-500">硬上限防增长</div>
          </div>

          <div className="rounded-lg bg-slate-950/60 border border-white/6 p-3">
            <div className="text-[10px] text-slate-500">运行时长 / 采样帧</div>
            <div className="text-lg font-bold text-violet-300 mt-1">
              {formatDuration(diagnostics?.uptimeSeconds)}
            </div>
            <div className="text-[10px] text-slate-500">
              监控帧: {diagnostics?.telemetryTotalSamples ?? 0}
            </div>
          </div>
        </div>

        <div>
          <div className="text-[11px] text-slate-400 mb-1.5">
            主进程 RSS 内存趋势曲线（稳定平直即表示无内存泄露）
          </div>
          <Sparkline
            data={memHistory}
            height={52}
            stroke="#10b981"
            fillStart="#10b981"
            unit=" MB"
          />
        </div>

        {diagnostics && diagnostics.activeTasks.length > 0 && (
          <div className="rounded-lg bg-slate-950/60 border border-white/6 p-3">
            <div className="text-[11px] text-slate-400 mb-1.5">当前活跃后台任务清单</div>
            <div className="space-y-1 text-[11px] font-mono">
              {diagnostics.activeTasks.map((t) => (
                <div key={t.key} className="flex items-center justify-between text-slate-300">
                  <span>
                    <b className="text-cyan-300">{t.key}</b> · {t.label}
                  </span>
                  <span className="text-slate-500">{formatShortTime(t.startedAt)}</span>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* Global Bounded System Logs */}
      <div className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="text-xs font-semibold text-white">
            全局事件日志（最多保留 500 条）
          </div>
          <div className="flex items-center gap-2">
            <select
              value={logFilter}
              onChange={(e) => setLogFilter(e.target.value)}
              className="px-2.5 py-1 rounded-lg bg-slate-950 border border-white/10 text-xs text-slate-200"
            >
              <option value="all">全部级别</option>
              <option value="info">INFO</option>
              <option value="success">SUCCESS</option>
              <option value="warn">WARN</option>
              <option value="error">ERROR</option>
            </select>
            <button
              onClick={onClearLogs}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs bg-slate-800 text-slate-300 hover:text-rose-300"
            >
              <Trash2 className="w-3 h-3" /> 清空
            </button>
          </div>
        </div>

        <div className="rounded-lg bg-slate-950 border border-white/6 p-3 max-h-64 overflow-y-auto space-y-1 text-[11px] font-mono">
          {filteredLogs.length === 0 ? (
            <div className="text-slate-500 text-center py-6">暂无日志记录</div>
          ) : (
            filteredLogs.map((l) => (
              <div key={l.id} className="flex items-start gap-2">
                <span className="text-slate-500 shrink-0">
                  {formatShortTime(l.timestamp)}
                </span>
                <span
                  className={`uppercase px-1.5 rounded text-[10px] shrink-0 ${
                    l.level === "error"
                      ? "bg-rose-500/20 text-rose-300"
                      : l.level === "warn"
                      ? "bg-amber-500/20 text-amber-300"
                      : l.level === "success"
                      ? "bg-emerald-500/20 text-emerald-300"
                      : "bg-slate-800 text-cyan-300"
                  }`}
                >
                  {l.source}
                </span>
                <span className="text-slate-200 break-all">{l.message}</span>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
