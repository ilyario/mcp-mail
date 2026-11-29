mod expose;

use anyhow::Result;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{self, AsyncBufReadExt, AsyncWriteExt};

use crate::config::AccountsConfig;
use crate::tools::{ConfigTool, HelpTool, ToolRegistry};

pub struct McpServer {
    registry: ToolRegistry,
    _config: Arc<AccountsConfig>,
}

impl McpServer {
    pub fn new(config: Arc<AccountsConfig>) -> Self {
        let mut registry = ToolRegistry::new();
        registry.register(Box::new(HelpTool));
        registry.register(Box::new(ConfigTool::new(config.clone())));
        expose::register(&mut registry, config.clone());

        Self {
            registry,
            _config: config,
        }
    }

    pub async fn run(&self) -> Result<()> {
        let stdin = io::stdin();
        let mut reader = io::BufReader::new(stdin).lines();
        let mut stdout = io::stdout();

        while let Some(line) = reader.next_line().await? {
            let line = line.trim_end_matches('\r').trim();
            if line.is_empty() {
                continue;
            }
            if let Some(response) = self.handle_line(line).await {
                stdout.write_all(response.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
        }
        Ok(())
    }

    /// Одна строка JSON-RPC. Уведомление (`method` без `id`) не даёт ответа.
    /// Битая строка — `-32700`, процесс не останавливается.
    async fn handle_line(&self, line: &str) -> Option<String> {
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                tracing::warn!("Rejected malformed JSON-RPC line");
                return Some(rpc_error(Value::Null, -32700, "Parse error"));
            }
        };
        let Some(object) = value.as_object() else {
            tracing::warn!("Rejected non-object JSON-RPC line");
            return Some(rpc_error(Value::Null, -32700, "Parse error"));
        };
        let Some(method) = object.get("method").and_then(|method| method.as_str()) else {
            if object.contains_key("result") || object.contains_key("error") {
                return None;
            }
            tracing::warn!("Rejected JSON-RPC line without a method");
            let id = object.get("id").cloned().unwrap_or(Value::Null);
            return Some(rpc_error(id, -32700, "Parse error"));
        };
        if !object.contains_key("id") {
            return None;
        }
        let id = object.get("id").cloned().unwrap_or(Value::Null);
        let params = object.get("params").cloned();
        Some(self.dispatch(&id, method, params).await)
    }

    async fn dispatch(&self, id: &Value, method: &str, params: Option<Value>) -> String {
        match method {
            "initialize" => rpc_result(
                id,
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "mcp-mail",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ),
            "tools/list" => rpc_result(id, json!({ "tools": self.registry.list_tools() })),
            "tools/call" => self.call_tool(id, params.as_ref()).await,
            _ => rpc_error(id.clone(), -32601, "Method not found"),
        }
    }

    async fn call_tool(&self, id: &Value, params: Option<&Value>) -> String {
        let Some(params) = params else {
            return rpc_error(id.clone(), -32602, "Missing params");
        };
        let Some(name) = params.get("name").and_then(|name| name.as_str()) else {
            return rpc_error(id.clone(), -32602, "Missing tool name");
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        match self.registry.call(name, arguments).await {
            Ok(result) => rpc_result(id, tool_content(&result)),
            Err(err) => {
                tracing::error!("Tool {name} failed: {err:#}");
                rpc_error(id.clone(), -32000, &err.to_string())
            }
        }
    }
}

fn tool_content(result: &Value) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string(result).unwrap_or_else(|_| "{}".to_string())
        }]
    })
}

fn rpc_result(id: &Value, result: Value) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    }))
    .unwrap_or_else(|_| {
        "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32603,\"message\":\"Internal error\"}}"
            .to_string()
    })
}

fn rpc_error(id: Value, code: i32, message: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    }))
    .unwrap_or_else(|_| {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{{\"code\":{code},\"message\":\"Internal error\"}}}}"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn server() -> McpServer {
        McpServer::new(Arc::new(AccountsConfig {
            accounts: HashMap::new(),
        }))
    }

    #[tokio::test]
    async fn malformed_line_is_parse_error_and_the_next_request_still_runs() {
        let server = server();
        let broken = server.handle_line("not-json").await.unwrap();
        let broken_value: Value = serde_json::from_str(&broken).unwrap();
        assert_eq!(broken_value["jsonrpc"], "2.0");
        assert_eq!(broken_value["error"]["code"], -32700);
        assert!(!broken.contains('\n'));

        let init = server
            .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#)
            .await
            .unwrap();
        let init_value: Value = serde_json::from_str(&init).unwrap();
        assert_eq!(init_value["id"], 1);
        assert_eq!(init_value["result"]["serverInfo"]["name"], "mcp-mail");
        assert_eq!(
            init_value["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(init_value.get("error").is_none());
    }

    #[tokio::test]
    async fn notifications_are_ignored_and_tools_call_wraps_json_text() {
        let server = server();
        assert!(server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await
            .is_none());

        let listed = server
            .handle_line(r#"{"jsonrpc":"2.0","id":"abc","method":"tools/list"}"#)
            .await
            .unwrap();
        let listed_value: Value = serde_json::from_str(&listed).unwrap();
        let tools = listed_value["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"mark_messages"));
        assert!(names.contains(&"copy_messages"));
        assert!(names.contains(&"update_draft"));
        assert!(names.contains(&"send_draft"));
        assert!(names.contains(&"read_message"));
        assert!(names.contains(&"download_attachments"));
        assert!(names.contains(&"list_accounts"));
        assert!(names.contains(&"list_folders"));
        for hidden in ["messages", "folders", "attachments", "accounts"] {
            assert!(!names.contains(&hidden), "{hidden} is still listed");
        }
        assert!(tools.iter().all(|tool| {
            tool["inputSchema"]["properties"]
                .as_object()
                .is_none_or(|properties| !properties.contains_key("password"))
        }));

        let mark = tools
            .iter()
            .find(|tool| tool["name"] == "mark_messages")
            .unwrap();
        let mark_description = mark["description"].as_str().unwrap();
        assert!(mark_description.contains("read"), "{mark_description}");
        let flag = &mark["inputSchema"]["properties"]["flag"];
        let flag_values: Vec<&str> = flag["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert!(flag_values.contains(&"seen"));
        assert!(flag_values.contains(&"unseen"));
        assert!(!flag["description"].as_str().unwrap().is_empty());
        assert!(mark["inputSchema"]["properties"].get("action").is_none());

        let read_message = tools
            .iter()
            .find(|tool| tool["name"] == "read_message")
            .unwrap();
        let read_description = read_message["description"].as_str().unwrap();
        assert!(read_description.contains("\\Seen"), "{read_description}");
        assert!(
            read_description
                .to_ascii_lowercase()
                .contains("does not change"),
            "{read_description}"
        );

        let called = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"help","arguments":{}}}"#,
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&called).unwrap();
        let text = value["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(value["result"]["content"][0]["type"], "text");
        let inner: Value = serde_json::from_str(text).unwrap();
        let help = inner["message"].as_str().unwrap();
        assert!(help.contains("mcp-mail"));
        assert!(help.contains("mark_messages"));
        assert!(value.get("error").is_none());
        assert!(!called.contains("base64"));
    }
}
