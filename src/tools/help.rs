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
            "message": "mcp-mail tools: help, accounts, folders, messages, attachments, config. Call tools/list for schemas."
        }))
    }

    fn input_schema(&self) -> Value {
        json!({})
    }
}
