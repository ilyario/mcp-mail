use crate::config::{uses_gmail, AccountsConfig};
use crate::email::imap_client::ImapClient;
use crate::email::smtp_client::SmtpClient;
use crate::tools::params::param_string;
use crate::tools::Tool;
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

pub struct AccountsTool {
    config: Arc<AccountsConfig>,
}

impl AccountsTool {
    pub fn new(config: Arc<AccountsConfig>) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Tool for AccountsTool {
    fn name(&self) -> &str {
        "accounts"
    }

    fn description(&self) -> &str {
        "Lists configured accounts without secrets, or checks IMAP and SMTP login."
    }

    async fn call(&self, params: Value) -> Result<Value> {
        let action = params
            .get("action")
            .and_then(|value| value.as_str())
            .unwrap_or("list");
        match action {
            "list" => Ok(json!({
                "accounts": self.config.accounts.iter().map(|(id, account)| json!({
                    "id": id,
                    "email": account.email,
                    "aliases": account.aliases.clone().unwrap_or_default(),
                    "provider": provider_name(&account.email),
                    "auth": match account.auth {
                        crate::config::AuthMethod::Password => "password",
                        crate::config::AuthMethod::Oauth2 => "oauth2",
                    },
                    "enabled": account.enabled,
                    "gmail": uses_gmail(account),
                })).collect::<Vec<_>>()
            })),
            "test" => {
                let key = param_string(&params, "account")
                    .ok_or_else(|| anyhow!("Missing 'account' parameter"))?;
                let (id, account) = self.config.find_entry(&key)?;
                let account = account.clone();
                let id = id.to_string();
                let imap = match ImapClient::open(&id, account.clone()).await {
                    Ok(client) => match client.check_login().await {
                        Ok(()) => json!({ "ok": true }),
                        Err(err) => json!({ "ok": false, "error": err.to_string() }),
                    },
                    Err(err) => json!({ "ok": false, "error": err.to_string() }),
                };
                let smtp = match SmtpClient::open(&id, account).await {
                    Ok(client) => match client.check_login().await {
                        Ok(()) => json!({ "ok": true }),
                        Err(err) => json!({ "ok": false, "error": err.to_string() }),
                    },
                    Err(err) => json!({ "ok": false, "error": err.to_string() }),
                };
                Ok(json!({ "account": id, "imap": imap, "smtp": smtp }))
            }
            other => Err(anyhow!("Unsupported accounts action: {other}")),
        }
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "test"], "default": "list" },
                "account": { "type": "string", "description": "Account id or email. Required for test." }
            }
        })
    }
}

fn provider_name(email: &str) -> &'static str {
    match crate::config::Provider::from_email(email) {
        crate::config::Provider::Gmail => "gmail",
        crate::config::Provider::Outlook => "outlook",
        crate::config::Provider::Yahoo => "yahoo",
        crate::config::Provider::ICloud => "icloud",
        crate::config::Provider::Zoho => "zoho",
        crate::config::Provider::Yandex => "yandex",
        crate::config::Provider::Other => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::{Account, AuthMethod, ImapSecurity, SmtpSecurity};
    use std::collections::HashMap;

    #[tokio::test]
    async fn list_hides_the_password_and_test_redacts_login_errors() {
        let account = Account {
            email: "user@example.com".to_string(),
            password: "super-secret".to_string(),
            imap_host: Some("127.0.0.1".to_string()),
            imap_port: Some(1),
            imap_security: Some(ImapSecurity::None),
            smtp_host: Some("127.0.0.1".to_string()),
            smtp_port: Some(1),
            smtp_security: Some(SmtpSecurity::None),
            aliases: Some(vec!["alias@example.com".to_string()]),
            enabled: true,
            auth: AuthMethod::Password,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_token_file: None,
        };
        let mut accounts = HashMap::new();
        accounts.insert("box".to_string(), account);
        let tool = AccountsTool::new(Arc::new(AccountsConfig { accounts }));
        let listed = tool.call(json!({"action": "list"})).await.unwrap();
        let rendered = listed.to_string();
        assert!(rendered.contains("user@example.com"));
        assert!(rendered.contains("alias@example.com"));
        assert!(rendered.contains("password"));
        assert!(!rendered.contains("super-secret"));

        let tested = tool
            .call(json!({"action": "test", "account": "box"}))
            .await
            .unwrap();
        let rendered = tested.to_string();
        assert!(!rendered.contains("super-secret"));
        assert_eq!(tested["imap"]["ok"], false);
    }
}
