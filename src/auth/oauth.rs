use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::config::models::{Account, AuthMethod};
use crate::config::AccountsConfig;

pub const GMAIL_SCOPE: &str = "https://mail.google.com/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthEndpoints {
    pub authorization: String,
    pub token: String,
    pub scope: String,
}

impl OAuthEndpoints {
    pub fn google() -> Self {
        Self {
            authorization: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token: "https://oauth2.googleapis.com/token".to_string(),
            scope: GMAIL_SCOPE.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum AuthSecret {
    Password(String),
    AccessToken(String),
}

impl AuthSecret {
    pub fn redact(&self, extra: &[String], text: String) -> String {
        let mut text = text;
        let mut secrets = extra.to_vec();
        match self {
            AuthSecret::Password(value) | AuthSecret::AccessToken(value) => {
                if !value.is_empty() {
                    secrets.push(value.clone());
                }
            }
        }
        for secret in secrets {
            if secret.len() >= 4 {
                text = text.replace(&secret, "***");
            }
        }
        text
    }
}

pub struct Xoauth2<'a> {
    pub user: &'a str,
    pub token: &'a str,
}

impl imap::Authenticator for Xoauth2<'_> {
    type Response = String;

    fn process(&self, _challenge: &[u8]) -> Self::Response {
        xoauth2_line(self.user, self.token)
    }
}

pub fn xoauth2_line(user: &str, token: &str) -> String {
    format!("user={user}\x01auth=Bearer {token}\x01\x01")
}

pub fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

pub fn random_pkce() -> Result<(String, String)> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes)
        .map_err(|err| anyhow!("Failed to generate PKCE verifier: {err}"))?;
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = pkce_challenge(&verifier);
    Ok((verifier, challenge))
}

pub fn random_state() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)
        .map_err(|err| anyhow!("Failed to generate OAuth state: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn authorization_url(
    endpoints: &OAuthEndpoints,
    client_id: &str,
    redirect: &str,
    challenge: &str,
    state: &str,
) -> String {
    format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge={}&code_challenge_method=S256&state={}&access_type=offline&prompt=consent",
        endpoints.authorization,
        form_encode(client_id),
        form_encode(redirect),
        form_encode(&endpoints.scope),
        form_encode(challenge),
        form_encode(state),
    )
}

pub fn access_is_fresh(expires_at: i64, now: i64) -> bool {
    expires_at.saturating_sub(now) > 60
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredToken {
    pub refresh_token: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub expires_at: i64,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

pub fn parse_token_response(body: &str, now: i64) -> Result<(String, Option<String>, i64)> {
    let parsed: TokenResponse =
        serde_json::from_str(body).context("Failed to parse token response")?;
    if let Some(error) = parsed.error.filter(|value| !value.is_empty()) {
        let description = parsed.error_description.unwrap_or_default();
        return Err(anyhow!("OAuth token request failed: {error} {description}"));
    }
    if parsed.access_token.is_empty() {
        return Err(anyhow!("OAuth token response has no access_token"));
    }
    let expires_at = now.saturating_add(parsed.expires_in.unwrap_or(3600) as i64);
    Ok((parsed.access_token, parsed.refresh_token, expires_at))
}

pub fn default_token_path(account_id: &str) -> PathBuf {
    config_dir()
        .join("tokens")
        .join(format!("{}.json", safe_id(account_id)))
}

fn config_dir() -> PathBuf {
    if let Ok(path) = std::env::var("XDG_CONFIG_HOME") {
        if !path.trim().is_empty() {
            return PathBuf::from(path.trim()).join("mcp-mail");
        }
    }
    if let Ok(path) = std::env::var("APPDATA") {
        if !path.trim().is_empty() {
            return PathBuf::from(path.trim()).join("mcp-mail");
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config").join("mcp-mail")
}

fn safe_id(account_id: &str) -> String {
    let mut out = String::new();
    for ch in account_id.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '@' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "account".to_string()
    } else {
        out
    }
}

pub fn write_token_file(path: &Path, token: &StoredToken) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    let body = serde_json::to_vec_pretty(token).context("Failed to encode token file")?;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    file.write_all(&body)?;
    token_file_mode(path)?;
    Ok(())
}

pub fn token_file_mode(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(0o600);
        fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn read_token_file(path: &Path) -> Result<StoredToken> {
    let body = fs::read_to_string(path)
        .with_context(|| format!("OAuth token file not found: {}", path.display()))?;
    serde_json::from_str(&body).context("Failed to parse token file")
}

pub struct TokenProvider {
    client_id: String,
    client_secret: String,
    token_endpoint: String,
    path: PathBuf,
    cache: Mutex<Option<(String, i64)>>,
}

impl TokenProvider {
    pub fn from_account(account_id: &str, account: &Account) -> Result<Self> {
        Self::with_endpoint(account_id, account, &OAuthEndpoints::google().token)
    }

    pub fn with_endpoint(
        account_id: &str,
        account: &Account,
        token_endpoint: &str,
    ) -> Result<Self> {
        if account.auth != AuthMethod::Oauth2 {
            return Err(anyhow!("Account is not configured for oauth2"));
        }
        let client_id = account
            .oauth_client_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("oauth_client_id is missing"))?
            .to_string();
        Ok(Self {
            client_id,
            client_secret: account.oauth_client_secret.clone().unwrap_or_default(),
            token_endpoint: token_endpoint.to_string(),
            path: account
                .oauth_token_file
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| default_token_path(account_id)),
            cache: Mutex::new(None),
        })
    }

    pub async fn access_token(&self) -> Result<String> {
        let now = unix_now();
        if let Some(token) = self.cached(now) {
            return Ok(token);
        }
        let stored = read_token_file(&self.path)?;
        if !stored.access_token.is_empty() && access_is_fresh(stored.expires_at, now) {
            self.store_cache(&stored.access_token, stored.expires_at);
            return Ok(stored.access_token);
        }
        if stored.refresh_token.is_empty() {
            return Err(anyhow!("OAuth token file has no refresh_token"));
        }
        let (access, refresh, expires_at) = self
            .post_form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &stored.refresh_token),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
            ])
            .await?;
        let updated = StoredToken {
            refresh_token: refresh.unwrap_or(stored.refresh_token),
            access_token: access.clone(),
            expires_at,
        };
        write_token_file(&self.path, &updated)?;
        self.store_cache(&access, expires_at);
        Ok(access)
    }

    pub async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect: &str,
    ) -> Result<StoredToken> {
        let (access, refresh, expires_at) = self
            .post_form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", verifier),
                ("redirect_uri", redirect),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
            ])
            .await?;
        let refresh = refresh.ok_or_else(|| anyhow!("OAuth response has no refresh_token"))?;
        let stored = StoredToken {
            refresh_token: refresh,
            access_token: access,
            expires_at,
        };
        write_token_file(&self.path, &stored)?;
        self.store_cache(&stored.access_token, stored.expires_at);
        Ok(stored)
    }

    async fn post_form(&self, fields: &[(&str, &str)]) -> Result<(String, Option<String>, i64)> {
        let body = fields
            .iter()
            .map(|(key, value)| format!("{}={}", form_encode(key), form_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let client = reqwest::Client::builder()
            .build()
            .context("Failed to build HTTP client")?;
        let response = client
            .post(&self.token_endpoint)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body)
            .send()
            .await
            .map_err(|err| {
                anyhow!(
                    "OAuth token request failed: {}",
                    self.redact(&err.to_string())
                )
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|err| {
            anyhow!(
                "OAuth token request failed: {}",
                self.redact(&err.to_string())
            )
        })?;
        if !status.is_success() {
            return Err(anyhow!(
                "OAuth token request failed: HTTP {} {}",
                status.as_u16(),
                self.redact(&text)
            ));
        }
        parse_token_response(&text, unix_now())
            .map_err(|err| anyhow!("{}", self.redact(&err.to_string())))
    }

    fn cached(&self, now: i64) -> Option<String> {
        let cache = self.cache.lock().ok()?;
        cache
            .as_ref()
            .filter(|(_, expires_at)| access_is_fresh(*expires_at, now))
            .map(|(token, _)| token.clone())
    }

    fn store_cache(&self, token: &str, expires_at: i64) {
        if let Ok(mut cache) = self.cache.lock() {
            *cache = Some((token.to_string(), expires_at));
        }
    }

    fn redact(&self, text: &str) -> String {
        let mut text = text.to_string();
        for secret in [&self.client_secret, &self.client_id] {
            if secret.len() >= 4 {
                text = text.replace(secret, "***");
            }
        }
        if let Ok(body) = fs::read_to_string(&self.path) {
            if let Ok(stored) = serde_json::from_str::<StoredToken>(&body) {
                for secret in [stored.refresh_token, stored.access_token] {
                    if secret.len() >= 4 {
                        text = text.replace(&secret, "***");
                    }
                }
            }
        }
        text
    }
}

pub async fn secret_for(account_id: &str, account: &Account) -> Result<AuthSecret> {
    match account.auth {
        AuthMethod::Password => {
            if account.password.is_empty() {
                return Err(anyhow!("Account {} has no password", account.email));
            }
            Ok(AuthSecret::Password(account.password.clone()))
        }
        AuthMethod::Oauth2 => {
            let token = TokenProvider::from_account(account_id, account)?
                .access_token()
                .await?;
            Ok(AuthSecret::AccessToken(token))
        }
    }
}

pub async fn listen_for_code(listener: TcpListener, expected_state: &str) -> Result<String> {
    let (mut stream, _) = listener
        .accept()
        .await
        .context("Failed to accept the OAuth redirect")?;
    let mut buffer = vec![0u8; 8192];
    let mut read = 0usize;
    while read < buffer.len() {
        let n = stream
            .read(&mut buffer[read..])
            .await
            .context("Failed to read the OAuth redirect")?;
        if n == 0 {
            break;
        }
        read += n;
        if buffer[..read]
            .windows(4)
            .any(|window| window == b"\r\n\r\n")
        {
            break;
        }
    }
    let request = String::from_utf8_lossy(&buffer[..read]);
    let code = match code_from_request(&request, expected_state) {
        Ok(code) => {
            let _ = write_html(
                &mut stream,
                "200 OK",
                "mcp-mail signed in. You can close this tab.",
            )
            .await;
            code
        }
        Err(err) => {
            let _ = write_html(
                &mut stream,
                "400 Bad Request",
                "mcp-mail could not sign in.",
            )
            .await;
            return Err(err);
        }
    };
    Ok(code)
}

async fn write_html(stream: &mut TcpStream, status: &str, body: &str) -> Result<()> {
    let payload = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(payload.as_bytes()).await?;
    Ok(())
}

pub fn code_from_request(request: &str, expected_state: &str) -> Result<String> {
    let first = request.lines().next().unwrap_or("");
    let query = first
        .split_whitespace()
        .nth(1)
        .and_then(|path| path.split_once('?'))
        .map(|(_, query)| query)
        .unwrap_or("");
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = form_decode(value);
        match key {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "error" => error = Some(value),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(anyhow!("OAuth authorization failed: {error}"));
    }
    if state.as_deref() != Some(expected_state) {
        return Err(anyhow!("OAuth state did not match"));
    }
    code.filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow!("OAuth redirect has no code"))
}

pub async fn run_login(config: &AccountsConfig, account_id: &str) -> Result<()> {
    let (id, account) = config.find_entry(account_id)?;
    let account = account.clone();
    let endpoints = OAuthEndpoints::google();
    let provider = TokenProvider::from_account(id, &account)?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("Failed to bind the OAuth redirect")?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://127.0.0.1:{port}/");
    let (verifier, challenge) = random_pkce()?;
    let state = random_state()?;
    let url = authorization_url(
        &endpoints,
        &provider.client_id,
        &redirect,
        &challenge,
        &state,
    );
    eprintln!("{url}");
    open_browser(&url);
    let code = listen_for_code(listener, &state).await?;
    provider.exchange_code(&code, &verifier, &redirect).await?;
    eprintln!("Saved OAuth token for {id}");
    Ok(())
}

fn open_browser(url: &str) {
    let mut command = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(target_os = "windows") {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    } else {
        std::process::Command::new("xdg-open")
    };
    let _ = command.arg(url).spawn();
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn form_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn form_decode(value: &str) -> String {
    let mut out = Vec::new();
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(
                std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or(""),
                16,
            ) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn oauth_account(path: &Path) -> Account {
        Account {
            email: "me@gmail.com".to_string(),
            password: String::new(),
            imap_host: None,
            imap_port: None,
            imap_security: None,
            smtp_host: None,
            smtp_port: None,
            smtp_security: None,
            aliases: None,
            enabled: true,
            auth: AuthMethod::Oauth2,
            oauth_client_id: Some("client-id".to_string()),
            oauth_client_secret: Some("client-secret-value".to_string()),
            oauth_token_file: Some(path.display().to_string()),
        }
    }

    #[test]
    fn pkce_and_authorization_url_are_deterministic() {
        let challenge = pkce_challenge("verifier");
        assert_eq!(challenge, pkce_challenge("verifier"));
        assert!(!challenge.contains('='));
        assert!(!challenge.contains('+'));
        let url = authorization_url(
            &OAuthEndpoints::google(),
            "client id",
            "http://127.0.0.1:9/",
            &challenge,
            "state",
        );
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("access_type=offline"));
        assert!(url.contains("client%20id"));
        assert!(url.starts_with("https://accounts.google.com/"));
        assert_eq!(
            xoauth2_line("me@gmail.com", "token"),
            "user=me@gmail.com\x01auth=Bearer token\x01\x01"
        );
    }

    #[test]
    fn token_response_and_freshness_ignore_secrets_in_errors() {
        assert!(access_is_fresh(200, 100));
        assert!(!access_is_fresh(150, 100));
        let (access, refresh, expires) = parse_token_response(
            r#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":10}"#,
            1_000,
        )
        .unwrap();
        assert_eq!(access, "access-1");
        assert_eq!(refresh.as_deref(), Some("refresh-1"));
        assert_eq!(expires, 1_010);
        let err = parse_token_response(
            r#"{"error":"invalid_grant","error_description":"client-secret-value rejected"}"#,
            0,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("invalid_grant"));
        let secret = AuthSecret::AccessToken("access-1".to_string());
        let redacted = secret.redact(&["client-secret-value".to_string()], err);
        assert!(!redacted.contains("client-secret-value"));
    }

    #[cfg(unix)]
    #[test]
    fn token_file_mode_is_owner_only() {
        let path = std::env::temp_dir().join(format!("mcp-mail-token-{}", std::process::id()));
        write_token_file(
            &path,
            &StoredToken {
                refresh_token: "refresh-1".to_string(),
                access_token: "access-1".to_string(),
                expires_at: 10,
            },
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let _ = fs::remove_file(&path);
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn redirect_request_checks_the_state() {
        let code = code_from_request("GET /?code=abc&state=ok HTTP/1.1", "ok").unwrap();
        assert_eq!(code, "abc");
        assert!(code_from_request("GET /?code=abc&state=no HTTP/1.1", "ok").is_err());
        assert!(code_from_request("GET /?error=access_denied&state=ok HTTP/1.1", "ok").is_err());
    }

    #[tokio::test]
    async fn loopback_and_token_endpoint_exchange_a_code_and_refresh() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { listen_for_code(listener, "state").await });
        let mut client = TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"GET /?code=auth-code&state=state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let code = task.await.unwrap().unwrap();
        assert_eq!(code, "auth-code");

        let token_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token_addr = token_listener.local_addr().unwrap();
        tokio::spawn(async move { mock_token_server(token_listener).await });
        let path = std::env::temp_dir().join(format!(
            "mcp-mail-oauth-{}-{}.json",
            std::process::id(),
            token_addr.port()
        ));
        let provider = TokenProvider::with_endpoint(
            "gmail",
            &oauth_account(&path),
            &format!("http://{token_addr}/token"),
        )
        .unwrap();
        let stored = provider
            .exchange_code("auth-code", "verifier", "http://127.0.0.1/cb")
            .await
            .unwrap();
        assert_eq!(stored.refresh_token, "refresh-1");
        assert_eq!(stored.access_token, "access-1");
        let again = provider.access_token().await.unwrap();
        assert_eq!(again, "access-1");

        write_token_file(
            &path,
            &StoredToken {
                refresh_token: "refresh-1".to_string(),
                access_token: "stale".to_string(),
                expires_at: 0,
            },
        )
        .unwrap();
        let provider = TokenProvider::with_endpoint(
            "gmail",
            &oauth_account(&path),
            &format!("http://{token_addr}/token"),
        )
        .unwrap();
        let refreshed = provider.access_token().await.unwrap();
        assert_eq!(refreshed, "access-2");
        let saved: StoredToken = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.access_token, "access-2");
        assert!(!saved.refresh_token.is_empty());
        let _ = fs::remove_file(&path);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    async fn mock_token_server(listener: TcpListener) {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buffer = vec![0u8; 8192];
            let Ok(n) = stream.read(&mut buffer).await else {
                break;
            };
            let request = String::from_utf8_lossy(&buffer[..n]);
            let body = if request.contains("grant_type=refresh_token") {
                r#"{"access_token":"access-2","expires_in":3600}"#
            } else if request.contains("client-secret-value")
                && request.contains("grant_type=authorization_code")
            {
                r#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":3600}"#
            } else {
                r#"{"error":"invalid_request","error_description":"client-secret-value leaked"}"#
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    }
}
