import React, { useState } from "react";
import {
  Cable,
  Copy,
  ExternalLink,
  Layers,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  ShieldCheck,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { api, formatShortTime } from "../lib/api";
import type {
  AccountProfile,
  ColabSession,
  PortForwardRule,
  TunnelConfig,
  TunnelRuntimeState,
} from "../types/colab";

interface TunnelsPageProps {
  accounts: AccountProfile[];
  sessions: ColabSession[];
  tunnels: TunnelRuntimeState[];
  loading?: boolean;
  onRefreshTunnels: () => Promise<void>;
  onToast: (type: "info" | "success" | "error", msg: string) => void;
}

const PORT_PRESETS: PortForwardRule[] = [
  { label: "ComfyUI", localPort: 8188, remotePort: 8188 },
  { label: "Toonflow Web", localPort: 13000, remotePort: 3000 },
  { label: "Toonflow MCP", localPort: 10589, remotePort: 10588 },
  { label: "JupyterLab", localPort: 8888, remotePort: 8888 },
  { label: "WebUI", localPort: 7860, remotePort: 7860 },
  { label: "TensorBoard", localPort: 6006, remotePort: 6006 },
];

const TOONFLOW_TRIPLE_BUNDLE: PortForwardRule[] = [
  { label: "ComfyUI", localPort: 8188, remotePort: 8188 },
  { label: "Toonflow Web", localPort: 13000, remotePort: 3000 },
  { label: "Toonflow MCP", localPort: 10589, remotePort: 10588 },
];

function nextUnusedPort(existing: PortForwardRule[], fallback = 9000): number {
  const used = new Set(existing.map((f) => f.localPort));
  let candidate = fallback;
  while (used.has(candidate) && candidate < 65000) {
    candidate += 1;
  }
  return candidate;
}

export const TunnelsPage: React.FC<TunnelsPageProps> = ({
  accounts,
  sessions,
  tunnels,
  loading = false,
  onRefreshTunnels,
  onToast,
}) => {
  const [editing, setEditing] = useState<TunnelConfig | null>(null);
  const [editingWasRunning, setEditingWasRunning] = useState(false);
  const [portStatus, setPortStatus] = useState<Record<number, boolean>>({});
  const [busyId, setBusyId] = useState<string | null>(null);

  // Quick inline custom-port drawer per tunnel card
  const [quickAddTunnelId, setQuickAddTunnelId] = useState<string | null>(null);
  const [quickLabel, setQuickLabel] = useState("");
  const [quickLocalPort, setQuickLocalPort] = useState<number>(9000);
  const [quickRemotePort, setQuickRemotePort] = useState<number>(9000);

  const openNewTunnel = () => {
    const firstSess = sessions[0];
    setEditing({
      id: "",
      name: firstSess ? `${firstSess.name} 三端口保活隧道` : "ComfyUI + Toonflow + MCP 隧道",
      accountId: firstSess?.accountId ?? accounts[0]?.id ?? "",
      sessionName: firstSess?.name ?? "comfyui",
      forwards: TOONFLOW_TRIPLE_BUNDLE.map((r) => ({ ...r })),
      serverAliveInterval: 15,
      serverAliveCountMax: 2,
      autoReconnect: true,
      forceOn429: true,
      compression: true,
    });
    setEditingWasRunning(false);
    setPortStatus({});
  };

  const checkPorts = async (forwards: PortForwardRule[]) => {
    const next: Record<number, boolean> = {};
    for (const f of forwards) {
      try {
        next[f.localPort] = await api.checkLocalPort(f.localPort);
      } catch {
        next[f.localPort] = false;
      }
    }
    setPortStatus(next);
  };

  const addCustomPortRow = () => {
    if (!editing) return;
    const p = nextUnusedPort(editing.forwards, 9000);
    setEditing({
      ...editing,
      forwards: [
        ...editing.forwards,
        { label: `自定义服务 ${editing.forwards.length + 1}`, localPort: p, remotePort: p },
      ],
    });
  };

  const addPresetPortRow = (preset: PortForwardRule) => {
    if (!editing) return;
    if (
      editing.forwards.some(
        (f) => f.localPort === preset.localPort && f.remotePort === preset.remotePort
      )
    ) {
      onToast("info", `端口映射 ${preset.localPort}→${preset.remotePort} 已存在`);
      return;
    }
    setEditing({
      ...editing,
      forwards: [...editing.forwards, { ...preset }],
    });
  };

  const validateForwards = (forwards: PortForwardRule[]): string | null => {
    if (!forwards.length) return "至少需要一条端口转发规则";
    const localSet = new Set<number>();
    for (const r of forwards) {
      if (
        !Number.isInteger(r.localPort) ||
        r.localPort < 1 ||
        r.localPort > 65535 ||
        !Number.isInteger(r.remotePort) ||
        r.remotePort < 1 ||
        r.remotePort > 65535
      ) {
        return `端口范围必须在 1–65535 之间（当前 ${r.localPort} → ${r.remotePort}）`;
      }
      if (localSet.has(r.localPort)) {
        return `本地端口 ${r.localPort} 重复，请修改其中一个本地端口`;
      }
      localSet.add(r.localPort);
    }
    return null;
  };

  const handleSave = async (restartAfterSave = false) => {
    if (!editing) return;
    if (!editing.accountId || !editing.sessionName.trim()) {
      onToast("error", "请选择归属账号并填写会话名称");
      return;
    }
    const err = validateForwards(editing.forwards);
    if (err) {
      onToast("error", err);
      return;
    }
    try {
      const saved = await api.saveTunnel(editing);
      if (restartAfterSave) {
        await api.haltTunnel(saved.config.id).catch(() => {});
        await api.launchTunnel(saved.config.id);
        onToast("success", "端口配置已保存并自动重启隧道生效");
      } else {
        onToast("success", "SSH 隧道配置已保存");
      }
      await onRefreshTunnels();
      setEditing(null);
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const handleQuickAddPort = async (t: TunnelRuntimeState) => {
    const label = quickLabel.trim() || `自定义端口 ${quickRemotePort}`;
    const updated: TunnelConfig = {
      ...t.config,
      forwards: [
        ...t.config.forwards,
        { label, localPort: quickLocalPort, remotePort: quickRemotePort },
      ],
    };
    const err = validateForwards(updated.forwards);
    if (err) {
      onToast("error", err);
      return;
    }
    const wasActive =
      t.status === "connected" ||
      t.status === "connecting" ||
      t.status === "reconnecting";
    setBusyId(t.config.id);
    try {
      await api.saveTunnel(updated);
      if (wasActive) {
        await api.haltTunnel(t.config.id).catch(() => {});
        await api.launchTunnel(t.config.id);
        onToast("success", `已添加 ${label} (${quickLocalPort}→${quickRemotePort}) 并重启隧道生效`);
      } else {
        onToast("success", `已添加自定义端口 ${label} (${quickLocalPort}→${quickRemotePort})`);
      }
      setQuickAddTunnelId(null);
      setQuickLabel("");
      await onRefreshTunnels();
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setBusyId(null);
    }
  };

  const handleQuickRemovePort = async (t: TunnelRuntimeState, idx: number) => {
    if (t.config.forwards.length <= 1) {
      onToast("error", "隧道至少保留 1 条端口映射规则");
      return;
    }
    const updated: TunnelConfig = {
      ...t.config,
      forwards: t.config.forwards.filter((_, i) => i !== idx),
    };
    const wasActive =
      t.status === "connected" ||
      t.status === "connecting" ||
      t.status === "reconnecting";
    setBusyId(t.config.id);
    try {
      await api.saveTunnel(updated);
      if (wasActive) {
        await api.haltTunnel(t.config.id).catch(() => {});
        await api.launchTunnel(t.config.id);
      }
      await onRefreshTunnels();
      onToast("info", "已移除该端口映射");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setBusyId(null);
    }
  };

  const handleStart = async (id: string) => {
    setBusyId(id);
    try {
      await api.launchTunnel(id);
      await onRefreshTunnels();
      onToast("success", "SSH 保活隧道已启动");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setBusyId(null);
    }
  };

  const handleStop = async (id: string) => {
    setBusyId(id);
    try {
      await api.haltTunnel(id);
      await onRefreshTunnels();
      onToast("info", "SSH 隧道已停止");
    } catch (e) {
      onToast("error", String(e));
    } finally {
      setBusyId(null);
    }
  };

  const handleDelete = async (id: string) => {
    if (!window.confirm("确定删除该 SSH 隧道配置？")) return;
    try {
      await api.removeTunnel(id);
      await onRefreshTunnels();
      onToast("info", "已删除隧道");
    } catch (e) {
      onToast("error", String(e));
    }
  };

  const copyPortUrl = async (rule: PortForwardRule) => {
    const isMcp = rule.label.toLowerCase().includes("mcp") || rule.remotePort === 10588;
    const url = isMcp
      ? `http://127.0.0.1:${rule.localPort}/mcp`
      : `http://127.0.0.1:${rule.localPort}`;
    try {
      await navigator.clipboard.writeText(url);
      onToast("success", `已复制地址：${url}`);
    } catch {
      onToast("info", url);
    }
  };

  const statusBadge = (status: TunnelRuntimeState["status"]) => {
    switch (status) {
      case "connected":
        return "bg-emerald-500/15 text-emerald-300 border-emerald-500/35";
      case "connecting":
        return "bg-cyan-500/15 text-cyan-300 border-cyan-500/35";
      case "reconnecting":
        return "bg-amber-500/15 text-amber-300 border-amber-500/35";
      case "error":
        return "bg-rose-500/15 text-rose-300 border-rose-500/35";
      default:
        return "bg-slate-800 text-slate-400 border-white/10";
    }
  };

  const statusText: Record<TunnelRuntimeState["status"], string> = {
    connected: "已连接 · 保活中",
    connecting: "正在建立连接",
    reconnecting: "自动重连中",
    error: "异常断开",
    stopped: "已停止",
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold text-white tracking-tight">
            SSH 隧道与断线保活中心
          </h1>
          <p className="text-xs text-slate-400 mt-1">
            单条压缩 SSH 隧道复用任意数量自定义端口（ComfyUI 8188 / Toonflow Web 13000→3000 / Toonflow MCP 10589→10588 等），支持随时增删端口、心跳保活与 HTTP 429 自动 <code className="text-cyan-300">--force</code> 恢复
          </p>
        </div>
        <button
          onClick={openNewTunnel}
          className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-gradient-to-r from-cyan-400 to-emerald-400 text-slate-950 hover:brightness-110"
        >
          <Plus className="w-3.5 h-3.5" />
          新建 SSH 保活隧道
        </button>
      </div>

      {loading && tunnels.length === 0 ? (
        <div className="rounded-2xl bg-[#121722] border border-white/8 p-12 text-center">
          <div className="w-12 h-12 mx-auto rounded-2xl bg-cyan-500/12 border border-cyan-500/25 flex items-center justify-center mb-4">
            <Loader2 className="w-6 h-6 text-cyan-400 animate-spin" />
          </div>
          <p className="text-sm font-medium text-slate-200">正在加载 SSH 保活隧道配置...</p>
          <p className="text-xs text-slate-500 mt-1">正在恢复已保存的多端口映射与保活状态</p>
        </div>
      ) : tunnels.length === 0 ? (
        <div className="rounded-2xl bg-[#121722] border border-dashed border-white/12 p-12 text-center">
          <Cable className="w-8 h-8 text-cyan-400/60 mx-auto mb-3" />
          <p className="text-sm font-medium text-slate-200">尚未配置 SSH 保活隧道</p>
          <p className="text-xs text-slate-500 mt-1 max-w-md mx-auto">
            创建隧道即可将远端 ComfyUI (8188)、Toonflow Web (3000→13000)、Toonflow MCP (10588→10589) 或任意自定义端口安全映射至本机。
          </p>
          <button
            onClick={openNewTunnel}
            className="mt-4 px-4 py-2 rounded-lg text-xs font-semibold bg-cyan-400 text-slate-950"
          >
            立即创建隧道
          </button>
        </div>
      ) : (
        <div className="space-y-4">
          {tunnels.map((t) => {
            const acc = accounts.find((a) => a.id === t.config.accountId);
            const active =
              t.status === "connected" ||
              t.status === "connecting" ||
              t.status === "reconnecting";
            const isQuickOpen = quickAddTunnelId === t.config.id;

            return (
              <div
                key={t.config.id}
                className={`rounded-xl bg-[#121722] border p-4 space-y-3.5 ${
                  t.status === "connected"
                    ? "border-emerald-500/35"
                    : t.status === "reconnecting"
                    ? "border-amber-500/35"
                    : "border-white/8"
                }`}
              >
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div>
                    <div className="flex items-center gap-2">
                      <span className="text-sm font-semibold text-white">
                        {t.config.name}
                      </span>
                      <span
                        className={`px-2 py-0.5 rounded-full text-[11px] font-medium border ${statusBadge(
                          t.status
                        )}`}
                      >
                        {statusText[t.status]}
                      </span>
                      {t.latencyMs != null && t.status === "connected" && (
                        <span className="text-[11px] font-mono text-emerald-400">
                          RTT {t.latencyMs}ms
                        </span>
                      )}
                    </div>
                    <div className="text-[11px] font-mono text-slate-400 mt-1">
                      会话: <b className="text-slate-200">{t.config.sessionName}</b>
                      {" · "}
                      账号: {acc?.email ?? t.config.accountId}
                      {t.pid ? ` · PID ${t.pid}` : ""}
                      {" · "}
                      心跳 {t.config.serverAliveInterval}s × {t.config.serverAliveCountMax}
                      {" · "}
                      重连 {t.reconnectCount} 次
                      {t.lastProbeAt ? ` · 探活 ${formatShortTime(t.lastProbeAt)}` : ""}
                    </div>
                  </div>

                  <div className="flex items-center gap-2">
                    {active ? (
                      <button
                        onClick={() => handleStop(t.config.id)}
                        disabled={busyId === t.config.id}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-rose-500/20 text-rose-300 border border-rose-500/35 hover:bg-rose-500/30"
                      >
                        <Square className="w-3 h-3" /> 停止隧道
                      </button>
                    ) : (
                      <button
                        onClick={() => handleStart(t.config.id)}
                        disabled={busyId === t.config.id}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-500 text-slate-950 hover:brightness-110"
                      >
                        <Play className="w-3 h-3" /> 启动保活
                      </button>
                    )}
                    <button
                      onClick={() => {
                        if (isQuickOpen) {
                          setQuickAddTunnelId(null);
                        } else {
                          const np = nextUnusedPort(t.config.forwards, 9000);
                          setQuickLabel("");
                          setQuickLocalPort(np);
                          setQuickRemotePort(np);
                          setQuickAddTunnelId(t.config.id);
                        }
                      }}
                      className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs bg-cyan-500/15 text-cyan-300 border border-cyan-500/30 hover:bg-cyan-500/25"
                    >
                      <Plus className="w-3 h-3" /> 自定义端口
                    </button>
                    <button
                      onClick={() => {
                        setEditing({ ...t.config, forwards: t.config.forwards.map((r) => ({ ...r })) });
                        setEditingWasRunning(active);
                        checkPorts(t.config.forwards);
                      }}
                      className="px-2.5 py-1.5 rounded-lg text-xs bg-slate-800 text-slate-300 hover:bg-slate-700"
                    >
                      编辑
                    </button>
                    <button
                      onClick={() => handleDelete(t.config.id)}
                      className="p-1.5 rounded-lg bg-slate-800 text-slate-400 hover:text-rose-300"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>

                {/* Port Forward Chips */}
                <div className="flex flex-wrap gap-2">
                  {t.config.forwards.map((rule, idx) => (
                    <div
                      key={`${rule.localPort}-${rule.remotePort}-${idx}`}
                      className="inline-flex items-center gap-2 px-3 py-1.5 rounded-lg bg-slate-950/75 border border-white/8 text-xs font-mono"
                    >
                      <span className="text-slate-300 font-sans font-medium">{rule.label}</span>
                      <span className="text-cyan-300">
                        127.0.0.1:{rule.localPort} → VM:{rule.remotePort}
                      </span>
                      <button
                        onClick={() => copyPortUrl(rule)}
                        title="复制访问地址（ComfyUI 防 403 推荐粘贴至新标签栏）"
                        className="text-slate-400 hover:text-white transition"
                      >
                        <Copy className="w-3 h-3" />
                      </button>
                      <button
                        onClick={() =>
                          api.openExternalUrl(`http://127.0.0.1:${rule.localPort}`)
                        }
                        title="在浏览器打开本地映射地址"
                        className="inline-flex items-center gap-0.5 text-[11px] text-amber-300 hover:text-amber-200"
                      >
                        <ExternalLink className="w-3 h-3" /> 打开
                      </button>
                      {t.config.forwards.length > 1 && (
                        <button
                          onClick={() => handleQuickRemovePort(t, idx)}
                          title="移除此端口"
                          className="text-slate-500 hover:text-rose-300 transition"
                        >
                          <X className="w-3 h-3" />
                        </button>
                      )}
                    </div>
                  ))}
                </div>

                {/* Inline Quick Custom Port Adder */}
                {isQuickOpen && (
                  <div className="rounded-lg bg-slate-950/90 border border-cyan-500/30 p-3 flex flex-wrap items-end gap-2.5 text-xs">
                    <div className="flex-1 min-w-[140px]">
                      <label className="block text-[10px] text-slate-400 mb-1">服务名称</label>
                      <input
                        value={quickLabel}
                        onChange={(e) => setQuickLabel(e.target.value)}
                        placeholder="如 Toonflow MCP / API"
                        className="w-full px-2.5 py-1.5 rounded bg-slate-900 border border-white/10 text-white"
                      />
                    </div>
                    <div className="w-28">
                      <label className="block text-[10px] text-slate-400 mb-1">本机端口</label>
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={quickLocalPort}
                        onChange={(e) => setQuickLocalPort(Number(e.target.value))}
                        className="w-full px-2.5 py-1.5 rounded bg-slate-900 border border-white/10 font-mono text-white"
                      />
                    </div>
                    <div className="w-28">
                      <label className="block text-[10px] text-slate-400 mb-1">远端 VM 端口</label>
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={quickRemotePort}
                        onChange={(e) => setQuickRemotePort(Number(e.target.value))}
                        className="w-full px-2.5 py-1.5 rounded bg-slate-900 border border-white/10 font-mono text-white"
                      />
                    </div>
                    <button
                      onClick={() => handleQuickAddPort(t)}
                      disabled={busyId === t.config.id}
                      className="px-3 py-1.5 rounded-lg font-semibold bg-cyan-400 text-slate-950 hover:brightness-110"
                    >
                      {active ? "添加并重启生效" : "确认添加"}
                    </button>
                    <button
                      onClick={() => setQuickAddTunnelId(null)}
                      className="px-2 py-1.5 rounded-lg text-slate-400 hover:text-white"
                    >
                      取消
                    </button>
                  </div>
                )}

                {t.lastError && (
                  <div className="text-[11px] font-mono text-rose-300 bg-rose-500/10 border border-rose-500/20 rounded-lg px-3 py-1.5">
                    {t.lastError}
                  </div>
                )}

                {t.recentLogs.length > 0 && (
                  <div className="rounded-lg bg-slate-950/70 border border-white/5 p-2.5 max-h-28 overflow-y-auto text-[10px] font-mono text-slate-400 space-y-0.5">
                    {t.recentLogs.slice(-8).map((line, i) => (
                      <div key={i} className="truncate">
                        {line}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* Tunnel Editor Modal */}
      {editing && (
        <div className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="w-full max-w-2xl rounded-2xl bg-[#131926] border border-white/12 shadow-2xl overflow-hidden">
            <div className="flex items-center justify-between px-5 py-4 border-b border-white/8">
              <h3 className="text-sm font-semibold text-white">配置 SSH 多端口保活隧道</h3>
              <button
                onClick={() => setEditing(null)}
                className="p-1 text-slate-400 hover:text-white"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="p-5 space-y-4 text-xs max-h-[82vh] overflow-y-auto">
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <div>
                  <label className="block text-slate-400 mb-1">隧道名称</label>
                  <input
                    value={editing.name}
                    onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                    className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-white"
                  />
                </div>
                <div>
                  <label className="block text-slate-400 mb-1">归属账号</label>
                  <select
                    value={editing.accountId}
                    onChange={(e) => setEditing({ ...editing, accountId: e.target.value })}
                    className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 text-white"
                  >
                    {accounts.map((a) => (
                      <option key={a.id} value={a.id}>
                        {a.alias} ({a.email})
                      </option>
                    ))}
                  </select>
                </div>
                <div>
                  <label className="block text-slate-400 mb-1">会话名称 (-s)</label>
                  <input
                    value={editing.sessionName}
                    onChange={(e) =>
                      setEditing({ ...editing, sessionName: e.target.value })
                    }
                    list="active-sessions-datalist"
                    className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                  />
                  <datalist id="active-sessions-datalist">
                    {sessions.map((s) => (
                      <option key={`${s.accountId}-${s.name}`} value={s.name} />
                    ))}
                  </datalist>
                </div>
              </div>

              {/* Port Forwarding Rules */}
              <div className="space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-slate-200 font-medium">
                    端口转发规则（单条 SSH 隧道并发复用，支持任意自定义添加）
                  </span>
                  <div className="flex items-center gap-2">
                    <button
                      onClick={() => checkPorts(editing.forwards)}
                      className="inline-flex items-center gap-1 text-[11px] text-cyan-300 hover:text-cyan-200"
                    >
                      <RefreshCw className="w-3 h-3" /> 检测端口冲突
                    </button>
                    <button
                      onClick={addCustomPortRow}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-amber-500/20 text-amber-300 border border-amber-500/35 hover:bg-amber-500/30"
                    >
                      <Plus className="w-3 h-3" /> 添加自定义端口
                    </button>
                  </div>
                </div>

                {/* Quick presets */}
                <div className="flex flex-wrap gap-1.5">
                  <button
                    onClick={() =>
                      setEditing({
                        ...editing,
                        forwards: TOONFLOW_TRIPLE_BUNDLE.map((r) => ({ ...r })),
                      })
                    }
                    className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-amber-500/15 border border-amber-500/30 text-[11px] text-amber-300 hover:bg-amber-500/25 font-medium"
                  >
                    <Layers className="w-3 h-3" /> 一键三端口 (ComfyUI + Toonflow + MCP)
                  </button>
                  {PORT_PRESETS.map((p) => (
                    <button
                      key={p.label}
                      onClick={() => addPresetPortRow(p)}
                      className="px-2 py-1 rounded-md bg-slate-800/80 text-[11px] text-slate-300 hover:bg-slate-700"
                    >
                      + {p.label} ({p.localPort}→{p.remotePort})
                    </button>
                  ))}
                </div>

                {/* Column Header */}
                <div className="grid grid-cols-12 gap-2 px-1 text-[10px] text-slate-500">
                  <div className="col-span-4">服务名称</div>
                  <div className="col-span-3">本机端口 (127.0.0.1)</div>
                  <div className="col-span-3">远端 VM 端口</div>
                  <div className="col-span-2 text-right">状态/操作</div>
                </div>

                <div className="space-y-2">
                  {editing.forwards.map((rule, idx) => (
                    <div key={idx} className="grid grid-cols-12 gap-2 items-center">
                      <input
                        value={rule.label}
                        onChange={(e) => {
                          const next = [...editing.forwards];
                          next[idx] = { ...rule, label: e.target.value };
                          setEditing({ ...editing, forwards: next });
                        }}
                        placeholder="如 Toonflow MCP"
                        className="col-span-4 px-2.5 py-1.5 rounded-lg bg-slate-950 border border-white/10 text-white"
                      />
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={rule.localPort}
                        onChange={(e) => {
                          const next = [...editing.forwards];
                          next[idx] = { ...rule, localPort: Number(e.target.value) };
                          setEditing({ ...editing, forwards: next });
                        }}
                        placeholder="本机端口"
                        className="col-span-3 px-2.5 py-1.5 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                      />
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={rule.remotePort}
                        onChange={(e) => {
                          const next = [...editing.forwards];
                          next[idx] = { ...rule, remotePort: Number(e.target.value) };
                          setEditing({ ...editing, forwards: next });
                        }}
                        placeholder="远端端口"
                        className="col-span-3 px-2.5 py-1.5 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                      />
                      <div className="col-span-2 flex items-center justify-end gap-1.5">
                        {portStatus[rule.localPort] !== undefined && (
                          <span
                            className={`text-[10px] font-mono ${
                              portStatus[rule.localPort]
                                ? "text-emerald-400"
                                : "text-rose-400"
                            }`}
                          >
                            {portStatus[rule.localPort] ? "空闲" : "占用"}
                          </span>
                        )}
                        {editing.forwards.length > 1 && (
                          <button
                            onClick={() =>
                              setEditing({
                                ...editing,
                                forwards: editing.forwards.filter((_, i) => i !== idx),
                              })
                            }
                            className="p-1 text-slate-400 hover:text-rose-300"
                          >
                            <X className="w-3.5 h-3.5" />
                          </button>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              </div>

              {/* Keepalive tuning */}
              <div className="grid grid-cols-2 gap-3 pt-2 border-t border-white/8">
                <div>
                  <label className="block text-slate-400 mb-1">
                    ServerAliveInterval (秒)
                  </label>
                  <input
                    type="number"
                    min={5}
                    max={120}
                    value={editing.serverAliveInterval}
                    onChange={(e) =>
                      setEditing({
                        ...editing,
                        serverAliveInterval: Number(e.target.value),
                      })
                    }
                    className="w-full px-3 py-1.5 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                  />
                </div>
                <div>
                  <label className="block text-slate-400 mb-1">
                    ServerAliveCountMax (次)
                  </label>
                  <input
                    type="number"
                    min={1}
                    max={10}
                    value={editing.serverAliveCountMax}
                    onChange={(e) =>
                      setEditing({
                        ...editing,
                        serverAliveCountMax: Number(e.target.value),
                      })
                    }
                    className="w-full px-3 py-1.5 rounded-lg bg-slate-950 border border-white/10 font-mono text-white"
                  />
                </div>
              </div>

              <div className="flex flex-wrap gap-4 text-slate-300">
                <label className="inline-flex items-center gap-1.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={editing.autoReconnect}
                    onChange={(e) =>
                      setEditing({ ...editing, autoReconnect: e.target.checked })
                    }
                    className="accent-cyan-400"
                  />
                  断线自动重连（退避保活）
                </label>
                <label className="inline-flex items-center gap-1.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={editing.forceOn429}
                    onChange={(e) =>
                      setEditing({ ...editing, forceOn429: e.target.checked })
                    }
                    className="accent-cyan-400"
                  />
                  遇到 HTTP 429 自动 --force 清理僵死 sshd
                </label>
                <label className="inline-flex items-center gap-1.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={editing.compression}
                    onChange={(e) =>
                      setEditing({ ...editing, compression: e.target.checked })
                    }
                    className="accent-cyan-400"
                  />
                  开启 SSH 压缩 (-C)
                </label>
              </div>

              <div className="flex justify-end gap-2 pt-3 border-t border-white/8">
                <button
                  onClick={() => setEditing(null)}
                  className="px-3 py-1.5 rounded-lg text-slate-400 hover:text-white"
                >
                  取消
                </button>
                {editingWasRunning && (
                  <button
                    onClick={() => handleSave(true)}
                    className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg font-semibold bg-amber-500 text-slate-950 hover:brightness-110"
                  >
                    <RefreshCw className="w-3.5 h-3.5" /> 保存并重启隧道
                  </button>
                )}
                <button
                  onClick={() => handleSave(false)}
                  className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg font-semibold bg-cyan-400 text-slate-950 hover:brightness-110"
                >
                  <ShieldCheck className="w-3.5 h-3.5" /> 保存隧道
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
