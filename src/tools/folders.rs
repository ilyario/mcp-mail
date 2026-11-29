use crate::config::AccountsConfig;
use crate::email::imap_client::{self, ImapClient};
use crate::tools::params::param_string;
use crate::tools::Tool;
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

pub struct FoldersTool {
    config: Arc<AccountsConfig>,
}

impl FoldersTool {
    pub fn new(config: Arc<AccountsConfig>) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Tool for FoldersTool {
    fn name(&self) -> &str {
        "folders"
    }

    fn description(&self) -> &str {
        "Lists, creates, renames, and deletes mail folders, and reads folder status."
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
        let client = ImapClient::open(account_id, account.clone()).await?;
        match action {
            "list" => {
                let folders = client.list_folders().await?;
                Ok(json!({
                    "folders": folders.iter().map(|folder| json!({
                        "name": folder.name,
                        "delimiter": folder.delimiter,
                        "role": folder.role.map(imap_client::role_name),
                    })).collect::<Vec<_>>()
                }))
            }
            "create" => {
                let name = param_string(&params, "name")
                    .ok_or_else(|| anyhow!("Missing 'name' parameter"))?;
                client.create_folder(&name).await
            }
            "rename" => {
                let name = param_string(&params, "name")
                    .ok_or_else(|| anyhow!("Missing 'name' parameter"))?;
                let new_name = param_string(&params, "new_name")
                    .ok_or_else(|| anyhow!("Missing 'new_name' parameter"))?;
                client.rename_folder(&name, &new_name).await
            }
            "delete" => {
                let name = param_string(&params, "name")
                    .ok_or_else(|| anyhow!("Missing 'name' parameter"))?;
                client.delete_folder(&name).await
            }
            "status" => {
                client
                    .folder_status(
                        param_string(&params, "folder").or_else(|| param_string(&params, "name")),
                    )
                    .await
            }
            other => Err(anyhow!("Unsupported folders action: {other}")),
        }
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "create", "rename", "delete", "status"],
                    "default": "list"
                },
                "account": { "type": "string" },
                "name": { "type": "string", "description": "Folder name for create, rename, delete, or status." },
                "new_name": { "type": "string" },
                "folder": { "type": "string", "description": "Folder for status. Omit to read every folder." }
            },
            "required": ["account"]
        })
    }
}
