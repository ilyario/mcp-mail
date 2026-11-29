use crate::tools::Tool;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};

pub struct HelpTool;

#[async_trait]
impl Tool for HelpTool {
    fn name(&self) -> &str {
        "help"
    }

    fn description(&self) -> &str {
        "Provides help and information about the available tools."
    }

    async fn call(&self, _params: Value) -> Result<Value> {
        Ok(json!({
            "message": "mcp-mail tools: help, config, list_accounts, test_account, list_folders, create_folder, rename_folder, delete_folder, folder_status, search_messages, read_message, read_raw_message, read_thread, mark_messages, move_messages, copy_messages, delete_messages, archive_messages, spam_messages, send_message, save_draft, update_draft, send_draft, reply_message, forward_message, unsubscribe_message, list_attachments, download_attachments. mark_messages with flag seen marks mail read. flag unseen marks it unread. read_message does not change \\Seen. search_messages returns a snippet and does not set \\Seen. To check mail, call search_messages with folder * and unseen true: that searches every incoming folder. Call tools/list for schemas."
        }))
    }

    fn input_schema(&self) -> Value {
        json!({})
    }
}
