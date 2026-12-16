use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tauri::{AppHandle, Emitter};
use tokio_util::sync::CancellationToken;

use crate::colab::cli::run_colab_for_account;
use crate::colab::models::{SessionMonitorState, SystemMetricsSnapshot};
use crate::colab::state::{
    AppState, BoundedRing, SessionTelemetryStore, MAX_TELEMETRY_SAMPLES_PER_SESSION,
};

const TELEMETRY_PYTHON_PROBE: &str = r#"
import json, os, shutil, socket, subprocess, sys, time

def read_cpu():
    with open("/proc/stat") as f:
        parts = [int(x) for x in f.readline().split()[1:8]]
    idle = parts[3] + parts[4]
    total = sum(parts)
    return idle, total

def read_net():
    rx = tx = 0
    try:
        with open("/proc/net/dev") as f:
            for line in f.readlines()[2:]:
                if ":" not in line:
                    continue
                iface, rest = line.split(":", 1)
                if iface.strip() == "lo":
                    continue
                cols = rest.split()
                if len(cols) >= 9:
                    rx += int(cols[0])
                    tx += int(cols[8])
    except Exception:
        pass
    return rx, tx

idle1, tot1 = read_cpu()
rx1, tx1 = read_net()
t1 = time.monotonic()
time.sleep(0.25)
idle2, tot2 = read_cpu()
rx2, tx2 = read_net()
dt = max(time.monotonic() - t1, 0.05)

dtot = max(tot2 - tot1, 1)
didle = max(idle2 - idle1, 0)
cpu_pct = round(max(0.0, min(100.0, (1.0 - didle / dtot) * 100.0)), 1)
net_rx_kbps = round(max(0, rx2 - rx1) / dt / 1024.0, 1)
net_tx_kbps = round(max(0, tx2 - tx1) / dt / 1024.0, 1)

mem = {}
with open("/proc/meminfo") as f:
    for line in f:
        k, v = line.split(":", 1)
        mem[k.strip()] = int(v.strip().split()[0])
ram_total_kb = mem.get("MemTotal", 1)
ram_avail_kb = mem.get("MemAvailable", mem.get("MemFree", 0))
ram_used_kb = max(0, ram_total_kb - ram_avail_kb)

uptime_s = 0
try:
    with open("/proc/uptime") as f:
        uptime_s = int(float(f.read().split()[0]))
except Exception:
    pass

la = os.getloadavg() if hasattr(os, "getloadavg") else (0.0, 0.0, 0.0)

gpus = []
cuda_ver = None
try:
    out = subprocess.check_output(
        ["nvidia-smi", "--query-gpu=name,driver_version,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit", "--format=csv,noheader,nounits"],
        stderr=subprocess.DEVNULL, text=True, timeout=4
    )
    for line in out.strip().splitlines():
        cols = [c.strip() for c in line.split(",")]
        if len(cols) >= 5:
            def pf(v):
                try: return float(v)
                except Exception: return None
            gpus.append({
                "name": cols[0],
                "driverVersion": cols[1],
                "utilizationPercent": pf(cols[2]) or 0.0,
                "memoryUsedMb": pf(cols[3]) or 0.0,
                "memoryTotalMb": pf(cols[4]) or 0.0,
                "temperatureC": pf(cols[5]) if len(cols) > 5 else None,
                "powerDrawW": pf(cols[6]) if len(cols) > 6 else None,
                "powerLimitW": pf(cols[7]) if len(cols) > 7 else None,
            })
    smi_head = subprocess.check_output(["nvidia-smi"], stderr=subprocess.DEVNULL, text=True, timeout=4)
    import re
    m = re.search(r"CUDA Version:\s*([0-9.]+)", smi_head)
    if m:
        cuda_ver = m.group(1)
except Exception:
    pass

disks = []
seen_dev = set()
drive_mounted = os.path.isdir("/content/drive/MyDrive")
candidates = ["/", "/content"]
if drive_mounted:
    candidates.append("/content/drive/MyDrive")
for mp in candidates:
    try:
        st = os.stat(mp)
        if mp == "/content" and st.st_dev in seen_dev:
            continue
        seen_dev.add(st.st_dev)
        du = shutil.disk_usage(mp)
        total_gb = du.total / (1024**3)
        used_gb = du.used / (1024**3)
        free_gb = du.free / (1024**3)
        disks.append({
            "mountPoint": mp,
            "usedGb": round(used_gb, 2),
            "totalGb": round(total_gb, 2),
            "freeGb": round(free_gb, 2),
            "percent": round((du.used * 100.0 / du.total) if du.total else 0.0, 1),
        })
    except Exception:
        pass

top_procs = []
try:
    ps_out = subprocess.check_output(
        ["ps", "-eo", "pid,pcpu,pmem,rss,comm", "--sort=-%mem", "--no-headers"],
        stderr=subprocess.DEVNULL, text=True, timeout=3
    )
    for line in ps_out.strip().splitlines()[:6]:
        cols = line.split(None, 4)
        if len(cols) == 5:
            top_procs.append({
                "pid": int(cols[0]),
                "cpuPercent": float(cols[1]),
                "memPercent": float(cols[2]),
                "rssMb": round(float(cols[3]) / 1024.0, 1),
                "name": cols[4].strip(),
            })
except Exception:
    pass

payload = {
    "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    "hostname": socket.gethostname(),
    "uptimeSeconds": uptime_s,
    "cpuCores": os.cpu_count() or 1,
    "cpuPercent": cpu_pct,
    "loadAvg": [round(la[0], 2), round(la[1], 2), round(la[2], 2)],
    "ramUsedGb": round(ram_used_kb / (1024 * 1024), 2),
    "ramTotalGb": round(ram_total_kb / (1024 * 1024), 2),
    "ramPercent": round(ram_used_kb * 100.0 / max(ram_total_kb, 1), 1),
    "netRxKbps": net_rx_kbps,
    "netTxKbps": net_tx_kbps,
    "driveMounted": drive_mounted,
    "pythonVersion": sys.version.split()[0],
    "cudaVersion": cuda_ver,
    "gpus": gpus,
    "disks": disks,
    "topProcesses": top_procs,
}
print("__CP_TELEMETRY__" + json.dumps(payload), flush=True)
"#;

/// Perform a single telemetry probe on a Colab session.
pub async fn probe_session_metrics_once(
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    cancel: Option<CancellationToken>,
) -> Result<SystemMetricsSnapshot, String> {
    let account = state.find_account(account_id)?;
    let res = run_colab_for_account(
        state,
        &account,
        &["exec", "-s", session_name, "--timeout", "15"],
        Some(TELEMETRY_PYTHON_PROBE.as_bytes()),
        25,
        cancel,
    )
    .await?;

    if res.exit_code != 0 {
        return Err(format!(
            "监控采样失败: {}",
            res.stderr.trim().chars().take(200).collect::<String>()
        ));
    }

    let json_line = res
        .stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("__CP_TELEMETRY__"))
        .ok_or_else(|| "未收到有效的远端监控 JSON 输出".to_string())?;

    let mut snap: SystemMetricsSnapshot =
        serde_json::from_str(json_line).map_err(|e| format!("解析监控 JSON 失败: {e}"))?;
    snap.timestamp = Utc::now().to_rfc3339();
    Ok(snap)
}

/// Perform a single telemetry probe, store it in bounded history (without forcing continuous
/// polling on), and immediately push a `telemetry-updated` event to the frontend.
pub async fn probe_session_metrics_and_store(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
) -> Result<SystemMetricsSnapshot, String> {
    let key = format!("{account_id}::{session_name}");
    let default_interval = state.get_config().telemetry_interval_sec.clamp(3, 60);
    let probe = probe_session_metrics_once(state, account_id, session_name, None).await;

    let (snapshot_to_emit, ret) = match probe {
        Ok(snap) => {
            let emitted = state.telemetry.lock().ok().map(|mut map| {
                let store = map.entry(key.clone()).or_insert_with(|| SessionTelemetryStore {
                    account_id: account_id.to_string(),
                    session_name: session_name.to_string(),
                    active: false,
                    interval_sec: default_interval,
                    last_error: None,
                    history: BoundedRing::new(MAX_TELEMETRY_SAMPLES_PER_SESSION),
                });
                store.last_error = None;
                store.history.push(snap.clone());
                SessionMonitorState {
                    key: key.clone(),
                    account_id: store.account_id.clone(),
                    session_name: store.session_name.clone(),
                    active: store.active,
                    interval_sec: store.interval_sec,
                    last_error: store.last_error.clone(),
                    latest: store.history.back().cloned(),
                    history: store.history.to_vec(),
                }
            });
            (emitted, Ok(snap))
        }
        Err(e) => {
            let emitted = state.telemetry.lock().ok().map(|mut map| {
                let store = map.entry(key.clone()).or_insert_with(|| SessionTelemetryStore {
                    account_id: account_id.to_string(),
                    session_name: session_name.to_string(),
                    active: false,
                    interval_sec: default_interval,
                    last_error: Some(e.clone()),
                    history: BoundedRing::new(MAX_TELEMETRY_SAMPLES_PER_SESSION),
                });
                store.last_error = Some(e.clone());
                SessionMonitorState {
                    key: key.clone(),
                    account_id: store.account_id.clone(),
                    session_name: store.session_name.clone(),
                    active: store.active,
                    interval_sec: store.interval_sec,
                    last_error: store.last_error.clone(),
                    latest: store.history.back().cloned(),
                    history: store.history.to_vec(),
                }
            });
            (emitted, Err(e))
        }
    };

    if let Some(st) = snapshot_to_emit {
        let _ = app.emit("telemetry-updated", &st);
    }
    ret
}

/// Start periodic real-time system telemetry monitoring for a Colab session.
/// Must be `async` so Tauri executes it inside the Tokio runtime (calling `tokio::spawn`
/// from a sync `#[tauri::command]` panics on the main thread).
/// Stores strictly bounded ring buffer (max 60 samples) to guarantee zero memory growth.
pub async fn start_session_monitor(
    app: AppHandle,
    state: Arc<AppState>,
    account_id: String,
    session_name: String,
    interval_sec: Option<u64>,
) -> Result<SessionMonitorState, String> {
    state.find_account(&account_id)?;
    let interval = interval_sec
        .unwrap_or_else(|| state.get_config().telemetry_interval_sec)
        .clamp(3, 60);

    let key = format!("{account_id}::{session_name}");
    let task_key = format!("monitor:{key}");

    {
        let mut map = state
            .telemetry
            .lock()
            .map_err(|_| "Telemetry lock poisoned".to_string())?;
        let entry = map.entry(key.clone()).or_insert_with(|| SessionTelemetryStore {
            account_id: account_id.clone(),
            session_name: session_name.clone(),
            active: true,
            interval_sec: interval,
            last_error: None,
            history: BoundedRing::new(MAX_TELEMETRY_SAMPLES_PER_SESSION),
        });
        entry.active = true;
        entry.interval_sec = interval;
        entry.last_error = None;
    }

    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let app_bg = app.clone();
    let state_bg = state.clone();
    let key_bg = key.clone();
    let acc_bg = account_id.clone();
    let sess_bg = session_name.clone();

    let handle = tokio::spawn(async move {
        let mut consecutive_failures = 0u32;

        loop {
            if cancel_bg.is_cancelled() {
                break;
            }

            let probe = probe_session_metrics_once(
                &state_bg,
                &acc_bg,
                &sess_bg,
                Some(cancel_bg.clone()),
            )
            .await;

            if cancel_bg.is_cancelled() {
                break;
            }

            let snapshot_to_emit = {
                if let Ok(mut map) = state_bg.telemetry.lock() {
                    if let Some(store) = map.get_mut(&key_bg) {
                        match probe {
                            Ok(snap) => {
                                consecutive_failures = 0;
                                store.last_error = None;
                                store.history.push(snap);
                            }
                            Err(e) => {
                                consecutive_failures += 1;
                                store.last_error = Some(e);
                                if consecutive_failures >= 8 {
                                    store.active = false;
                                }
                            }
                        }
                        Some(SessionMonitorState {
                            key: key_bg.clone(),
                            account_id: store.account_id.clone(),
                            session_name: store.session_name.clone(),
                            active: store.active,
                            interval_sec: store.interval_sec,
                            last_error: store.last_error.clone(),
                            latest: store.history.back().cloned(),
                            history: store.history.to_vec(),
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if let Some(st) = snapshot_to_emit {
                let _ = app_bg.emit("telemetry-updated", &st);
                if !st.active {
                    state_bg.push_log(
                        Some(&app_bg),
                        "warn",
                        "monitor",
                        format!("会话 {sess_bg} 连续多次采样失败，已自动暂停监控以节省资源"),
                    );
                    break;
                }
            }

            tokio::select! {
                biased;
                _ = cancel_bg.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(interval)) => {}
            }
        }
    });

    state.tasks.register_replace(
        task_key,
        format!("系统监控 ({session_name})"),
        cancel,
        handle.abort_handle(),
    );

    let snapshot = state
        .get_session_monitors()
        .into_iter()
        .find(|m| m.key == key)
        .unwrap_or(SessionMonitorState {
            key,
            account_id,
            session_name,
            active: true,
            interval_sec: interval,
            last_error: None,
            latest: None,
            history: Vec::new(),
        });

    // Immediately notify UI so the toggle button switches to "暂停监控" without waiting for first probe.
    let _ = app.emit("telemetry-updated", &snapshot);

    Ok(snapshot)
}

pub fn stop_session_monitor(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    purge_history: bool,
) -> Result<(), String> {
    let key = format!("{account_id}::{session_name}");
    let task_key = format!("monitor:{key}");
    state.tasks.cancel(&task_key);

    let mut emitted = None;
    if let Ok(mut map) = state.telemetry.lock() {
        if purge_history {
            map.remove(&key);
            map.shrink_to_fit();
        } else if let Some(store) = map.get_mut(&key) {
            store.active = false;
            emitted = Some(SessionMonitorState {
                key: key.clone(),
                account_id: store.account_id.clone(),
                session_name: store.session_name.clone(),
                active: false,
                interval_sec: store.interval_sec,
                last_error: store.last_error.clone(),
                latest: store.history.back().cloned(),
                history: store.history.to_vec(),
            });
        }
    }

    if let Some(st) = emitted {
        let _ = app.emit("telemetry-updated", &st);
    }
    Ok(())
}
