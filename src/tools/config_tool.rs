use crate::config::AccountsConfig;
use crate::tools::Tool;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

pub struct ConfigTool {
    config: Arc<AccountsConfig>,
}

impl ConfigTool {
    pub fn new(config: Arc<AccountsConfig>) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Tool for ConfigTool {
    fn name(&self) -> &str {
        "config"
    }

    fn description(&self) -> &str {
        "Provides information about the current configuration."
    }

    async fn call(&self, _params: Value) -> Result<Value> {
        Ok(json!({
            "accounts_configured": self.config.accounts.len()
        }))
    }

    fn input_schema(&self) -> Value {
        json!({})
    }
}
