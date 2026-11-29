use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::models::{Account, ImapSecurity, SmtpSecurity};
use crate::config::AccountsConfig;
use crate::email::imap_client::{ImapClient, MessageFilter};
use crate::tools::messages::MessagesTool;
use crate::tools::Tool;

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn env_port(name: &str, default: u16) -> u16 {
    env_or(name, &default.to_string())
        .parse()
        .unwrap_or(default)
}

/// GreenMail поднимается только когда `MCP_MAIL_IT=1`.
/// Порты по умолчанию — открытые SMTP 3025 и IMAP 3143.
#[tokio::test]
async fn greenmail_send_is_listed_by_imap() {
    if std::env::var("MCP_MAIL_IT").ok().as_deref() != Some("1") {
        return;
    }

    let host = env_or("MCP_MAIL_SMTP_HOST", "127.0.0.1");
    let imap_host = env_or("MCP_MAIL_IMAP_HOST", &host);
    let email = env_or("MCP_MAIL_IT_EMAIL", "user@example.com");
    let password = env_or("MCP_MAIL_IT_PASSWORD", "secret");
    let account = Account {
        email: email.clone(),
        password,
        imap_host: Some(imap_host),
        imap_port: Some(env_port("MCP_MAIL_IMAP_PORT", 3143)),
        imap_security: Some(ImapSecurity::None),
        smtp_host: Some(host),
        smtp_port: Some(env_port("MCP_MAIL_SMTP_PORT", 3025)),
        smtp_security: Some(SmtpSecurity::None),
        aliases: None,
        enabled: true,
        auth: crate::config::AuthMethod::Password,
        oauth_client_id: None,
        oauth_client_secret: None,
        oauth_token_file: None,
    };

    let subject = format!("mcp-mail-{}", std::process::id());
    let mut accounts = HashMap::new();
    accounts.insert("it".to_string(), account.clone());
    let tool = MessagesTool::new(Arc::new(AccountsConfig { accounts }));
    let sent = tool
        .call(json!({
            "action": "send",
            "account": "it",
            "to": email,
            "subject": subject,
            "body": "greenmail"
        }))
        .await
        .expect("SMTP send");
    assert_eq!(sent["sent"], true);
    assert_eq!(sent["subject"], subject);
    assert!(sent.get("body").is_none());
    let rendered = sent.to_string();
    assert!(!rendered.contains(&account.password));

    let client = ImapClient::new(account);
    let mut found = false;
    for _ in 0..20 {
        let page = client
            .list_messages(MessageFilter {
                folder: "INBOX".to_string(),
                subject: Some(subject.clone()),
                limit: 10,
                ..MessageFilter::default()
            })
            .await
            .expect("IMAP search");
        let messages = page.messages;
        if messages.iter().any(|message| message["subject"] == subject) {
            found = true;
            let uid = messages
                .iter()
                .find(|message| message["subject"] == subject)
                .and_then(|message| message["uid"].as_u64())
                .expect("uid") as u32;
            assert_eq!(
                messages
                    .iter()
                    .find(|message| message["subject"] == subject)
                    .unwrap()["seen"],
                false
            );
            tool.call(json!({
                "action": "mark",
                "account": "it",
                "uid": uid,
                "flag": "seen"
            }))
            .await
            .expect("mark seen");
            let unseen = client
                .list_messages(MessageFilter {
                    folder: "INBOX".to_string(),
                    subject: Some(subject.clone()),
                    unseen: true,
                    limit: 10,
                    ..MessageFilter::default()
                })
                .await
                .expect("unseen search")
                .messages;
            assert!(
                !unseen.iter().any(|message| message["subject"] == subject),
                "seen message still matched UNSEEN"
            );
            tool.call(json!({
                "action": "delete",
                "account": "it",
                "uid": uid,
                "permanent": true
            }))
            .await
            .expect("permanent delete");
            let after = client
                .list_messages(MessageFilter {
                    folder: "INBOX".to_string(),
                    subject: Some(subject.clone()),
                    limit: 10,
                    ..MessageFilter::default()
                })
                .await
                .expect("search after delete")
                .messages;
            assert!(
                !after.iter().any(|message| message["subject"] == subject),
                "deleted message still matched the subject"
            );
            let unseen_after = client
                .list_messages(MessageFilter {
                    folder: "INBOX".to_string(),
                    subject: Some(subject.clone()),
                    unseen: true,
                    limit: 10,
                    ..MessageFilter::default()
                })
                .await
                .expect("unseen search after delete")
                .messages;
            assert!(
                !unseen_after
                    .iter()
                    .any(|message| message["subject"] == subject),
                "deleted message still matched UNSEEN"
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(found, "sent message was not visible in INBOX");
}

#[tokio::test]
async fn greenmail_covers_send_search_folders_and_accounts() {
    if std::env::var("MCP_MAIL_IT").ok().as_deref() != Some("1") {
        return;
    }
    let account = it_account();
    let mut accounts = HashMap::new();
    accounts.insert("it".to_string(), account.clone());
    let config = Arc::new(AccountsConfig { accounts });
    let messages = MessagesTool::new(config.clone());
    let folders = crate::tools::FoldersTool::new(config.clone());
    let accounts_tool = crate::tools::AccountsTool::new(config.clone());
    let attachments = crate::tools::AttachmentsTool::new(config);
    let client = ImapClient::new(account.clone());

    for name in ["Sent", "Drafts", "Archive", "Junk", "Trash"] {
        let _ = folders
            .call(json!({"action": "create", "account": "it", "name": name}))
            .await;
    }

    let stamp = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let subject = format!("features-{stamp}");
    let file = std::env::temp_dir().join(format!("mcp-mail-{stamp}.txt"));
    std::fs::write(&file, b"attachment-body").unwrap();
    let extra = std::env::temp_dir().join(format!("mcp-mail-extra-{stamp}.txt"));
    std::fs::write(&extra, b"extra-note").unwrap();

    let sent = messages
        .call(json!({
            "action": "send",
            "account": "it",
            "to": [account.email],
            "cc": "copy@example.com",
            "subject": subject,
            "body": "greenmail body",
            "attachments": [file.to_string_lossy()],
            "save_sent": true
        }))
        .await
        .expect("send");
    assert_eq!(sent["sent"], true);
    assert_eq!(sent["saved_sent"], true);
    assert_eq!(sent["cc"][0], "copy@example.com");
    assert!(!sent.to_string().contains(&account.password));

    let inbox_uid = wait_uid(&client, "INBOX", &subject).await;
    let sent_uid = wait_uid(&client, "Sent", &subject).await;
    assert_ne!(inbox_uid, 0);
    assert_ne!(sent_uid, 0);
    let listed = attachments
        .call(json!({"action": "list", "account": "it", "uid": inbox_uid}))
        .await
        .unwrap();
    assert_eq!(
        listed["attachments"][0]["filename"],
        format!("mcp-mail-{stamp}.txt")
    );

    let draft = messages
        .call(json!({
            "action": "draft",
            "account": "it",
            "to": account.email,
            "subject": format!("draft-{stamp}"),
            "body": "later"
        }))
        .await
        .unwrap();
    assert_eq!(draft["draft"], true);
    assert_eq!(draft["folder"], "Drafts");
    let draft_uid = draft["uid"].as_u64().expect("draft uid");
    let updated = messages
        .call(json!({
            "action": "update_draft",
            "account": "it",
            "uid": draft_uid,
            "body": "revised draft"
        }))
        .await
        .unwrap();
    assert_eq!(updated["draft"], true);
    let updated_uid = updated["uid"].as_u64().expect("updated draft uid");
    assert_ne!(updated_uid, draft_uid);
    let revised = messages
        .call(json!({
            "action": "get",
            "account": "it",
            "folder": "Drafts",
            "uid": updated_uid
        }))
        .await
        .unwrap();
    assert!(revised["body"].as_str().unwrap().contains("revised draft"));
    assert!(revised["subject"].as_str().unwrap().contains("draft-"));
    let sent_draft = messages
        .call(json!({
            "action": "send_draft",
            "account": "it",
            "uid": updated_uid,
            "save_sent": false
        }))
        .await
        .unwrap();
    assert_eq!(sent_draft["sent"], true);
    assert_eq!(sent_draft["saved_sent"], false);
    let sent_draft_uid = wait_uid(&client, "INBOX", &format!("draft-{stamp}")).await;
    assert_ne!(sent_draft_uid, 0);

    let forwarded = messages
        .call(json!({
            "action": "forward",
            "account": "it",
            "uid": inbox_uid,
            "to": account.email,
            "body": "see attached",
            "attachments": [extra.to_string_lossy()]
        }))
        .await
        .unwrap();
    assert_eq!(forwarded["sent"], true);
    let fwd_uid = wait_uid(&client, "INBOX", &format!("Fwd: {subject}")).await;
    let fwd_files = attachments
        .call(json!({"action": "list", "account": "it", "uid": fwd_uid}))
        .await
        .unwrap();
    assert!(fwd_files["attachments"][0]["filename"]
        .as_str()
        .unwrap()
        .ends_with(".txt"));
    assert!(fwd_files["attachments"][0]["size"].as_u64().unwrap() >= 16);
    assert!(fwd_files["attachments"].as_array().unwrap().len() >= 2);

    let replied = messages
        .call(json!({
            "action": "reply",
            "account": "it",
            "uid": inbox_uid,
            "body": "thanks",
            "reply_all": true,
            "quote": true,
            "attachments": [file.to_string_lossy()]
        }))
        .await
        .unwrap();
    assert_eq!(replied["answered"], true);
    assert_eq!(replied["saved_sent"], true);
    assert_eq!(replied["cc"][0], "copy@example.com");
    let reply_uid = wait_uid(&client, "INBOX", &format!("Re: {subject}")).await;
    let reply = messages
        .call(json!({"action": "get", "account": "it", "uid": reply_uid}))
        .await
        .unwrap();
    assert!(reply["body"].as_str().unwrap().contains("> greenmail body"));
    let reply_files = attachments
        .call(json!({"action": "list", "account": "it", "uid": reply_uid}))
        .await
        .unwrap();
    assert!(reply_files["attachments"][0]["filename"]
        .as_str()
        .unwrap()
        .ends_with(".txt"));
    let original = messages
        .call(json!({"action": "get", "account": "it", "uid": inbox_uid}))
        .await
        .unwrap();
    assert_eq!(original["answered"], true);

    let thread = messages
        .call(json!({"action": "thread", "account": "it", "uid": inbox_uid}))
        .await
        .unwrap();
    assert!(thread["messages"].as_array().unwrap().len() >= 2);

    let save_dir = std::env::temp_dir().join(format!("mcp-mail-raw-{stamp}"));
    let raw = messages
        .call(json!({
            "action": "raw",
            "account": "it",
            "uid": inbox_uid,
            "save_dir": save_dir
        }))
        .await
        .unwrap();
    assert!(raw["headers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|header| header["name"] == "Subject"));
    assert!(std::path::Path::new(raw["path"].as_str().unwrap()).is_file());

    let page = messages
        .call(json!({
            "action": "list",
            "account": "it",
            "subject": subject,
            "from": account.email,
            "body": "greenmail",
            "limit": 1,
            "offset": 0
        }))
        .await
        .unwrap();
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    let snippet = page["messages"][0]["snippet"].as_str().unwrap();
    assert!(
        snippet.contains("greenmail"),
        "snippet={snippet:?} message={}",
        page["messages"][0]
    );
    assert!(page["total"].as_u64().unwrap() >= 1);
    let copied = messages
        .call(json!({
            "action": "copy",
            "account": "it",
            "uid": inbox_uid,
            "to_folder": "Archive"
        }))
        .await
        .unwrap();
    assert_eq!(copied["folder"], "Archive");
    let archive_uid = wait_uid(&client, "Archive", &subject).await;
    assert_ne!(archive_uid, 0);
    let still_there = messages
        .call(json!({"action": "get", "account": "it", "uid": inbox_uid}))
        .await
        .unwrap();
    assert_eq!(still_there["uid"].as_u64(), Some(u64::from(inbox_uid)));
    let older = messages
        .call(json!({
            "action": "list",
            "account": "it",
            "subject": subject,
            "before": "2000-01-01"
        }))
        .await
        .unwrap();
    assert_eq!(older["total"], 0);

    let second = messages
        .call(json!({
            "action": "send",
            "account": "it",
            "to": account.email,
            "subject": format!("bulk-{stamp}"),
            "body": "one",
            "save_sent": false
        }))
        .await
        .unwrap();
    assert_eq!(second["saved_sent"], false);
    messages
        .call(json!({
            "action": "send",
            "account": "it",
            "to": account.email,
            "subject": format!("bulk-{stamp}"),
            "body": "two",
            "save_sent": false
        }))
        .await
        .unwrap();
    let first_uid = wait_uid(&client, "INBOX", &format!("bulk-{stamp}")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let both = client
        .list_messages(MessageFilter {
            folder: "INBOX".to_string(),
            subject: Some(format!("bulk-{stamp}")),
            limit: 10,
            ..MessageFilter::default()
        })
        .await
        .unwrap();
    let uids: Vec<u64> = both
        .messages
        .iter()
        .map(|message| message["uid"].as_u64().unwrap())
        .collect();
    assert!(uids.len() >= 2);
    messages
        .call(json!({
            "action": "mark",
            "account": "it",
            "uids": uids,
            "flag": "seen",
            "keyword": "$Work"
        }))
        .await
        .unwrap();
    let box_name = format!("box-{stamp}");
    folders
        .call(json!({"action": "create", "account": "it", "name": box_name}))
        .await
        .unwrap();
    messages
        .call(json!({
            "action": "move",
            "account": "it",
            "uids": uids,
            "to_folder": box_name
        }))
        .await
        .unwrap();
    let moved = client
        .list_messages(MessageFilter {
            folder: box_name.clone(),
            limit: 10,
            ..MessageFilter::default()
        })
        .await
        .unwrap();
    assert!(moved.total >= 2);
    let moved_uids: Vec<u64> = moved
        .messages
        .iter()
        .map(|message| message["uid"].as_u64().unwrap())
        .collect();
    messages
        .call(json!({
            "action": "delete",
            "account": "it",
            "folder": box_name,
            "uids": moved_uids,
            "permanent": true
        }))
        .await
        .unwrap();

    messages
        .call(json!({"action": "archive", "account": "it", "uid": reply_uid}))
        .await
        .unwrap();
    messages
        .call(json!({"action": "spam", "account": "it", "uid": fwd_uid}))
        .await
        .unwrap();
    assert!(messages
        .call(json!({"action": "mark", "account": "it", "uid": inbox_uid, "labels_add": ["Work"]}))
        .await
        .is_err());

    let renamed = format!("renamed-{stamp}");
    folders
        .call(json!({"action": "rename", "account": "it", "name": box_name, "new_name": renamed}))
        .await
        .unwrap();
    let status = folders
        .call(json!({"action": "status", "account": "it", "folder": "INBOX"}))
        .await
        .unwrap();
    assert!(status["folders"][0]["messages"].as_u64().is_some());
    let removed = folders
        .call(json!({"action": "delete", "account": "it", "name": renamed}))
        .await;
    if let Err(err) = &removed {
        assert!(
            err.to_string().contains("Connection"),
            "unexpected delete error: {err}"
        );
    }
    assert!(folders
        .call(json!({"action": "delete", "account": "it", "name": "Trash"}))
        .await
        .is_err());

    let checked = accounts_tool
        .call(json!({"action": "test", "account": "it"}))
        .await
        .unwrap();
    assert_eq!(checked["imap"]["ok"], true);
    assert_eq!(checked["smtp"]["ok"], true);
    assert!(!checked.to_string().contains(&account.password));
    let _ = first_uid;
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_file(extra);
}

fn it_account() -> crate::config::models::Account {
    let host = env_or("MCP_MAIL_SMTP_HOST", "127.0.0.1");
    let imap_host = env_or("MCP_MAIL_IMAP_HOST", &host);
    crate::config::models::Account {
        email: env_or("MCP_MAIL_IT_EMAIL", "user@example.com"),
        password: env_or("MCP_MAIL_IT_PASSWORD", "secret"),
        imap_host: Some(imap_host),
        imap_port: Some(env_port("MCP_MAIL_IMAP_PORT", 3143)),
        imap_security: Some(ImapSecurity::None),
        smtp_host: Some(host),
        smtp_port: Some(env_port("MCP_MAIL_SMTP_PORT", 3025)),
        smtp_security: Some(SmtpSecurity::None),
        aliases: None,
        enabled: true,
        auth: crate::config::AuthMethod::Password,
        oauth_client_id: None,
        oauth_client_secret: None,
        oauth_token_file: None,
    }
}

async fn wait_uid(client: &ImapClient, folder: &str, subject: &str) -> u32 {
    for _ in 0..20 {
        if let Ok(page) = client
            .list_messages(MessageFilter {
                folder: folder.to_string(),
                subject: Some(subject.to_string()),
                limit: 10,
                ..MessageFilter::default()
            })
            .await
        {
            if let Some(uid) = page.messages.iter().find_map(|message| {
                if message["subject"] == subject {
                    message["uid"].as_u64()
                } else {
                    None
                }
            }) {
                return uid as u32;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("message {subject} was not visible in {folder}");
}
