use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tauri::AppHandle;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::colab::cli::{check_drive_mounted, run_colab_for_account};
use crate::colab::drive::{
    cancel_drive_mounts_for_session, find_active_drive_mount_id, wait_for_drive_mount_ready,
};
use crate::colab::models::{
    ExecResult, LifecyclePreset, LifecycleRunKind, LifecycleRunStage, LifecycleRunState,
    DEFAULT_SHUTDOWN_COMMAND, DEFAULT_STARTUP_COMMAND,
};
use crate::colab::process::{
    run_bounded_command, run_streaming_command, MAX_STREAM_CAPTURE_BYTES,
};
use crate::colab::proxy::{apply_proxy_env, resolve_effective_proxy};
use crate::colab::state::{AppState, MAX_TASK_LOG_LINES};
use crate::colab::tunnel::stop_tunnels_for_session;

struct LifecycleRunTracker<'a> {
    app: &'a AppHandle,
    state: &'a Arc<AppState>,
    run: LifecycleRunState,
    last_emit: Instant,
}

impl<'a> LifecycleRunTracker<'a> {
    fn new(
        app: &'a AppHandle,
        state: &'a Arc<AppState>,
        kind: LifecycleRunKind,
        account_id: &str,
        account_email: &str,
        session_name: &str,
        stage_label: &str,
        message: impl Into<String>,
    ) -> Self {
        let now = Utc::now().to_rfc3339();
        let msg = message.into();
        let run = LifecycleRunState {
            run_id: format!("lc_{}", &Uuid::new_v4().simple().to_string()[..10]),
            kind,
            account_id: account_id.to_string(),
            account_email: account_email.to_string(),
            session_name: session_name.to_string(),
            stage: LifecycleRunStage::Queued,
            stage_label: stage_label.to_string(),
            message: msg.clone(),
            started_at: now.clone(),
            updated_at: now,
            finished_at: None,
            exit_code: None,
            logs: vec![format!("[{stage_label}] {msg}")],
        };
        state.upsert_lifecycle_run(Some(app), run.clone());
        Self {
            app,
            state,
            run,
            last_emit: Instant::now(),
        }
    }

    fn set_stage(
        &mut self,
        stage: LifecycleRunStage,
        stage_label: &str,
        message: impl Into<String>,
    ) {
        let msg = message.into();
        self.run.stage = stage;
        self.run.stage_label = stage_label.to_string();
        self.run.message = msg.clone();
        self.run.updated_at = Utc::now().to_rfc3339();
        self.append_log_raw(format!("── [{stage_label}] {msg} ──"));
        self.flush_now();
    }

    fn push_line(&mut self, line: &str) {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.trim().is_empty() || trimmed.trim().starts_with("__COLABPULSE_RC__=") {
            return;
        }
        self.append_log_raw(trimmed.to_string());
        self.run.updated_at = Utc::now().to_rfc3339();
        if self.last_emit.elapsed() >= Duration::from_millis(120) {
            self.flush_now();
        }
    }

    fn finish(
        &mut self,
        stage: LifecycleRunStage,
        stage_label: &str,
        message: impl Into<String>,
        exit_code: Option<i32>,
    ) {
        let msg = message.into();
        let now = Utc::now().to_rfc3339();
        self.run.stage = stage;
        self.run.stage_label = stage_label.to_string();
        self.run.message = msg.clone();
        self.run.updated_at = now.clone();
        self.run.finished_at = Some(now);
        self.run.exit_code = exit_code;
        self.append_log_raw(format!("=== [{stage_label}] {msg} ==="));
        self.flush_now();
    }

    fn append_log_raw(&mut self, line: String) {
        if self.run.logs.len() >= MAX_TASK_LOG_LINES {
            let drop_n = self.run.logs.len() - MAX_TASK_LOG_LINES + 1;
            self.run.logs.drain(0..drop_n);
        }
        self.run.logs.push(line);
    }

    fn flush_now(&mut self) {
        self.last_emit = Instant::now();
        self.state
            .upsert_lifecycle_run(Some(self.app), self.run.clone());
    }
}

pub const COMFY_TOONFLOW_STARTUP_CMD: &str = r#"echo "=== ColabPulse Startup: ComfyUI + Toonflow ==="
nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader 2>/dev/null || echo "CPU / TPU Runtime"
df -h / /content
if [ ! -d /content/drive/MyDrive ]; then
  echo "[startup] WARN: /content/drive/MyDrive 尚未挂载，请先挂载 Drive 后再恢复环境"
  exit 0
fi
if [ -f /content/drive/MyDrive/Toonflow_Storage/restore_all.sh ]; then
  echo "[startup] Running /content/drive/MyDrive/Toonflow_Storage/restore_all.sh ..."
  AUTO_PULL_WORKFLOW_MODELS=0 bash /content/drive/MyDrive/Toonflow_Storage/restore_all.sh
  if [ -f /content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py ]; then
    echo "[startup] Concurrently pulling ComfyUI workflow models..."
    python3 /content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py
  fi
elif [ -f /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh ]; then
  echo "[startup] Running /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh ..."
  ENABLE_CLOUDFLARED=0 bash /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh
  if [ -f /content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py ]; then
    echo "[startup] Concurrently pulling ComfyUI workflow models..."
    python3 /content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py
  fi
else
  mkdir -p /content/workspace
  echo "[startup] 未找到历史恢复脚本，基础工作目录已就绪"
fi"#;

pub const COMFY_TOONFLOW_SHUTDOWN_CMD: &str = r#"echo "=== ColabPulse Graceful Shutdown: ComfyUI + Toonflow Backup ==="
if [ -f /content/drive/MyDrive/Toonflow_Storage/backup_all.sh ]; then
  KEEP_RUNNING=0 bash /content/drive/MyDrive/Toonflow_Storage/backup_all.sh
elif [ -f /content/drive/MyDrive/ComfyUI_Storage/backup_comfyui.sh ]; then
  bash /content/drive/MyDrive/ComfyUI_Storage/backup_comfyui.sh
  sync
else
  sync
  if [ -d /content/drive/MyDrive ]; then
    sync /content/drive/MyDrive 2>/dev/null || true
  fi
fi
echo "[shutdown] 云端 ComfyUI + Toonflow 刷盘备份完成""#;

pub const TOONFLOW_LOCAL_PRE_BOOT_CMD: &str = r#"SCRIPT="$HOME/.gemini/config/skills/colab-comfyui-deployer/scripts/sync_toonflow_drive.sh"
if [ -f "$SCRIPT" ]; then
  echo "[local-boot] 推送本机 Toonflow 工作区/资产/providers/skills 到 Google Drive..."
  bash "$SCRIPT" push
else
  echo "[local-boot] 未找到 sync_toonflow_drive.sh，跳过本机推送"
fi"#;

pub const TOONFLOW_LOCAL_BEFORE_STOP_CMD: &str = r#"SCRIPT="$HOME/.gemini/config/skills/colab-comfyui-deployer/scripts/sync_toonflow_drive.sh"
if [ -f "$SCRIPT" ] && [ -n "${COLAB_BACKUP_MARKER:-}" ]; then
  echo "[local-verify] 等待本机 Google Drive 桌面端确认落盘 BACKUP_MARKER=$COLAB_BACKUP_MARKER ..."
  bash "$SCRIPT" wait-local --marker "$COLAB_BACKUP_MARKER" --timeout 240
else
  echo "[local-verify] 未检测到 BACKUP_MARKER 或同步脚本，跳过桌面端核验"
fi"#;

pub const TOONFLOW_LOCAL_AFTER_STOP_CMD: &str = r#"SCRIPT="$HOME/.gemini/config/skills/colab-comfyui-deployer/scripts/sync_toonflow_drive.sh"
if [ -f "$SCRIPT" ]; then
  echo "[local-pull] 从 Google Drive 拉取最新 workspaces/assets/providers/skills 回本机 Toonflow..."
  bash "$SCRIPT" pull
fi"#;

pub fn builtin_lifecycle_presets() -> Vec<LifecyclePreset> {
    vec![
        LifecyclePreset {
            id: "comfy-toonflow-full".to_string(),
            name: "ComfyUI + Toonflow 双端同步流（会话历史）".to_string(),
            description: "开机推送本机 Toonflow → 远端 restore_all.sh 一键恢复 ComfyUI+Toonflow 并自动并发拉取全部工作流模型；关机远端 backup_all.sh → 等待本机 Drive 确认 BACKUP_MARKER 落盘后再停机 → 回拉本机项目。".to_string(),
            startup_command: COMFY_TOONFLOW_STARTUP_CMD.to_string(),
            shutdown_command: COMFY_TOONFLOW_SHUTDOWN_CMD.to_string(),
            local_pre_boot_command: TOONFLOW_LOCAL_PRE_BOOT_CMD.to_string(),
            local_before_stop_command: TOONFLOW_LOCAL_BEFORE_STOP_CMD.to_string(),
            local_after_stop_command: TOONFLOW_LOCAL_AFTER_STOP_CMD.to_string(),
        },
        LifecyclePreset {
            id: "standard".to_string(),
            name: "默认通用环境".to_string(),
            description: "开机检查 GPU/磁盘并初始化 /content/workspace；关机自动 sync 刷新缓存与 Google Drive。".to_string(),
            startup_command: DEFAULT_STARTUP_COMMAND.to_string(),
            shutdown_command: DEFAULT_SHUTDOWN_COMMAND.to_string(),
            local_pre_boot_command: String::new(),
            local_before_stop_command: String::new(),
            local_after_stop_command: String::new(),
        },
        LifecyclePreset {
            id: "comfyui".to_string(),
            name: "纯 ComfyUI Drive 恢复/备份流".to_string(),
            description: "仅恢复/备份 /content/drive/MyDrive/ComfyUI_Storage 下的 ComfyUI 环境。".to_string(),
            startup_command: r#"echo "=== ComfyUI Boot Check ==="
nvidia-smi --query-gpu=name,memory.total --format=csv,noheader 2>/dev/null || true
if [ -f /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh ]; then
  echo "[startup] Running restore_comfyui.sh..."
  ENABLE_CLOUDFLARED=0 bash /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh
  if [ -f /content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py ]; then
    echo "[startup] Concurrently pulling ComfyUI workflow models..."
    python3 /content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py
  fi
else
  echo "[startup] No restore_comfyui.sh found yet, ready for setup."
fi"#.to_string(),
            shutdown_command: r#"echo "=== ComfyUI Safe Shutdown ==="
if [ -f /content/drive/MyDrive/ComfyUI_Storage/backup_comfyui.sh ]; then
  bash /content/drive/MyDrive/ComfyUI_Storage/backup_comfyui.sh
fi
sync
echo "[shutdown] Backup and sync completed.""#.to_string(),
            local_pre_boot_command: String::new(),
            local_before_stop_command: String::new(),
            local_after_stop_command: String::new(),
        },
        LifecyclePreset {
            id: "jupyter-lab".to_string(),
            name: "JupyterLab 后台服务（8888 端口）".to_string(),
            description: "开机后台启动无密码本地监听的 JupyterLab（配合 SSH 隧道 8888->8888 使用）。".to_string(),
            startup_command: r#"mkdir -p /content/workspace
nohup jupyter lab --ip=127.0.0.1 --port=8888 --no-browser --allow-root --ServerApp.token='' --ServerApp.password='' --notebook-dir=/content/workspace >/content/jupyterlab.log 2>&1 &
sleep 2
echo "JupyterLab launched on 127.0.0.1:8888 (PID $!)""#.to_string(),
            shutdown_command: r#"pkill -f "jupyter-lab" 2>/dev/null || true
sync
echo "JupyterLab stopped and buffers flushed.""#.to_string(),
            local_pre_boot_command: String::new(),
            local_before_stop_command: String::new(),
            local_after_stop_command: String::new(),
        },
    ]
}

/// Resolve effective startup command for an account (per-account override -> global default).
pub fn resolve_startup_command(state: &AppState, account_id: &str) -> String {
    let cfg = state.get_config();
    cfg.account_overrides
        .get(account_id)
        .and_then(|o| o.startup_command.as_ref())
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or(cfg.default_startup_command)
}

/// Resolve effective shutdown command for an account (per-account override -> global default).
pub fn resolve_shutdown_command(state: &AppState, account_id: &str) -> String {
    let cfg = state.get_config();
    cfg.account_overrides
        .get(account_id)
        .and_then(|o| o.shutdown_command.as_ref())
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or(cfg.default_shutdown_command)
}

/// Run a local shell script on the user's host machine (macOS/Linux `bash -lc`, Windows `powershell -NoProfile -Command`),
/// injecting contextual env vars (`COLAB_SESSION`, `COLAB_ACCOUNT_EMAIL`, `COLAB_BACKUP_MARKER`).
pub async fn run_local_shell_script(
    state: &Arc<AppState>,
    script: &str,
    extra_env: &[(&str, &str)],
    timeout_sec: u64,
) -> Result<ExecResult, String> {
    if script.trim().is_empty() {
        return Ok(ExecResult {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 0,
            truncated: false,
        });
    }

    let cfg = state.get_config();
    let proxy = resolve_effective_proxy(&cfg);

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", script]);
        c
    };

    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut c = Command::new("bash");
        c.args(["-lc", script]);
        c
    };

    apply_proxy_env(&mut cmd, proxy.as_deref());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    run_bounded_command(
        cmd,
        None,
        Duration::from_secs(timeout_sec.clamp(10, 3600)),
        None,
        &state.children,
    )
    .await
}

async fn run_local_shell_script_streaming<F>(
    state: &Arc<AppState>,
    script: &str,
    extra_env: &[(&str, &str)],
    timeout_sec: u64,
    cancel: Option<CancellationToken>,
    on_line: F,
) -> Result<ExecResult, String>
where
    F: FnMut(bool, &str) + Send,
{
    if script.trim().is_empty() {
        return Ok(ExecResult {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 0,
            truncated: false,
        });
    }

    let cfg = state.get_config();
    let proxy = resolve_effective_proxy(&cfg);

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", script]);
        c
    };

    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut c = Command::new("bash");
        c.args(["-lc", script]);
        c
    };

    apply_proxy_env(&mut cmd, proxy.as_deref());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    run_streaming_command(
        cmd,
        None,
        Duration::from_secs(timeout_sec.clamp(10, 3600)),
        cancel,
        &state.children,
        on_line,
    )
    .await
}

/// Execute an arbitrary shell script (multi-line bash) safely inside a Colab VM via `colab exec`.
pub async fn run_remote_shell_script(
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    script: &str,
    timeout_sec: u64,
) -> Result<ExecResult, String> {
    run_remote_shell_script_cancellable(state, account_id, session_name, script, timeout_sec, None)
        .await
}

pub async fn run_remote_shell_script_cancellable(
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    script: &str,
    timeout_sec: u64,
    cancel: Option<&CancellationToken>,
) -> Result<ExecResult, String> {
    let account = state.find_account(account_id)?;
    let encoded = base64_encode(script.as_bytes());
    let timeout = timeout_sec.clamp(10, 3600);

    let py_wrapper = format!(
        r#"import base64, subprocess, sys
script = base64.b64decode("{encoded}").decode("utf-8", errors="replace")
proc = subprocess.Popen(
    ["bash", "-lc", script],
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
    bufsize=1,
)
try:
    for line in proc.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()
    rc = proc.wait(timeout={timeout})
except subprocess.TimeoutExpired:
    proc.kill()
    print("[colabpulse] SCRIPT_TIMEOUT", flush=True)
    rc = 124
print(f"__COLABPULSE_RC__={{rc}}", flush=True)
"#
    );

    let cli_timeout = timeout + 20;
    let mut res = run_colab_for_account(
        state,
        &account,
        &["exec", "-s", session_name, "--timeout", &timeout.to_string()],
        Some(py_wrapper.as_bytes()),
        cli_timeout,
        cancel.cloned(),
    )
    .await?;

    let mut bash_rc = res.exit_code;
    let mut cleaned_lines = Vec::new();
    for line in res.stdout.lines() {
        if let Some(rc_str) = line.trim().strip_prefix("__COLABPULSE_RC__=") {
            if let Ok(parsed) = rc_str.trim().parse::<i32>() {
                bash_rc = parsed;
            }
        } else {
            cleaned_lines.push(line);
        }
    }
    res.stdout = cleaned_lines.join("\n");
    res.exit_code = bash_rc;
    Ok(res)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DetachedPollReply {
    next_offset: u64,
    has_more: bool,
    done: bool,
    rc: Option<i32>,
    b64: String,
}

fn parse_detached_poll_reply(stdout: &str) -> Option<DetachedPollReply> {
    let json_str = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("__CP_LC_POLL__"))?;
    let val: serde_json::Value = serde_json::from_str(json_str).ok()?;
    Some(DetachedPollReply {
        next_offset: val.get("nextOffset")?.as_u64()?,
        has_more: val.get("hasMore").and_then(|v| v.as_bool()).unwrap_or(false),
        done: val.get("done").and_then(|v| v.as_bool()).unwrap_or(false),
        rc: val.get("rc").and_then(|v| v.as_i64()).map(|n| n as i32),
        b64: val
            .get("b64")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// Execute a remote bash script DETACHED from the Jupyter kernel on the Colab VM, then stream
/// incremental log chunks back every 2 seconds via short `colab exec` polls:
/// - Immune to long-lived WebSocket timeouts (supports cold boots taking 5–30+ minutes).
/// - Immune to inherited stdout pipe FD hangs when background daemons (ComfyUI / Toonflow) start.
/// - Resilient to transient local proxy/network blips (resumes seamlessly from exact byte offset).
async fn run_remote_shell_script_streaming<F>(
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    script: &str,
    timeout_sec: u64,
    cancel: Option<&CancellationToken>,
    mut on_line: F,
) -> Result<ExecResult, String>
where
    F: FnMut(bool, &str) + Send,
{
    let account = state.find_account(account_id)?;
    let started = Instant::now();
    let timeout = timeout_sec.clamp(30, 3600);
    let run_tag = Uuid::new_v4().simple().to_string()[..12].to_string();
    let run_tag_json = serde_json::to_string(&run_tag).map_err(|e| e.to_string())?;
    let encoded_json =
        serde_json::to_string(&base64_encode(script.as_bytes())).map_err(|e| e.to_string())?;

    // Step 1: Launch script detached in its own session on the Colab VM
    let py_launch = format!(
        r#"import base64, os, subprocess, sys

run_tag = {run_tag_json}
script_path = f"/tmp/colabpulse_lc_{{run_tag}}.sh"
log_path = f"/tmp/colabpulse_lc_{{run_tag}}.log"
rc_path = f"/tmp/colabpulse_lc_{{run_tag}}.rc"
pid_path = f"/tmp/colabpulse_lc_{{run_tag}}.pid"
runner_path = f"/tmp/colabpulse_lc_{{run_tag}}_runner.py"

with open(script_path, "wb") as f:
    f.write(base64.b64decode({encoded_json}))
os.chmod(script_path, 0o700)

runner_code = (
    "import os, subprocess\n"
    f"log_f = open({{log_path!r}}, 'wb')\n"
    f"p = subprocess.Popen(['bash', '-lc', {{script_path!r}}], stdin=subprocess.DEVNULL, stdout=log_f, stderr=subprocess.STDOUT)\n"
    "rc = p.wait()\n"
    "log_f.flush()\n"
    "log_f.close()\n"
    f"tmp = {{rc_path!r}} + '.tmp'\n"
    "with open(tmp, 'w') as f:\n"
    "    f.write(str(rc))\n"
    f"os.replace(tmp, {{rc_path!r}})\n"
)
with open(runner_path, "w", encoding="utf-8") as f:
    f.write(runner_code)

proc = subprocess.Popen(
    [sys.executable, runner_path],
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    start_new_session=True,
)
with open(pid_path, "w", encoding="utf-8") as f:
    f.write(str(proc.pid))
print(f"__CP_LC_PID__={{proc.pid}}", flush=True)
"#
    );

    let launch_res = run_colab_for_account(
        state,
        &account,
        &["exec", "-s", session_name, "--timeout", "25"],
        Some(py_launch.as_bytes()),
        35,
        cancel.cloned(),
    )
    .await?;

    if launch_res.exit_code != 0 || !launch_res.stdout.contains("__CP_LC_PID__=") {
        return Err(format!(
            "启动远端脚本失败 (exit={}): {} {}",
            launch_res.exit_code,
            launch_res.stdout.trim(),
            launch_res.stderr.trim()
        ));
    }

    // Helper closure builder to clean up (and optionally kill) remote detached runner
    let cleanup_remote = |kill_first: bool| {
        let state_c = state.clone();
        let acc_c = account.clone();
        let sess_c = session_name.to_string();
        let tag_c = run_tag_json.clone();
        async move {
            let py_clean = format!(
                r#"import os, signal
run_tag = {tag_c}
pid_path = f"/tmp/colabpulse_lc_{{run_tag}}.pid"
if {kill_flag} and os.path.isfile(pid_path):
    try:
        pid = int(open(pid_path).read().strip())
        os.killpg(pid, signal.SIGTERM)
    except Exception:
        pass
for suf in (".sh", "_runner.py", ".pid", ".rc", ".log"):
    try:
        os.remove(f"/tmp/colabpulse_lc_{{run_tag}}{{suf}}")
    except OSError:
        pass
"#,
                kill_flag = if kill_first { "True" } else { "False" }
            );
            let _ = run_colab_for_account(
                &state_c,
                &acc_c,
                &["exec", "-s", &sess_c, "--timeout", "15"],
                Some(py_clean.as_bytes()),
                20,
                None,
            )
            .await;
        }
    };

    // Step 2: Incrementally tail log bytes & wait for atomic `.rc` completion file
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout);
    let mut offset: u64 = 0;
    let mut pending_bytes: Vec<u8> = Vec::new();
    let mut full_stdout = String::new();
    let mut truncated = false;
    let mut consecutive_poll_errors: u32 = 0;

    loop {
        if let Some(tok) = cancel {
            if tok.is_cancelled() {
                cleanup_remote(true).await;
                return Err("Cancelled".to_string());
            }
        }

        if tokio::time::Instant::now() >= deadline {
            cleanup_remote(true).await;
            return Err(format!("远端脚本执行超时 ({timeout}s)"));
        }

        let py_poll = format!(
            r#"import base64, json, os

run_tag = {run_tag_json}
offset = {offset}
log_path = f"/tmp/colabpulse_lc_{{run_tag}}.log"
rc_path = f"/tmp/colabpulse_lc_{{run_tag}}.rc"
pid_path = f"/tmp/colabpulse_lc_{{run_tag}}.pid"

chunk = b""
next_offset = offset
has_more = False

if os.path.isfile(log_path):
    size = os.path.getsize(log_path)
    if size > offset:
        with open(log_path, "rb") as f:
            f.seek(offset)
            chunk = f.read(65536)
        next_offset = offset + len(chunk)
        has_more = size > next_offset

done = False
rc = None
if os.path.isfile(rc_path):
    try:
        rc = int(open(rc_path).read().strip())
        done = True
    except Exception:
        pass
elif os.path.isfile(pid_path):
    try:
        pid = int(open(pid_path).read().strip())
        os.kill(pid, 0)
    except ProcessLookupError:
        done = True
        rc = -1
    except Exception:
        pass

if done and not has_more and os.path.isfile(log_path):
    size = os.path.getsize(log_path)
    if size > next_offset:
        with open(log_path, "rb") as f:
            f.seek(next_offset)
            more = f.read(65536)
        chunk += more
        next_offset += len(more)
        has_more = size > next_offset

payload = {{
    "nextOffset": next_offset,
    "hasMore": has_more,
    "done": done,
    "rc": rc,
    "b64": base64.b64encode(chunk).decode("ascii"),
}}
print("__CP_LC_POLL__" + json.dumps(payload), flush=True)
"#
        );

        let poll_res = run_colab_for_account(
            state,
            &account,
            &["exec", "-s", session_name, "--timeout", "20"],
            Some(py_poll.as_bytes()),
            30,
            cancel.cloned(),
        )
        .await;

        match poll_res {
            Ok(pr) => {
                if let Some(reply) = parse_detached_poll_reply(&pr.stdout) {
                    consecutive_poll_errors = 0;
                    offset = reply.next_offset;

                    if !reply.b64.is_empty() {
                        let decoded = base64_decode(&reply.b64);
                        pending_bytes.extend_from_slice(&decoded);
                        while let Some(nl_pos) = pending_bytes.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = pending_bytes.drain(..=nl_pos).collect();
                            let line_str = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]);
                            let clean_line = line_str.trim_end_matches('\r');
                            if full_stdout.len() + clean_line.len() + 1 <= MAX_STREAM_CAPTURE_BYTES {
                                if !full_stdout.is_empty() {
                                    full_stdout.push('\n');
                                }
                                full_stdout.push_str(clean_line);
                            } else {
                                truncated = true;
                            }
                            on_line(false, clean_line);
                        }
                    }

                    if reply.done && !reply.has_more {
                        if !pending_bytes.is_empty() {
                            let tail = String::from_utf8_lossy(&pending_bytes);
                            let clean_tail = tail.trim_end_matches('\r');
                            if !clean_tail.is_empty() {
                                if full_stdout.len() + clean_tail.len() + 1 <= MAX_STREAM_CAPTURE_BYTES {
                                    if !full_stdout.is_empty() {
                                        full_stdout.push('\n');
                                    }
                                    full_stdout.push_str(clean_tail);
                                } else {
                                    truncated = true;
                                }
                                on_line(false, clean_tail);
                            }
                            pending_bytes.clear();
                        }
                        cleanup_remote(false).await;
                        return Ok(ExecResult {
                            exit_code: reply.rc.unwrap_or(0),
                            stdout: full_stdout,
                            stderr: String::new(),
                            duration_ms: started.elapsed().as_millis() as u64,
                            truncated,
                        });
                    }

                    if reply.has_more {
                        continue;
                    }
                } else {
                    consecutive_poll_errors += 1;
                    if consecutive_poll_errors >= 12 {
                        return Err("连续 12 次轮询远端脚本日志无有效响应，已停止等待（远端后台任务可能仍在运行）".to_string());
                    }
                }
            }
            Err(e) => {
                if e == "Cancelled" {
                    cleanup_remote(true).await;
                    return Err("Cancelled".to_string());
                }
                consecutive_poll_errors += 1;
                if consecutive_poll_errors == 1 {
                    on_line(
                        true,
                        "[WARN] 拉取远端日志遇到短暂网络波动，正在自动断点续传...",
                    );
                }
                if consecutive_poll_errors >= 12 {
                    return Err(format!(
                        "连续 12 次拉取远端脚本日志失败（最后错误: {e}），远端后台脚本可能仍在执行中"
                    ));
                }
            }
        }

        if let Some(tok) = cancel {
            tokio::select! {
                _ = tok.cancelled() => {
                    cleanup_remote(true).await;
                    return Err("Cancelled".to_string());
                }
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct StartupOptions {
    pub custom_override: Option<String>,
    pub drive_mount_id: Option<String>,
    pub drive_mount_path: Option<String>,
    pub wait_for_drive: bool,
    pub cancel: Option<CancellationToken>,
}

/// Extract a concise error summary from a failed hook's stdout/stderr so failure banners don't
/// duplicate dozens of already-streamed polling lines.
pub fn summarize_hook_failure(stdout: &str, stderr: &str) -> String {
    let mut error_lines: Vec<&str> = Vec::new();
    for src in [stderr, stdout] {
        for raw in src.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("ERROR:")
                || line.contains("ERROR:")
                || line.contains("FAILED")
                || line.contains("Traceback")
            {
                if !error_lines.contains(&line) {
                    error_lines.push(line);
                }
            }
        }
    }
    if !error_lines.is_empty() {
        let start = error_lines.len().saturating_sub(4);
        return error_lines[start..].join("\n");
    }

    let mut tail: Vec<&str> = Vec::new();
    for src in [stdout, stderr] {
        for raw in src.lines() {
            let line = raw.trim();
            if !line.is_empty() {
                tail.push(line);
            }
        }
    }
    let start = tail.len().saturating_sub(4);
    tail[start..].join("\n")
}

/// Extract `SYNC_MARKER=<id>` emitted by local pre-boot push scripts (e.g., `sync_toonflow_drive.sh push`).
pub fn extract_sync_marker(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(val) = line.trim().strip_prefix("SYNC_MARKER=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Parse `REMOTE_CHECK=<STATE>|<CUR_MARKER>|<DETAIL>` emitted by the VM-side DriveFS sync probe.
pub fn parse_remote_sync_check_line(stdout: &str) -> Option<(String, String, String)> {
    for line in stdout.lines() {
        if let Some(rest) = line.trim().strip_prefix("REMOTE_CHECK=") {
            let mut parts = rest.splitn(3, '|');
            let state = parts.next().unwrap_or("").trim().to_string();
            let marker = parts.next().unwrap_or("").trim().to_string();
            let detail = parts.next().unwrap_or("").trim().to_string();
            if !state.is_empty() {
                return Some((state, marker, detail));
            }
        }
    }
    None
}

/// Poll Colab VM DriveFS using the current account's isolated credentials until
/// `<mount_path>/MyDrive/Toonflow_Storage/.sync_meta.json` matches `expected_marker` and all
/// reported `recent_files` / `file_count` / `total_bytes` are visible on DriveFS.
/// Resolves Google Drive shortcuts (`os.path.realpath` + `followlinks=True`), so shared-folder
/// shortcuts across multi-account setups work identically to the primary account.
pub async fn wait_for_remote_sync_marker(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    drive_mount_path: &str,
    expected_marker: &str,
    timeout_sec: u64,
    cancel: Option<&CancellationToken>,
) -> Result<String, String> {
    let account = state.find_account(account_id)?;
    let mount_path = if drive_mount_path.trim().is_empty() {
        "/content/drive"
    } else {
        drive_mount_path.trim()
    };
    let mount_json = serde_json::to_string(mount_path).map_err(|e| e.to_string())?;
    let marker_json = serde_json::to_string(expected_marker).map_err(|e| e.to_string())?;

    let py_probe = format!(
        r#"import json, os

mount_path = {mount_json}
expected = {marker_json}
raw_root = os.path.join(mount_path, "MyDrive", "Toonflow_Storage")
drive_root = os.path.realpath(raw_root) if os.path.exists(raw_root) else raw_root
meta_path = os.path.join(drive_root, ".sync_meta.json")

if not os.path.isdir(drive_root):
    print("REMOTE_CHECK=NO_DIR||" + raw_root)
elif not os.path.isfile(meta_path):
    print("REMOTE_CHECK=NO_META||" + meta_path)
else:
    try:
        with open(meta_path, encoding="utf-8") as f:
            meta = json.load(f)
        cur = str(meta.get("marker_id", ""))
        if cur != expected:
            print(f"REMOTE_CHECK=WAIT_MARKER|{{cur}}|")
        else:
            recent = meta.get("recent_files")
            exp_files = int(meta.get("file_count", 0))
            exp_bytes = int(meta.get("total_bytes", 0))
            ready = True
            detail = f"files={{exp_files}},bytes={{exp_bytes}}"
            if isinstance(recent, list):
                missing_recent = 0
                samples = []
                for item in recent:
                    rel = item.get("rel", "")
                    size = int(item.get("size", -1))
                    full = os.path.join(drive_root, rel)
                    try:
                        act = os.path.getsize(full)
                        if act != size:
                            missing_recent += 1
                            if len(samples) < 3:
                                samples.append(f"{{os.path.basename(rel) or rel}}: {{act}}/{{size}}")
                    except OSError:
                        missing_recent += 1
                        if len(samples) < 3:
                            samples.append(f"{{os.path.basename(rel) or rel}}: missing/{{size}}")
                got_files = 0
                got_bytes = 0
                for sub in ("workspaces", "assets"):
                    sub_dir = os.path.join(drive_root, sub)
                    if not os.path.isdir(sub_dir):
                        continue
                    for root, dirs, files in os.walk(sub_dir, followlinks=True):
                        dirs[:] = [
                            d for d in dirs
                            if d not in {{".Trash", ".DS_Store"}} and not d.startswith(".Trash-")
                        ]
                        for name in files:
                            if (
                                name == ".DS_Store"
                                or name.startswith("._")
                                or ".tmp." in name
                                or (name.startswith(".write-") and name.endswith(".tmp"))
                                or name.endswith(".tmp")
                            ):
                                continue
                            try:
                                got_bytes += os.path.getsize(os.path.join(root, name))
                                got_files += 1
                            except OSError:
                                pass
                if missing_recent > 0 or got_files < exp_files or got_bytes < exp_bytes:
                    ready = False
                    sample_suffix = f" [{{', '.join(samples)}}]" if samples else ""
                    detail = f"have {{got_files}}/{{exp_files}} files, {{got_bytes}}/{{exp_bytes}} bytes, missing {{missing_recent}} recent{{sample_suffix}}"
            print(f"REMOTE_CHECK={{'READY' if ready else 'WAIT_FILES'}}|{{cur}}|{{detail}}")
    except Exception as e:
        print(f"REMOTE_CHECK=BAD_META||{{e}}")
"#
    );

    let effective_timeout = timeout_sec.clamp(60, 360);
    let short_marker: String = expected_marker.chars().take(12).collect();
    state.push_log(
        Some(app),
        "info",
        "lifecycle",
        format!(
            "[{}] 等待远端 DriveFS 接收本机推送的 Toonflow 数据 (marker={}..., 超时 {}s)...",
            account.email, short_marker, effective_timeout
        ),
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(effective_timeout);
    let mut last_state = String::new();
    let mut last_marker = String::new();
    let mut last_detail = String::new();

    loop {
        if let Some(tok) = cancel {
            if tok.is_cancelled() {
                return Err("已取消等待远端 DriveFS 同步校验".to_string());
            }
        }

        if let Ok(probe_res) = run_colab_for_account(
            state,
            &account,
            &["exec", "-s", session_name, "--timeout", "25"],
            Some(py_probe.as_bytes()),
            35,
            cancel.cloned(),
        )
        .await
        {
            if let Some((st, cur_m, detail)) = parse_remote_sync_check_line(&probe_res.stdout) {
                if st == "READY" {
                    let msg = format!(
                        "远端 Colab DriveFS 已确认同步落盘 (marker={expected_marker}, {detail})"
                    );
                    state.push_log(
                        Some(app),
                        "success",
                        "lifecycle",
                        format!("[{}] {}", account.email, msg),
                    );
                    return Ok(msg);
                }

                let changed = st != last_state || detail != last_detail;
                if changed {
                    let hint = match st.as_str() {
                        "NO_DIR" => format!("暂未看到云盘目录 ({detail})，等待 DriveFS 刷新快捷方式..."),
                        "NO_META" => "暂未看到 .sync_meta.json，等待本机 Google Drive 上传...".to_string(),
                        "WAIT_MARKER" => format!(
                            "远端仍为旧同步标记 ({})，等待本机 Google Drive 桌面端同步至云端...",
                            if cur_m.is_empty() {
                                "none"
                            } else {
                                &cur_m[..cur_m.len().min(12)]
                            }
                        ),
                        "WAIT_FILES" => format!("已收到新同步标记，正在等待文件全部落盘 ({detail})..."),
                        _ => format!("等待远端校验 ({st}: {detail})..."),
                    };
                    state.push_log(
                        Some(app),
                        "info",
                        "lifecycle",
                        format!("[{}] {}", account.email, hint),
                    );
                }
                last_state = st;
                last_marker = cur_m;
                last_detail = detail;
            }
        }

        if tokio::time::Instant::now() >= deadline {
            let err_msg = format!(
                "等待远端 Colab DriveFS 同步本机 Toonflow 数据超时 ({}s，状态={}，远端标记={}，详情={})。请检查本机 Google Drive 桌面端是否正在上传同步，同步完成后可在「开/关机命令」手动试跑开机脚本。",
                effective_timeout,
                if last_state.is_empty() { "UNKNOWN" } else { &last_state },
                if last_marker.is_empty() { "NONE" } else { &last_marker },
                if last_detail.is_empty() { "none" } else { &last_detail }
            );
            state.push_log(Some(app), "error", "lifecycle", &err_msg);
            return Err(err_msg);
        }

        if let Some(tok) = cancel {
            tokio::select! {
                _ = tok.cancelled() => return Err("已取消等待远端 DriveFS 同步校验".to_string()),
                _ = tokio::time::sleep(Duration::from_secs(4)) => {}
            }
        } else {
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
    }
}

/// Run the configured startup command (plus optional local pre-boot hook) for a session.
/// Registers under `startup:<acc>::<sess>` so Force Stop can interrupt manual runs too.
pub async fn execute_startup_command(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    custom_override: Option<String>,
) -> Result<ExecResult, String> {
    let cfg = state.get_config();
    let active_mount = find_active_drive_mount_id(state, account_id, session_name);
    let startup_key = format!("startup:{account_id}::{session_name}");
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let app_bg = app.clone();
    let state_bg = state.clone();
    let acc_bg = account_id.to_string();
    let sess_bg = session_name.to_string();
    let wait_for_drive = active_mount.is_some() && cfg.wait_drive_before_startup;

    let handle = tokio::spawn(async move {
        execute_startup_command_with_options(
            &app_bg,
            &state_bg,
            &acc_bg,
            &sess_bg,
            StartupOptions {
                custom_override,
                wait_for_drive,
                drive_mount_id: active_mount,
                drive_mount_path: None,
                cancel: Some(cancel_bg),
            },
        )
        .await
    });

    let run_id = state.tasks.register_replace(
        startup_key.clone(),
        format!("开机同步与恢复 ({session_name})"),
        cancel,
        handle.abort_handle(),
    );

    let res = match handle.await {
        Ok(r) => r,
        Err(_) => Err("开机脚本已被中断".to_string()),
    };
    state.tasks.finish(&startup_key, run_id);
    res
}

/// Full startup pipeline:
/// 1. Run `local_pre_boot_command` immediately (e.g., `sync_toonflow_drive.sh push`) so Google Drive
///    Desktop starts uploading while the user authorizes Drive OAuth in the browser; extract `SYNC_MARKER`.
/// 2. If `wait_for_drive` is set, block until Google Drive finishes mounting on the Colab VM.
/// 3. If a `SYNC_MARKER` was emitted and Drive is mounted, poll the Colab VM DriveFS (using the
///    current account's isolated credentials, following shared-folder shortcuts) until `marker_id`
///    and all pushed files are confirmed visible on the VM.
/// 4. Run the remote VM startup command (`restore_all.sh` etc.).
pub async fn execute_startup_command_with_options(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    options: StartupOptions,
) -> Result<ExecResult, String> {
    let cfg = state.get_config();
    let account = state.find_account(account_id)?;
    let script = options
        .custom_override
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| resolve_startup_command(state, account_id));
    let timeout = cfg.lifecycle_timeout_sec;
    let mount_path = options
        .drive_mount_path
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/content/drive".to_string());
    let cancel_ref = options.cancel.as_ref();

    let mut tracker = LifecycleRunTracker::new(
        app,
        state,
        LifecycleRunKind::Startup,
        account_id,
        &account.email,
        session_name,
        "准备启动",
        format!("开始执行会话 {session_name} 的开机同步与恢复流水线..."),
    );

    let mut sections: Vec<String> = Vec::new();
    let mut sync_marker: Option<String> = None;

    // Stage 1: Run local pre-boot push hook FIRST (overlaps upload latency with browser Drive OAuth)
    if cfg.enable_local_hooks && !cfg.local_pre_boot_command.trim().is_empty() {
        tracker.set_stage(
            LifecycleRunStage::LocalPush,
            "1/4 本机前置推送",
            "正在执行本机开机前置命令（推送本机 Toonflow 工作区至 Google Drive）...",
        );
        state.push_log(
            Some(app),
            "info",
            "lifecycle",
            format!("执行本机开机前置命令 ({session_name})..."),
        );
        match run_local_shell_script_streaming(
            state,
            &cfg.local_pre_boot_command,
            &[
                ("COLAB_SESSION", session_name),
                ("COLAB_ACCOUNT_EMAIL", &account.email),
            ],
            timeout,
            cancel_ref.cloned(),
            |_, line| tracker.push_line(line),
        )
        .await
        {
            Ok(lr) => {
                sync_marker = extract_sync_marker(&lr.stdout);
                let combined = format!("{}\n{}", lr.stdout.trim(), lr.stderr.trim())
                    .trim()
                    .to_string();
                if !combined.is_empty() {
                    sections.push(format!("--- 本机开机前置输出 ---\n{combined}"));
                }
                if lr.exit_code != 0 {
                    let msg = format!(
                        "本机开机前置命令返回非零退出码 {}，将继续后续流程",
                        lr.exit_code
                    );
                    tracker.push_line(&format!("[WARN] {msg}"));
                    state.push_log(Some(app), "warn", "lifecycle", msg);
                } else if let Some(ref marker) = sync_marker {
                    let short: String = marker.chars().take(12).collect();
                    let msg = format!("本机开机推送完成，已捕获 SYNC_MARKER={short}...");
                    tracker.push_line(&format!("[OK] {msg}"));
                    state.push_log(Some(app), "success", "lifecycle", msg);
                }
            }
            Err(e) => {
                if e == "Cancelled" {
                    tracker.finish(LifecycleRunStage::Cancelled, "已取消", "开机流程已取消", None);
                    return Err("开机流程已取消".to_string());
                }
                tracker.push_line(&format!("[WARN] 本机开机前置命令执行异常：{e}"));
                state.push_log(
                    Some(app),
                    "warn",
                    "lifecycle",
                    format!("本机开机前置命令执行异常：{e}"),
                );
                sections.push(format!("--- 本机开机前置异常 ---\n{e}"));
            }
        }
    }

    if let Some(tok) = cancel_ref {
        if tok.is_cancelled() {
            tracker.finish(LifecycleRunStage::Cancelled, "已取消", "开机流程已取消", None);
            return Err("开机流程已取消".to_string());
        }
    }

    // Stage 2: Wait for Google Drive mount to finish before touching /content/drive/MyDrive
    let mut drive_confirmed_mounted = false;
    if options.wait_for_drive {
        tracker.set_stage(
            LifecycleRunStage::WaitingDrive,
            "2/4 等待挂载 Drive",
            format!("正在等待 {mount_path}/MyDrive 完成挂载（若弹出授权页请在浏览器点击允许）..."),
        );
        let mount_id = options
            .drive_mount_id
            .clone()
            .or_else(|| find_active_drive_mount_id(state, account_id, session_name));
        let pipeline_started_at = tracker.run.started_at.clone();
        let mounted = match wait_for_drive_mount_ready(
            app,
            state,
            mount_id.as_deref(),
            account_id,
            session_name,
            &mount_path,
            &pipeline_started_at,
            480,
            cancel_ref,
            |msg| {
                tracker.push_line(msg);
                tracker.flush_now();
            },
        )
        .await
        {
            Ok(v) => v,
            Err(e) => {
                let stage = if e.contains("取消") {
                    LifecycleRunStage::Cancelled
                } else {
                    LifecycleRunStage::Failed
                };
                tracker.finish(stage, "挂载未完成", &e, Some(1));
                return Err(e);
            }
        };
        drive_confirmed_mounted = mounted;
        if !mounted {
            let msg = format!(
                "会话 {session_name} 尚未挂载 Google Drive ({mount_path}/MyDrive)，已跳过依赖 Drive 的开机脚本"
            );
            state.push_log(Some(app), "warn", "lifecycle", &msg);
            tracker.finish(LifecycleRunStage::Failed, "未挂载 Drive", &msg, Some(1));
            return Err(msg);
        }
        tracker.push_line(&format!("[OK] Google Drive 已就绪 ({mount_path}/MyDrive)"));
    }

    // Stage 3: If local push emitted SYNC_MARKER, verify remote Colab DriveFS received it
    if let Some(ref marker) = sync_marker {
        let can_verify = if drive_confirmed_mounted {
            true
        } else {
            check_drive_mounted(state, &account, session_name, &mount_path)
                .await
                .unwrap_or(false)
        };
        if can_verify {
            let short: String = marker.chars().take(12).collect();
            tracker.set_stage(
                LifecycleRunStage::WaitingSync,
                "3/4 校验远端同步",
                format!("正在等待远端 Colab DriveFS 同步到最新文件 (SYNC_MARKER={short}...)"),
            );
            let verify_summary = match wait_for_remote_sync_marker(
                app,
                state,
                account_id,
                session_name,
                &mount_path,
                marker,
                timeout.max(180),
                cancel_ref,
            )
            .await
            {
                Ok(s) => s,
                Err(e) => {
                    let stage = if e.contains("取消") {
                        LifecycleRunStage::Cancelled
                    } else {
                        LifecycleRunStage::Failed
                    };
                    tracker.finish(stage, "远端同步超时", &e, Some(1));
                    return Err(e);
                }
            };
            tracker.push_line(&format!("[OK] {verify_summary}"));
            sections.push(format!("--- 远端 DriveFS 同步校验 ---\n{verify_summary}"));
        } else {
            let msg = format!(
                "检测到 SYNC_MARKER，但会话 {session_name} 尚未挂载 {mount_path}/MyDrive，跳过远端 DriveFS 同步等待"
            );
            tracker.push_line(&format!("[WARN] {msg}"));
            state.push_log(Some(app), "warn", "lifecycle", msg);
        }
    }

    if let Some(tok) = cancel_ref {
        if tok.is_cancelled() {
            tracker.finish(LifecycleRunStage::Cancelled, "已取消", "开机流程已取消", None);
            return Err("开机流程已取消".to_string());
        }
    }

    // Stage 4: Execute remote VM startup script with live line-by-line streaming!
    tracker.set_stage(
        LifecycleRunStage::RemoteRunning,
        "4/4 执行远端开机脚本",
        format!("正在会话 {session_name} 上运行远端开机终端命令（实时输出日志）..."),
    );
    state.push_log(
        Some(app),
        "info",
        "lifecycle",
        format!("正在会话 {session_name} 上执行远端开机终端命令..."),
    );

    let mut res = match run_remote_shell_script_streaming(
        state,
        account_id,
        session_name,
        &script,
        timeout,
        cancel_ref,
        |_, line| tracker.push_line(line),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            let stage = if e == "Cancelled" {
                LifecycleRunStage::Cancelled
            } else {
                LifecycleRunStage::Failed
            };
            tracker.finish(stage, "执行异常", &e, Some(-1));
            return Err(e);
        }
    };

    sections.push(format!("--- 远端 VM 开机输出 ---\n{}", res.stdout.trim()));
    if sections.len() > 1 {
        res.stdout = sections.join("\n\n");
    }
    if res.exit_code == 0 {
        let msg = format!("会话 {session_name} 开机命令执行成功 ({} ms)", res.duration_ms);
        tracker.finish(LifecycleRunStage::Succeeded, "开机恢复完成", &msg, Some(0));
        state.push_log(Some(app), "success", "lifecycle", msg);
    } else {
        let msg = format!("会话 {session_name} 开机命令退出码 {}", res.exit_code);
        tracker.finish(
            LifecycleRunStage::Failed,
            "开机脚本报错",
            &msg,
            Some(res.exit_code),
        );
        state.push_log(Some(app), "warn", "lifecycle", msg);
    }
    Ok(res)
}

/// Graceful or immediate force shutdown flow:
/// - When `run_shutdown_script == false` (Force Stop):
///   Immediately cancels any stuck graceful shutdown / startup / Drive mount / monitor tasks,
///   tears down SSH tunnels, skips all remote backup & local hooks, and calls `colab stop` right away!
/// - When `run_shutdown_script == true` (Graceful Stop):
///   Runs inside a tracked cancellable task (`shutdown:<acc>::<sess>`) so a subsequent Force Stop
///   can interrupt it immediately if remote backup or local Drive sync hangs.
pub async fn graceful_stop_session(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    run_shutdown_script: bool,
) -> Result<ExecResult, String> {
    if !run_shutdown_script {
        return force_stop_session_impl(app, state, account_id, session_name).await;
    }

    let shutdown_key = format!("shutdown:{account_id}::{session_name}");
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    let app_bg = app.clone();
    let state_bg = state.clone();
    let acc_bg = account_id.to_string();
    let sess_bg = session_name.to_string();

    let handle = tokio::spawn(async move {
        graceful_stop_session_cancellable(&app_bg, &state_bg, &acc_bg, &sess_bg, &cancel_bg).await
    });

    let run_id = state.tasks.register_replace(
        shutdown_key.clone(),
        format!("优雅关机 ({session_name})"),
        cancel,
        handle.abort_handle(),
    );

    let res = match handle.await {
        Ok(r) => r,
        Err(_) => Err("优雅关机已被强制关机中断".to_string()),
    };
    state.tasks.finish(&shutdown_key, run_id);
    res
}

async fn force_stop_session_impl(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
) -> Result<ExecResult, String> {
    let account = state.find_account(account_id)?;

    // Immediately interrupt any stuck graceful shutdown, startup restore, Drive mount, or monitor!
    state
        .tasks
        .cancel(&format!("shutdown:{account_id}::{session_name}"));
    state
        .tasks
        .cancel(&format!("startup:{account_id}::{session_name}"));
    state
        .tasks
        .cancel(&format!("drive:{account_id}::{session_name}"));
    cancel_drive_mounts_for_session(
        Some(app),
        state,
        account_id,
        session_name,
        "因强制关机已取消挂载",
    );
    state
        .tasks
        .cancel(&format!("monitor:{account_id}::{session_name}"));

    state.cancel_active_lifecycle_runs(
        Some(app),
        account_id,
        session_name,
        "已被强制关机中断",
    );

    if let Ok(mut telemetry) = state.telemetry.lock() {
        telemetry.remove(&format!("{account_id}::{session_name}"));
    }
    stop_tunnels_for_session(app, state, account_id, session_name);

    let mut tracker = LifecycleRunTracker::new(
        app,
        state,
        LifecycleRunKind::Shutdown,
        account_id,
        &account.email,
        session_name,
        "强制关机",
        format!("跳过备份与同步，正在强制停止会话 {session_name} 并结束计费..."),
    );
    tracker.set_stage(
        LifecycleRunStage::StoppingVm,
        "强制停止 VM",
        format!("已中断关联任务与 SSH 隧道，直接调用 colab stop -s {session_name}..."),
    );
    state.push_log(
        Some(app),
        "warn",
        "lifecycle",
        format!("正在对会话 {session_name} 执行强制关机（跳过备份直接停机）..."),
    );

    let mut stop_res = run_colab_for_account(
        state,
        &account,
        &["stop", "-s", session_name],
        Some(b""),
        35,
        None,
    )
    .await?;

    let out_clean = format!("{}\n{}", stop_res.stdout.trim(), stop_res.stderr.trim())
        .trim()
        .to_string();
    if !out_clean.is_empty() {
        tracker.push_line(&out_clean);
    }
    stop_res.stdout = format!("--- 强制停机结果 ---\n{out_clean}");

    if stop_res.exit_code == 0 {
        let msg = format!("会话 {session_name} 已强制停止并结束计费");
        tracker.finish(LifecycleRunStage::Succeeded, "强制关机完成", &msg, Some(0));
        state.push_log(Some(app), "success", "lifecycle", msg);
    } else {
        let msg = format!("强制停止会话 {session_name} 失败: {}", stop_res.stderr.trim());
        tracker.finish(
            LifecycleRunStage::Failed,
            "强制停机失败",
            &msg,
            Some(stop_res.exit_code),
        );
        state.push_log(Some(app), "error", "lifecycle", msg);
    }

    Ok(stop_res)
}

async fn graceful_stop_session_cancellable(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    cancel: &CancellationToken,
) -> Result<ExecResult, String> {
    let cfg = state.get_config();
    let account = state.find_account(account_id)?;

    let mut tracker = LifecycleRunTracker::new(
        app,
        state,
        LifecycleRunKind::Shutdown,
        account_id,
        &account.email,
        session_name,
        "准备关机",
        format!("开始对会话 {session_name} 执行优雅关机流程..."),
    );

    let mut sections: Vec<String> = Vec::new();
    let mut backup_marker = String::new();

    {
        let script = resolve_shutdown_command(state, account_id);
        if !script.trim().is_empty() {
            tracker.set_stage(
                LifecycleRunStage::RemoteRunning,
                "1/4 远端备份刷盘",
                format!("正在会话 {session_name} 上执行远端关机备份命令..."),
            );
            state.push_log(
                Some(app),
                "info",
                "lifecycle",
                format!("关机前正在会话 {session_name} 上执行远端关机备份命令..."),
            );
            match run_remote_shell_script_streaming(
                state,
                account_id,
                session_name,
                &script,
                cfg.lifecycle_timeout_sec,
                Some(cancel),
                |_, line| tracker.push_line(line),
            )
            .await
            {
                Ok(out) => {
                    for line in out.stdout.lines() {
                        if let Some(m) = line.trim().strip_prefix("BACKUP_MARKER=") {
                            backup_marker = m.trim().to_string();
                        }
                    }
                    sections.push(format!("--- 远端 VM 关机命令输出 ---\n{}", out.stdout.trim()));
                    if out.exit_code != 0 && cfg.abort_stop_on_shutdown_failure {
                        let summary = summarize_hook_failure(&out.stdout, &out.stderr);
                        let msg = if summary.is_empty() {
                            format!(
                                "远端关机命令返回错误码 {}，按安全策略已中止停机！（如需跳过备份请点「强制关机」）",
                                out.exit_code
                            )
                        } else {
                            format!(
                                "远端关机命令返回错误码 {}，按安全策略已中止停机！（如需跳过备份请点「强制关机」）\n{}",
                                out.exit_code, summary
                            )
                        };
                        tracker.finish(
                            LifecycleRunStage::Failed,
                            "关机备份失败（已中止停机）",
                            &msg,
                            Some(out.exit_code),
                        );
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                }
                Err(e) => {
                    if e == "Cancelled" || cancel.is_cancelled() {
                        tracker.finish(LifecycleRunStage::Cancelled, "已中断", "优雅关机已取消", None);
                        return Err("优雅关机已取消".to_string());
                    }
                    if cfg.abort_stop_on_shutdown_failure {
                        let msg = format!("远端关机命令执行异常（已中止停机，如需跳过备份请点「强制关机」）：{e}");
                        tracker.finish(
                            LifecycleRunStage::Failed,
                            "关机备份异常（已中止停机）",
                            &msg,
                            Some(-1),
                        );
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                    tracker.push_line(&format!("[WARN] 远端关机命令异常，继续停机: {e}"));
                    state.push_log(
                        Some(app),
                        "warn",
                        "lifecycle",
                        format!("远端关机命令执行异常，继续停机释放计费: {e}"),
                    );
                }
            }
        }

        if cancel.is_cancelled() {
            tracker.finish(LifecycleRunStage::Cancelled, "已中断", "优雅关机已取消", None);
            return Err("优雅关机已取消".to_string());
        }

        // Run local before-stop verification hook (e.g. wait for Mac Google Drive Desktop BACKUP_MARKER)
        if cfg.enable_local_hooks && !cfg.local_before_stop_command.trim().is_empty() {
            tracker.set_stage(
                LifecycleRunStage::LocalVerify,
                "2/4 本机落盘核验",
                format!(
                    "等待本机 Google Drive 确认落盘 (marker={})...",
                    if backup_marker.is_empty() {
                        "none"
                    } else {
                        &backup_marker
                    }
                ),
            );
            state.push_log(
                Some(app),
                "info",
                "lifecycle",
                format!(
                    "执行本机停机前落盘校验 (marker={})...",
                    if backup_marker.is_empty() { "none" } else { &backup_marker }
                ),
            );
            match run_local_shell_script_streaming(
                state,
                &cfg.local_before_stop_command,
                &[
                    ("COLAB_SESSION", session_name),
                    ("COLAB_ACCOUNT_EMAIL", &account.email),
                    ("COLAB_BACKUP_MARKER", &backup_marker),
                ],
                cfg.lifecycle_timeout_sec.max(260),
                Some(cancel.clone()),
                |_, line| tracker.push_line(line),
            )
            .await
            {
                Ok(lr) => {
                    sections.push(format!(
                        "--- 本机停机前校验输出 ---\n{}{}",
                        lr.stdout.trim(),
                        if lr.stderr.trim().is_empty() {
                            String::new()
                        } else {
                            format!("\n{}", lr.stderr.trim())
                        }
                    ));
                    if lr.exit_code != 0 && cfg.abort_stop_on_shutdown_failure {
                        let summary = summarize_hook_failure(&lr.stdout, &lr.stderr);
                        let msg = if summary.is_empty() {
                            format!(
                                "本机落盘校验未通过 (Exit={})，已中止停机以防 Drive 缓存丢失！（如需跳过请点「强制关机」）",
                                lr.exit_code
                            )
                        } else {
                            format!(
                                "本机落盘校验未通过 (Exit={})，已中止停机以防 Drive 缓存丢失！（如需跳过请点「强制关机」）\n{}",
                                lr.exit_code, summary
                            )
                        };
                        tracker.finish(
                            LifecycleRunStage::Failed,
                            "本机落盘校验失败（已中止停机）",
                            &msg,
                            Some(lr.exit_code),
                        );
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                }
                Err(e) => {
                    if e == "Cancelled" || cancel.is_cancelled() {
                        tracker.finish(LifecycleRunStage::Cancelled, "已中断", "优雅关机已取消", None);
                        return Err("优雅关机已取消".to_string());
                    }
                    if cfg.abort_stop_on_shutdown_failure {
                        let msg = format!("本机落盘校验超时或异常（已中止停机，如需跳过请点「强制关机」）：{e}");
                        tracker.finish(
                            LifecycleRunStage::Failed,
                            "本机校验超时（已中止停机）",
                            &msg,
                            Some(-1),
                        );
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                }
            }
        }
    }

    if cancel.is_cancelled() {
        tracker.finish(LifecycleRunStage::Cancelled, "已中断", "优雅关机已取消", None);
        return Err("优雅关机已取消".to_string());
    }

    // Cancel any lingering post-boot startup or Drive mount tasks for this session
    state
        .tasks
        .cancel(&format!("startup:{account_id}::{session_name}"));
    state
        .tasks
        .cancel(&format!("drive:{account_id}::{session_name}"));
    cancel_drive_mounts_for_session(
        Some(app),
        state,
        account_id,
        session_name,
        "因关机已取消挂载",
    );

    // Stop active telemetry monitor & purge its buffer to free RAM
    let mon_key = format!("monitor:{account_id}::{session_name}");
    state.tasks.cancel(&mon_key);
    if let Ok(mut telemetry) = state.telemetry.lock() {
        telemetry.remove(&format!("{account_id}::{session_name}"));
    }

    // Stop active SSH tunnels bound to this session
    stop_tunnels_for_session(app, state, account_id, session_name);

    tracker.set_stage(
        LifecycleRunStage::StoppingVm,
        "3/4 停止 Colab VM",
        format!("正在停止监控与 SSH 隧道，并调用 colab stop -s {session_name} 结束计费..."),
    );

    // Stop Colab VM
    let mut stop_res = run_colab_for_account(
        state,
        &account,
        &["stop", "-s", session_name],
        Some(b""),
        45,
        Some(cancel.clone()),
    )
    .await?;
    tracker.push_line(stop_res.stdout.trim());
    sections.push(format!("--- Colab 停机结果 ---\n{}", stop_res.stdout.trim()));

    // Run local after-stop pull hook (e.g. sync Drive back to local Toonflow workspace)
    if stop_res.exit_code == 0
        && cfg.enable_local_hooks
        && !cfg.local_after_stop_command.trim().is_empty()
    {
        tracker.set_stage(
            LifecycleRunStage::LocalPull,
            "4/4 回拉本机数据",
            "正在从 Google Drive 拉取最新项目与素材回本机 Toonflow...",
        );
        state.push_log(
            Some(app),
            "info",
            "lifecycle",
            "执行本机停机后回拉同步命令...",
        );
        match run_local_shell_script_streaming(
            state,
            &cfg.local_after_stop_command,
            &[
                ("COLAB_SESSION", session_name),
                ("COLAB_ACCOUNT_EMAIL", &account.email),
                ("COLAB_BACKUP_MARKER", &backup_marker),
            ],
            cfg.lifecycle_timeout_sec,
            Some(cancel.clone()),
            |_, line| tracker.push_line(line),
        )
        .await
        {
            Ok(pr) => {
                sections.push(format!("--- 本机回拉同步输出 ---\n{}", pr.stdout.trim()));
                if pr.exit_code != 0 {
                    let summary = summarize_hook_failure(&pr.stdout, &pr.stderr);
                    let warn_msg = format!(
                        "本机停机后回拉同步返回非零退出码 (Exit={})，Colab VM 已安全停止，请稍后手动重试 pull: {}",
                        pr.exit_code, summary
                    );
                    tracker.push_line(&format!("[WARN] {warn_msg}"));
                    state.push_log(Some(app), "warn", "lifecycle", warn_msg);
                }
            }
            Err(e) => {
                let warn_msg = format!(
                    "本机停机后回拉同步执行异常（Colab VM 已安全停止，可稍后手动重试 pull）: {e}"
                );
                tracker.push_line(&format!("[WARN] {warn_msg}"));
                state.push_log(Some(app), "warn", "lifecycle", warn_msg);
            }
        }
    }

    stop_res.stdout = sections.join("\n\n");

    if stop_res.exit_code == 0 {
        let msg = format!("会话 {session_name} 已安全停止并释放计费");
        tracker.finish(LifecycleRunStage::Succeeded, "优雅关机完成", &msg, Some(0));
        state.push_log(Some(app), "success", "lifecycle", msg);
    } else {
        let msg = format!("停止会话 {session_name} 失败: {}", stop_res.stderr.trim());
        tracker.finish(
            LifecycleRunStage::Failed,
            "停机失败",
            &msg,
            Some(stop_res.exit_code),
        );
        state.push_log(Some(app), "error", "lifecycle", msg);
    }

    Ok(stop_res)
}

/// Minimal dependency-free RFC 4648 base64 encoder (keeps Cargo.toml lean).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Minimal dependency-free RFC 4648 base64 decoder.
pub fn base64_decode(input: &str) -> Vec<u8> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in input.as_bytes() {
        if b == b'=' {
            break;
        }
        if let Some(v) = val(b) {
            buf = (buf << 6) | (v as u32);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((buf >> bits) & 0xFF) as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_base64_roundtrip() {
        let samples = [
            "",
            "a",
            "ab",
            "abc",
            "hello colab pulse 你好！\nline2",
        ];
        for s in samples {
            let enc = base64_encode(s.as_bytes());
            let dec = base64_decode(&enc);
            assert_eq!(dec, s.as_bytes());
        }
    }

    #[test]
    fn test_parse_detached_poll_reply() {
        let line = r#"__CP_LC_POLL__{"nextOffset":128,"hasMore":false,"done":true,"rc":0,"b64":"aGVsbG8K"}"#;
        let parsed = parse_detached_poll_reply(line).expect("should parse poll json");
        assert_eq!(parsed.next_offset, 128);
        assert!(!parsed.has_more);
        assert!(parsed.done);
        assert_eq!(parsed.rc, Some(0));
        assert_eq!(String::from_utf8(base64_decode(&parsed.b64)).unwrap(), "hello\n");
    }

    #[test]
    fn test_extract_sync_marker() {
        let out = "[sync] push workspaces\nSYNC_MARKER=abcdef0123456789\n[sync] Wrote .sync_meta.json\n";
        assert_eq!(
            extract_sync_marker(out),
            Some("abcdef0123456789".to_string())
        );
        assert_eq!(extract_sync_marker("no marker here"), None);
        assert_eq!(extract_sync_marker("SYNC_MARKER=   "), None);
    }

    #[test]
    fn test_parse_remote_sync_check_line() {
        let out = "some banner\nREMOTE_CHECK=READY|abc123|files=42,bytes=9999\n";
        assert_eq!(
            parse_remote_sync_check_line(out),
            Some((
                "READY".to_string(),
                "abc123".to_string(),
                "files=42,bytes=9999".to_string()
            ))
        );
        let wait = "REMOTE_CHECK=WAIT_FILES|abc123|have 10/42 files, 100/9999 bytes, missing 2 recent";
        assert_eq!(
            parse_remote_sync_check_line(wait),
            Some((
                "WAIT_FILES".to_string(),
                "abc123".to_string(),
                "have 10/42 files, 100/9999 bytes, missing 2 recent".to_string()
            ))
        );
        assert_eq!(parse_remote_sync_check_line("unrelated output"), None);
    }

    #[test]
    fn test_summarize_hook_failure() {
        let noisy_stdout = (0..50)
            .map(|_| "[sync] marker seen, waiting for files (missing 2 recent)...")
            .collect::<Vec<_>>()
            .join("\n");
        let stderr = "ERROR: Timed out after 240s waiting for local Google Drive marker=abc";
        let summary = summarize_hook_failure(&noisy_stdout, stderr);
        assert_eq!(summary, stderr);

        let fallback = summarize_hook_failure("line1\nline2\nline3\nline4\nline5", "");
        assert_eq!(fallback, "line2\nline3\nline4\nline5");
    }
}
