use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

use crate::config::AccountsConfig;
use crate::email::imap_client::ImapClient;
use crate::tools::Tool;

pub struct AttachmentsTool {
    config: Arc<AccountsConfig>,
}

impl AttachmentsTool {
    pub fn new(config: Arc<AccountsConfig>) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Tool for AttachmentsTool {
    fn name(&self) -> &str {
        "attachments"
    }

    fn description(&self) -> &str {
        "Lists attachment names for a message, or downloads them into save_dir and returns file paths."
    }

    async fn call(&self, params: Value) -> Result<Value> {
        let action = params
            .get("action")
            .and_then(|value| value.as_str())
            .unwrap_or("list");
        let key = params
            .get("account")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("Missing 'account' parameter"))?;
        let (account_id, account) = self.config.find_entry(key)?;
        let account_id = account_id.to_string();
        let account = account.clone();
        let folder = params
            .get("folder")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("INBOX");
        let uid = params
            .get("uid")
            .and_then(|value| value.as_u64())
            .ok_or_else(|| anyhow!("Missing or invalid 'uid' parameter"))? as u32;
        let client = ImapClient::open(&account_id, account).await?;

        match action {
            "list" => {
                let attachments = client.list_attachments(folder, uid).await?;
                Ok(json!({ "attachments": attachments }))
            }
            "download" => {
                let save_dir = params
                    .get("save_dir")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| anyhow!("Missing 'save_dir' parameter"))?;
                let filename = params
                    .get("filename")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty());
                client
                    .download_attachments(folder, uid, &PathBuf::from(save_dir), filename)
                    .await
            }
            other => Err(anyhow!("Unsupported attachments action: {other}")),
        }
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "download"],
                    "description": "list returns names and sizes. download writes files to save_dir and returns paths."
                },
                "account": {
                    "type": "string",
                    "description": "Account id or email address."
                },
                "folder": {
                    "type": "string",
                    "description": "IMAP folder.",
                    "default": "INBOX"
                },
                "uid": {
                    "type": "integer",
                    "description": "Message UID."
                },
                "save_dir": {
                    "type": "string",
                    "description": "Directory for download. Created if missing. Required for download."
                },
                "filename": {
                    "type": "string",
                    "description": "If set, download only this attachment."
                }
            },
            "required": ["account", "uid"]
        })
    }
}
