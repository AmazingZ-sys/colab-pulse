use std::cmp::Ordering;
use std::sync::Arc;

use chrono::Utc;
use serde::Deserialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::UpdaterExt;
use url::Url;

use crate::colab::models::{
    AppVersionInfo, ReleaseAssetInfo, UpdateCheckResult, UpdateProgressEvent,
};
use crate::colab::proxy::resolve_effective_proxy;
use crate::colab::state::AppState;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_REPO_OWNER: &str = "AmazingZ-sys";
pub const GITHUB_REPO_NAME: &str = "colab-pulse";
pub const GITHUB_REPO_URL: &str = "https://github.com/AmazingZ-sys/colab-pulse";
pub const GITHUB_RELEASES_URL: &str = "https://github.com/AmazingZ-sys/colab-pulse/releases";
pub const UPDATER_ENDPOINT: &str =
    "https://github.com/AmazingZ-sys/colab-pulse/releases/latest/download/latest.json";

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[allow(dead_code)]
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    prerelease: bool,
    draft: bool,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

pub fn get_version_info() -> AppVersionInfo {
    AppVersionInfo {
        version: APP_VERSION.to_string(),
        repo_url: GITHUB_REPO_URL.to_string(),
        releases_url: GITHUB_RELEASES_URL.to_string(),
        platform: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        updater_endpoint: UPDATER_ENDPOINT.to_string(),
    }
}

/// Dual-mode update checker:
/// 1. Checks official Tauri signed updater endpoint (`latest.json`) respecting user proxy.
///    When available, enables one-click verified in-app download + install + restart!
/// 2. Queries GitHub Releases API for full release notes & cross-platform installer assets
///    (and acts as an automatic fallback when a release has no signed `latest.json` yet).
pub async fn check_for_updates(
    app: &AppHandle,
    state: &Arc<AppState>,
    include_prereleases: Option<bool>,
) -> Result<UpdateCheckResult, String> {
    let cfg = state.get_config();
    let allow_pre = include_prereleases.unwrap_or(cfg.include_prereleases);
    let proxy = resolve_effective_proxy(&cfg);
    let checked_at = Utc::now().to_rfc3339();

    // Step 1: Probe native signed Tauri updater (`latest.json`) when checking stable releases
    let mut tauri_update: Option<(String, Option<String>, Option<String>)> = None;
    if !allow_pre {
        let mut builder = app.updater_builder();
        if let Some(ref p) = proxy {
            if let Ok(u) = Url::parse(p) {
                builder = builder.proxy(u);
            }
        }
        if let Ok(updater) = builder.build() {
            if let Ok(Some(upd)) = updater.check().await {
                let pub_date = upd.date.map(|d| d.to_string());
                tauri_update = Some((upd.version, upd.body, pub_date));
            }
        }
    }

    // Step 2: Query GitHub Releases API for changelog + direct platform installers
    let gh_release = fetch_github_release(state, allow_pre).await;

    if let Some((ver, body, pub_date)) = tauri_update {
        let (assets, release_url, notes) = match gh_release {
            Ok(Some(rel)) => (
                map_and_rank_assets(&rel.assets),
                rel.html_url,
                body.filter(|b| !b.trim().is_empty())
                    .or(rel.body)
                    .unwrap_or_default(),
            ),
            _ => (
                Vec::new(),
                format!("{GITHUB_RELEASES_URL}/tag/v{}", ver.trim_start_matches('v')),
                body.unwrap_or_default(),
            ),
        };
        let result = UpdateCheckResult {
            current_version: APP_VERSION.to_string(),
            latest_version: ver.trim_start_matches('v').to_string(),
            has_update: true,
            can_auto_install: true,
            is_prerelease: false,
            published_at: pub_date,
            release_notes: notes,
            release_url,
            assets,
            source: "tauri_updater".to_string(),
            checked_at,
        };
        state.push_log(
            Some(app),
            "info",
            "updater",
            format!(
                "发现新版本 v{}（支持应用内自动签名更新）",
                result.latest_version
            ),
        );
        return Ok(result);
    }

    match gh_release {
        Ok(Some(rel)) => {
            let latest = rel.tag_name.trim_start_matches('v').to_string();
            let has_update = is_newer_version(&latest, APP_VERSION);
            let result = UpdateCheckResult {
                current_version: APP_VERSION.to_string(),
                latest_version: latest.clone(),
                has_update,
                can_auto_install: false,
                is_prerelease: rel.prerelease,
                published_at: rel.published_at,
                release_notes: rel.body.unwrap_or_default(),
                release_url: rel.html_url,
                assets: map_and_rank_assets(&rel.assets),
                source: if has_update {
                    "github_releases".to_string()
                } else {
                    "up_to_date".to_string()
                },
                checked_at,
            };
            if has_update {
                state.push_log(
                    Some(app),
                    "info",
                    "updater",
                    format!("发现 GitHub 新版本 v{latest}（可一键下载安装包）"),
                );
            }
            Ok(result)
        }
        Ok(None) => Ok(UpdateCheckResult {
            current_version: APP_VERSION.to_string(),
            latest_version: APP_VERSION.to_string(),
            has_update: false,
            can_auto_install: false,
            is_prerelease: false,
            published_at: None,
            release_notes: "仓库暂未发布正式 Release，当前已是最新开发版本。".to_string(),
            release_url: GITHUB_RELEASES_URL.to_string(),
            assets: Vec::new(),
            source: "up_to_date".to_string(),
            checked_at,
        }),
        Err(e) => Err(e),
    }
}

/// Download, verify minisign signature, install the update in-app, gracefully tear down all
/// running tasks & SSH child processes (preventing orphan leaks), and restart ColabPulse!
pub async fn download_and_install_update(
    app: AppHandle,
    state: Arc<AppState>,
) -> Result<(), String> {
    let cfg = state.get_config();
    let proxy = resolve_effective_proxy(&cfg);

    let mut builder = app.updater_builder();
    if let Some(ref p) = proxy {
        if let Ok(u) = Url::parse(p) {
            builder = builder.proxy(u);
        }
    }

    let updater = builder
        .build()
        .map_err(|e| format!("构建自动更新器失败: {e}"))?;

    let update = updater
        .check()
        .await
        .map_err(|e| format!("检查签名更新包失败: {e}"))?
        .ok_or_else(|| "当前已是最新版本，或该 Release 未包含签名自动更新包 (latest.json)".to_string())?;

    state.push_log(
        Some(&app),
        "info",
        "updater",
        format!("开始下载并校验 v{} 更新包...", update.version),
    );

    let app_prog = app.clone();
    let app_done = app.clone();
    let mut downloaded: u64 = 0;

    let res = update
        .download_and_install(
            move |chunk_len, content_len| {
                downloaded = downloaded.saturating_add(chunk_len as u64);
                let percent = content_len.and_then(|tot| {
                    if tot > 0 {
                        Some(((downloaded as f64 / tot as f64) * 100.0).min(100.0))
                    } else {
                        None
                    }
                });
                let _ = app_prog.emit(
                    "update-download-progress",
                    &UpdateProgressEvent {
                        stage: "downloading".to_string(),
                        downloaded_bytes: downloaded,
                        total_bytes: content_len,
                        percent,
                        message: "正在下载签名更新包...".to_string(),
                    },
                );
            },
            move || {
                let _ = app_done.emit(
                    "update-download-progress",
                    &UpdateProgressEvent {
                        stage: "installing".to_string(),
                        downloaded_bytes: downloaded,
                        total_bytes: Some(downloaded),
                        percent: Some(100.0),
                        message: "签名校验通过，正在安装更新并准备重启...".to_string(),
                    },
                );
            },
        )
        .await;

    match res {
        Ok(()) => {
            let _ = app.emit(
                "update-download-progress",
                &UpdateProgressEvent {
                    stage: "ready_to_restart".to_string(),
                    downloaded_bytes: downloaded,
                    total_bytes: Some(downloaded),
                    percent: Some(100.0),
                    message: "更新已安装完成，正在安全清理后台任务并重启应用...".to_string(),
                },
            );
            // Cleanly stop all background Tokio tasks & SSH child trees before restart!
            state.shutdown_all();
            app.restart();
        }
        Err(e) => {
            let msg = format!("下载或安装更新失败: {e}");
            let _ = app.emit(
                "update-download-progress",
                &UpdateProgressEvent {
                    stage: "error".to_string(),
                    downloaded_bytes: downloaded,
                    total_bytes: None,
                    percent: None,
                    message: msg.clone(),
                },
            );
            state.push_log(Some(&app), "error", "updater", &msg);
            Err(msg)
        }
    }
}

pub fn ignore_update_version(state: &Arc<AppState>, version: String) -> Result<(), String> {
    let mut cfg = state.get_config();
    cfg.ignored_update_version = Some(version.trim_start_matches('v').to_string());
    state.save_config(cfg)
}

async fn fetch_github_release(
    state: &AppState,
    include_prereleases: bool,
) -> Result<Option<GithubRelease>, String> {
    let (_, client) = state.get_http_client()?;
    let ua = format!("ColabPulse/{APP_VERSION}");

    if !include_prereleases {
        let url = format!(
            "https://api.github.com/repos/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases/latest"
        );
        let resp = client
            .get(&url)
            .header("User-Agent", &ua)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| format!("连接 GitHub Releases 失败（请检查代理设置）: {e}"))?;

        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!("GitHub API 返回 HTTP {}", resp.status()));
        }
        let rel: GithubRelease = resp
            .json()
            .await
            .map_err(|e| format!("解析 Release JSON 失败: {e}"))?;
        if rel.draft {
            return Ok(None);
        }
        return Ok(Some(rel));
    }

    let url = format!(
        "https://api.github.com/repos/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases?per_page=10"
    );
    let resp = client
        .get(&url)
        .header("User-Agent", &ua)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("连接 GitHub Releases 失败: {e}"))?;

    if resp.status().as_u16() == 404 {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub API 返回 HTTP {}", resp.status()));
    }
    let list: Vec<GithubRelease> = resp
        .json()
        .await
        .map_err(|e| format!("解析 Releases 列表失败: {e}"))?;

    Ok(list.into_iter().find(|r| !r.draft))
}

fn map_and_rank_assets(assets: &[GithubAsset]) -> Vec<ReleaseAssetInfo> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    let mut mapped: Vec<ReleaseAssetInfo> = assets
        .iter()
        .filter(|a| !a.name.ends_with(".sig") && a.name != "latest.json")
        .map(|a| {
            let lower = a.name.to_lowercase();
            let recommended = match os {
                "macos" => {
                    lower.ends_with(".dmg")
                        && ((arch == "aarch64" && (lower.contains("aarch64") || lower.contains("arm64") || lower.contains("universal")))
                            || (arch == "x86_64" && (lower.contains("x64") || lower.contains("x86_64") || lower.contains("universal"))))
                }
                "windows" => lower.ends_with("-setup.exe") || lower.ends_with(".msi"),
                "linux" => lower.ends_with(".appimage") || lower.ends_with(".deb") || lower.ends_with(".rpm"),
                _ => false,
            };
            ReleaseAssetInfo {
                name: a.name.clone(),
                download_url: a.browser_download_url.clone(),
                size_bytes: a.size,
                recommended,
            }
        })
        .collect();

    mapped.sort_by(|a, b| b.recommended.cmp(&a.recommended).then(a.name.cmp(&b.name)));
    mapped
}

#[derive(Debug, Eq, PartialEq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let clean = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let (core, pre) = match clean.split_once('-') {
        Some((c, p)) => (c, Some(p.split('+').next().unwrap_or(p).to_string())),
        None => (clean.split('+').next().unwrap_or(clean), None),
    };
    let mut nums = core.split('.');
    let major = nums.next()?.parse::<u64>().ok()?;
    let minor = nums.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = nums.next().unwrap_or("0").parse::<u64>().ok()?;
    Some(ParsedSemver {
        major,
        minor,
        patch,
        prerelease: pre,
    })
}

pub fn compare_semver(a: &str, b: &str) -> Ordering {
    let (Some(pa), Some(pb)) = (parse_semver(a), parse_semver(b)) else {
        return a.cmp(b);
    };
    match (pa.major, pa.minor, pa.patch).cmp(&(pb.major, pb.minor, pb.patch)) {
        Ordering::Equal => match (&pa.prerelease, &pb.prerelease) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater, // 1.0.0 > 1.0.0-beta.1
            (Some(_), None) => Ordering::Less,
            (Some(xa), Some(xb)) => xa.cmp(xb),
        },
        other => other,
    }
}

pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    compare_semver(candidate, current) == Ordering::Greater
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("1.0.1", "1.0.0"));
        assert!(is_newer_version("v1.2.0", "1.1.9"));
        assert!(is_newer_version("2.0.0", "1.9.9"));
        assert!(is_newer_version("1.0.0", "1.0.0-beta.1"));
        assert!(!is_newer_version("1.0.0", "1.0.0"));
        assert!(!is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("1.0.0-rc.1", "1.0.0"));
    }
}
