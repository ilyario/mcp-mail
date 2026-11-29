use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::config::models::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Gmail,
    Outlook,
    Yahoo,
    ICloud,
    Zoho,
    Yandex,
    Other,
}

pub struct ProviderDefaults {
    pub imap_host: &'static str,
    pub imap_port: u16,
    pub imap_security: ImapSecurity,
    pub smtp_host: &'static str,
    pub smtp_port: u16,
    pub smtp_security: SmtpSecurity,
}

impl Provider {
    pub fn from_email(email: &str) -> Self {
        let email_lower = email.to_lowercase();
        let domain = email_lower.rsplit('@').next().unwrap_or("");
        match domain {
            "gmail.com" | "googlemail.com" => Provider::Gmail,
            "outlook.com" | "hotmail.com" | "live.com" | "msn.com" => Provider::Outlook,
            "yahoo.com" | "yahoo.co.uk" | "ymail.com" | "rocketmail.com" => Provider::Yahoo,
            "icloud.com" | "me.com" | "mac.com" => Provider::ICloud,
            "zoho.com" | "zohomail.com" => Provider::Zoho,
            "yandex.ru" | "yandex.com" | "ya.ru" | "yandex.by" | "yandex.kz" | "yandex.ua" => {
                Provider::Yandex
            }
            _ => Provider::Other,
        }
    }

    pub fn defaults(self) -> Option<ProviderDefaults> {
        Some(match self {
            Provider::Gmail => ProviderDefaults {
                imap_host: "imap.gmail.com",
                imap_port: 993,
                imap_security: ImapSecurity::Ssl,
                smtp_host: "smtp.gmail.com",
                smtp_port: 465,
                smtp_security: SmtpSecurity::Ssl,
            },
            Provider::Outlook => ProviderDefaults {
                imap_host: "outlook.office365.com",
                imap_port: 993,
                imap_security: ImapSecurity::Ssl,
                smtp_host: "smtp.office365.com",
                smtp_port: 587,
                smtp_security: SmtpSecurity::Starttls,
            },
            Provider::Yahoo => ProviderDefaults {
                imap_host: "imap.mail.yahoo.com",
                imap_port: 993,
                imap_security: ImapSecurity::Ssl,
                smtp_host: "smtp.mail.yahoo.com",
                smtp_port: 465,
                smtp_security: SmtpSecurity::Ssl,
            },
            Provider::ICloud => ProviderDefaults {
                imap_host: "imap.mail.me.com",
                imap_port: 993,
                imap_security: ImapSecurity::Ssl,
                smtp_host: "smtp.mail.me.com",
                smtp_port: 587,
                smtp_security: SmtpSecurity::Starttls,
            },
            Provider::Zoho => ProviderDefaults {
                imap_host: "imap.zoho.com",
                imap_port: 993,
                imap_security: ImapSecurity::Ssl,
                smtp_host: "smtp.zoho.com",
                smtp_port: 465,
                smtp_security: SmtpSecurity::Ssl,
            },
            Provider::Yandex => ProviderDefaults {
                imap_host: "imap.yandex.ru",
                imap_port: 993,
                imap_security: ImapSecurity::Ssl,
                smtp_host: "smtp.yandex.ru",
                smtp_port: 465,
                smtp_security: SmtpSecurity::Ssl,
            },
            Provider::Other => return None,
        })
    }
}

impl AccountsConfig {
    /// Ищет ящик по id таблицы или по адресу (и по aliases).
    #[allow(dead_code)]
    pub fn find_account(&self, account: &str) -> Result<&Account> {
        if let Some(found) = self.accounts.get(account) {
            return ensure_enabled(found);
        }

        let matches: Vec<&Account> = self
            .accounts
            .values()
            .filter(|candidate| account_matches(candidate, account))
            .collect();

        match matches.as_slice() {
            [one] => ensure_enabled(one),
            [] => Err(anyhow!("Account not found")),
            _ => Err(anyhow!("Multiple accounts match")),
        }
    }

    pub fn find_entry(&self, account: &str) -> Result<(&str, &Account)> {
        if let Some((id, found)) = self.accounts.get_key_value(account) {
            return ensure_enabled(found).map(|account| (id.as_str(), account));
        }
        let matches: Vec<(&str, &Account)> = self
            .accounts
            .iter()
            .filter(|(_, candidate)| account_matches(candidate, account))
            .map(|(id, candidate)| (id.as_str(), candidate))
            .collect();
        match matches.as_slice() {
            [(id, one)] => ensure_enabled(one).map(|account| (*id, account)),
            [] => Err(anyhow!("Account not found")),
            _ => Err(anyhow!("Multiple accounts match")),
        }
    }

    #[allow(dead_code)]
    pub fn account_from_params(&self, params: &Value) -> Result<&Account> {
        let key = params
            .get("account")
            .and_then(|value| value.as_str())
            .or_else(|| params.get("account_email").and_then(|value| value.as_str()))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("Missing 'account' parameter"))?;
        self.find_account(key)
    }
}

fn account_matches(account: &Account, query: &str) -> bool {
    if account.email.eq_ignore_ascii_case(query) {
        return true;
    }
    account
        .aliases
        .as_ref()
        .map(|aliases| {
            aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(query))
        })
        .unwrap_or(false)
}

fn ensure_enabled(account: &Account) -> Result<&Account> {
    if account.enabled {
        Ok(account)
    } else {
        Err(anyhow!("Account is disabled"))
    }
}

pub fn parse_accounts_str(content: &str) -> Result<AccountsConfig> {
    let mut config: AccountsConfig =
        toml::from_str(content).context("Failed to parse accounts file")?;
    apply_provider_defaults(&mut config);
    for account in config.accounts.values() {
        validate_account(account)?;
    }
    Ok(config)
}

pub fn parse_accounts_file(path: &Path) -> Result<AccountsConfig> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read accounts file: {}", path.display()))?;
    parse_accounts_str(&content)
}

pub fn parse_email_credentials(s: &str) -> Result<EmailCredentials> {
    serde_json::from_str(s).map_err(|_| anyhow!("Failed to parse EMAIL_CREDENTIALS"))
}

pub fn accounts_from_credentials(raw: &str) -> Result<AccountsConfig> {
    let credentials = parse_email_credentials(raw)?;
    if credentials.email.trim().is_empty() {
        return Err(anyhow!("EMAIL_CREDENTIALS is missing an email"));
    }
    let mut account = Account {
        email: credentials.email,
        password: credentials.password,
        imap_host: credentials.imap_host,
        imap_port: credentials.imap_port,
        imap_security: credentials.imap_security,
        smtp_host: credentials.smtp_host,
        smtp_port: credentials.smtp_port,
        smtp_security: credentials.smtp_security,
        aliases: None,
        enabled: true,
        auth: credentials.auth,
        oauth_client_id: credentials.oauth_client_id,
        oauth_client_secret: credentials.oauth_client_secret,
        oauth_token_file: credentials.oauth_token_file,
    };
    apply_defaults_to_account(&mut account);
    validate_account(&account)?;
    let id = account.email.clone();
    let mut accounts = HashMap::new();
    accounts.insert(id, account);
    Ok(AccountsConfig { accounts })
}

/// `EMAIL_ACCOUNTS_FILE`, затем устаревший `ACCOUNTS_CONFIG_PATH`,
/// затем `EMAIL_CREDENTIALS`, затем `accounts.toml` в текущем каталоге.
pub fn load_accounts() -> Result<AccountsConfig> {
    if let Ok(path) = std::env::var("EMAIL_ACCOUNTS_FILE") {
        if !path.trim().is_empty() {
            return parse_accounts_file(Path::new(path.trim()));
        }
    }
    if let Ok(path) = std::env::var("ACCOUNTS_CONFIG_PATH") {
        if !path.trim().is_empty() {
            return parse_accounts_file(Path::new(path.trim()));
        }
    }
    if let Ok(raw) = std::env::var("EMAIL_CREDENTIALS") {
        if !raw.trim().is_empty() {
            return accounts_from_credentials(&raw);
        }
    }
    let fallback = Path::new("accounts.toml");
    if fallback.exists() {
        return parse_accounts_file(fallback);
    }
    Err(anyhow!("Set EMAIL_ACCOUNTS_FILE to the accounts file path"))
}

pub fn apply_provider_defaults(config: &mut AccountsConfig) {
    for account in config.accounts.values_mut() {
        apply_defaults_to_account(account);
    }
}

/// Gmail сам кладёт исходящие в Sent, поэтому копию через APPEND не пишем.
pub fn uses_gmail(account: &Account) -> bool {
    let host = account
        .imap_host
        .as_deref()
        .map(str::trim)
        .filter(|host| !host.is_empty());
    host.is_some_and(|host| host.eq_ignore_ascii_case("imap.gmail.com"))
        || matches!(Provider::from_email(&account.email), Provider::Gmail)
}

fn validate_account(account: &Account) -> Result<()> {
    if !account.enabled {
        return Ok(());
    }
    match account.auth {
        AuthMethod::Password if account.password.is_empty() => {
            Err(anyhow!("Account {} has no password", account.email))
        }
        AuthMethod::Oauth2
            if account
                .oauth_client_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_none() =>
        {
            Err(anyhow!(
                "Account {} uses oauth2 and needs oauth_client_id",
                account.email
            ))
        }
        _ => Ok(()),
    }
}

fn apply_defaults_to_account(account: &mut Account) {
    let Some(defaults) = Provider::from_email(&account.email).defaults() else {
        return;
    };
    if account.imap_host.is_none() {
        account.imap_host = Some(defaults.imap_host.to_string());
    }
    if account.imap_port.is_none() {
        account.imap_port = Some(defaults.imap_port);
    }
    if account.imap_security.is_none() {
        account.imap_security = Some(defaults.imap_security);
    }
    if account.smtp_host.is_none() {
        account.smtp_host = Some(defaults.smtp_host.to_string());
    }
    if account.smtp_port.is_none() {
        account.smtp_port = Some(defaults.smtp_port);
    }
    if account.smtp_security.is_none() {
        account.smtp_security = Some(defaults.smtp_security);
    }
}

#[allow(dead_code)]
pub fn get_default_config_for_provider(
    email: &str,
) -> (Option<String>, Option<u16>, Option<String>, Option<u16>) {
    match Provider::from_email(email).defaults() {
        Some(defaults) => (
            Some(defaults.imap_host.to_string()),
            Some(defaults.imap_port),
            Some(defaults.smtp_host.to_string()),
            Some(defaults.smtp_port),
        ),
        None => (None, None, None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssl_account_is_found_by_id_and_email_and_uses_implicit_tls() {
        let raw = r#"
            [accounts.yandex-work]
            email = "user@yandex.ru"
            password = "app-password"
            imap_host = "imap.yandex.ru"
            imap_port = 993
            smtp_host = "smtp.yandex.ru"
            smtp_port = 465
            smtp_security = "ssl"

            [accounts.other]
            email = "other@example.com"
            password = "app-password"
            smtp_security = "tls"
        "#;

        let config = parse_accounts_str(raw).unwrap();
        let by_id = config
            .account_from_params(&serde_json::json!({"account": "yandex-work"}))
            .unwrap();
        assert_eq!(by_id.email, "user@yandex.ru");
        assert_eq!(by_id.smtp_security, Some(SmtpSecurity::Ssl));
        assert!(by_id.smtp_security.unwrap().is_implicit_tls());

        let by_email = config.find_account("User@Yandex.ru").unwrap();
        assert_eq!(by_email.imap_host.as_deref(), Some("imap.yandex.ru"));

        let tls_account = config.find_account("other").unwrap();
        assert_eq!(tls_account.smtp_security, Some(SmtpSecurity::Tls));
        assert!(tls_account.smtp_security.unwrap().is_implicit_tls());
        assert!(!SmtpSecurity::Starttls.is_implicit_tls());
        assert!(!SmtpSecurity::None.is_implicit_tls());
    }

    #[test]
    fn provider_defaults_fill_yandex_and_keep_explicit_ssl() {
        let raw = r#"
            [accounts.ya]
            email = "person@ya.ru"
            password = "secret"
        "#;
        let config = parse_accounts_str(raw).unwrap();
        let account = config.find_account("ya").unwrap();
        let (imap_host, imap_port, smtp_host, smtp_port) =
            get_default_config_for_provider("person@ya.ru");
        assert_eq!(imap_host.as_deref(), Some("imap.yandex.ru"));
        assert_eq!(imap_port, Some(993));
        assert_eq!(smtp_host.as_deref(), Some("smtp.yandex.ru"));
        assert_eq!(smtp_port, Some(465));
        assert_eq!(account.imap_host.as_deref(), Some("imap.yandex.ru"));
        assert_eq!(account.imap_port, Some(993));
        assert_eq!(account.smtp_host.as_deref(), Some("smtp.yandex.ru"));
        assert_eq!(account.smtp_port, Some(465));
        assert!(account.smtp_security.unwrap().is_implicit_tls());
        assert!(account.imap_security.unwrap().is_implicit_tls());
    }

    #[test]
    fn credentials_json_gets_provider_defaults_without_echoing_the_secret() {
        let raw = r#"{"email":"person@gmail.com","password":"super-secret-value"}"#;
        let config = accounts_from_credentials(raw).unwrap();
        let account = config.find_account("person@gmail.com").unwrap();
        assert_eq!(account.imap_host.as_deref(), Some("imap.gmail.com"));
        assert!(account.smtp_security.unwrap().is_implicit_tls());
        let error = parse_email_credentials("{").unwrap_err().to_string();
        assert!(!error.contains("super-secret-value"));
        assert!(!error.contains("password"));
        assert!(uses_gmail(account));
    }

    #[test]
    fn password_auth_rejects_an_empty_password_and_oauth_does_not_need_one() {
        let missing = r#"
            [accounts.a]
            email = "a@example.com"
        "#;
        let err = parse_accounts_str(missing).unwrap_err().to_string();
        assert!(err.contains("password"));

        let oauth = r#"
            [accounts.gmail]
            email = "me@gmail.com"
            auth = "oauth2"
            oauth_client_id = "client-id.apps.googleusercontent.com"
        "#;
        let config = parse_accounts_str(oauth).unwrap();
        let (id, account) = config.find_entry("me@gmail.com").unwrap();
        assert_eq!(id, "gmail");
        assert_eq!(account.auth, AuthMethod::Oauth2);
        assert!(account.password.is_empty());
    }
}
