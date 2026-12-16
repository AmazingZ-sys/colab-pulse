use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::colab::cli::{parse_sessions_output, parse_usage_output, parse_whoami_email, run_colab_for_account};
use crate::colab::models::{AccountAuthMode, AccountHealth, AccountProfile, ColabSession};
use crate::colab::state::{set_owner_only_permissions, AppState};

/// Official Google Cloud SDK / Colab CLI public installed-app OAuth client
/// (same public client shipped in `google-colab-cli/colab_cli/oauth_config.json`).
const COLAB_OAUTH_CLIENT_ID: &str =
    "764086051850-6qr4p6gpi6hn506pt8ejuq83di341hur.apps.googleusercontent.com";
const COLAB_OAUTH_CLIENT_SECRET: &str = "d-FL95Q19q7MQmFpd7hHD0Ty";
const COLAB_OAUTH_AUTH_URI: &str = "https://accounts.google.com/o/oauth2/auth";
const COLAB_OAUTH_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const REMOTE_REDIRECT_URI: &str = "https://sdk.cloud.google.com/applicationdefaultauthcode.html";

const COLAB_PUBLIC_SCOPES: &str = "openid \
https://www.googleapis.com/auth/userinfo.profile \
https://www.googleapis.com/auth/userinfo.email \
https://www.googleapis.com/auth/cloud-platform \
https://www.googleapis.com/auth/colaboratory \
https://www.googleapis.com/auth/drive.file";

#[derive(Debug, Deserialize)]
struct TokenExchangeResp {
    access_token: String,
    refresh_token: Option<String>,
    #[allow(dead_code)]
    expires_in: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TokenInfoResp {
    email: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AuthorizedUserFile {
    #[serde(rename = "type")]
    cred_type: String,
    client_id: String,
    client_secret: String,
    refresh_token: String,
    universe_domain: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualOAuthStartResult {
    pub auth_url: String,
    pub redirect_uri: String,
}

/// Build the remote copy-paste OAuth URL (works in any browser/incognito window).
pub fn build_manual_oauth_url() -> ManualOAuthStartResult {
    let mut u = Url::parse(COLAB_OAUTH_AUTH_URI).expect("valid auth uri");
    u.query_pairs_mut()
        .append_pair("client_id", COLAB_OAUTH_CLIENT_ID)
        .append_pair("redirect_uri", REMOTE_REDIRECT_URI)
        .append_pair("response_type", "code")
        .append_pair("scope", COLAB_PUBLIC_SCOPES)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "select_account consent")
        .append_pair("token_usage", "remote");
    ManualOAuthStartResult {
        auth_url: u.to_string(),
        redirect_uri: REMOTE_REDIRECT_URI.to_string(),
    }
}

/// Start one-click loopback OAuth2 browser sign-in for a new (or existing) isolated account.
/// Binds an ephemeral `127.0.0.1:<port>` listener, opens the system browser, waits up to 180s
/// (cancellable via `TaskRegistry`), exchanges the code, fetches email, and writes 0600 `credentials.json`.
pub async fn start_loopback_oauth_login(
    app: AppHandle,
    state: Arc<AppState>,
    alias: String,
    reauth_account_id: Option<String>,
) -> Result<AccountProfile, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("无法绑定本地 OAuth 回调端口: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("获取回调端口失败: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let csrf_state = Uuid::new_v4().simple().to_string();

    let mut auth_url = Url::parse(COLAB_OAUTH_AUTH_URI).expect("valid auth uri");
    auth_url
        .query_pairs_mut()
        .append_pair("client_id", COLAB_OAUTH_CLIENT_ID)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", COLAB_PUBLIC_SCOPES)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "select_account consent")
        .append_pair("state", &csrf_state);

    let auth_url_str = auth_url.to_string();
    let token = CancellationToken::new();
    let cancel_for_wait = token.clone();

    let task_key = "oauth_loopback".to_string();
    let _ = app.emit(
        "oauth-login-url",
        serde_json::json!({ "url": auth_url_str, "mode": "loopback" }),
    );
    state.push_log(
        Some(&app),
        "info",
        "accounts",
        format!("正在打开浏览器进行 Google 账号 OAuth2 授权 (127.0.0.1:{port})..."),
    );

    open_in_browser(&app, &auth_url_str);

    // Wait for single callback with strict timeout & cancellation so socket never leaks.
    let wait_handle = tokio::spawn(async move {
        let accept_fut = async {
            loop {
                let (mut stream, _) = listener
                    .accept()
                    .await
                    .map_err(|e| format!("接收 OAuth 回调失败: {e}"))?;

                let mut buf = vec![0u8; 8192];
                let n = stream
                    .read(&mut buf)
                    .await
                    .map_err(|e| format!("读取 OAuth 回调请求失败: {e}"))?;
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let req_path = first_line.split_whitespace().nth(1).unwrap_or("/");

                // Ignore favicon requests
                if req_path.starts_with("/favicon") {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    continue;
                }

                let full = format!("http://127.0.0.1:{port}{req_path}");
                let parsed = Url::parse(&full).map_err(|e| format!("解析回调 URL 失败: {e}"))?;
                let mut code = None;
                let mut error = None;
                let mut returned_state = None;
                for (k, v) in parsed.query_pairs() {
                    match k.as_ref() {
                        "code" => code = Some(v.into_owned()),
                        "error" => error = Some(v.into_owned()),
                        "state" => returned_state = Some(v.into_owned()),
                        _ => {}
                    }
                }

                if let Some(err) = error {
                    let html = build_callback_html(false, &format!("授权被拒绝或失败：{err}"));
                    write_http_html(&mut stream, &html).await;
                    return Err(format!("Google OAuth 授权失败: {err}"));
                }

                if returned_state.as_deref() != Some(csrf_state.as_str()) {
                    let html = build_callback_html(false, "安全校验 state 不匹配，请重试。");
                    write_http_html(&mut stream, &html).await;
                    return Err("OAuth state 校验失败".to_string());
                }

                if let Some(auth_code) = code {
                    let html = build_callback_html(
                        true,
                        "授权成功！ColabPulse 正在保存账号凭据，您可以关闭此标签页返回桌面应用。",
                    );
                    write_http_html(&mut stream, &html).await;
                    return Ok(auth_code);
                }
            }
        };

        tokio::select! {
            biased;
            _ = cancel_for_wait.cancelled() => Err("已取消 OAuth 登录".to_string()),
            res = tokio::time::timeout(Duration::from_secs(180), accept_fut) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err("等待浏览器 OAuth 回调超时（180 秒）".to_string()),
                }
            }
        }
    });

    let run_id = state.tasks.register_replace(
        task_key.clone(),
        "Google OAuth2 回调监听".to_string(),
        token,
        wait_handle.abort_handle(),
    );

    let code_res = wait_handle
        .await
        .map_err(|_| "OAuth 登录已取消".to_string())?;
    state.tasks.finish(&task_key, run_id);

    let code = code_res?;
    exchange_and_save_account(
        &app,
        &state,
        &code,
        &redirect_uri,
        alias,
        reauth_account_id,
    )
    .await
}

pub async fn complete_manual_oauth_login(
    app: AppHandle,
    state: Arc<AppState>,
    auth_code: String,
    alias: String,
    reauth_account_id: Option<String>,
) -> Result<AccountProfile, String> {
    let trimmed = auth_code.trim();
    if trimmed.is_empty() {
        return Err("授权码不能为空".to_string());
    }
    exchange_and_save_account(
        &app,
        &state,
        trimmed,
        REMOTE_REDIRECT_URI,
        alias,
        reauth_account_id,
    )
    .await
}

async fn exchange_and_save_account(
    app: &AppHandle,
    state: &Arc<AppState>,
    code: &str,
    redirect_uri: &str,
    alias: String,
    reauth_account_id: Option<String>,
) -> Result<AccountProfile, String> {
    let (_, client) = state.get_http_client()?;

    let resp = client
        .post(COLAB_OAUTH_TOKEN_URI)
        .form(&[
            ("code", code),
            ("client_id", COLAB_OAUTH_CLIENT_ID),
            ("client_secret", COLAB_OAUTH_CLIENT_SECRET),
            ("redirect_uri", redirect_uri),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await
        .map_err(|e| format!("换取 OAuth Token 请求失败（请检查代理设置）: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Google Token 交换失败 (HTTP {status}): {body}"));
    }

    let token_resp: TokenExchangeResp = resp
        .json()
        .await
        .map_err(|e| format!("解析 Token 响应失败: {e}"))?;

    let refresh_token = token_resp
        .refresh_token
        .ok_or_else(|| "Google 未返回 refresh_token，请重试并在授权页勾选全部权限。".to_string())?;

    let email = fetch_email_from_access_token(&client, &token_resp.access_token)
        .await
        .unwrap_or_else(|_| "unknown@gmail.com".to_string());

    let account_id = reauth_account_id
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| format!("acc_{}", Uuid::new_v4().simple()));

    let acc_dir = state.data_dir.join("accounts").join(&account_id);
    fs::create_dir_all(&acc_dir).map_err(|e| format!("创建账号目录失败: {e}"))?;

    let cred_path = acc_dir.join("credentials.json");
    let sessions_path = acc_dir.join("sessions.json");

    let cred_file = AuthorizedUserFile {
        cred_type: "authorized_user".to_string(),
        client_id: COLAB_OAUTH_CLIENT_ID.to_string(),
        client_secret: COLAB_OAUTH_CLIENT_SECRET.to_string(),
        refresh_token,
        universe_domain: "googleapis.com".to_string(),
    };
    let cred_json =
        serde_json::to_string_pretty(&cred_file).map_err(|e| format!("序列化凭据失败: {e}"))?;
    fs::write(&cred_path, cred_json).map_err(|e| format!("写入 credentials.json 失败: {e}"))?;
    set_owner_only_permissions(&cred_path);

    let effective_alias = if alias.trim().is_empty() {
        email
            .split('@')
            .next()
            .unwrap_or("Colab Account")
            .to_string()
    } else {
        alias.trim().to_string()
    };

    let mut profile = AccountProfile {
        id: account_id.clone(),
        alias: effective_alias,
        email: email.clone(),
        auth_mode: AccountAuthMode::IsolatedAdc,
        credentials_path: Some(cred_path.to_string_lossy().into_owned()),
        sessions_config_path: sessions_path.to_string_lossy().into_owned(),
        created_at: Utc::now().to_rfc3339(),
        last_checked_at: None,
        balance_cu: None,
        usage_rate_hr: None,
        active_assignments: 0,
        health: AccountHealth::Active,
        last_error: None,
    };

    // Upsert into account store (match by id or email)
    {
        let mut guard = state
            .accounts
            .lock()
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        if let Some(existing) = guard
            .iter_mut()
            .find(|a| a.id == profile.id || (a.email == profile.email && a.auth_mode == AccountAuthMode::IsolatedAdc))
        {
            existing.alias = profile.alias.clone();
            existing.email = profile.email.clone();
            existing.credentials_path = profile.credentials_path.clone();
            existing.health = AccountHealth::Active;
            existing.last_error = None;
            profile = existing.clone();
        } else {
            guard.push(profile.clone());
        }
    }
    state.persist_accounts()?;

    state.push_log(
        Some(app),
        "success",
        "accounts",
        format!("账号 {} ({}) 授权成功并已隔离存储", profile.alias, profile.email),
    );

    // Fetch live CU usage right away
    let refreshed = refresh_account_status(app, state, &profile.id)
        .await
        .unwrap_or(profile);
    Ok(refreshed)
}

/// Import the currently signed-in default `colab` CLI keyring account (`--auth=oauth2`),
/// or import an existing `authorized_user` ADC JSON file.
pub async fn import_default_system_account(
    app: &AppHandle,
    state: &Arc<AppState>,
    alias: Option<String>,
) -> Result<AccountProfile, String> {
    let default_sessions = dirs::home_dir()
        .map(|h| h.join(".config").join("colab-cli").join("sessions.json"))
        .unwrap_or_else(|| PathBuf::from("sessions.json"));

    let temp_profile = AccountProfile {
        id: "sys_default_oauth2".to_string(),
        alias: alias.clone().unwrap_or_else(|| "本机默认 Colab CLI".to_string()),
        email: "detecting...".to_string(),
        auth_mode: AccountAuthMode::DefaultOauth2,
        credentials_path: None,
        sessions_config_path: default_sessions.to_string_lossy().into_owned(),
        created_at: Utc::now().to_rfc3339(),
        last_checked_at: None,
        balance_cu: None,
        usage_rate_hr: None,
        active_assignments: 0,
        health: AccountHealth::Unknown,
        last_error: None,
    };

    let whoami = run_colab_for_account(state, &temp_profile, &["whoami"], Some(b""), 15, None).await?;
    if whoami.exit_code != 0 {
        return Err(format!(
            "本机默认 colab CLI 尚未登录或凭据已失效：{}",
            whoami.stderr.trim()
        ));
    }
    let email = parse_whoami_email(&whoami.stdout)
        .ok_or_else(|| "未能从 `colab whoami` 解析到邮箱地址，请先在终端登录或使用 OAuth2 添加账号。".to_string())?;

    let mut profile = temp_profile;
    profile.email = email.clone();
    profile.alias = alias
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("默认CLI ({})", email.split('@').next().unwrap_or("default")));
    profile.health = AccountHealth::Active;

    {
        let mut guard = state
            .accounts
            .lock()
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        if let Some(existing) = guard.iter_mut().find(|a| a.id == profile.id) {
            existing.email = profile.email.clone();
            existing.alias = profile.alias.clone();
            existing.health = AccountHealth::Active;
            existing.last_error = None;
            profile = existing.clone();
        } else {
            guard.push(profile.clone());
        }
    }
    state.persist_accounts()?;

    state.push_log(
        Some(app),
        "success",
        "accounts",
        format!("已导入本机默认 Colab CLI 账号: {}", profile.email),
    );

    let refreshed = refresh_account_status(app, state, &profile.id)
        .await
        .unwrap_or(profile);
    Ok(refreshed)
}

/// Import an existing ADC authorized_user JSON file into an isolated account directory.
pub async fn import_adc_json_account(
    app: &AppHandle,
    state: &Arc<AppState>,
    json_file_path: String,
    alias: String,
) -> Result<AccountProfile, String> {
    let raw = fs::read_to_string(&json_file_path)
        .map_err(|e| format!("无法读取文件 {json_file_path}: {e}"))?;
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("JSON 格式无效: {e}"))?;
    if parsed.get("type").and_then(|v| v.as_str()) != Some("authorized_user") {
        return Err("仅支持 Google `authorized_user` 格式的 ADC 凭据 JSON 文件".to_string());
    }

    let account_id = format!("acc_{}", Uuid::new_v4().simple());
    let acc_dir = state.data_dir.join("accounts").join(&account_id);
    fs::create_dir_all(&acc_dir).map_err(|e| format!("创建账号目录失败: {e}"))?;
    let cred_path = acc_dir.join("credentials.json");
    let sessions_path = acc_dir.join("sessions.json");
    fs::write(&cred_path, &raw).map_err(|e| format!("复制凭据失败: {e}"))?;
    set_owner_only_permissions(&cred_path);

    let mut profile = AccountProfile {
        id: account_id,
        alias: if alias.trim().is_empty() {
            "导入 ADC 账号".to_string()
        } else {
            alias.trim().to_string()
        },
        email: "unknown@gmail.com".to_string(),
        auth_mode: AccountAuthMode::IsolatedAdc,
        credentials_path: Some(cred_path.to_string_lossy().into_owned()),
        sessions_config_path: sessions_path.to_string_lossy().into_owned(),
        created_at: Utc::now().to_rfc3339(),
        last_checked_at: None,
        balance_cu: None,
        usage_rate_hr: None,
        active_assignments: 0,
        health: AccountHealth::Unknown,
        last_error: None,
    };

    if let Ok(whoami) = run_colab_for_account(state, &profile, &["whoami"], Some(b""), 15, None).await {
        if let Some(email) = parse_whoami_email(&whoami.stdout) {
            profile.email = email;
            profile.health = AccountHealth::Active;
        }
    }

    {
        let mut guard = state
            .accounts
            .lock()
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        guard.push(profile.clone());
    }
    state.persist_accounts()?;

    let refreshed = refresh_account_status(app, state, &profile.id)
        .await
        .unwrap_or(profile);
    Ok(refreshed)
}

/// Scan `~/.config/colab-cli/adc-*.json` for additional local Colab CLI accounts (e.g. `colab2` / `adc-acc2.json`)
/// and import any not yet registered in ColabPulse.
pub async fn scan_and_import_local_adc_accounts(
    app: &AppHandle,
    state: &Arc<AppState>,
) -> Result<Vec<AccountProfile>, String> {
    let cli_dir = dirs::home_dir()
        .ok_or_else(|| "无法定位用户主目录".to_string())?
        .join(".config")
        .join("colab-cli");
    if !cli_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut imported = Vec::new();
    let entries = fs::read_dir(&cli_dir).map_err(|e| format!("读取目录失败: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.starts_with("adc-") || !fname.ends_with(".json") {
            continue;
        }
        let stem = fname.trim_start_matches("adc-").trim_end_matches(".json");
        let sessions_file = cli_dir.join(format!("sessions-{stem}.json"));
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        if parsed.get("type").and_then(|v| v.as_str()) != Some("authorized_user") {
            continue;
        }

        let account_id = format!("local_adc_{stem}");
        let acc_dir = state.data_dir.join("accounts").join(&account_id);
        fs::create_dir_all(&acc_dir).map_err(|e| format!("创建账号目录失败: {e}"))?;
        let cred_path = acc_dir.join("credentials.json");
        fs::write(&cred_path, &raw).map_err(|e| format!("复制凭据失败: {e}"))?;
        set_owner_only_permissions(&cred_path);

        let mut profile = AccountProfile {
            id: account_id.clone(),
            alias: format!("本机 CLI ({stem})"),
            email: "detecting...".to_string(),
            auth_mode: AccountAuthMode::IsolatedAdc,
            credentials_path: Some(cred_path.to_string_lossy().into_owned()),
            sessions_config_path: sessions_file.to_string_lossy().into_owned(),
            created_at: Utc::now().to_rfc3339(),
            last_checked_at: None,
            balance_cu: None,
            usage_rate_hr: None,
            active_assignments: 0,
            health: AccountHealth::Unknown,
            last_error: None,
        };

        if let Ok(whoami) =
            run_colab_for_account(state, &profile, &["whoami"], Some(b""), 15, None).await
        {
            if let Some(email) = parse_whoami_email(&whoami.stdout) {
                profile.email = email.clone();
                profile.alias = format!(
                    "副账号 {stem} ({})",
                    email.split('@').next().unwrap_or(stem)
                );
                profile.health = AccountHealth::Active;
            }
        }

        // Skip if same email already exists as an isolated account
        let already_exists = state
            .accounts
            .lock()
            .map(|g| {
                g.iter().any(|a| {
                    a.id == profile.id
                        || (profile.email != "detecting..." && a.email == profile.email)
                })
            })
            .unwrap_or(false);
        if already_exists {
            continue;
        }

        {
            let mut guard = state
                .accounts
                .lock()
                .map_err(|_| "Accounts lock poisoned".to_string())?;
            guard.push(profile.clone());
        }
        state.persist_accounts()?;
        let refreshed = refresh_account_status(app, state, &profile.id)
            .await
            .unwrap_or(profile);
        state.push_log(
            Some(app),
            "success",
            "accounts",
            format!("已自动导入本机 ADC 账号: {} ({})", refreshed.alias, refreshed.email),
        );
        imported.push(refreshed);
    }

    Ok(imported)
}

/// Refresh Compute Unit usage + auth status for an account via `colab usage`.
pub async fn refresh_account_status(
    app: &AppHandle,
    state: &Arc<AppState>,
    account_id: &str,
) -> Result<AccountProfile, String> {
    let mut account = state.find_account(account_id)?;
    let res = run_colab_for_account(state, &account, &["usage"], Some(b""), 25, None).await;

    account.last_checked_at = Some(Utc::now().to_rfc3339());
    match res {
        Ok(out) if out.exit_code == 0 => {
            if let Some(usage) = parse_usage_output(&out.stdout) {
                account.balance_cu = Some(usage.balance_cu);
                account.usage_rate_hr = Some(usage.usage_rate_hr);
                account.active_assignments = usage.active_assignments;
            }
            account.health = AccountHealth::Active;
            account.last_error = None;
        }
        Ok(out) => {
            let msg = format!("{}\n{}", out.stdout.trim(), out.stderr.trim())
                .trim()
                .to_string();
            if msg.to_lowercase().contains("invalid_grant")
                || msg.to_lowercase().contains("unauthorized")
                || msg.contains("No valid default credentials")
                || msg.contains("authorization code")
            {
                account.health = AccountHealth::AuthExpired;
            } else {
                account.health = AccountHealth::Error;
            }
            account.last_error = Some(msg.chars().take(360).collect());
        }
        Err(e) => {
            account.health = AccountHealth::Error;
            account.last_error = Some(e);
        }
    }

    {
        let mut guard = state
            .accounts
            .lock()
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        if let Some(slot) = guard.iter_mut().find(|a| a.id == account_id) {
            *slot = account.clone();
        }
    }
    state.persist_accounts()?;
    let _ = app.emit("account-updated", &account);
    Ok(account)
}

/// List all live sessions across a specific account (combining `colab sessions` + `colab status`).
pub async fn list_account_sessions(
    state: &Arc<AppState>,
    account_id: &str,
) -> Result<Vec<ColabSession>, String> {
    let account = state.find_account(account_id)?;
    let sess_res =
        run_colab_for_account(state, &account, &["sessions"], Some(b""), 25, None).await?;
    if sess_res.exit_code != 0 {
        return Err(format!(
            "获取会话失败 ({}): {}",
            account.email,
            sess_res.stderr.trim()
        ));
    }

    let mut sessions = parse_sessions_output(&account.id, &account.email, &sess_res.stdout);

    // Enrich with `colab status` (IDLE / BUSY / Last Execution) if we have active sessions.
    if !sessions.is_empty() {
        if let Ok(st_res) =
            run_colab_for_account(state, &account, &["status"], Some(b""), 20, None).await
        {
            if st_res.exit_code == 0 {
                let status_items =
                    parse_sessions_output(&account.id, &account.email, &st_res.stdout);
                for s in &mut sessions {
                    if let Some(m) = status_items.iter().find(|x| x.endpoint == s.endpoint) {
                        s.status = m.status.clone();
                        s.last_execution = m.last_execution.clone();
                    }
                }
            }
        }
    }

    Ok(sessions)
}

/// Mint a fresh OAuth2 access token for EITHER an isolated ADC account (`credentials.json`)
/// OR the default system `colab` CLI OAuth2 account (stored in OS Keyring via `colab_cli.auth`).
/// Used by the Google Drive auto-mount poller so browser consent completion is detected
/// automatically on ALL account types (primary + secondary).
pub async fn mint_access_token(
    state: &AppState,
    account: &AccountProfile,
) -> Result<String, String> {
    if let Some(cred_path) = account.credentials_path.as_ref().filter(|s| !s.trim().is_empty()) {
        let raw = fs::read_to_string(cred_path)
            .map_err(|e| format!("读取 credentials.json 失败: {e}"))?;
        let creds: AuthorizedUserFile =
            serde_json::from_str(&raw).map_err(|e| format!("解析 credentials.json 失败: {e}"))?;

        let (_, client) = state.get_http_client()?;
        let resp = client
            .post(COLAB_OAUTH_TOKEN_URI)
            .form(&[
                ("client_id", creds.client_id.as_str()),
                ("client_secret", creds.client_secret.as_str()),
                ("refresh_token", creds.refresh_token.as_str()),
                ("grant_type", "refresh_token"),
            ])
            .send()
            .await
            .map_err(|e| format!("刷新 Access Token 失败: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("刷新 Token 返回 HTTP {status}: {body}"));
        }

        let token: TokenExchangeResp = resp
            .json()
            .await
            .map_err(|e| format!("解析刷新响应失败: {e}"))?;
        return Ok(token.access_token);
    }

    // DefaultOauth2 fallback: read & refresh access token from `colab_cli`'s OS Keyring
    // using the exact Python interpreter that hosts `colab_cli`.
    mint_default_oauth2_access_token(state).await
}

fn find_colab_venv_python(colab_bin: &std::path::Path) -> Option<std::path::PathBuf> {
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(content) = fs::read_to_string(colab_bin) {
            if let Some(first_line) = content.lines().next() {
                if let Some(shebang) = first_line.strip_prefix("#!") {
                    let candidate = shebang.trim().split_whitespace().next().unwrap_or("");
                    if !candidate.is_empty() && candidate != "/usr/bin/env" {
                        let p = std::path::PathBuf::from(candidate);
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
        if let Some(parent) = colab_bin.parent() {
            for name in ["python3", "python"] {
                let p = parent.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        if let Some(home) = dirs::home_dir() {
            let p = home
                .join(".local")
                .join("share")
                .join("google-colab-cli")
                .join("bin")
                .join("python");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(parent) = colab_bin.parent() {
            let p = parent.join("python.exe");
            if p.is_file() {
                return Some(p);
            }
            if let Ok(content) = fs::read_to_string(colab_bin) {
                for tok in content.split('"') {
                    if tok.to_lowercase().ends_with("colab.exe") {
                        if let Some(dir) = std::path::Path::new(tok).parent() {
                            let py = dir.join("python.exe");
                            if py.is_file() {
                                return Some(py);
                            }
                        }
                    }
                }
            }
        }
        if let Some(home) = dirs::home_dir() {
            let p = home
                .join(".local")
                .join("share")
                .join("google-colab-cli")
                .join("Scripts")
                .join("python.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

async fn mint_default_oauth2_access_token(state: &AppState) -> Result<String, String> {
    let cfg = state.get_config();
    let colab_bin = crate::colab::cli::find_colab_binary(cfg.colab_bin_override.as_deref())
        .ok_or_else(|| "未找到 colab CLI，无法读取默认 OAuth2 令牌".to_string())?;
    let py = find_colab_venv_python(&colab_bin)
        .ok_or_else(|| "未定位到 colab CLI 所属 Python 环境".to_string())?;
    let proxy = crate::colab::proxy::resolve_effective_proxy(&cfg);

    let script = r#"
from colab_cli.auth import AuthProvider, get_credentials
from google.auth.transport.requests import Request
sess = get_credentials(provider=AuthProvider.OAUTH2)
if not sess.credentials.valid or not sess.credentials.token:
    sess.credentials.refresh(Request())
print("__CP_TOK__" + (sess.credentials.token or ""), flush=True)
"#;

    let mut cmd = tokio::process::Command::new(py);
    cmd.args(["-c", script]);
    crate::colab::proxy::apply_proxy_env(&mut cmd, proxy.as_deref());

    let res = crate::colab::process::run_bounded_command(
        cmd,
        None,
        Duration::from_secs(20),
        None,
        &state.children,
    )
    .await?;

    if res.exit_code != 0 {
        return Err(format!(
            "读取系统钥匙串 OAuth2 令牌失败: {}",
            res.stderr.trim()
        ));
    }
    let tok = res
        .stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("__CP_TOK__"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "未从默认 colab CLI 获取到有效 Access Token".to_string())?;
    Ok(tok.to_string())
}

pub fn remove_account(state: &Arc<AppState>, account_id: &str) -> Result<(), String> {
    // Cancel all monitors, tunnels, drive mounts associated with this account first!
    state.tasks.cancel_prefix(&format!("monitor:{account_id}::"));
    state.tasks.cancel_prefix(&format!("drive:{account_id}::"));

    let mut removed_isolated = false;
    {
        let mut guard = state
            .accounts
            .lock()
            .map_err(|_| "Accounts lock poisoned".to_string())?;
        if let Some(pos) = guard.iter().position(|a| a.id == account_id) {
            removed_isolated = guard[pos].auth_mode == AccountAuthMode::IsolatedAdc;
            guard.remove(pos);
        }
    }
    state.persist_accounts()?;

    if let Ok(mut telemetry) = state.telemetry.lock() {
        telemetry.retain(|_, v| v.account_id != account_id);
        telemetry.shrink_to_fit();
    }

    if removed_isolated {
        let acc_dir = state.data_dir.join("accounts").join(account_id);
        let _ = fs::remove_dir_all(acc_dir);
    }

    Ok(())
}

async fn fetch_email_from_access_token(
    client: &reqwest::Client,
    access_token: &str,
) -> Result<String, String> {
    let resp = client
        .get("https://oauth2.googleapis.com/tokeninfo")
        .query(&[("access_token", access_token)])
        .send()
        .await
        .map_err(|e| format!("查询 tokeninfo 失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("tokeninfo HTTP {}", resp.status()));
    }
    let info: TokenInfoResp = resp
        .json()
        .await
        .map_err(|e| format!("解析 tokeninfo 失败: {e}"))?;
    info.email.ok_or_else(|| "tokeninfo 未包含 email".to_string())
}

pub fn open_in_browser(app: &AppHandle, url: &str) {
    use tauri_plugin_opener::OpenerExt;
    let _ = app.opener().open_url(url, None::<&str>);
}

async fn write_http_html(stream: &mut tokio::net::TcpStream, html: &str) {
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn build_callback_html(ok: bool, msg: &str) -> String {
    let accent = if ok { "#10B981" } else { "#EF4444" };
    let title = if ok { "ColabPulse 授权成功" } else { "ColabPulse 授权失败" };
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head><meta charset="utf-8"><title>{title}</title>
<style>
  body {{ margin:0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
         background:#0b0e14; color:#e2e8f0; display:flex; align-items:center; justify-content:center; height:100vh; }}
  .card {{ background:#121722; border:1px solid rgba(255,255,255,0.1); border-radius:16px; padding:32px 36px; max-width:460px; text-align:center; box-shadow:0 24px 60px rgba(0,0,0,.5); }}
  .dot {{ width:54px; height:54px; border-radius:50%; background:{accent}22; border:2px solid {accent}; color:{accent}; display:flex; align-items:center; justify-content:center; font-size:26px; margin:0 auto 18px; }}
  h1 {{ font-size:20px; margin:0 0 10px; }}
  p {{ font-size:14px; color:#94a3b8; line-height:1.6; margin:0; }}
</style></head>
<body><div class="card"><div class="dot">{icon}</div><h1>{title}</h1><p>{msg}</p></div></body></html>"#,
        icon = if ok { "✓" } else { "✕" }
    )
}
