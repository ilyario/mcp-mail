pub mod accounts;
pub mod attachments;
pub mod params;

pub mod config_tool;
pub mod folders;
#[cfg(test)]
mod greenmail_it;
pub mod help;
pub mod messages;
pub mod registry;

pub use accounts::AccountsTool;
pub use attachments::AttachmentsTool;
pub use config_tool::ConfigTool;
pub use folders::FoldersTool;
pub use help::HelpTool;
pub use messages::MessagesTool;
pub use registry::ToolRegistry;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    async fn call(&self, params: Value) -> Result<Value>;
    fn input_schema(&self) -> Value;
}
