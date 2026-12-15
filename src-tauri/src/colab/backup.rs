use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::Deserialize;
use tauri::AppHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::colab::cli::{check_drive_mounted, run_colab_for_account};
use crate::colab::lifecycle::base64_encode;
use crate::colab::models::{
    BackupProfile, TransferDirection, TransferJobState, TransferMode, TransferPhase,
};
use crate::colab::state::AppState;

const MAX_SPEED_POINTS: usize = 45;

#[derive(Debug, Deserialize)]
struct RemoteTransferStatus {
    phase: String,
    percent: f64,
    transferred_bytes: u64,
    total_bytes: u64,
    transferred_files: u64,
    skipped_files: u64,
    total_files: u64,
    speed_bps: f64,
    eta_seconds: Option<f64>,
    current_file: String,
    elapsed_seconds: f64,
    error: Option<String>,
}

/// Start a Google Drive Backup or Restore job with real-time progress monitoring.
/// Runs a detached Python worker on the Colab VM (`start_new_session=True`) so the
/// Jupyter kernel is NEVER blocked, and polls its lightweight JSON progress file every 1.5s.
pub async fn start_drive_transfer(
    app: AppHandle,
    state: Arc<AppState>,
    account_id: String,
    session_name: String,
    profile_id: String,
    direction: TransferDirection,
) -> Result<TransferJobState, String> {
    let account = state.find_account(&account_id)?;
    let profile: BackupProfile = state
        .backup_profiles
        .lock()
        .map_err(|_| "Backup profiles lock poisoned".to_string())?
        .iter()
        .find(|p| p.id == profile_id)
        .cloned()
        .ok_or_else(|| format!("备份方案 '{profile_id}' 不存在"))?;

    // Verify Google Drive is mounted before starting transfer
    let drive_ok = check_drive_mounted(&state, &account, &session_name, "/content/drive")
        .await
        .unwrap_or(false);
    if !drive_ok {
        return Err(
            "Google Drive 尚未挂载到 /content/drive/MyDrive，请先完成 Drive 自动挂载。".to_string(),
        );
    }

    let job_id = format!("xfer_{}", &Uuid::new_v4().simple().to_string()[..10]);
    let (source_path, target_path) = match direction {
        TransferDirection::Backup => (profile.vm_path.clone(), profile.drive_path.clone()),
        TransferDirection::Restore => (profile.drive_path.clone(), profile.vm_path.clone()),
    };

    let now = Utc::now().to_rfc3339();
    let initial = TransferJobState {
        job_id: job_id.clone(),
        profile_id: profile.id.clone(),
        profile_name: profile.name.clone(),
        account_id: account.id.clone(),
        session_name: session_name.clone(),
        direction: direction.clone(),
        mode: profile.mode.clone(),
        source_path: source_path.clone(),
        target_path: target_path.clone(),
        phase: TransferPhase::Queued,
        percent: 0.0,
        transferred_bytes: 0,
        total_bytes: 0,
        transferred_files: 0,
        skipped_files: 0,
        total_files: 0,
        speed_bps: 0.0,
        eta_seconds: None,
        current_file: "正在启动远端传输守护进程...".to_string(),
        elapsed_seconds: 0.0,
        started_at: now.clone(),
        updated_at: now,
        error: None,
        speed_history: Vec::new(),
    };
    state.upsert_transfer_job(Some(&app), initial.clone());

    let worker_script = build_remote_worker_script(&job_id, &profile, &direction);
    let worker_b64 = base64_encode(worker_script.as_bytes());
    let launcher = format!(
        r#"import base64, os, subprocess, sys
worker_path = "/tmp/colabpulse_worker_{job_id}.py"
with open(worker_path, "wb") as f:
    f.write(base64.b64decode("{worker_b64}"))
log_f = open("/tmp/colabpulse_worker_{job_id}.log", "wb")
proc = subprocess.Popen(
    [sys.executable, "-u", worker_path],
    stdin=subprocess.DEVNULL,
    stdout=log_f,
    stderr=subprocess.STDOUT,
    start_new_session=True,
)
with open("/tmp/colabpulse_worker_{job_id}.pid", "w") as f:
    f.write(str(proc.pid))
print(f"WORKER_LAUNCHED_PID={{proc.pid}}", flush=True)
"#
    );

    let launch_res = run_colab_for_account(
        &state,
        &account,
        &["exec", "-s", &session_name, "--timeout", "30"],
        Some(launcher.as_bytes()),
        40,
        None,
    )
    .await?;

    if launch_res.exit_code != 0 || !launch_res.stdout.contains("WORKER_LAUNCHED_PID=") {
        let mut failed = initial;
        failed.phase = TransferPhase::Failed;
        failed.error = Some(format!(
            "启动远端传输任务失败: {} {}",
            launch_res.stdout.trim(),
            launch_res.stderr.trim()
        ));
        failed.updated_at = Utc::now().to_rfc3339();
        state.upsert_transfer_job(Some(&app), failed.clone());
        return Err(failed.error.unwrap_or_else(|| "启动失败".to_string()));
    }

    let dir_label = match direction {
        TransferDirection::Backup => "备份到 Drive",
        TransferDirection::Restore => "从 Drive 恢复",
    };
    state.push_log(
        Some(&app),
        "info",
        "backup",
        format!(
            "已启动{dir_label}任务 [{job_id}]：{} -> {}",
            source_path, target_path
        ),
    );

    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let app_bg = app.clone();
    let state_bg = state.clone();
    let job_id_bg = job_id.clone();
    let task_key = format!("transfer:{job_id}");
    let task_key_bg = task_key.clone();

    let initial_fallback = initial.clone();
    let handle = tokio::spawn(async move {
        let mut st = initial;
        let status_probe = format!(
            r#"import os
p = "/tmp/colabpulse_status_{job_id_bg}.json"
if os.path.exists(p):
    print("__CP_XFER_JSON__" + open(p, encoding="utf-8", errors="replace").read().strip())
else:
    print("__CP_XFER_PENDING__")
"#
        );
        let mut consecutive_errors = 0u32;

        loop {
            tokio::select! {
                biased;
                _ = cancel_bg.cancelled() => {
                    // Signal remote worker to terminate cleanly
                    let kill_py = format!(
                        r#"import os, signal
open("/tmp/colabpulse_cancel_{job_id_bg}", "w").write("1")
pid_p = "/tmp/colabpulse_worker_{job_id_bg}.pid"
if os.path.exists(pid_p):
    try:
        os.killpg(int(open(pid_p).read().strip()), signal.SIGTERM)
    except Exception:
        pass
"#
                    );
                    let _ = run_colab_for_account(
                        &state_bg,
                        &account,
                        &["exec", "-s", &session_name, "--timeout", "15"],
                        Some(kill_py.as_bytes()),
                        20,
                        None,
                    )
                    .await;
                    st.phase = TransferPhase::Cancelled;
                    st.speed_bps = 0.0;
                    st.eta_seconds = None;
                    st.updated_at = Utc::now().to_rfc3339();
                    state_bg.upsert_transfer_job(Some(&app_bg), st);
                    state_bg.push_log(
                        Some(&app_bg),
                        "warn",
                        "backup",
                        format!("传输任务 [{job_id_bg}] 已取消"),
                    );
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(1600)) => {}
            }

            let poll_res = run_colab_for_account(
                &state_bg,
                &account,
                &["exec", "-s", &session_name, "--timeout", "15"],
                Some(status_probe.as_bytes()),
                25,
                Some(cancel_bg.clone()),
            )
            .await;

            match poll_res {
                Ok(out) if out.exit_code == 0 => {
                    consecutive_errors = 0;
                    if let Some(json_line) = out
                        .stdout
                        .lines()
                        .find_map(|l| l.trim().strip_prefix("__CP_XFER_JSON__"))
                    {
                        if let Ok(remote) = serde_json::from_str::<RemoteTransferStatus>(json_line)
                        {
                            st.phase = parse_phase(&remote.phase);
                            st.percent = (remote.percent * 100.0).round() / 100.0;
                            st.transferred_bytes = remote.transferred_bytes;
                            st.total_bytes = remote.total_bytes;
                            st.transferred_files = remote.transferred_files;
                            st.skipped_files = remote.skipped_files;
                            st.total_files = remote.total_files;
                            st.speed_bps = remote.speed_bps;
                            st.eta_seconds = remote.eta_seconds;
                            st.current_file = remote.current_file;
                            st.elapsed_seconds = remote.elapsed_seconds;
                            st.error = remote.error;
                            st.updated_at = Utc::now().to_rfc3339();

                            if st.speed_history.len() >= MAX_SPEED_POINTS {
                                st.speed_history.remove(0);
                            }
                            st.speed_history
                                .push((remote.speed_bps / (1024.0 * 1024.0) * 100.0).round() / 100.0);

                            state_bg.upsert_transfer_job(Some(&app_bg), st.clone());

                            if matches!(
                                st.phase,
                                TransferPhase::Completed
                                    | TransferPhase::Failed
                                    | TransferPhase::Cancelled
                            ) {
                                let (lvl, msg) = match st.phase {
                                    TransferPhase::Completed => (
                                        "success",
                                        format!(
                                            "传输任务 [{job_id_bg}] 完成：{} 个文件，共 {:.2} MB (耗时 {:.1}s)",
                                            st.transferred_files,
                                            st.transferred_bytes as f64 / (1024.0 * 1024.0),
                                            st.elapsed_seconds
                                        ),
                                    ),
                                    TransferPhase::Failed => (
                                        "error",
                                        format!(
                                            "传输任务 [{job_id_bg}] 失败：{}",
                                            st.error.as_deref().unwrap_or("未知错误")
                                        ),
                                    ),
                                    _ => ("warn", format!("传输任务 [{job_id_bg}] 已取消")),
                                };
                                state_bg.push_log(Some(&app_bg), lvl, "backup", msg);
                                break;
                            }
                        }
                    }
                }
                Ok(_) | Err(_) => {
                    consecutive_errors += 1;
                    if consecutive_errors >= 6 {
                        st.phase = TransferPhase::Failed;
                        st.error = Some("连续多次查询远端进度失败，请检查 Colab 会话是否在线".to_string());
                        st.updated_at = Utc::now().to_rfc3339();
                        state_bg.upsert_transfer_job(Some(&app_bg), st);
                        break;
                    }
                }
            }
        }
        let _ = task_key_bg;
    });

    state.tasks.register_replace(
        task_key,
        format!("Drive 传输监控 ({job_id})"),
        cancel,
        handle.abort_handle(),
    );

    Ok(state
        .transfer_jobs
        .lock()
        .ok()
        .and_then(|q| q.iter().find(|j| j.job_id == job_id).cloned())
        .unwrap_or(initial_fallback))
}

pub fn cancel_drive_transfer(state: &Arc<AppState>, job_id: &str) -> Result<(), String> {
    let key = format!("transfer:{job_id}");
    state.tasks.cancel(&key);
    Ok(())
}

fn parse_phase(s: &str) -> TransferPhase {
    match s {
        "scanning" => TransferPhase::Scanning,
        "transferring" => TransferPhase::Transferring,
        "verifying" => TransferPhase::Verifying,
        "syncing_drivefs" => TransferPhase::SyncingDrivefs,
        "completed" => TransferPhase::Completed,
        "cancelled" => TransferPhase::Cancelled,
        "failed" => TransferPhase::Failed,
        _ => TransferPhase::Queued,
    }
}

/// Generates a self-contained detached Python worker running on the Colab VM that performs
/// incremental sync, tar.gz archive/extract, or custom script execution with byte-level
/// progress tracking and atomic status JSON updates.
fn build_remote_worker_script(
    job_id: &str,
    profile: &BackupProfile,
    direction: &TransferDirection,
) -> String {
    let (src, dst) = match direction {
        TransferDirection::Backup => (&profile.vm_path, &profile.drive_path),
        TransferDirection::Restore => (&profile.drive_path, &profile.vm_path),
    };
    let mode_str = match profile.mode {
        TransferMode::Incremental => "incremental",
        TransferMode::Archive => "archive",
        TransferMode::CustomScript => "custom_script",
    };
    let dir_str = match direction {
        TransferDirection::Backup => "backup",
        TransferDirection::Restore => "restore",
    };
    let custom_script = match direction {
        TransferDirection::Backup => profile.custom_backup_script.clone().unwrap_or_default(),
        TransferDirection::Restore => profile.custom_restore_script.clone().unwrap_or_default(),
    };
    let cfg_json = serde_json::json!({
        "job_id": job_id,
        "src": src,
        "dst": dst,
        "mode": mode_str,
        "direction": dir_str,
        "excludes": profile.exclude_patterns,
        "verify_flush": profile.verify_drive_flush,
        "custom_script": custom_script,
    })
    .to_string();
    let cfg_b64 = base64_encode(cfg_json.as_bytes());

    format!(
        r#"import base64, fnmatch, json, os, shutil, subprocess, sys, tarfile, time

CFG = json.loads(base64.b64decode("{cfg_b64}").decode("utf-8"))
JOB_ID = CFG["job_id"]
STATUS_FILE = f"/tmp/colabpulse_status_{{JOB_ID}}.json"
CANCEL_FILE = f"/tmp/colabpulse_cancel_{{JOB_ID}}"
CHUNK = 4 * 1024 * 1024

state = {{
    "phase": "scanning",
    "percent": 0.0,
    "transferred_bytes": 0,
    "total_bytes": 0,
    "transferred_files": 0,
    "skipped_files": 0,
    "total_files": 0,
    "speed_bps": 0.0,
    "eta_seconds": None,
    "current_file": "Scanning files...",
    "elapsed_seconds": 0.0,
    "error": None,
}}

t0 = time.monotonic()
last_write = 0.0
last_bytes = 0
last_t = t0
ema_speed = 0.0

def is_cancelled():
    return os.path.exists(CANCEL_FILE)

def write_status(force=False):
    global last_write, last_bytes, last_t, ema_speed
    now = time.monotonic()
    if not force and (now - last_write) < 0.45:
        return
    dt = max(now - last_t, 1e-3)
    db = max(state["transferred_bytes"] - last_bytes, 0)
    inst = db / dt
    ema_speed = inst if ema_speed == 0.0 else (0.35 * inst + 0.65 * ema_speed)
    last_bytes = state["transferred_bytes"]
    last_t = now
    last_write = now

    state["elapsed_seconds"] = round(now - t0, 2)
    state["speed_bps"] = round(ema_speed, 2)
    if state["total_bytes"] > 0:
        state["percent"] = min(100.0, round(state["transferred_bytes"] * 100.0 / state["total_bytes"], 2))
        rem = max(state["total_bytes"] - state["transferred_bytes"], 0)
        state["eta_seconds"] = round(rem / ema_speed, 1) if ema_speed > 1.0 else None

    tmp = STATUS_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(state, f)
    os.replace(tmp, STATUS_FILE)

def excluded(rel_path):
    parts = rel_path.replace("\\", "/").split("/")
    for pat in CFG.get("excludes") or []:
        if fnmatch.fnmatch(rel_path, pat) or any(fnmatch.fnmatch(p, pat) for p in parts):
            return True
    return False

def collect_files(root):
    if os.path.isfile(root):
        return [("", root, os.path.getsize(root))]
    items = []
    for dp, dns, fns in os.walk(root):
        rel_dir = os.path.relpath(dp, root)
        if rel_dir == ".":
            rel_dir = ""
        dns[:] = [d for d in dns if not excluded(os.path.join(rel_dir, d) if rel_dir else d)]
        for fn in fns:
            rel = os.path.join(rel_dir, fn) if rel_dir else fn
            if excluded(rel):
                continue
            full = os.path.join(dp, fn)
            try:
                if os.path.islink(full):
                    continue
                sz = os.path.getsize(full)
                items.append((rel, full, sz))
            except OSError:
                pass
    return items

def run_incremental(src, dst):
    if not os.path.exists(src):
        raise FileNotFoundError(f"源路径不存在: {{src}}")
    write_status(force=True)
    items = collect_files(src)
    state["total_files"] = len(items)
    state["total_bytes"] = sum(x[2] for x in items)
    state["phase"] = "transferring"
    write_status(force=True)

    if len(items) == 0:
        state["percent"] = 100.0
        return

    src_is_file = os.path.isfile(src)
    for rel, full, sz in items:
        if is_cancelled():
            raise KeyboardInterrupt("Cancelled")
        target = dst if src_is_file else os.path.join(dst, rel)
        state["current_file"] = rel or os.path.basename(full)

        # Skip unchanged files (same size and mtime within 2s)
        if os.path.exists(target):
            try:
                st_s = os.stat(full)
                st_d = os.stat(target)
                if st_s.st_size == st_d.st_size and abs(st_s.st_mtime - st_d.st_mtime) <= 2.0:
                    state["skipped_files"] += 1
                    state["transferred_files"] += 1
                    state["transferred_bytes"] += sz
                    write_status()
                    continue
            except OSError:
                pass

        os.makedirs(os.path.dirname(target) or ".", exist_ok=True)
        tmp_dst = target + ".cp_part"
        with open(full, "rb") as fin, open(tmp_dst, "wb") as fout:
            while True:
                if is_cancelled():
                    fout.close()
                    try: os.remove(tmp_dst)
                    except OSError: pass
                    raise KeyboardInterrupt("Cancelled")
                buf = fin.read(CHUNK)
                if not buf:
                    break
                fout.write(buf)
                state["transferred_bytes"] += len(buf)
                write_status()
        try:
            shutil.copystat(full, tmp_dst)
        except OSError:
            pass
        os.replace(tmp_dst, target)
        state["transferred_files"] += 1
        write_status()

def run_archive(src, dst, direction):
    write_status(force=True)
    if direction == "backup":
        if not os.path.exists(src):
            raise FileNotFoundError(f"源路径不存在: {{src}}")
        items = collect_files(src)
        state["total_files"] = len(items)
        state["total_bytes"] = sum(x[2] for x in items)
        state["phase"] = "transferring"
        write_status(force=True)
        os.makedirs(os.path.dirname(dst) or ".", exist_ok=True)
        tmp_tar = dst + ".cp_part"
        with tarfile.open(tmp_tar, "w:gz", compresslevel=4) as tf:
            for rel, full, sz in items:
                if is_cancelled():
                    raise KeyboardInterrupt("Cancelled")
                arcname = rel or os.path.basename(full)
                state["current_file"] = arcname
                info = tf.gettarinfo(full, arcname=arcname)
                with open(full, "rb") as fin:
                    class ProgressReader:
                        def read(self, n=-1):
                            if is_cancelled():
                                raise KeyboardInterrupt("Cancelled")
                            data = fin.read(n)
                            if data:
                                state["transferred_bytes"] += len(data)
                                write_status()
                            return data
                    tf.addfile(info, ProgressReader())
                state["transferred_files"] += 1
                write_status()
        os.replace(tmp_tar, dst)
    else:
        if not os.path.isfile(src):
            raise FileNotFoundError(f"归档文件不存在: {{src}}")
        os.makedirs(dst, exist_ok=True)
        with tarfile.open(src, "r:*") as tf:
            members = [m for m in tf.getmembers() if m.isfile()]
            state["total_files"] = len(members)
            state["total_bytes"] = sum(m.size for m in members)
            state["phase"] = "transferring"
            write_status(force=True)
            for m in members:
                if is_cancelled():
                    raise KeyboardInterrupt("Cancelled")
                safe_rel = os.path.normpath(m.name).lstrip("/\\")
                if safe_rel.startswith(".."):
                    continue
                target = os.path.join(dst, safe_rel)
                os.makedirs(os.path.dirname(target) or ".", exist_ok=True)
                state["current_file"] = safe_rel
                src_f = tf.extractfile(m)
                if src_f is not None:
                    with open(target, "wb") as fout:
                        while True:
                            if is_cancelled():
                                raise KeyboardInterrupt("Cancelled")
                            buf = src_f.read(CHUNK)
                            if not buf:
                                break
                            fout.write(buf)
                            state["transferred_bytes"] += len(buf)
                            write_status()
                state["transferred_files"] += 1
                write_status()

def run_custom_script(script):
    if not script.strip():
        raise ValueError("自定义脚本内容为空")
    state["phase"] = "transferring"
    state["current_file"] = "Running custom script..."
    write_status(force=True)
    proc = subprocess.Popen(
        ["bash", "-lc", script],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    for line in proc.stdout:
        if is_cancelled():
            proc.kill()
            raise KeyboardInterrupt("Cancelled")
        line = line.strip()
        if line:
            state["current_file"] = line[:160]
            state["transferred_files"] += 1
            write_status()
    rc = proc.wait()
    if rc != 0:
        raise RuntimeError(f"自定义脚本退出码 {{rc}}")
    state["percent"] = 100.0

try:
    mode = CFG["mode"]
    if mode == "incremental":
        run_incremental(CFG["src"], CFG["dst"])
    elif mode == "archive":
        run_archive(CFG["src"], CFG["dst"], CFG["direction"])
    else:
        run_custom_script(CFG.get("custom_script", ""))

    if CFG.get("verify_flush") and CFG["direction"] == "backup":
        state["phase"] = "syncing_drivefs"
        state["current_file"] = "Flushing Google DriveFS buffers..."
        write_status(force=True)
        try:
            os.sync()
        except Exception:
            pass
        marker_dir = CFG["dst"] if os.path.isdir(CFG["dst"]) else os.path.dirname(CFG["dst"])
        if marker_dir and os.path.isdir(marker_dir):
            marker_p = os.path.join(marker_dir, ".colabpulse_last_sync")
            with open(marker_p, "w", encoding="utf-8") as mf:
                mf.write(f"job={{JOB_ID}} ts={{int(time.time())}}\n")
                mf.flush()
                os.fsync(mf.fileno())

    state["phase"] = "completed"
    state["percent"] = 100.0
    state["eta_seconds"] = 0.0
    state["current_file"] = "Done"
    write_status(force=True)
except KeyboardInterrupt:
    state["phase"] = "cancelled"
    state["error"] = "Cancelled by user"
    write_status(force=True)
except Exception as exc:
    state["phase"] = "failed"
    state["error"] = str(exc)
    write_status(force=True)
"#
    )
}
