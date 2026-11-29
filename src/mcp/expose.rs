use crate::config::AccountsConfig;
use crate::tools::{AccountsTool, AttachmentsTool, FoldersTool, MessagesTool, Tool, ToolRegistry};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// MCP-имя с фиксированным `action`. В списке инструментов поля `action` нет.
struct ActionTool {
    name: &'static str,
    description: &'static str,
    action: &'static str,
    schema: Value,
    inner: Box<dyn Tool>,
}

#[async_trait]
impl Tool for ActionTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        self.description
    }

    fn input_schema(&self) -> Value {
        self.schema.clone()
    }

    async fn call(&self, params: Value) -> Result<Value> {
        let mut params = match params {
            Value::Object(map) => Value::Object(map),
            _ => json!({}),
        };
        params
            .as_object_mut()
            .expect("params object")
            .insert("action".to_string(), json!(self.action));
        self.inner.call(params).await
    }
}

pub fn register(registry: &mut ToolRegistry, config: Arc<AccountsConfig>) {
    for spec in message_specs() {
        registry.register(Box::new(ActionTool {
            name: spec.name,
            description: spec.description,
            action: spec.action,
            schema: spec.schema,
            inner: Box::new(MessagesTool::new(config.clone())),
        }));
    }
    for spec in folder_specs() {
        registry.register(Box::new(ActionTool {
            name: spec.name,
            description: spec.description,
            action: spec.action,
            schema: spec.schema,
            inner: Box::new(FoldersTool::new(config.clone())),
        }));
    }
    for spec in attachment_specs() {
        registry.register(Box::new(ActionTool {
            name: spec.name,
            description: spec.description,
            action: spec.action,
            schema: spec.schema,
            inner: Box::new(AttachmentsTool::new(config.clone())),
        }));
    }
    for spec in account_specs() {
        registry.register(Box::new(ActionTool {
            name: spec.name,
            description: spec.description,
            action: spec.action,
            schema: spec.schema,
            inner: Box::new(AccountsTool::new(config.clone())),
        }));
    }
}

struct Spec {
    name: &'static str,
    description: &'static str,
    action: &'static str,
    schema: Value,
}

fn message_specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "search_messages",
            description: "Search messages in a mailbox. Does not set \\Seen. Unread mail is unseen: true, not a folder named UNSEEN. To check mail, pass folder \"*\" and unseen true. * searches INBOX and user folders and skips Sent, Drafts, Trash, Spam, and Archive. On Gmail, * searches [Gmail]/All Mail and Spam so labels are not duplicated.",
            action: "list",
            schema: schema(
                props([
                    account_field(),
                    folder_field("Mailbox name, for example INBOX or Sent. Default INBOX. * searches every incoming folder. UNSEEN, FLAGGED, and ANSWERED select that filter on INBOX."),
                    ("from", json!({"type": "string", "description": "IMAP FROM."})),
                    ("to", json!({"description": "IMAP TO. A string or an array."})),
                    ("cc", json!({"description": "IMAP CC."})),
                    ("subject", json!({"type": "string", "description": "IMAP SUBJECT."})),
                    ("body", json!({"type": "string", "description": "IMAP BODY."})),
                    ("text", json!({"type": "string", "description": "IMAP TEXT search."})),
                    ("since", json!({"type": "string", "description": "Messages on or after this date, YYYY-MM-DD."})),
                    ("before", json!({"type": "string", "description": "Messages before this date, YYYY-MM-DD."})),
                    ("unseen", json!({"type": "boolean", "default": false, "description": "Only messages without \\Seen."})),
                    ("flagged", json!({"type": "boolean", "default": false, "description": "Only \\Flagged messages."})),
                    ("answered", json!({"type": "boolean", "default": false, "description": "Only \\Answered messages."})),
                    ("larger", json!({"type": "integer", "description": "Minimum size in bytes."})),
                    ("smaller", json!({"type": "integer", "description": "Maximum size in bytes."})),
                    ("gmail_raw", json!({"type": "string", "description": "Gmail X-GM-RAW query."})),
                    ("limit", json!({"type": "integer", "default": 20})),
                    ("offset", json!({"type": "integer", "default": 0})),
                ]),
                &["account"],
                None,
            ),
        },
        Spec {
            name: "read_message",
            description: "Read one message: headers, body, and flags. Does not change \\Seen.",
            action: "get",
            schema: schema(
                props([account_field(), folder_field(FOLDER), uid_field()]),
                &["account", "uid"],
                None,
            ),
        },
        Spec {
            name: "read_raw_message",
            description: "Read every header of one message, including Received. With save_dir, write {uid}_*.eml and return the path. Does not change \\Seen.",
            action: "raw",
            schema: schema(
                props([
                    account_field(),
                    folder_field(FOLDER),
                    uid_field(),
                    ("save_dir", json!({"type": "string", "description": "Directory for the .eml file."})),
                ]),
                &["account", "uid"],
                None,
            ),
        },
        Spec {
            name: "read_thread",
            description: "Read messages in the same conversation in this folder and in Sent, matched by Message-ID, References, and In-Reply-To. Does not change \\Seen.",
            action: "thread",
            schema: schema(
                props([account_field(), folder_field(FOLDER), uid_field()]),
                &["account", "uid"],
                None,
            ),
        },
        Spec {
            name: "mark_messages",
            description: "Mark messages read or unread. flag seen sets \\Seen (read). flag unseen clears it (unread). Also sets or clears flagged and answered, adds or removes an IMAP keyword, and adds or removes Gmail labels. Pass uid or uids, plus flag, keyword, or labels.",
            action: "mark",
            schema: schema(
                props([
                    account_field(),
                    folder_field(FOLDER),
                    uid_field(),
                    uids_field("Message UIDs. Use this or uid."),
                    flag_field(),
                    ("keyword", json!({"type": "string", "description": "IMAP keyword to add, for example $Work."})),
                    ("keyword_remove", json!({"type": "string", "description": "IMAP keyword to remove."})),
                    ("labels_add", json!({"type": "array", "items": {"type": "string"}, "description": "Gmail labels to add."})),
                    ("labels_remove", json!({"type": "array", "items": {"type": "string"}, "description": "Gmail labels to remove."})),
                ]),
                &["account"],
                Some(json!({
                    "allOf": [
                        {"anyOf": [{"required": ["uid"]}, {"required": ["uids"]}]},
                        {"anyOf": [
                            {"required": ["flag"]},
                            {"required": ["keyword"]},
                            {"required": ["keyword_remove"]},
                            {"required": ["labels_add"]},
                            {"required": ["labels_remove"]}
                        ]}
                    ]
                })),
            ),
        },
        Spec {
            name: "copy_messages",
            description: "Copy messages into to_folder with UID COPY. The originals stay in folder. Pass uid or uids.",
            action: "copy",
            schema: schema(
                props([
                    account_field(),
                    folder_field(FOLDER),
                    uid_field(),
                    uids_field("Message UIDs. Use this or uid."),
                    ("to_folder", json!({"type": "string", "description": "Destination mailbox."})),
                ]),
                &["account", "to_folder"],
                Some(uid_choice()),
            ),
        },
        Spec {
            name: "move_messages",
            description: "Move messages into to_folder with UID MOVE. Pass uid or uids.",
            action: "move",
            schema: schema(
                props([
                    account_field(),
                    folder_field(FOLDER),
                    uid_field(),
                    uids_field("Message UIDs. Use this or uid."),
                    ("to_folder", json!({"type": "string", "description": "Destination mailbox."})),
                ]),
                &["account", "to_folder"],
                Some(uid_choice()),
            ),
        },
        Spec {
            name: "delete_messages",
            description: "Delete messages. Without permanent, move them to Trash. permanent: true sets \\Deleted and expunges those messages. Pass uid or uids.",
            action: "delete",
            schema: schema(
                props([
                    account_field(),
                    folder_field(FOLDER),
                    uid_field(),
                    uids_field("Message UIDs. Use this or uid."),
                    ("permanent", json!({"type": "boolean", "default": false, "description": "Expunge instead of moving to Trash."})),
                ]),
                &["account"],
                Some(uid_choice()),
            ),
        },
        Spec {
            name: "archive_messages",
            description: "Move messages to Archive. On Gmail this removes the Inbox label. Pass uid or uids.",
            action: "archive",
            schema: uid_folder_schema(),
        },
        Spec {
            name: "spam_messages",
            description: "Move messages to Junk. Pass uid or uids.",
            action: "spam",
            schema: uid_folder_schema(),
        },
        Spec {
            name: "send_message",
            description: "Send a message. At least one of to, cc, or bcc is required. A copy is appended to Sent, except Gmail where save_sent defaults to false.",
            action: "send",
            schema: schema(compose_fields(true), &["account", "subject", "body"], None),
        },
        Spec {
            name: "save_draft",
            description: "Save a message in Drafts. It is not sent.",
            action: "draft",
            schema: schema(compose_fields(false), &["account"], None),
        },
        Spec {
            name: "update_draft",
            description: "Replace a saved draft. Omitted fields stay as they are. The old UID is expunged and the response uid is the new draft.",
            action: "update_draft",
            schema: schema(
                {
                    let mut fields = compose_fields(false);
                    fields.insert("folder".to_string(), json!({"type": "string", "description": "Mailbox that holds the draft. Default Drafts."}));
                    fields.insert("uid".to_string(), json!({"type": "integer", "description": "Draft UID to replace."}));
                    fields
                },
                &["account", "uid"],
                None,
            ),
        },
        Spec {
            name: "send_draft",
            description: "Send a saved draft, append a copy to Sent unless save_sent is false, then expunge the draft. Bcc stays on the envelope only.",
            action: "send_draft",
            schema: schema(
                props([
                    account_field(),
                    ("folder", json!({"type": "string", "description": "Mailbox that holds the draft. Default Drafts."})),
                    uid_field(),
                    ("save_sent", json!({"type": "boolean", "description": "Append a copy to Sent. Defaults to true except for Gmail."})),
                ]),
                &["account", "uid"],
                None,
            ),
        },
        Spec {
            name: "reply_message",
            description: "Reply to one message. reply_all adds the other recipients except your own addresses. quote includes the original text. The original message is marked \\Answered.",
            action: "reply",
            schema: schema(
                props([
                    account_field(),
                    folder_field(FOLDER),
                    uid_field(),
                    ("body", json!({"type": "string", "description": "Reply text."})),
                    ("to", json!({"description": "Override recipients. A string or an array."})),
                    ("cc", json!({"description": "Cc recipients. A string or an array."})),
                    ("bcc", json!({"description": "Bcc recipients. A string or an array."})),
                    ("subject", json!({"type": "string", "description": "Defaults to Re: plus the original subject."})),
                    ("from", json!({"type": "string", "description": "Account address or an alias."})),
                    ("html", json!({"type": "string"})),
                    ("reply_all", json!({"type": "boolean", "default": false})),
                    ("quote", json!({"type": "boolean", "default": false, "description": "Quote the original message."})),
                    ("attachments", json!({"type": "array", "items": {"type": "string"}, "description": "Local file paths to attach. Combined size limit is 25 MB."})),
                    ("save_sent", json!({"type": "boolean", "description": "Append a copy to Sent. Defaults to true except for Gmail."})),
                ]),
                &["account", "uid", "body"],
                None,
            ),
        },
        Spec {
            name: "forward_message",
            description: "Forward one message to to, including the original attachments. The subject is Fwd: … unless subject is set.",
            action: "forward",
            schema: schema(
                props([
                    account_field(),
                    folder_field(FOLDER),
                    uid_field(),
                    ("to", json!({"description": "Recipients. A string or an array."})),
                    ("cc", json!({"description": "Cc recipients. A string or an array."})),
                    ("bcc", json!({"description": "Bcc recipients. A string or an array."})),
                    ("body", json!({"type": "string", "description": "Optional note before the forwarded text."})),
                    ("subject", json!({"type": "string"})),
                    ("from", json!({"type": "string", "description": "Account address or an alias."})),
                    ("html", json!({"type": "string"})),
                    ("attachments", json!({"type": "array", "items": {"type": "string"}, "description": "Extra local file paths to attach after the original attachments. Combined size limit is 25 MB."})),
                    ("save_sent", json!({"type": "boolean", "description": "Append a copy to Sent. Defaults to true except for Gmail."})),
                ]),
                &["account", "uid", "to"],
                None,
            ),
        },
        Spec {
            name: "unsubscribe_message",
            description: "Unsubscribe using List-Unsubscribe. One-click https is POSTed. Otherwise the mailto target is sent. A plain https URL without one-click is returned and not opened.",
            action: "unsubscribe",
            schema: schema(
                props([account_field(), folder_field(FOLDER), uid_field()]),
                &["account", "uid"],
                None,
            ),
        },
    ]
}

fn folder_specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "list_folders",
            description: "List mailboxes with name, delimiter, and special-use role.",
            action: "list",
            schema: schema(props([account_field()]), &["account"], None),
        },
        Spec {
            name: "create_folder",
            description: "Create a mailbox.",
            action: "create",
            schema: schema(
                props([
                    account_field(),
                    (
                        "name",
                        json!({"type": "string", "description": "Mailbox name to create."}),
                    ),
                ]),
                &["account", "name"],
                None,
            ),
        },
        Spec {
            name: "rename_folder",
            description: "Rename a mailbox.",
            action: "rename",
            schema: schema(
                props([
                    account_field(),
                    (
                        "name",
                        json!({"type": "string", "description": "Current mailbox name."}),
                    ),
                    (
                        "new_name",
                        json!({"type": "string", "description": "New mailbox name."}),
                    ),
                ]),
                &["account", "name", "new_name"],
                None,
            ),
        },
        Spec {
            name: "delete_folder",
            description: "Delete a mailbox. Special-use folders are refused.",
            action: "delete",
            schema: schema(
                props([
                    account_field(),
                    (
                        "name",
                        json!({"type": "string", "description": "Mailbox name to delete."}),
                    ),
                ]),
                &["account", "name"],
                None,
            ),
        },
        Spec {
            name: "folder_status",
            description: "Read messages, unseen, and uid_next. Omit folder to read every mailbox.",
            action: "status",
            schema: schema(
                props([
                    account_field(),
                    (
                        "folder",
                        json!({"type": "string", "description": "Mailbox name. Omit to read every mailbox."}),
                    ),
                    (
                        "name",
                        json!({"type": "string", "description": "Same as folder."}),
                    ),
                ]),
                &["account"],
                None,
            ),
        },
    ]
}

fn attachment_specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "list_attachments",
            description: "List attachment filename, MIME type, and size for one message. Does not return the bytes and does not change \\Seen.",
            action: "list",
            schema: schema(
                props([
                    account_field(),
                    folder_field("Mailbox name. Default INBOX."),
                    uid_field(),
                ]),
                &["account", "uid"],
                None,
            ),
        },
        Spec {
            name: "download_attachments",
            description: "Write attachments into save_dir and return file paths. Does not return the bytes. Without filename, every attachment is saved. Does not change \\Seen.",
            action: "download",
            schema: schema(
                props([
                    account_field(),
                    folder_field("Mailbox name. Default INBOX."),
                    uid_field(),
                    ("save_dir", json!({"type": "string", "description": "Directory for the files. Created if missing."})),
                    ("filename", json!({"type": "string", "description": "If set, download only this attachment."})),
                ]),
                &["account", "uid", "save_dir"],
                None,
            ),
        },
    ]
}

fn account_specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "list_accounts",
            description: "List configured accounts: id, address, aliases, provider, and auth method. No passwords or tokens.",
            action: "list",
            schema: schema(props([]), &[], None),
        },
        Spec {
            name: "test_account",
            description: "Check the IMAP and SMTP login for one account.",
            action: "test",
            schema: schema(props([account_field()]), &["account"], None),
        },
    ]
}

const FOLDER: &str = "Mailbox that holds the message. Default INBOX.";

fn account_field() -> (&'static str, Value) {
    (
        "account",
        json!({"type": "string", "description": "Account id or email address."}),
    )
}

fn folder_field(description: &'static str) -> (&'static str, Value) {
    (
        "folder",
        json!({"type": "string", "default": "INBOX", "description": description}),
    )
}

fn uid_field() -> (&'static str, Value) {
    (
        "uid",
        json!({"type": "integer", "description": "Message UID."}),
    )
}

fn uids_field(description: &'static str) -> (&'static str, Value) {
    (
        "uids",
        json!({"type": "array", "items": {"type": "integer"}, "description": description}),
    )
}

fn flag_field() -> (&'static str, Value) {
    (
        "flag",
        json!({
            "type": "string",
            "enum": ["seen", "unseen", "flagged", "unflagged", "answered", "unanswered"],
            "description": "seen marks the message read (sets \\Seen). unseen marks it unread. flagged and unflagged set or clear the star. answered and unanswered set or clear the reply flag."
        }),
    )
}

fn uid_folder_schema() -> Value {
    schema(
        props([
            account_field(),
            folder_field(FOLDER),
            uid_field(),
            uids_field("Message UIDs. Use this or uid."),
        ]),
        &["account"],
        Some(uid_choice()),
    )
}

fn compose_fields(sending: bool) -> Map<String, Value> {
    let mut fields = props([
        account_field(),
        (
            "to",
            json!({"description": "Recipients. A string or an array."}),
        ),
        (
            "cc",
            json!({"description": "Cc recipients. A string or an array."}),
        ),
        (
            "bcc",
            json!({"description": "Bcc recipients. A string or an array."}),
        ),
        ("subject", json!({"type": "string"})),
        (
            "body",
            json!({"type": "string", "description": "Plain-text body."}),
        ),
        ("html", json!({"type": "string"})),
        (
            "attachments",
            json!({"type": "array", "items": {"type": "string"}, "description": "Local file paths to attach. Combined size limit is 25 MB."}),
        ),
        (
            "from",
            json!({"type": "string", "description": "Account address or an alias."}),
        ),
    ]);
    if sending {
        fields.insert(
            "save_sent".to_string(),
            json!({"type": "boolean", "description": "Append a copy to Sent. Defaults to true except for Gmail."}),
        );
    }
    fields
}

fn uid_choice() -> Value {
    json!({
        "allOf": [
            {"anyOf": [{"required": ["uid"]}, {"required": ["uids"]}]}
        ]
    })
}

fn props<const N: usize>(fields: [(&str, Value); N]) -> Map<String, Value> {
    fields
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect()
}

fn schema(properties: Map<String, Value>, required: &[&str], extra: Option<Value>) -> Value {
    let mut value = json!({
        "type": "object",
        "properties": properties,
        "required": required,
    });
    if let Some(extra) = extra {
        let object = value.as_object_mut().expect("schema object");
        for (key, item) in extra.as_object().expect("extra object") {
            object.insert(key.clone(), item.clone());
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::{Account, AuthMethod, ImapSecurity, SmtpSecurity};
    use crate::config::AccountsConfig;
    use std::collections::HashMap;

    fn account() -> Account {
        Account {
            email: "user@example.com".to_string(),
            password: "super-secret".to_string(),
            imap_host: None,
            imap_port: None,
            imap_security: None::<ImapSecurity>,
            smtp_host: None,
            smtp_port: None,
            smtp_security: Some(SmtpSecurity::None),
            aliases: None,
            enabled: true,
            auth: AuthMethod::Password,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_token_file: None,
        }
    }

    #[tokio::test]
    async fn mark_messages_injects_mark_and_still_requires_a_uid() {
        let mut accounts = HashMap::new();
        accounts.insert("box".to_string(), account());
        let mut registry = ToolRegistry::new();
        register(&mut registry, Arc::new(AccountsConfig { accounts }));
        let err = registry
            .call("mark_messages", json!({"account": "box", "flag": "seen"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("uid"), "{err}");
        assert!(!err.contains("super-secret"), "{err}");
        assert!(!err.contains("Unsupported"), "{err}");
    }
}
