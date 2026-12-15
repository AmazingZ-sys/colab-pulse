use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use reqwest::Client;

use crate::colab::models::{AppConfig, ProxyMode};

const COMMON_LOCAL_PROXY_PORTS: &[u16] = &[7890, 7897, 6152, 1087, 10809, 8080];

/// Auto-detect system or local proxy (macOS `scutil`, Windows env/registry, Linux env, common ports).
pub fn detect_system_proxy() -> Option<String> {
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(p) = detect_macos_scutil_proxy() {
            return Some(p);
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(p) = detect_windows_registry_proxy() {
            return Some(p);
        }
    }

    for &port in COMMON_LOCAL_PROXY_PORTS {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        if TcpStream::connect_timeout(&addr, Duration::from_millis(160)).is_ok() {
            return Some(format!("http://127.0.0.1:{port}"));
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn detect_macos_scutil_proxy() -> Option<String> {
    let out = std::process::Command::new("scutil")
        .arg("--proxy")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut https_enable = false;
    let mut https_host = String::new();
    let mut https_port = String::new();
    let mut http_enable = false;
    let mut http_host = String::new();
    let mut http_port = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.splitn(2, ':');
        let k = parts.next()?.trim();
        let v = parts.next().unwrap_or("").trim();
        match k {
            "HTTPSEnable" => https_enable = v == "1",
            "HTTPSProxy" => https_host = v.to_string(),
            "HTTPSPort" => https_port = v.to_string(),
            "HTTPEnable" => http_enable = v == "1",
            "HTTPProxy" => http_host = v.to_string(),
            "HTTPPort" => http_port = v.to_string(),
            _ => {}
        }
    }

    if https_enable && !https_host.is_empty() && !https_port.is_empty() {
        return Some(format!("http://{https_host}:{https_port}"));
    }
    if http_enable && !http_host.is_empty() && !http_port.is_empty() {
        return Some(format!("http://{http_host}:{http_port}"));
    }
    None
}

#[cfg(target_os = "windows")]
fn detect_windows_registry_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut enabled = false;
    let mut server = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ProxyEnable") && trimmed.contains("0x1") {
            enabled = true;
        } else if trimmed.starts_with("ProxyServer") {
            if let Some(val) = trimmed.split_whitespace().last() {
                server = val.to_string();
            }
        }
    }
    if enabled && !server.is_empty() {
        if server.starts_with("http://") || server.starts_with("https://") || server.starts_with("socks") {
            return Some(server);
        }
        return Some(format!("http://{server}"));
    }
    None
}

/// Resolve effective proxy according to user configuration.
pub fn resolve_effective_proxy(cfg: &AppConfig) -> Option<String> {
    match cfg.proxy_mode {
        ProxyMode::None => None,
        ProxyMode::Custom => {
            let trimmed = cfg.custom_proxy_url.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        ProxyMode::Auto => detect_system_proxy(),
    }
}

/// Build a pooled `reqwest::Client` respecting effective proxy settings.
pub fn build_http_client(proxy_url: Option<&str>) -> Result<Client, String> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(4)
        .pool_idle_timeout(Duration::from_secs(60));

    match proxy_url {
        Some(url) if !url.trim().is_empty() => {
            let proxy = reqwest::Proxy::all(url)
                .map_err(|e| format!("Invalid proxy URL '{url}': {e}"))?;
            builder = builder.proxy(proxy);
        }
        _ => {
            builder = builder.no_proxy();
        }
    }

    builder
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

/// Apply proxy & loopback bypass env vars onto a spawned command.
pub fn apply_proxy_env(cmd: &mut tokio::process::Command, proxy_url: Option<&str>) {
    cmd.env("NO_PROXY", "127.0.0.1,localhost,::1");
    cmd.env("no_proxy", "127.0.0.1,localhost,::1");
    match proxy_url {
        Some(url) if !url.trim().is_empty() => {
            cmd.env("HTTP_PROXY", url);
            cmd.env("HTTPS_PROXY", url);
            cmd.env("http_proxy", url);
            cmd.env("https_proxy", url);
        }
        _ => {
            cmd.env_remove("HTTP_PROXY");
            cmd.env_remove("HTTPS_PROXY");
            cmd.env_remove("http_proxy");
            cmd.env_remove("https_proxy");
            cmd.env_remove("ALL_PROXY");
            cmd.env_remove("all_proxy");
        }
    }
}
