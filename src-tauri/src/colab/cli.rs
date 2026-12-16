use std::path::PathBuf;
use std::time::Duration;

use regex::Regex;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::colab::models::{
    AccountAuthMode, AccountProfile, CliEnvironmentInfo, ColabSession, ExecResult,
};
use crate::colab::process::{run_bounded_command, run_streaming_command, ChildProcessTracker};
use crate::colab::proxy::{apply_proxy_env, detect_system_proxy, resolve_effective_proxy};
use crate::colab::state::AppState;

/// Locate an executable by searching PATH + platform-specific fallback locations.
pub fn find_colab_binary(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(ov) = override_path {
        let trimmed = ov.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    if let Ok(env_bin) = std::env::var("COLAB_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    if let Some(home) = dirs::home_dir() {
        #[cfg(target_os = "windows")]
        let candidates = [
            home.join(".local")
                .join("share")
                .join("google-colab-cli")
                .join("Scripts")
                .join("colab.exe"),
            home.join(".local").join("bin").join("colab.exe"),
            home.join(".local").join("bin").join("colab.cmd"),
        ];

        #[cfg(not(target_os = "windows"))]
        let candidates = [
            home.join(".local").join("bin").join("colab"),
            home.join(".local")
                .join("share")
                .join("google-colab-cli")
                .join("bin")
                .join("colab"),
            PathBuf::from("/usr/local/bin/colab"),
            PathBuf::from("/opt/homebrew/bin/colab"),
        ];

        for c in candidates {
            if c.is_file() {
                return Some(c);
            }
        }
    }

    which_binary("colab")
}

pub fn which_binary(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(target_os = "windows")]
    let exts: &[&str] = &[".exe", ".cmd", ".bat", ""];
    #[cfg(not(target_os = "windows"))]
    let exts: &[&str] = &[""];

    for dir in std::env::split_paths(&path_var) {
        for ext in exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Build a `Command` configured to invoke Google's `colab` CLI scoped to a specific account.
/// Isolated accounts run with `--auth=adc --config <sessions.json>` and `GOOGLE_APPLICATION_CREDENTIALS=<credentials.json>`,
/// allowing completely conflict-free concurrent multi-account execution!
pub fn build_colab_command(
    colab_bin: &PathBuf,
    account: Option<&AccountProfile>,
    subcommand_args: &[&str],
    proxy_url: Option<&str>,
) -> Command {
    let mut cmd = Command::new(colab_bin);
    cmd.env("PYTHONUNBUFFERED", "1");
    cmd.env("PYTHONIOENCODING", "utf-8");
    cmd.env("NO_COLOR", "1");
    cmd.env("TERM", "dumb");
    apply_proxy_env(&mut cmd, proxy_url);

    if let Some(acc) = account {
        match acc.auth_mode {
            AccountAuthMode::IsolatedAdc => {
                cmd.arg("--auth=adc");
                cmd.arg("--config");
                cmd.arg(&acc.sessions_config_path);
                if let Some(cred) = &acc.credentials_path {
                    cmd.env("GOOGLE_APPLICATION_CREDENTIALS", cred);
                }
            }
            AccountAuthMode::DefaultOauth2 => {
                cmd.arg("--auth=oauth2");
                if !acc.sessions_config_path.is_empty() {
                    cmd.arg("--config");
                    cmd.arg(&acc.sessions_config_path);
                }
                cmd.env_remove("GOOGLE_APPLICATION_CREDENTIALS");
            }
        }
    }

    for arg in subcommand_args {
        cmd.arg(arg);
    }

    cmd
}

pub async fn run_colab_for_account(
    state: &AppState,
    account: &AccountProfile,
    args: &[&str],
    stdin_payload: Option<&[u8]>,
    timeout_sec: u64,
    cancel: Option<CancellationToken>,
) -> Result<ExecResult, String> {
    run_colab_for_account_with_env(state, account, args, stdin_payload, &[], timeout_sec, cancel)
        .await
}

pub async fn run_colab_for_account_with_env(
    state: &AppState,
    account: &AccountProfile,
    args: &[&str],
    stdin_payload: Option<&[u8]>,
    extra_env: &[(&str, &str)],
    timeout_sec: u64,
    cancel: Option<CancellationToken>,
) -> Result<ExecResult, String> {
    let cfg = state.get_config();
    let colab_bin = find_colab_binary(cfg.colab_bin_override.as_deref())
        .ok_or_else(|| "未检测到 Google Colab CLI (`colab`)，请先在设置页安装或指定路径。".to_string())?;
    let proxy = resolve_effective_proxy(&cfg);
    let mut cmd = build_colab_command(&colab_bin, Some(account), args, proxy.as_deref());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    run_bounded_command(
        cmd,
        stdin_payload,
        Duration::from_secs(timeout_sec),
        cancel,
        &state.children,
    )
    .await
}

#[allow(dead_code)]
pub async fn run_colab_for_account_streaming<F>(
    state: &AppState,
    account: &AccountProfile,
    args: &[&str],
    stdin_payload: Option<&[u8]>,
    timeout_sec: u64,
    cancel: Option<CancellationToken>,
    on_line: F,
) -> Result<ExecResult, String>
where
    F: FnMut(bool, &str) + Send,
{
    let cfg = state.get_config();
    let colab_bin = find_colab_binary(cfg.colab_bin_override.as_deref())
        .ok_or_else(|| "未检测到 Google Colab CLI (`colab`)，请先在设置页安装或指定路径。".to_string())?;
    let proxy = resolve_effective_proxy(&cfg);
    let cmd = build_colab_command(&colab_bin, Some(account), args, proxy.as_deref());
    run_streaming_command(
        cmd,
        stdin_payload,
        Duration::from_secs(timeout_sec),
        cancel,
        &state.children,
        on_line,
    )
    .await
}

pub async fn detect_cli_environment(state: &AppState) -> CliEnvironmentInfo {
    let cfg = state.get_config();
    let colab_path = find_colab_binary(cfg.colab_bin_override.as_deref());
    let ssh_path = which_binary("ssh");
    let ssh_keygen_path = which_binary("ssh-keygen");
    let detected_proxy = detect_system_proxy();
    let effective_proxy = resolve_effective_proxy(&cfg);

    let mut colab_version = None;
    let mut default_colab_logged_in = false;
    let mut default_colab_email = None;

    if let Some(ref bin) = colab_path {
        let cmd = build_colab_command(bin, None, &["version"], effective_proxy.as_deref());
        if let Ok(res) = run_bounded_command(
            cmd,
            None,
            Duration::from_secs(10),
            None,
            &state.children,
        )
        .await
        {
            if res.exit_code == 0 {
                let text = res.stdout.trim();
                colab_version = Some(
                    text.strip_prefix("Version:")
                        .unwrap_or(text)
                        .trim()
                        .to_string(),
                );
            }
        }

        // Non-blocking check for default system keyring account (passes empty stdin so OAuth flow exits immediately if unauthenticated).
        let whoami_cmd = build_colab_command(
            bin,
            None,
            &["--auth=oauth2", "whoami"],
            effective_proxy.as_deref(),
        );
        if let Ok(res) = run_bounded_command(
            whoami_cmd,
            Some(b""),
            Duration::from_secs(12),
            None,
            &state.children,
        )
        .await
        {
            if res.exit_code == 0 {
                if let Some(email) = parse_whoami_email(&res.stdout) {
                    default_colab_logged_in = true;
                    default_colab_email = Some(email);
                }
            }
        }
    }

    CliEnvironmentInfo {
        colab_found: colab_path.is_some(),
        colab_path: colab_path.map(|p| p.to_string_lossy().into_owned()),
        colab_version,
        ssh_found: ssh_path.is_some(),
        ssh_path: ssh_path.map(|p| p.to_string_lossy().into_owned()),
        ssh_keygen_found: ssh_keygen_path.is_some(),
        detected_proxy,
        effective_proxy,
        os_platform: std::env::consts::OS.to_string(),
        os_arch: std::env::consts::ARCH.to_string(),
        default_colab_logged_in,
        default_colab_email,
    }
}

/// Cross-platform one-click installer/upgrader for `google-colab-cli`.
pub async fn install_or_upgrade_cli(state: &AppState) -> Result<ExecResult, String> {
    let cfg = state.get_config();
    let proxy = resolve_effective_proxy(&cfg);

    // Prefer `uv tool install --upgrade google-colab-cli`, else fallback to isolated Python venv.
    if let Some(uv) = which_binary("uv") {
        let mut cmd = Command::new(uv);
        cmd.args(["tool", "install", "--upgrade", "google-colab-cli"]);
        apply_proxy_env(&mut cmd, proxy.as_deref());
        let res = run_bounded_command(
            cmd,
            None,
            Duration::from_secs(240),
            None,
            &state.children,
        )
        .await?;
        if res.exit_code == 0 {
            return Ok(res);
        }
    }

    let python = which_binary("python3")
        .or_else(|| which_binary("python"))
        .ok_or_else(|| "未找到 uv 或 python3/python，请先安装 Python 3.10+ 或 uv。".to_string())?;

    let home = dirs::home_dir().ok_or_else(|| "无法定位用户主目录".to_string())?;
    let venv_dir = home.join(".local").join("share").join("google-colab-cli");
    let bin_dir = home.join(".local").join("bin");

    #[cfg(target_os = "windows")]
    let script = format!(
        r#"import os, subprocess, sys
venv = r"{venv}"
bin_dir = r"{bin_dir}"
os.makedirs(bin_dir, exist_ok=True)
if not os.path.exists(os.path.join(venv, "Scripts", "python.exe")):
    subprocess.check_call([sys.executable, "-m", "venv", venv])
py = os.path.join(venv, "Scripts", "python.exe")
subprocess.check_call([py, "-m", "pip", "install", "--upgrade", "pip", "certifi", "google-colab-cli"])
shim = os.path.join(bin_dir, "colab.cmd")
with open(shim, "w", encoding="utf-8") as f:
    f.write(f'@echo off\r\n"{{os.path.join(venv, "Scripts", "colab.exe")}}" %*\r\n')
print("COLAB_CLI_INSTALLED:", os.path.join(venv, "Scripts", "colab.exe"))
"#,
        venv = venv_dir.display(),
        bin_dir = bin_dir.display()
    );

    #[cfg(not(target_os = "windows"))]
    let script = format!(
        r#"import os, subprocess, sys, site
venv = {venv:?}
bin_dir = {bin_dir:?}
os.makedirs(bin_dir, exist_ok=True)
if not os.path.exists(os.path.join(venv, "bin", "python")):
    subprocess.check_call([sys.executable, "-m", "venv", venv])
py = os.path.join(venv, "bin", "python")
subprocess.check_call([py, "-m", "pip", "install", "--upgrade", "pip", "certifi", "google-colab-cli"])
# Install macOS/Linux certifi CA fix inside isolated venv so SSL_CERT_FILE works without sudo
sp = subprocess.check_output([py, "-c", "import site; print(site.getsitepackages()[0])"], text=True).strip()
with open(os.path.join(sp, "_colabpulse_certifi.py"), "w") as f:
    f.write("import os\ntry:\n import certifi\n p = certifi.where()\n os.environ.setdefault('SSL_CERT_FILE', p)\n os.environ.setdefault('REQUESTS_CA_BUNDLE', p)\nexcept Exception:\n pass\n")
with open(os.path.join(sp, "_colabpulse_certifi.pth"), "w") as f:
    f.write("import _colabpulse_certifi\n")
link = os.path.join(bin_dir, "colab")
target = os.path.join(venv, "bin", "colab")
if os.path.islink(link) or os.path.exists(link):
    os.unlink(link)
os.symlink(target, link)
print("COLAB_CLI_INSTALLED:", link)
"#,
        venv = venv_dir.to_string_lossy(),
        bin_dir = bin_dir.to_string_lossy()
    );

    let mut cmd = Command::new(python);
    cmd.args(["-c", &script]);
    apply_proxy_env(&mut cmd, proxy.as_deref());
    run_bounded_command(
        cmd,
        None,
        Duration::from_secs(300),
        None,
        &state.children,
    )
    .await
}

pub fn parse_whoami_email(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Email:") {
            let email = rest.trim();
            if !email.is_empty() && !email.starts_with('<') && email.contains('@') {
                return Some(email.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct ParsedUsage {
    pub balance_cu: f64,
    pub usage_rate_hr: f64,
    pub active_assignments: u32,
}

/// Parse output of `colab usage`:
/// Current balance: 992.50 compute units
/// Usage rate: 2.33/hr
/// Active assignments: 1
pub fn parse_usage_output(output: &str) -> Option<ParsedUsage> {
    let mut balance = None;
    let mut rate = None;
    let mut active = None;

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Current balance:") {
            let num = rest.split_whitespace().next().unwrap_or("");
            balance = num.parse::<f64>().ok();
        } else if let Some(rest) = trimmed.strip_prefix("Usage rate:") {
            let num = rest.trim().trim_end_matches("/hr").trim();
            rate = num.parse::<f64>().ok();
        } else if let Some(rest) = trimmed.strip_prefix("Active assignments:") {
            active = rest.trim().parse::<u32>().ok();
        }
    }

    Some(ParsedUsage {
        balance_cu: balance?,
        usage_rate_hr: rate.unwrap_or(0.0),
        active_assignments: active.unwrap_or(0),
    })
}

/// Parse lines from `colab sessions` and `colab status`:
/// `[comfyui] m-s-abc123 | Hardware: L4 | Shape: HIGH_RAM | Variant: GPU[ | Status: IDLE]`
pub fn parse_sessions_output(
    account_id: &str,
    account_email: &str,
    output: &str,
) -> Vec<ColabSession> {
    let re = Regex::new(
        r"^\[([^\]]+)\]\s+(\S+)\s*\|\s*Hardware:\s*([^|]+?)\s*\|\s*Shape:\s*([^|]+?)\s*\|\s*Variant:\s*([^|]+?)(?:\s*\|\s*Status:\s*(.+))?$",
    )
    .expect("valid sessions regex");

    let mut sessions: Vec<ColabSession> = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if let Some(caps) = re.captures(line) {
            let name = caps[1].trim().to_string();
            let endpoint = caps[2].trim().to_string();
            let hardware = caps[3].trim().to_string();
            let shape = caps[4].trim().to_string();
            let variant = caps[5].trim().to_string();
            let status = caps
                .get(6)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_else(|| "RUNNING".to_string());
            let is_orphan = name == "?";
            sessions.push(ColabSession {
                account_id: account_id.to_string(),
                account_email: account_email.to_string(),
                name: if is_orphan { endpoint.clone() } else { name },
                endpoint,
                hardware,
                shape,
                variant,
                status,
                is_orphan,
                drive_mounted: None,
                last_execution: None,
            });
        } else if line.starts_with("Last Execution:") {
            if let Some(last) = sessions.last_mut() {
                last.last_execution = Some(
                    line.trim_start_matches("Last Execution:")
                        .trim()
                        .to_string(),
                );
            }
        }
    }
    sessions
}

/// Build CLI args for `colab new` given accelerator string ("CPU", "T4", "L4", "A100", "G4", "H100", "V5E1", "V6E1").
pub fn build_new_session_args(
    session_name: &str,
    accelerator: &str,
    high_mem: bool,
) -> Vec<String> {
    let mut args = vec!["new".to_string()];
    let clean_name = session_name.trim();
    if !clean_name.is_empty() {
        args.push("-s".to_string());
        args.push(clean_name.to_string());
    }
    let upper = accelerator.trim().to_uppercase();
    match upper.as_str() {
        "" | "CPU" | "NONE" => {}
        "V5E1" | "V6E1" => {
            args.push("--tpu".to_string());
            args.push(upper);
        }
        gpu => {
            args.push("--gpu".to_string());
            args.push(gpu.to_string());
        }
    }
    if high_mem && !matches!(accelerator.trim().to_uppercase().as_str(), "L4" | "V5E1" | "V6E1") {
        args.push("--high-mem".to_string());
    }
    args
}

/// Quick check if Google Drive is mounted at `mount_path` (e.g. `/content/drive`).
pub async fn check_drive_mounted(
    state: &AppState,
    account: &AccountProfile,
    session_name: &str,
    mount_path: &str,
) -> Result<bool, String> {
    let probe = format!(
        "import os; print('DRIVE_MOUNTED_TRUE' if os.path.isdir({:?}) else 'DRIVE_MOUNTED_FALSE')",
        format!("{}/MyDrive", mount_path.trim_end_matches('/'))
    );
    let res = run_colab_for_account(
        state,
        account,
        &["exec", "-s", session_name, "--timeout", "20"],
        Some(probe.as_bytes()),
        30,
        None,
    )
    .await?;
    Ok(res.stdout.contains("DRIVE_MOUNTED_TRUE"))
}

/// Lookup session endpoint from the account's local `sessions.json` file written by `colab` CLI.
pub fn read_session_endpoint(account: &AccountProfile, session_name: &str) -> Option<String> {
    let path = if !account.sessions_config_path.is_empty() {
        PathBuf::from(&account.sessions_config_path)
    } else {
        dirs::home_dir()?
            .join(".config")
            .join("colab-cli")
            .join("sessions.json")
    };
    let raw = std::fs::read_to_string(path).ok()?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    json.get(session_name)?
        .get("endpoint")?
        .as_str()
        .map(|s| s.to_string())
}

/// Resolve session endpoint: tries local `sessions.json` first, falling back to `colab sessions`.
pub async fn resolve_session_endpoint(
    state: &AppState,
    account: &AccountProfile,
    session_name: &str,
) -> Option<String> {
    if let Some(ep) = read_session_endpoint(account, session_name) {
        return Some(ep);
    }
    let res = run_colab_for_account(state, account, &["sessions"], Some(b""), 15, None)
        .await
        .ok()?;
    if res.exit_code != 0 {
        return None;
    }
    parse_sessions_output(&account.id, &account.email, &res.stdout)
        .into_iter()
        .find(|s| s.name == session_name || s.endpoint == session_name)
        .map(|s| s.endpoint)
}

/// Get Colab browser connect URL via `colab url -s <session>`.
pub async fn get_session_browser_url(
    state: &AppState,
    account: &AccountProfile,
    session_name: &str,
) -> Result<String, String> {
    let res = run_colab_for_account(
        state,
        account,
        &["url", "-s", session_name],
        None,
        20,
        None,
    )
    .await?;
    if res.exit_code != 0 {
        return Err(format!("colab url 失败: {}", res.stderr.trim()));
    }
    res.stdout
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("https://"))
        .map(|s| s.to_string())
        .ok_or_else(|| "未返回有效的 Colab URL".to_string())
}

/// Helper to execute `colab` with raw `ChildProcessTracker` (used by background tasks).
#[allow(dead_code)]
pub async fn run_colab_raw(
    colab_bin: &PathBuf,
    account: &AccountProfile,
    args: &[&str],
    stdin_payload: Option<&[u8]>,
    proxy_url: Option<&str>,
    timeout_sec: u64,
    cancel: Option<CancellationToken>,
    tracker: &ChildProcessTracker,
) -> Result<ExecResult, String> {
    run_colab_raw_with_env(
        colab_bin,
        account,
        args,
        stdin_payload,
        proxy_url,
        &[],
        timeout_sec,
        cancel,
        tracker,
    )
    .await
}

pub async fn run_colab_raw_with_env(
    colab_bin: &PathBuf,
    account: &AccountProfile,
    args: &[&str],
    stdin_payload: Option<&[u8]>,
    proxy_url: Option<&str>,
    extra_env: &[(&str, &str)],
    timeout_sec: u64,
    cancel: Option<CancellationToken>,
    tracker: &ChildProcessTracker,
) -> Result<ExecResult, String> {
    let mut cmd = build_colab_command(colab_bin, Some(account), args, proxy_url);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    run_bounded_command(
        cmd,
        stdin_payload,
        Duration::from_secs(timeout_sec),
        cancel,
        tracker,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_usage() {
        let sample = "Current balance: 987.45 compute units\nUsage rate: 2.33/hr\nActive assignments: 1\n";
        let u = parse_usage_output(sample).unwrap();
        assert!((u.balance_cu - 987.45).abs() < 1e-6);
        assert!((u.usage_rate_hr - 2.33).abs() < 1e-6);
        assert_eq!(u.active_assignments, 1);
    }

    #[test]
    fn test_parse_sessions() {
        let sample = "[comfyui] m-s-123456 | Hardware: L4 | Shape: HIGH_RAM | Variant: GPU | Status: IDLE\n  Last Execution: stdin at 2026-12-15 10:00:00\n[?] m-s-orphan | Hardware: T4 | Shape: STANDARD | Variant: GPU\n";
        let list = parse_sessions_output("acc1", "a@gmail.com", sample);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "comfyui");
        assert_eq!(list[0].hardware, "L4");
        assert!(!list[0].is_orphan);
        assert!(list[0].last_execution.is_some());
        assert!(list[1].is_orphan);
        assert_eq!(list[1].name, "m-s-orphan");
    }
}
