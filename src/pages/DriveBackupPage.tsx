import React, { useMemo, useState } from "react";
import {
  ArrowDownToLine,
  ArrowUpFromLine,
  CheckCircle2,
  Cloud,
  ExternalLink,
  FolderSync,
  HardDriveUpload,
  Plus,
  RefreshCw,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { Sparkline } from "../components/Sparkline";
import { api, formatBytes, formatDuration, formatShortTime } from "../lib/api";
import type {
  BackupProfile,
  ColabSession,
  DriveMountState,
  TransferDirection,
  TransferJobState,
  TransferMode,
} from "../types/colab";

interface DriveBackupPageProps {
  sessions: ColabSession[];
  mounts: DriveMountState[];
  profiles: BackupProfile[];
  jobs: TransferJobState[];
  onRefreshProfiles: () => Promise<void>;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
}

export const DriveBackupPage: React.FC<DriveBackupPageProps> = ({
  sessions,
  mounts,
  profiles,
  jobs,
  onRefreshProfiles,
  onToast,
}) => {
  const [selectedSessionKey, setSelectedSessionKey] = useState<string>("");
  const [mountPath, setMountPath] = useState("/content/drive");
  const [mounting, setMounting] = useState(false);
  const [checkingDrive, setCheckingDrive] = useState(false);
  const [driveStatusText, setDriveStatusText] = useState<string | null>(null);

  // Profile editor modal
  const [editingProfile, setEditingProfile] = useState<BackupProfile | null>(null);
  const [excludeText, setExcludeText] = useState("");
  const [startingTransferId, setStartingTransferId] = useState<string | null>(null);

  const activeSession = useMemo(() => {
    if (!sessions.length) return null;
    return (
      sessions.find((s) => `${s.accountId}::${s.name}` === selectedSessionKey) ??
      sessions[0]
    );
  }, [sessions, selectedSessionKey]);

  const handleCheckDrive = async () => {
    if (!activeSession) return;
    setCheckingDrive(true);
    try {
      const ok = await api.checkSessionDriveStatus(
        activeSession.accountId,
        activeSession.name,
        mountPath
      );
      setDriveStatusText(
        ok
          ? `✅ 已挂载 (${mountPath}/MyDrive 可读写)`
          : `⚠️ 尚未挂载 (${mountPath}/MyDrive 不存在)`
      );
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setCheckingDrive(false);
    }
  };

  const handleAutoMount = async () => {
    if (!activeSession) {
      onToast("error", "当前没有运行中的 Colab 实例");
      return;
    }
    setMounting(true);
    try {
      await api.mountGoogleDrive(activeSession.accountId, activeSession.name, mountPath);
      onToast("info", "已启动 Google Drive 自动挂载流程，请留意浏览器授权弹窗");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setMounting(false);
    }
  };

  const handleConfirmMount = async (mountId: string) => {
    try {
      await api.confirmDriveMountAuth(mountId);
      onToast("info", "已发送继续挂载信号...");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleCancelMount = async (mountId: string) => {
    try {
      await api.cancelDriveMountTask(mountId);
      onToast("info", "已取消挂载任务");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const openNewProfile = () => {
    const p: BackupProfile = {
      id: "",
      name: "新建备份方案",
      vmPath: "/content/workspace",
      drivePath: "/content/drive/MyDrive/ColabPulse_Backups/custom",
      mode: "incremental",
      excludePatterns: ["__pycache__", "*.tmp", "*.pyc"],
      verifyDriveFlush: true,
      customBackupScript: "",
      customRestoreScript: "",
    };
    setExcludeText(p.excludePatterns.join(", "));
    setEditingProfile(p);
  };

  const openEditProfile = (p: BackupProfile) => {
    setExcludeText(p.excludePatterns.join(", "));
    setEditingProfile({ ...p });
  };

  const handleSaveProfile = async () => {
    if (!editingProfile) return;
    try {
      const patterns = excludeText
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      await api.saveBackupProfile({
        ...editingProfile,
        excludePatterns: patterns,
      });
      await onRefreshProfiles();
      setEditingProfile(null);
      onToast("success", "备份/恢复方案已保存");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleDeleteProfile = async (id: string) => {
    if (!window.confirm("确定删除此备份方案？")) return;
    try {
      await api.deleteBackupProfile(id);
      await onRefreshProfiles();
      onToast("info", "已删除方案");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleStartTransfer = async (profileId: string, direction: TransferDirection) => {
    if (!activeSession) {
      onToast("error", "请先启动一个 Colab 实例并挂载 Google Drive");
      return;
    }
    setStartingTransferId(`${profileId}:${direction}`);
    try {
      await api.startTransferJob(
        activeSession.accountId,
        activeSession.name,
        profileId,
        direction
      );
      onToast(
        "info",
        direction === "backup" ? "已启动后台备份任务，实时监控进度中..." : "已启动后台恢复任务，实时监控进度中..."
      );
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setStartingTransferId(null);
    }
  };

  const handleCancelTransfer = async (jobId: string) => {
    try {
      await api.cancelTransferJob(jobId);
      onToast("info", "已请求取消传输任务");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const phaseLabel: Record<string, string> = {
    queued: "排队启动中",
    scanning: "正在扫描目录与总大小",
    transferring: "传输同步中",
    verifying: "校验完整性",
    syncing_drivefs: "刷新 DriveFS 云端落盘",
    completed: "已完成",
    failed: "失败",
    cancelled: "已取消",
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold text-white tracking-tight">
            Google Drive 自动挂载 & 备份恢复进度监控
          </h1>
          <p className="text-xs text-slate-400 mt-1">
            自动打开浏览器授权并后台轮询检测授权状态（授权完成自动续跑挂载），内置脱离内核的后台文件传输与实时速率/ETA 监控
          </p>
        </div>

        {/* Target Session Picker */}
        <div className="flex items-center gap-2">
          <span className="text-xs text-slate-400">目标实例:</span>
          <select
            value={activeSession ? `${activeSession.accountId}::${activeSession.name}` : ""}
            onChange={(e) => {
              setSelectedSessionKey(e.target.value);
              setDriveStatusText(null);
            }}
            className="px-3 py-2 rounded-lg bg-[#121722] border border-white/12 text-xs font-mono text-white"
          >
            {sessions.length === 0 ? (
              <option value="">暂无运行中实例</option>
            ) : (
              sessions.map((s) => (
                <option key={`${s.accountId}::${s.name}`} value={`${s.accountId}::${s.name}`}>
                  {s.name} ({s.hardware}) - {s.accountEmail}
                </option>
              ))
            )}
          </select>
        </div>
      </div>

      {/* Section 1: Auto Google Drive Mount */}
      <div className="rounded-2xl bg-[#121722] border border-violet-500/25 p-5 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="w-9 h-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-400">
              <Cloud className="w-5 h-5" />
            </div>
            <div>
              <h2 className="text-sm font-semibold text-white">一键自动挂载 Google Drive</h2>
              <p className="text-[11px] text-slate-400">
                底层调用 `colab drivemount`：若需授权会自动弹出浏览器并每 2.5 秒自动探测授权结果，无需回终端按回车
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <input
              value={mountPath}
              onChange={(e) => setMountPath(e.target.value)}
              className="w-36 px-2.5 py-1.5 rounded-lg bg-slate-950 border border-white/10 text-xs font-mono text-white"
              placeholder="/content/drive"
            />
            <button
              onClick={handleCheckDrive}
              disabled={!activeSession || checkingDrive}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs bg-slate-800 text-slate-200 border border-white/10 hover:bg-slate-700 disabled:opacity-50"
            >
              <RefreshCw className={`w-3.5 h-3.5 ${checkingDrive ? "animate-spin" : ""}`} />
              检查状态
            </button>
            <button
              onClick={handleAutoMount}
              disabled={!activeSession || mounting}
              className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-violet-500 text-white hover:bg-violet-400 disabled:opacity-50"
            >
              <HardDriveUpload className="w-3.5 h-3.5" />
              {mounting ? "正在启动..." : "自动授权并挂载 Drive"}
            </button>
          </div>
        </div>

        {driveStatusText && (
          <div className="text-xs font-mono text-slate-200 bg-slate-950/70 border border-white/8 rounded-lg px-3 py-2">
            {driveStatusText}
          </div>
        )}

        {/* Active / Recent Drive Mount Tasks */}
        {mounts.length > 0 && (
          <div className="space-y-2.5">
            {mounts.slice(0, 4).map((m) => {
              const awaiting = m.status === "awaiting_browser_auth";
              const busy =
                m.status === "checking" ||
                m.status === "starting" ||
                m.status === "awaiting_browser_auth" ||
                m.status === "propagating";
              return (
                <div
                  key={m.mountId}
                  className={`rounded-xl p-3.5 border space-y-2.5 ${
                    awaiting
                      ? "bg-amber-500/10 border-amber-500/40"
                      : m.status === "mounted"
                      ? "bg-emerald-500/10 border-emerald-500/30"
                      : "bg-slate-950/60 border-white/8"
                  }`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <div className="text-xs font-semibold text-white flex items-center gap-2">
                        <span className="font-mono">{m.sessionName}</span>
                        <span className="text-slate-400 font-normal">({m.accountEmail})</span>
                        <span className="text-[10px] px-1.5 py-0.5 rounded bg-white/10 font-mono">
                          {m.status}
                        </span>
                      </div>
                      <div className="text-xs text-slate-300 mt-1">{m.message}</div>
                    </div>

                    <div className="flex items-center gap-2">
                      {m.authUrl && (
                        <button
                          onClick={() => api.openExternalUrl(m.authUrl!)}
                          className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs bg-slate-800 text-cyan-300 hover:bg-slate-700"
                        >
                          <ExternalLink className="w-3 h-3" /> 重新打开授权页
                        </button>
                      )}
                      {awaiting && (
                        <button
                          onClick={() => handleConfirmMount(m.mountId)}
                          className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-500 text-slate-950 hover:brightness-110"
                        >
                          <CheckCircle2 className="w-3.5 h-3.5" />
                          我已完成授权，立即继续
                        </button>
                      )}
                      {busy && (
                        <button
                          onClick={() => handleCancelMount(m.mountId)}
                          className="px-2.5 py-1.5 rounded-lg text-xs bg-rose-500/20 text-rose-300 hover:bg-rose-500/30"
                        >
                          取消
                        </button>
                      )}
                    </div>
                  </div>

                  {awaiting && m.autoPollingAuth && (
                    <div className="text-[11px] text-amber-200 flex items-center gap-2">
                      <RefreshCw className="w-3 h-3 animate-spin text-amber-400" />
                      <span>
                        正在每 2.5s 自动检测 <b>{m.accountEmail}</b> 的浏览器授权状态，点击允许后将自动继续挂载...
                      </span>
                    </div>
                  )}

                  {m.logs.length > 0 && (
                    <div className="text-[10px] font-mono text-slate-400 bg-black/30 rounded-lg p-2 max-h-24 overflow-y-auto space-y-0.5">
                      {m.logs.slice(-6).map((l, i) => (
                        <div key={i} className="truncate">
                          {l}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Section 2: Backup & Restore Profiles */}
      <div className="space-y-3">
        <div className="flex items-center justify-between">
          <h2 className="text-sm font-semibold text-white flex items-center gap-2">
            <FolderSync className="w-4 h-4 text-amber-400" />
            备份与恢复方案
          </h2>
          <button
            onClick={openNewProfile}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-slate-800 text-slate-200 border border-white/10 hover:bg-slate-700"
          >
            <Plus className="w-3.5 h-3.5" /> 新建方案
          </button>
        </div>

        <div className="grid grid-cols-1 lg:grid-cols-2 gap-3.5">
          {profiles.map((p) => (
            <div
              key={p.id}
              className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-3"
            >
              <div className="flex items-start justify-between gap-2">
                <div>
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-semibold text-white">{p.name}</span>
                    <span className="text-[10px] px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-300 font-mono">
                      {p.mode === "incremental"
                        ? "增量同步"
                        : p.mode === "archive"
                        ? "压缩归档"
                        : "自定义脚本"}
                    </span>
                  </div>
                  <div className="mt-1.5 space-y-0.5 text-[11px] font-mono text-slate-400">
                    <div className="truncate">VM: {p.vmPath}</div>
                    <div className="truncate text-violet-300/90">Drive: {p.drivePath}</div>
                  </div>
                </div>
                <div className="flex items-center gap-1">
                  <button
                    onClick={() => openEditProfile(p)}
                    className="px-2 py-1 rounded text-[11px] bg-slate-800 text-slate-300 hover:bg-slate-700"
                  >
                    编辑
                  </button>
                  <button
                    onClick={() => handleDeleteProfile(p.id)}
                    className="p-1.5 rounded bg-slate-800 text-slate-400 hover:text-rose-300"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>

              <div className="flex items-center gap-2 pt-2 border-t border-white/6">
                <button
                  onClick={() => handleStartTransfer(p.id, "backup")}
                  disabled={!activeSession || startingTransferId !== null}
                  className="flex-1 inline-flex items-center justify-center gap-1.5 py-2 rounded-lg text-xs font-semibold bg-amber-500/20 text-amber-300 border border-amber-500/35 hover:bg-amber-500/30 disabled:opacity-45"
                >
                  <ArrowUpFromLine className="w-3.5 h-3.5" />
                  备份到 Drive
                </button>
                <button
                  onClick={() => handleStartTransfer(p.id, "restore")}
                  disabled={!activeSession || startingTransferId !== null}
                  className="flex-1 inline-flex items-center justify-center gap-1.5 py-2 rounded-lg text-xs font-semibold bg-cyan-500/20 text-cyan-300 border border-cyan-500/35 hover:bg-cyan-500/30 disabled:opacity-45"
                >
                  <ArrowDownToLine className="w-3.5 h-3.5" />
                  从 Drive 恢复
                </button>
              </div>
            </div>
          ))}
        </div>
      </div>

      {/* Section 3: Live Transfer Progress Monitor */}
      <div className="space-y-3">
        <h2 className="text-sm font-semibold text-white">
          实时备份 / 恢复进度监控 ({jobs.length})
        </h2>

        {jobs.length === 0 ? (
          <div className="rounded-xl bg-[#121722] border border-dashed border-white/10 p-8 text-center text-xs text-slate-500">
            尚无传输任务。点击上方方案中的「备份到 Drive」或「从 Drive 恢复」即可实时查看进度条、吞吐速率曲线与剩余时间。
          </div>
        ) : (
          <div className="space-y-3">
            {jobs.map((job) => {
              const running = !["completed", "failed", "cancelled"].includes(job.phase);
              return (
                <div
                  key={job.jobId}
                  className={`rounded-xl bg-[#121722] border p-4 space-y-3 ${
                    running
                      ? "border-cyan-500/40"
                      : job.phase === "completed"
                      ? "border-emerald-500/30"
                      : job.phase === "failed"
                      ? "border-rose-500/35"
                      : "border-white/8"
                  }`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span
                        className={`px-2 py-0.5 rounded text-[11px] font-semibold ${
                          job.direction === "backup"
                            ? "bg-amber-500/20 text-amber-300"
                            : "bg-cyan-500/20 text-cyan-300"
                        }`}
                      >
                        {job.direction === "backup" ? "↑ 备份" : "↓ 恢复"}
                      </span>
                      <span className="text-sm font-semibold text-white">
                        {job.profileName}
                      </span>
                      <span className="text-[11px] font-mono text-slate-400">
                        [{job.sessionName}]
                      </span>
                      <span className="text-[11px] px-2 py-0.5 rounded-full bg-white/8 text-slate-200">
                        {phaseLabel[job.phase] ?? job.phase}
                      </span>
                    </div>

                    <div className="flex items-center gap-3 text-xs font-mono">
                      <span className="text-cyan-300 font-bold">
                        {job.percent.toFixed(1)}%
                      </span>
                      <span className="text-slate-400">
                        {formatShortTime(job.startedAt)}
                      </span>
                      {running && (
                        <button
                          onClick={() => handleCancelTransfer(job.jobId)}
                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-rose-500/20 text-rose-300 hover:bg-rose-500/30"
                        >
                          <Square className="w-3 h-3" /> 取消
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Progress bar */}
                  <div className="h-2.5 w-full rounded-full bg-slate-900 overflow-hidden border border-white/5">
                    <div
                      className={`h-full transition-all duration-300 rounded-full ${
                        job.phase === "failed"
                          ? "bg-rose-500"
                          : job.phase === "completed"
                          ? "bg-emerald-400"
                          : "bg-gradient-to-r from-amber-500 via-orange-400 to-cyan-400"
                      }`}
                      style={{ width: `${Math.min(100, Math.max(0, job.percent))}%` }}
                    />
                  </div>

                  {/* Stats & Speed Sparkline */}
                  <div className="grid grid-cols-1 md:grid-cols-12 gap-3 items-center">
                    <div className="md:col-span-8 grid grid-cols-2 sm:grid-cols-4 gap-2 text-xs font-mono">
                      <div className="bg-slate-950/60 rounded-lg p-2 border border-white/5">
                        <div className="text-[10px] text-slate-500">已传输字节</div>
                        <div className="text-slate-200 mt-0.5">
                          {formatBytes(job.transferredBytes)} / {formatBytes(job.totalBytes)}
                        </div>
                      </div>
                      <div className="bg-slate-950/60 rounded-lg p-2 border border-white/5">
                        <div className="text-[10px] text-slate-500">文件数 (跳过)</div>
                        <div className="text-slate-200 mt-0.5">
                          {job.transferredFiles}/{job.totalFiles} ({job.skippedFiles})
                        </div>
                      </div>
                      <div className="bg-slate-950/60 rounded-lg p-2 border border-white/5">
                        <div className="text-[10px] text-slate-500">实时速率</div>
                        <div className="text-emerald-400 mt-0.5">
                          {formatBytes(job.speedBps)}/s
                        </div>
                      </div>
                      <div className="bg-slate-950/60 rounded-lg p-2 border border-white/5">
                        <div className="text-[10px] text-slate-500">预计剩余 (ETA)</div>
                        <div className="text-amber-300 mt-0.5">
                          {formatDuration(job.etaSeconds)}
                        </div>
                      </div>
                    </div>
                    <div className="md:col-span-4">
                      <Sparkline
                        data={job.speedHistory}
                        height={46}
                        stroke="#22d3ee"
                        fillStart="#22d3ee"
                        unit=" MB/s"
                      />
                    </div>
                  </div>

                  <div className="flex items-center justify-between text-[11px] font-mono text-slate-400">
                    <span className="truncate">当前文件: {job.currentFile}</span>
                    <span className="shrink-0 ml-3">已用时 {formatDuration(job.elapsedSeconds)}</span>
                  </div>

                  {job.error && (
                    <div className="text-xs font-mono text-rose-300 bg-rose-500/10 border border-rose-500/25 rounded-lg p-2.5">
                      错误: {job.error}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Edit Profile Modal */}
      {editingProfile && (
        <div className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="w-full max-w-lg rounded-2xl bg-[#131926] border border-white/12 shadow-2xl overflow-hidden">
            <div className="flex items-center justify-between px-5 py-4 border-b border-white/8">
              <h3 className="text-sm font-semibold text-white">配置备份 / 恢复方案</h3>
              <button
                onClick={() => setEditingProfile(null)}
                className="p-1 text-slate-400 hover:text-white"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="p-5 space-y-3.5 text-xs">
              <div>
                <label className="block text-slate-400 mb-1">方案名称</label>
                <input
                  value={editingProfile.name}
                  onChange={(e) =>
                    setEditingProfile({ ...editingProfile, name: e.target.value })
                  }
                  className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-white"
                />
              </div>
              <div>
                <label className="block text-slate-400 mb-1">传输模式</label>
                <select
                  value={editingProfile.mode}
                  onChange={(e) =>
                    setEditingProfile({
                      ...editingProfile,
                      mode: e.target.value as TransferMode,
                    })
                  }
                  className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-white"
                >
                  <option value="incremental">增量目录同步（跳过未变更文件）</option>
                  <option value="archive">压缩归档 (.tar.gz 单文件快照)</option>
                  <option value="custom_script">自定义 Bash 脚本</option>
                </select>
              </div>
              <div>
                <label className="block text-slate-400 mb-1">Colab VM 源/恢复路径</label>
                <input
                  value={editingProfile.vmPath}
                  onChange={(e) =>
                    setEditingProfile({ ...editingProfile, vmPath: e.target.value })
                  }
                  className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                />
              </div>
              <div>
                <label className="block text-slate-400 mb-1">Google Drive 目标路径</label>
                <input
                  value={editingProfile.drivePath}
                  onChange={(e) =>
                    setEditingProfile({ ...editingProfile, drivePath: e.target.value })
                  }
                  className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                />
              </div>
              <div>
                <label className="block text-slate-400 mb-1">排除规则（逗号分隔）</label>
                <input
                  value={excludeText}
                  onChange={(e) => setExcludeText(e.target.value)}
                  className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                />
              </div>
              {editingProfile.mode === "custom_script" && (
                <>
                  <div>
                    <label className="block text-slate-400 mb-1">自定义备份脚本</label>
                    <textarea
                      rows={3}
                      value={editingProfile.customBackupScript ?? ""}
                      onChange={(e) =>
                        setEditingProfile({
                          ...editingProfile,
                          customBackupScript: e.target.value,
                        })
                      }
                      className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                    />
                  </div>
                  <div>
                    <label className="block text-slate-400 mb-1">自定义恢复脚本</label>
                    <textarea
                      rows={3}
                      value={editingProfile.customRestoreScript ?? ""}
                      onChange={(e) =>
                        setEditingProfile({
                          ...editingProfile,
                          customRestoreScript: e.target.value,
                        })
                      }
                      className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                    />
                  </div>
                </>
              )}
              <label className="inline-flex items-center gap-2 text-slate-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={editingProfile.verifyDriveFlush}
                  onChange={(e) =>
                    setEditingProfile({
                      ...editingProfile,
                      verifyDriveFlush: e.target.checked,
                    })
                  }
                  className="accent-amber-500"
                />
                备份完成后执行 DriveFS 刷盘并写入同步校验标记
              </label>

              <div className="flex justify-end gap-2 pt-3 border-t border-white/8">
                <button
                  onClick={() => setEditingProfile(null)}
                  className="px-3 py-1.5 rounded-lg text-slate-400 hover:text-white"
                >
                  取消
                </button>
                <button
                  onClick={handleSaveProfile}
                  className="px-4 py-2 rounded-lg font-semibold bg-amber-500 text-slate-950 hover:brightness-110"
                >
                  保存方案
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
