import React, { useState } from "react";
import {
  CheckCircle2,
  Coins,
  ExternalLink,
  FolderKey,
  KeyRound,
  Loader2,
  Plus,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  Trash2,
  UserPlus,
  Users,
  X,
} from "lucide-react";
import { api, formatShortTime } from "../lib/api";
import type { AccountProfile, CliEnvironmentInfo, ColabSession } from "../types/colab";

interface AccountsPageProps {
  accounts: AccountProfile[];
  sessions: ColabSession[];
  envInfo: CliEnvironmentInfo | null;
  loading?: boolean;
  sessionsLoading?: boolean;
  onRefreshAccounts: () => Promise<void>;
  onRefreshSessions: () => Promise<void>;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
  onNavigate: (tab: string) => void;
}

export const AccountsPage: React.FC<AccountsPageProps> = ({
  accounts,
  sessions,
  envInfo,
  loading = false,
  sessionsLoading = false,
  onRefreshAccounts,
  onRefreshSessions,
  onToast,
  onNavigate,
}) => {
  const [refreshingAll, setRefreshingAll] = useState(false);
  const [refreshingId, setRefreshingId] = useState<string | null>(null);
  const [modalOpen, setModalOpen] = useState(false);
  const [addMode, setAddMode] = useState<"loopback" | "manual" | "adc">("loopback");
  const [alias, setAlias] = useState("");
  const [reauthId, setReauthId] = useState<string | undefined>(undefined);
  const [oauthWaiting, setOauthWaiting] = useState(false);
  const [manualUrl, setManualUrl] = useState("");
  const [manualCode, setManualCode] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const totalCu = accounts.reduce((acc, a) => acc + (a.balanceCu ?? 0), 0);
  const totalRate = accounts.reduce((acc, a) => acc + (a.usageRateHr ?? 0), 0);
  const totalActive = accounts.reduce((acc, a) => acc + (a.activeAssignments ?? 0), 0);

  const handleRefreshAll = async () => {
    setRefreshingAll(true);
    try {
      await api.refreshAllAccounts();
      await onRefreshAccounts();
      await onRefreshSessions();
      onToast("success", "已刷新全部账号配额与活跃会话");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setRefreshingAll(false);
    }
  };

  const handleRefreshOne = async (id: string) => {
    setRefreshingId(id);
    try {
      await api.refreshAccount(id);
      await onRefreshAccounts();
      onToast("success", "账号状态已刷新");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setRefreshingId(null);
    }
  };

  const handleImportDefault = async () => {
    setSubmitting(true);
    try {
      const acc = await api.importDefaultColabAccount();
      await onRefreshAccounts();
      await onRefreshSessions();
      onToast("success", `已导入本机默认 Colab CLI 账号：${acc.email}`);
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const handleScanLocalAdc = async () => {
    setSubmitting(true);
    try {
      const list = await api.scanLocalAdcAccounts();
      await onRefreshAccounts();
      await onRefreshSessions();
      if (list.length > 0) {
        onToast("success", `已自动扫描并导入 ${list.length} 个本机 CLI 副账号`);
      } else {
        onToast("info", "本机 ~/.config/colab-cli/adc-*.json 账号均已导入");
      }
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const handleStartLoopback = async () => {
    setOauthWaiting(true);
    try {
      const acc = await api.startOAuthLoopbackLogin(alias, reauthId);
      await onRefreshAccounts();
      setModalOpen(false);
      setAlias("");
      setReauthId(undefined);
      onToast("success", `账号 ${acc.email} 添加成功！`);
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setOauthWaiting(false);
    }
  };

  const handleCancelLoopback = async () => {
    await api.cancelOAuthLogin().catch(() => {});
    setOauthWaiting(false);
  };

  const handleOpenManualUrl = async () => {
    try {
      const res = await api.getManualOAuthUrl();
      setManualUrl(res.authUrl);
      await api.openExternalUrl(res.authUrl);
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleSubmitManualCode = async () => {
    if (!manualCode.trim()) {
      onToast("error", "请先粘贴 Google 授权页显示的授权码");
      return;
    }
    setSubmitting(true);
    try {
      const acc = await api.completeManualOAuth(manualCode, alias, reauthId);
      await onRefreshAccounts();
      setModalOpen(false);
      setAlias("");
      setManualCode("");
      setReauthId(undefined);
      onToast("success", `账号 ${acc.email} 授权完成！`);
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const handleImportAdcFile = async () => {
    try {
      const file = await api.pickJsonFile();
      if (!file) return;
      setSubmitting(true);
      const acc = await api.importAdcAccount(file, alias || "ADC 账号");
      await onRefreshAccounts();
      setModalOpen(false);
      setAlias("");
      onToast("success", `已导入 ADC 账号：${acc.email}`);
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const handleDelete = async (acc: AccountProfile) => {
    if (!window.confirm(`确定移除账号 ${acc.alias} (${acc.email})？不会停止远端 Colab VM。`)) {
      return;
    }
    try {
      await api.deleteAccount(acc.id);
      await onRefreshAccounts();
      onToast("info", `已移除账号 ${acc.email}`);
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const openReauth = (acc: AccountProfile) => {
    setReauthId(acc.id);
    setAlias(acc.alias);
    setAddMode("loopback");
    setModalOpen(true);
  };

  return (
    <div className="space-y-6">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-xl font-semibold text-white tracking-tight">
            多账号控制中心
          </h1>
          <p className="text-xs text-slate-400 mt-1">
            每个账号采用独立隔离凭据与会话配置，支持多账号并发开机、跨账号轮询抢机与独立配额监控
          </p>
        </div>
        <div className="flex items-center gap-2">
          {envInfo?.defaultColabLoggedIn &&
            !accounts.some((a) => a.authMode === "default_oauth2") && (
              <button
                onClick={handleImportDefault}
                disabled={submitting}
                className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-emerald-500/15 text-emerald-300 border border-emerald-500/30 hover:bg-emerald-500/25 transition disabled:opacity-50"
              >
                <Terminal className="w-3.5 h-3.5" />
                导入本机默认 CLI ({envInfo.defaultColabEmail})
              </button>
            )}
          <button
            onClick={handleScanLocalAdc}
            disabled={submitting}
            title="扫描 ~/.config/colab-cli/adc-*.json 自动导入本机副账号"
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-cyan-500/15 text-cyan-300 border border-cyan-500/30 hover:bg-cyan-500/25 transition disabled:opacity-50"
          >
            <FolderKey className="w-3.5 h-3.5" />
            扫描导入本机 ADC
          </button>
          <button
            onClick={handleRefreshAll}
            disabled={loading || refreshingAll || accounts.length === 0}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-slate-800/90 text-slate-200 border border-white/10 hover:bg-slate-700 transition disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${refreshingAll ? "animate-spin" : ""}`} />
            全部刷新
          </button>
          <button
            onClick={() => {
              setReauthId(undefined);
              setAlias("");
              setAddMode("loopback");
              setModalOpen(true);
            }}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-gradient-to-r from-amber-500 to-orange-500 text-slate-950 hover:brightness-110 shadow-lg shadow-amber-500/20 transition"
          >
            <UserPlus className="w-3.5 h-3.5" />
            添加 Google 账号
          </button>
        </div>
      </div>

      {/* KPI Summary Strip */}
      <div className="grid grid-cols-2 lg:grid-cols-4 gap-3.5">
        <div className="rounded-xl bg-[#121722] border border-white/8 p-4">
          <div className="flex items-center justify-between text-xs text-slate-400">
            <span>托管账号数</span>
            <Users className="w-4 h-4 text-amber-400" />
          </div>
          {loading ? (
            <>
              <div className="mt-2.5 h-7 w-14 rounded-md bg-white/8 animate-pulse" />
              <div className="mt-2 h-3 w-20 rounded bg-white/5 animate-pulse" />
            </>
          ) : (
            <>
              <div className="mt-2 text-2xl font-bold font-mono text-white">
                {accounts.length}
              </div>
              <div className="mt-1 text-[11px] text-slate-500">
                {accounts.filter((a) => a.health === "active").length} 个健康在线
              </div>
            </>
          )}
        </div>

        <div className="rounded-xl bg-[#121722] border border-white/8 p-4">
          <div className="flex items-center justify-between text-xs text-slate-400">
            <span>总剩余计算单元</span>
            <Coins className="w-4 h-4 text-emerald-400" />
          </div>
          {loading ? (
            <>
              <div className="mt-2.5 h-7 w-24 rounded-md bg-white/8 animate-pulse" />
              <div className="mt-2 h-3 w-28 rounded bg-white/5 animate-pulse" />
            </>
          ) : (
            <>
              <div className="mt-2 text-2xl font-bold font-mono text-emerald-400">
                {totalCu.toFixed(1)} <span className="text-xs font-normal text-slate-400">CU</span>
              </div>
              <div className="mt-1 text-[11px] text-slate-500">
                约可跑 L4 {(totalCu / 2.33).toFixed(0)} 小时
              </div>
            </>
          )}
        </div>

        <div className="rounded-xl bg-[#121722] border border-white/8 p-4">
          <div className="flex items-center justify-between text-xs text-slate-400">
            <span>当前总消耗速率</span>
            <RefreshCw className="w-4 h-4 text-orange-400" />
          </div>
          {loading ? (
            <>
              <div className="mt-2.5 h-7 w-24 rounded-md bg-white/8 animate-pulse" />
              <div className="mt-2 h-3 w-24 rounded bg-white/5 animate-pulse" />
            </>
          ) : (
            <>
              <div className="mt-2 text-2xl font-bold font-mono text-orange-400">
                {totalRate.toFixed(2)} <span className="text-xs font-normal text-slate-400">CU/h</span>
              </div>
              <div className="mt-1 text-[11px] text-slate-500">
                {totalRate > 0 ? "正在计费中，用完请及时停机" : "当前零计费消耗"}
              </div>
            </>
          )}
        </div>

        <div className="rounded-xl bg-[#121722] border border-white/8 p-4">
          <div className="flex items-center justify-between text-xs text-slate-400">
            <span>运行中机器实例</span>
            {sessionsLoading ? (
              <Loader2 className="w-4 h-4 text-cyan-400 animate-spin" />
            ) : (
              <CheckCircle2 className="w-4 h-4 text-cyan-400" />
            )}
          </div>
          {loading ? (
            <>
              <div className="mt-2.5 h-7 w-14 rounded-md bg-white/8 animate-pulse" />
              <div className="mt-2 h-3 w-28 rounded bg-white/5 animate-pulse" />
            </>
          ) : (
            <>
              <div className="mt-2 text-2xl font-bold font-mono text-cyan-400 flex items-center gap-2">
                <span>{Math.max(sessions.length, totalActive)}</span>
                {sessionsLoading && (
                  <span className="text-[10px] font-sans font-normal text-cyan-300/75">
                    同步中...
                  </span>
                )}
              </div>
              <button
                onClick={() => onNavigate("instances")}
                className="mt-1 text-[11px] text-cyan-400/90 hover:text-cyan-300 transition"
              >
                前往实例与系统监控 →
              </button>
            </>
          )}
        </div>
      </div>

      {/* CLI warning if missing */}
      {envInfo && !envInfo.colabFound && (
        <div className="rounded-xl bg-amber-500/10 border border-amber-500/30 p-4 flex items-center justify-between gap-4">
          <div className="text-xs text-amber-200 leading-relaxed">
            <strong className="text-amber-300">未检测到 Google Colab CLI (`colab`)：</strong>
            本应用底层依赖官方 `google-colab-cli`。请前往「系统设置」点击一键安装，或手动指定 `colab` 路径。
          </div>
          <button
            onClick={() => onNavigate("settings")}
            className="shrink-0 px-3 py-1.5 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110"
          >
            前往安装
          </button>
        </div>
      )}

      {/* Account Cards */}
      {loading ? (
        <div className="space-y-4">
          <div className="flex items-center gap-2.5 px-4 py-3 rounded-xl bg-[#121722] border border-white/8 text-xs text-slate-300">
            <Loader2 className="w-4 h-4 text-amber-400 animate-spin shrink-0" />
            <span>正在加载托管账号、凭据状态与本地配置...</span>
          </div>
          <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
            {[0, 1, 2].map((idx) => (
              <div
                key={idx}
                className="rounded-xl bg-[#121722] border border-white/8 p-4 space-y-4 animate-pulse"
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="space-y-2 flex-1">
                    <div className="flex items-center gap-2">
                      <div className="h-4 w-28 rounded bg-white/10" />
                      <div className="h-4 w-14 rounded bg-white/6" />
                    </div>
                    <div className="h-3 w-44 rounded bg-white/6" />
                  </div>
                  <div className="h-5 w-14 rounded-full bg-white/8" />
                </div>
                <div className="grid grid-cols-3 gap-2 rounded-lg bg-slate-950/60 border border-white/5 p-2.5">
                  <div className="space-y-1.5">
                    <div className="h-2.5 w-10 rounded bg-white/6" />
                    <div className="h-4 w-12 rounded bg-white/10" />
                  </div>
                  <div className="space-y-1.5">
                    <div className="h-2.5 w-10 rounded bg-white/6" />
                    <div className="h-4 w-10 rounded bg-white/10" />
                  </div>
                  <div className="space-y-1.5">
                    <div className="h-2.5 w-10 rounded bg-white/6" />
                    <div className="h-4 w-8 rounded bg-white/10" />
                  </div>
                </div>
                <div className="flex items-center justify-between pt-2 border-t border-white/6">
                  <div className="h-3 w-24 rounded bg-white/6" />
                  <div className="flex items-center gap-1.5">
                    <div className="h-6 w-6 rounded-lg bg-white/8" />
                    <div className="h-6 w-6 rounded-lg bg-white/8" />
                  </div>
                </div>
              </div>
            ))}
          </div>
        </div>
      ) : accounts.length === 0 ? (
        <div className="rounded-2xl bg-[#121722] border border-dashed border-white/15 p-12 text-center">
          <div className="w-12 h-12 mx-auto rounded-2xl bg-amber-500/15 border border-amber-500/30 flex items-center justify-center mb-4">
            <Users className="w-6 h-6 text-amber-400" />
          </div>
          <h3 className="text-base font-medium text-white">尚未添加任何 Google Colab 账号</h3>
          <p className="text-xs text-slate-400 mt-1.5 max-w-md mx-auto">
            点击下方按钮通过 OAuth2 浏览器一键授权添加多个独立账号，或直接导入本机已登录的默认 `colab` CLI 账号。
          </p>
          <div className="mt-5 flex items-center justify-center gap-3">
            <button
              onClick={() => {
                setAddMode("loopback");
                setModalOpen(true);
              }}
              className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110"
            >
              <Plus className="w-4 h-4" />
              OAuth2 添加账号
            </button>
            <button
              onClick={handleImportDefault}
              disabled={submitting}
              className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-medium bg-slate-800 text-slate-200 border border-white/10 hover:bg-slate-700"
            >
              <Terminal className="w-4 h-4" />
              导入本机默认 CLI 账号
            </button>
          </div>
        </div>
      ) : (
        <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
          {accounts.map((acc) => {
            const accSessions = sessions.filter((s) => s.accountId === acc.id);
            const isHealthy = acc.health === "active";
            const isExpired = acc.health === "auth_expired";
            return (
              <div
                key={acc.id}
                className="rounded-xl bg-[#121722] border border-white/8 hover:border-amber-500/30 transition p-4 flex flex-col justify-between gap-3.5"
              >
                <div>
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="font-semibold text-sm text-white truncate">
                          {acc.alias}
                        </span>
                        <span
                          className={`px-1.5 py-0.5 rounded text-[10px] font-medium border ${
                            acc.authMode === "isolated_adc"
                              ? "bg-cyan-500/10 text-cyan-300 border-cyan-500/25"
                              : "bg-slate-700/60 text-slate-300 border-white/10"
                          }`}
                        >
                          {acc.authMode === "isolated_adc" ? "独立隔离" : "默认 CLI"}
                        </span>
                      </div>
                      <div className="text-xs font-mono text-slate-400 truncate mt-0.5">
                        {acc.email}
                      </div>
                    </div>

                    <div
                      className={`shrink-0 inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium ${
                        isHealthy
                          ? "bg-emerald-500/15 text-emerald-300"
                          : isExpired
                          ? "bg-rose-500/15 text-rose-300"
                          : "bg-amber-500/15 text-amber-300"
                      }`}
                    >
                      {isHealthy ? (
                        <ShieldCheck className="w-3 h-3" />
                      ) : (
                        <ShieldAlert className="w-3 h-3" />
                      )}
                      {isHealthy ? "正常" : isExpired ? "需重登" : "待检测"}
                    </div>
                  </div>

                  {/* Balance & Rate Metrics */}
                  <div className="mt-3.5 grid grid-cols-3 gap-2 rounded-lg bg-slate-950/60 border border-white/5 p-2.5">
                    <div>
                      <div className="text-[10px] text-slate-500">余额 (CU)</div>
                      <div className="text-sm font-mono font-semibold text-emerald-400 mt-0.5">
                        {acc.balanceCu != null ? acc.balanceCu.toFixed(2) : "--"}
                      </div>
                    </div>
                    <div>
                      <div className="text-[10px] text-slate-500">消耗/时</div>
                      <div className="text-sm font-mono font-semibold text-amber-300 mt-0.5">
                        {acc.usageRateHr != null ? acc.usageRateHr.toFixed(2) : "--"}
                      </div>
                    </div>
                    <div>
                      <div className="text-[10px] text-slate-500">活跃机器</div>
                      <div className="text-sm font-mono font-semibold text-cyan-300 mt-0.5">
                        {Math.max(acc.activeAssignments, accSessions.length)}
                      </div>
                    </div>
                  </div>

                  {acc.lastError && (
                    <div className="mt-2.5 text-[11px] text-rose-300/90 bg-rose-500/10 border border-rose-500/20 rounded-lg px-2.5 py-1.5 line-clamp-2 font-mono">
                      {acc.lastError}
                    </div>
                  )}
                </div>

                <div className="flex items-center justify-between pt-2 border-t border-white/6">
                  <span className="text-[10px] text-slate-500 font-mono">
                    更新: {formatShortTime(acc.lastCheckedAt)}
                  </span>
                  <div className="flex items-center gap-1.5">
                    <button
                      onClick={() => handleRefreshOne(acc.id)}
                      disabled={refreshingId === acc.id}
                      title="刷新配额与状态"
                      className="p-1.5 rounded-lg bg-slate-800/80 hover:bg-slate-700 text-slate-300 transition"
                    >
                      <RefreshCw
                        className={`w-3.5 h-3.5 ${refreshingId === acc.id ? "animate-spin" : ""}`}
                      />
                    </button>
                    {acc.authMode === "isolated_adc" && (
                      <button
                        onClick={() => openReauth(acc)}
                        title="重新 OAuth2 授权"
                        className="p-1.5 rounded-lg bg-slate-800/80 hover:bg-amber-500/20 hover:text-amber-300 text-slate-300 transition"
                      >
                        <KeyRound className="w-3.5 h-3.5" />
                      </button>
                    )}
                    <button
                      onClick={() => handleDelete(acc)}
                      title="移除此账号"
                      className="p-1.5 rounded-lg bg-slate-800/80 hover:bg-rose-500/20 hover:text-rose-300 text-slate-400 transition"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Add / Re-auth Account Modal */}
      {modalOpen && (
        <div className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="w-full max-w-lg rounded-2xl bg-[#131926] border border-white/12 shadow-2xl overflow-hidden">
            <div className="flex items-center justify-between px-5 py-4 border-b border-white/8">
              <h2 className="text-sm font-semibold text-white">
                {reauthId ? "重新授权账号" : "添加独立 Google Colab 账号"}
              </h2>
              <button
                onClick={() => {
                  if (oauthWaiting) handleCancelLoopback();
                  setModalOpen(false);
                }}
                className="p-1 rounded-lg text-slate-400 hover:text-white hover:bg-white/10"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="p-5 space-y-4">
              {/* Mode tabs */}
              <div className="grid grid-cols-3 gap-1.5 p-1 rounded-xl bg-slate-950/70 border border-white/5 text-xs">
                <button
                  onClick={() => setAddMode("loopback")}
                  className={`py-1.5 rounded-lg font-medium transition ${
                    addMode === "loopback"
                      ? "bg-amber-500 text-slate-950"
                      : "text-slate-400 hover:text-white"
                  }`}
                >
                  一键浏览器登录
                </button>
                <button
                  onClick={() => setAddMode("manual")}
                  className={`py-1.5 rounded-lg font-medium transition ${
                    addMode === "manual"
                      ? "bg-amber-500 text-slate-950"
                      : "text-slate-400 hover:text-white"
                  }`}
                >
                  粘贴授权码
                </button>
                <button
                  onClick={() => setAddMode("adc")}
                  className={`py-1.5 rounded-lg font-medium transition ${
                    addMode === "adc"
                      ? "bg-amber-500 text-slate-950"
                      : "text-slate-400 hover:text-white"
                  }`}
                >
                  导入 ADC JSON
                </button>
              </div>

              <div>
                <label className="block text-xs text-slate-300 mb-1.5">
                  账号备注别名（可选）
                </label>
                <input
                  value={alias}
                  onChange={(e) => setAlias(e.target.value)}
                  placeholder="例如：主力 Pro+ / 备用小号 2"
                  className="w-full px-3 py-2 rounded-lg bg-slate-950/80 border border-white/10 text-xs text-white placeholder:text-slate-500 focus:outline-none focus:border-amber-500/60"
                />
              </div>

              {addMode === "loopback" && (
                <div className="space-y-3">
                  <p className="text-xs text-slate-400 leading-relaxed">
                    点击下方按钮后将自动打开默认浏览器进入 Google OAuth2 授权页（支持选择任意 Google 账号）。批准后浏览器自动回调本地端口，凭据将以 <code className="text-amber-300">0600</code> 权限独立隔离保存，多账号互不干扰。
                  </p>
                  {oauthWaiting ? (
                    <div className="rounded-xl bg-amber-500/10 border border-amber-500/30 p-3.5 flex items-center justify-between gap-3">
                      <div className="flex items-center gap-2.5 text-xs text-amber-200">
                        <RefreshCw className="w-4 h-4 animate-spin text-amber-400 shrink-0" />
                        <span>正在等待浏览器完成 Google 登录与回调...</span>
                      </div>
                      <button
                        onClick={handleCancelLoopback}
                        className="px-2.5 py-1 rounded-md text-xs bg-slate-800 text-slate-200 hover:bg-slate-700"
                      >
                        取消
                      </button>
                    </div>
                  ) : (
                    <button
                      onClick={handleStartLoopback}
                      className="w-full py-2.5 rounded-lg text-xs font-semibold bg-gradient-to-r from-amber-500 to-orange-500 text-slate-950 hover:brightness-110 transition"
                    >
                      打开浏览器完成一键授权
                    </button>
                  )}
                </div>
              )}

              {addMode === "manual" && (
                <div className="space-y-3">
                  <p className="text-xs text-slate-400 leading-relaxed">
                    适合在无痕窗口或其他浏览器多开登录 Google 账号：打开授权链接，同意后复制页面显示的授权码粘贴到下方即可。
                  </p>
                  <button
                    onClick={handleOpenManualUrl}
                    className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-slate-800 text-cyan-300 border border-cyan-500/30 hover:bg-slate-700"
                  >
                    <ExternalLink className="w-3.5 h-3.5" />
                    打开 Google 授权页
                  </button>
                  {manualUrl && (
                    <div className="text-[10px] font-mono text-slate-400 bg-slate-950/70 p-2 rounded-lg break-all border border-white/5 select-all">
                      {manualUrl}
                    </div>
                  )}
                  <input
                    value={manualCode}
                    onChange={(e) => setManualCode(e.target.value)}
                    placeholder="粘贴 Google 返回的授权码 (4/0A...)"
                    className="w-full px-3 py-2 rounded-lg bg-slate-950/80 border border-white/10 text-xs font-mono text-white placeholder:text-slate-500 focus:outline-none focus:border-amber-500/60"
                  />
                  <button
                    onClick={handleSubmitManualCode}
                    disabled={submitting}
                    className="w-full py-2.5 rounded-lg text-xs font-semibold bg-amber-500 text-slate-950 hover:brightness-110 disabled:opacity-50"
                  >
                    {submitting ? "正在换取凭据..." : "确认授权码并添加账号"}
                  </button>
                </div>
              )}

              {addMode === "adc" && (
                <div className="space-y-3">
                  <p className="text-xs text-slate-400 leading-relaxed">
                    如果你已通过 <code>gcloud auth application-default login</code> 生成了带 <code>colaboratory</code> 权限的 <code>authorized_user</code> JSON 文件，可直接导入并独立托管。
                  </p>
                  <button
                    onClick={handleImportAdcFile}
                    disabled={submitting}
                    className="w-full inline-flex items-center justify-center gap-2 py-2.5 rounded-lg text-xs font-semibold bg-slate-800 text-white border border-white/12 hover:bg-slate-700"
                  >
                    <FolderKey className="w-4 h-4 text-amber-400" />
                    选择本地 ADC JSON 文件并导入
                  </button>
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
