use std::sync::Arc;
use std::time::Duration;

use tauri::AppHandle;
use tokio::process::Command;

use crate::colab::cli::run_colab_for_account;
use crate::colab::models::{
    ExecResult, LifecyclePreset, DEFAULT_SHUTDOWN_COMMAND, DEFAULT_STARTUP_COMMAND,
};
use crate::colab::process::run_bounded_command;
use crate::colab::proxy::{apply_proxy_env, resolve_effective_proxy};
use crate::colab::state::AppState;
use crate::colab::tunnel::stop_tunnels_for_session;

pub const COMFY_TOONFLOW_STARTUP_CMD: &str = r#"echo "=== ColabPulse Startup: ComfyUI + Toonflow ==="
nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader 2>/dev/null || echo "CPU / TPU Runtime"
df -h / /content
if [ ! -d /content/drive/MyDrive ]; then
  echo "[startup] WARN: /content/drive/MyDrive 尚未挂载，请先挂载 Drive 后再恢复环境"
  exit 0
fi
if [ -f /content/drive/MyDrive/Toonflow_Storage/restore_all.sh ]; then
  echo "[startup] Running /content/drive/MyDrive/Toonflow_Storage/restore_all.sh ..."
  bash /content/drive/MyDrive/Toonflow_Storage/restore_all.sh
elif [ -f /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh ]; then
  echo "[startup] Running /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh ..."
  ENABLE_CLOUDFLARED=0 bash /content/drive/MyDrive/ComfyUI_Storage/restore_comfyui.sh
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
            description: "开机推送本机 Toonflow → 远端 restore_all.sh 一键恢复 ComfyUI+Toonflow；关机远端 backup_all.sh → 等待本机 Drive 确认 BACKUP_MARKER 落盘后再停机 → 回拉本机项目。".to_string(),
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
        Duration::from_secs(timeout_sec.clamp(10, 600)),
        None,
        &state.children,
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
    let account = state.find_account(account_id)?;
    let encoded = base64_encode(script.as_bytes());
    let timeout = timeout_sec.clamp(10, 600);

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
        None,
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

/// Run the configured startup command (plus optional local pre-boot hook) for a session.
pub async fn execute_startup_command(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    custom_override: Option<String>,
) -> Result<ExecResult, String> {
    let cfg = state.get_config();
    let account = state.find_account(account_id)?;
    let script = custom_override
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| resolve_startup_command(state, account_id));
    let timeout = cfg.lifecycle_timeout_sec;

    let mut local_out = String::new();
    if cfg.enable_local_hooks && !cfg.local_pre_boot_command.trim().is_empty() {
        state.push_log(
            Some(app),
            "info",
            "lifecycle",
            format!("执行本机开机前置命令 ({session_name})..."),
        );
        if let Ok(lr) = run_local_shell_script(
            state,
            &cfg.local_pre_boot_command,
            &[
                ("COLAB_SESSION", session_name),
                ("COLAB_ACCOUNT_EMAIL", &account.email),
            ],
            timeout,
        )
        .await
        {
            local_out = format!("{}\n{}", lr.stdout.trim(), lr.stderr.trim())
                .trim()
                .to_string();
        }
    }

    state.push_log(
        Some(app),
        "info",
        "lifecycle",
        format!("正在会话 {session_name} 上执行远端开机终端命令..."),
    );

    let mut res = run_remote_shell_script(state, account_id, session_name, &script, timeout).await?;
    if !local_out.is_empty() {
        res.stdout = format!(
            "--- 本机开机前置输出 ---\n{}\n--- 远端 VM 开机输出 ---\n{}",
            local_out,
            res.stdout.trim()
        );
    }
    if res.exit_code == 0 {
        state.push_log(
            Some(app),
            "success",
            "lifecycle",
            format!("会话 {session_name} 开机命令执行成功 ({} ms)", res.duration_ms),
        );
    } else {
        state.push_log(
            Some(app),
            "warn",
            "lifecycle",
            format!("会话 {session_name} 开机命令退出码 {}", res.exit_code),
        );
    }
    Ok(res)
}

/// Graceful shutdown flow:
/// 1. Optionally runs VM shutdown command (`backup_all.sh` etc.) and extracts `BACKUP_MARKER=...`.
/// 2. Optionally runs `local_before_stop_command` (e.g. `sync_toonflow_drive.sh wait-local`) BEFORE `colab stop`!
///    If `abort_stop_on_shutdown_failure` is enabled and either fails, refuses to stop the VM to protect data.
/// 3. Stops telemetry monitors & SSH tunnels for this session (preventing leaks).
/// 4. Calls `colab stop -s <session>` to stop billing immediately.
/// 5. Optionally runs `local_after_stop_command` (e.g. `sync_toonflow_drive.sh pull` to sync back to local Toonflow).
pub async fn graceful_stop_session(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
    session_name: &str,
    run_shutdown_script: bool,
) -> Result<ExecResult, String> {
    let cfg = state.get_config();
    let account = state.find_account(account_id)?;

    let mut sections: Vec<String> = Vec::new();
    let mut backup_marker = String::new();

    if run_shutdown_script {
        let script = resolve_shutdown_command(state, account_id);
        if !script.trim().is_empty() {
            state.push_log(
                Some(app),
                "info",
                "lifecycle",
                format!("关机前正在会话 {session_name} 上执行远端关机备份命令..."),
            );
            match run_remote_shell_script(
                state,
                account_id,
                session_name,
                &script,
                cfg.lifecycle_timeout_sec,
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
                        let msg = format!(
                            "远端关机命令返回错误码 {}，按安全策略已中止停机！\n{}",
                            out.exit_code, out.stdout
                        );
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                }
                Err(e) => {
                    if cfg.abort_stop_on_shutdown_failure {
                        let msg = format!("远端关机命令执行异常（已中止停机）：{e}");
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                    state.push_log(
                        Some(app),
                        "warn",
                        "lifecycle",
                        format!("远端关机命令执行异常，继续停机释放计费: {e}"),
                    );
                }
            }
        }

        // Run local before-stop verification hook (e.g. wait for Mac Google Drive Desktop BACKUP_MARKER)
        if cfg.enable_local_hooks && !cfg.local_before_stop_command.trim().is_empty() {
            state.push_log(
                Some(app),
                "info",
                "lifecycle",
                format!(
                    "执行本机停机前落盘校验 (marker={})...",
                    if backup_marker.is_empty() { "none" } else { &backup_marker }
                ),
            );
            match run_local_shell_script(
                state,
                &cfg.local_before_stop_command,
                &[
                    ("COLAB_SESSION", session_name),
                    ("COLAB_ACCOUNT_EMAIL", &account.email),
                    ("COLAB_BACKUP_MARKER", &backup_marker),
                ],
                cfg.lifecycle_timeout_sec.max(260),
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
                        let msg = format!(
                            "本机落盘校验未通过 (Exit={})，已中止停机以防 Drive 缓存丢失！\n{}\n{}",
                            lr.exit_code, lr.stdout, lr.stderr
                        );
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                }
                Err(e) => {
                    if cfg.abort_stop_on_shutdown_failure {
                        let msg = format!("本机落盘校验超时或异常（已中止停机）：{e}");
                        state.push_log(Some(app), "error", "lifecycle", &msg);
                        return Err(msg);
                    }
                }
            }
        }
    }

    // Stop active telemetry monitor & purge its buffer to free RAM
    let mon_key = format!("monitor:{account_id}::{session_name}");
    state.tasks.cancel(&mon_key);
    if let Ok(mut telemetry) = state.telemetry.lock() {
        telemetry.remove(&format!("{account_id}::{session_name}"));
    }

    // Stop active SSH tunnels bound to this session
    stop_tunnels_for_session(app, state, account_id, session_name);

    // Stop Colab VM
    let mut stop_res = run_colab_for_account(
        state,
        &account,
        &["stop", "-s", session_name],
        Some(b""),
        45,
        None,
    )
    .await?;
    sections.push(format!("--- Colab 停机结果 ---\n{}", stop_res.stdout.trim()));

    // Run local after-stop pull hook (e.g. sync Drive back to local Toonflow workspace)
    if run_shutdown_script
        && stop_res.exit_code == 0
        && cfg.enable_local_hooks
        && !cfg.local_after_stop_command.trim().is_empty()
    {
        state.push_log(
            Some(app),
            "info",
            "lifecycle",
            "执行本机停机后回拉同步命令...",
        );
        if let Ok(pr) = run_local_shell_script(
            state,
            &cfg.local_after_stop_command,
            &[
                ("COLAB_SESSION", session_name),
                ("COLAB_ACCOUNT_EMAIL", &account.email),
                ("COLAB_BACKUP_MARKER", &backup_marker),
            ],
            cfg.lifecycle_timeout_sec,
        )
        .await
        {
            sections.push(format!("--- 本机回拉同步输出 ---\n{}", pr.stdout.trim()));
        }
    }

    stop_res.stdout = sections.join("\n\n");

    if stop_res.exit_code == 0 {
        state.push_log(
            Some(app),
            "success",
            "lifecycle",
            format!("会话 {session_name} 已安全停止并释放计费"),
        );
    } else {
        state.push_log(
            Some(app),
            "error",
            "lifecycle",
            format!("停止会话 {session_name} 失败: {}", stop_res.stderr.trim()),
        );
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
