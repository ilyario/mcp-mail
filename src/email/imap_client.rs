use anyhow::{anyhow, Context, Result};
use imap::types::Flag;
use imap::{ClientBuilder, ConnectionMode, TlsKind};
use imap_proto::UidSetMember;
use rustls_connector::rustls::{ClientConfig, RootCertStore};
use rustls_connector::RustlsConnector;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use crate::auth::{secret_for, AuthSecret, Xoauth2};
use crate::config::models::{Account, ImapSecurity};
use crate::email::message_text::{self, MessageView};
use crate::email::mime_attachments;

pub struct ImapClient {
    account_id: String,
    account: Account,
    secret: AuthSecret,
}

pub struct MessageFilter {
    pub folder: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub cc: Option<String>,
    pub subject: Option<String>,
    pub body: Option<String>,
    pub text: Option<String>,
    pub since: Option<String>,
    pub before: Option<String>,
    pub unseen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub larger: Option<u64>,
    pub smaller: Option<u64>,
    pub gmail_raw: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for MessageFilter {
    fn default() -> Self {
        Self {
            folder: "INBOX".to_string(),
            from: None,
            to: None,
            cc: None,
            subject: None,
            body: None,
            text: None,
            since: None,
            before: None,
            unseen: false,
            flagged: false,
            answered: false,
            larger: None,
            smaller: None,
            gmail_raw: None,
            limit: 20,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessagePage {
    pub messages: Vec<Value>,
    pub total: usize,
    pub folders: Vec<String>,
    pub errors: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagChange {
    Seen,
    Unseen,
    Flagged,
    Unflagged,
    Answered,
    Unanswered,
    Keyword { name: String, add: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedMessage {
    pub uid: u32,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub view: MessageView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailboxRole {
    Sent,
    Drafts,
    Archive,
    Junk,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedMailbox {
    pub name: String,
    pub delimiter: Option<String>,
    pub role: Option<MailboxRole>,
    pub selectable: bool,
}

impl ImapClient {
    #[allow(dead_code)]
    pub fn new(account: Account) -> Self {
        let secret = AuthSecret::Password(account.password.clone());
        Self {
            account_id: account.email.clone(),
            account,
            secret,
        }
    }

    pub async fn open(account_id: &str, account: Account) -> Result<Self> {
        let secret = secret_for(account_id, &account).await?;
        Ok(Self {
            account_id: account_id.to_string(),
            account,
            secret,
        })
    }

    pub async fn check_login(&self) -> Result<()> {
        let client = self.clone_state();
        tokio::task::spawn_blocking(move || {
            with_session(&client, |_| Ok(()))?;
            Ok(())
        })
        .await
        .context("IMAP task panicked")?
    }

    pub async fn list_folders(&self) -> Result<Vec<ListedMailbox>> {
        let client = self.clone_state();
        tokio::task::spawn_blocking(move || list_folders_sync(&client))
            .await
            .context("IMAP task panicked")?
    }

    pub async fn list_messages(&self, filter: MessageFilter) -> Result<MessagePage> {
        self.blocking(move |client| list_messages_sync(client, &filter))
            .await
    }

    pub async fn list_attachments(&self, folder: &str, uid: u32) -> Result<Vec<Value>> {
        let folder = folder.to_string();
        self.blocking(move |client| list_attachments_sync(client, &folder, uid))
            .await
    }

    pub async fn get_message(&self, folder: &str, uid: u32) -> Result<FetchedMessage> {
        let folder = folder.to_string();
        self.blocking(move |client| get_message_sync(client, &folder, uid))
            .await
    }

    pub async fn raw_message(&self, folder: &str, uid: u32) -> Result<Vec<u8>> {
        let folder = folder.to_string();
        self.blocking(move |client| fetch_message(client, &folder, uid))
            .await
    }

    pub async fn set_flags(&self, folder: &str, uids: &str, change: FlagChange) -> Result<Value> {
        let folder = folder.to_string();
        let uids = uids.to_string();
        self.blocking(move |client| set_flag_sync(client, &folder, &uids, change))
            .await
    }

    pub async fn gmail_labels(
        &self,
        folder: &str,
        uids: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<Value> {
        let folder = folder.to_string();
        let uids = uids.to_string();
        let add = add.to_vec();
        let remove = remove.to_vec();
        self.blocking(move |client| gmail_labels_sync(client, &folder, &uids, &add, &remove))
            .await
    }

    pub async fn move_messages(&self, folder: &str, uids: &str, to_folder: &str) -> Result<Value> {
        let folder = folder.to_string();
        let uids = uids.to_string();
        let to_folder = to_folder.to_string();
        self.blocking(move |client| move_message_sync(client, &folder, &uids, &to_folder))
            .await
    }

    pub async fn copy_messages(&self, folder: &str, uids: &str, to_folder: &str) -> Result<Value> {
        let folder = folder.to_string();
        let uids = uids.to_string();
        let to_folder = to_folder.to_string();
        self.blocking(move |client| copy_message_sync(client, &folder, &uids, &to_folder))
            .await
    }

    pub async fn delete_messages(
        &self,
        folder: &str,
        uids: &str,
        permanent: bool,
    ) -> Result<Value> {
        let folder = folder.to_string();
        let uids = uids.to_string();
        self.blocking(move |client| delete_message_sync(client, &folder, &uids, permanent))
            .await
    }

    pub async fn archive(&self, folder: &str, uids: &str) -> Result<Value> {
        let folder = folder.to_string();
        let uids = uids.to_string();
        self.blocking(move |client| archive_sync(client, &folder, &uids))
            .await
    }

    pub async fn spam(&self, folder: &str, uids: &str) -> Result<Value> {
        let folder = folder.to_string();
        let uids = uids.to_string();
        self.blocking(move |client| spam_sync(client, &folder, &uids))
            .await
    }

    pub async fn append_message(
        &self,
        folder: &str,
        bytes: Vec<u8>,
        seen: bool,
        draft: bool,
    ) -> Result<Option<u32>> {
        let folder = folder.to_string();
        self.blocking(move |client| append_sync(client, &folder, &bytes, seen, draft))
            .await
    }

    pub async fn thread(&self, folder: &str, uid: u32) -> Result<Value> {
        let folder = folder.to_string();
        self.blocking(move |client| thread_sync(client, &folder, uid))
            .await
    }

    pub async fn create_folder(&self, name: &str) -> Result<Value> {
        let name = name.to_string();
        self.blocking(move |client| create_folder_sync(client, &name))
            .await
    }

    pub async fn rename_folder(&self, name: &str, new_name: &str) -> Result<Value> {
        let name = name.to_string();
        let new_name = new_name.to_string();
        self.blocking(move |client| rename_folder_sync(client, &name, &new_name))
            .await
    }

    pub async fn delete_folder(&self, name: &str) -> Result<Value> {
        let name = name.to_string();
        self.blocking(move |client| delete_folder_sync(client, &name))
            .await
    }

    pub async fn folder_status(&self, folder: Option<String>) -> Result<Value> {
        self.blocking(move |client| status_sync(client, folder.as_deref()))
            .await
    }

    pub async fn download_attachments(
        &self,
        folder: &str,
        uid: u32,
        save_dir: &Path,
        filename: Option<&str>,
    ) -> Result<Value> {
        let folder = folder.to_string();
        let save_dir = save_dir.to_path_buf();
        let filename = filename.map(str::to_string);
        self.blocking(move |client| {
            download_attachments_sync(client, &folder, uid, &save_dir, filename.as_deref())
        })
        .await
    }

    fn clone_state(&self) -> ImapClient {
        ImapClient {
            account_id: self.account_id.clone(),
            account: self.account.clone(),
            secret: self.secret.clone(),
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        body: impl FnOnce(&ImapClient) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let client = self.clone_state();
        tokio::task::spawn_blocking(move || body(&client))
            .await
            .context("IMAP task panicked")?
    }
}

/// `ssl` / `tls` — implicit TLS. Порт 993 без явного режима — тоже implicit TLS.
pub fn imap_connection_mode(security: Option<&ImapSecurity>, port: u16) -> ConnectionMode {
    match security {
        Some(ImapSecurity::Ssl | ImapSecurity::Tls) => ConnectionMode::Tls,
        Some(ImapSecurity::Starttls) => ConnectionMode::StartTls,
        Some(ImapSecurity::None) => ConnectionMode::Plaintext,
        None if port == 993 => ConnectionMode::Tls,
        None => ConnectionMode::StartTls,
    }
}

pub fn parse_flag_change(value: &str) -> Result<FlagChange> {
    match value {
        "seen" => Ok(FlagChange::Seen),
        "unseen" => Ok(FlagChange::Unseen),
        "flagged" => Ok(FlagChange::Flagged),
        "unflagged" => Ok(FlagChange::Unflagged),
        "answered" => Ok(FlagChange::Answered),
        "unanswered" => Ok(FlagChange::Unanswered),
        _ => Err(anyhow!(
            "flag must be seen, unseen, flagged, unflagged, answered, or unanswered"
        )),
    }
}

pub fn store_query(change: &FlagChange) -> Result<String> {
    let query = match change {
        FlagChange::Seen => "+FLAGS (\\Seen)".to_string(),
        FlagChange::Unseen => "-FLAGS (\\Seen)".to_string(),
        FlagChange::Flagged => "+FLAGS (\\Flagged)".to_string(),
        FlagChange::Unflagged => "-FLAGS (\\Flagged)".to_string(),
        FlagChange::Answered => "+FLAGS (\\Answered)".to_string(),
        FlagChange::Unanswered => "-FLAGS (\\Answered)".to_string(),
        FlagChange::Keyword { name, add } => {
            if !keyword_ok(name) {
                return Err(anyhow!("keyword must be an IMAP atom"));
            }
            let sign = if *add { "+" } else { "-" };
            format!("{sign}FLAGS ({name})")
        }
    };
    Ok(query)
}

fn flag_label(change: &FlagChange) -> String {
    match change {
        FlagChange::Seen => "seen".to_string(),
        FlagChange::Unseen => "unseen".to_string(),
        FlagChange::Flagged => "flagged".to_string(),
        FlagChange::Unflagged => "unflagged".to_string(),
        FlagChange::Answered => "answered".to_string(),
        FlagChange::Unanswered => "unanswered".to_string(),
        FlagChange::Keyword { name, add } => {
            if *add {
                format!("keyword:{name}")
            } else {
                format!("unkeyword:{name}")
            }
        }
    }
}

fn keyword_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('\\')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '$' | '_' | '.'))
}

pub fn role_name(role: MailboxRole) -> &'static str {
    match role {
        MailboxRole::Sent => "sent",
        MailboxRole::Drafts => "drafts",
        MailboxRole::Archive => "archive",
        MailboxRole::Junk => "junk",
        MailboxRole::Trash => "trash",
    }
}

pub fn attribute_role(attr: &impl std::fmt::Debug) -> Option<MailboxRole> {
    match format!("{attr:?}").as_str() {
        "Sent" => Some(MailboxRole::Sent),
        "Drafts" => Some(MailboxRole::Drafts),
        "Archive" => Some(MailboxRole::Archive),
        "Junk" => Some(MailboxRole::Junk),
        "Trash" => Some(MailboxRole::Trash),
        _ => None,
    }
}

pub fn choose_special_folder(role: MailboxRole, folders: &[ListedMailbox]) -> Option<String> {
    if let Some(folder) = folders.iter().find(|folder| folder.role == Some(role)) {
        return Some(folder.name.clone());
    }
    let names: &[&str] = match role {
        MailboxRole::Sent => &["Sent", "Sent Items", "Sent Messages", "[Gmail]/Sent Mail"],
        MailboxRole::Drafts => &["Drafts", "Draft", "[Gmail]/Drafts"],
        MailboxRole::Archive => &["Archive", "Archives", "[Gmail]/All Mail"],
        MailboxRole::Junk => &["Junk", "Spam", "Junk E-mail", "[Gmail]/Spam"],
        MailboxRole::Trash => &["Trash", "Deleted", "Deleted Items", "[Gmail]/Trash"],
    };
    folders
        .iter()
        .find(|folder| {
            names
                .iter()
                .any(|name| folder.name.eq_ignore_ascii_case(name))
        })
        .map(|folder| folder.name.clone())
}

pub fn slice_page<T>(sorted_asc: &[T], limit: usize, offset: usize) -> &[T] {
    let end = sorted_asc.len().saturating_sub(offset);
    let start = end.saturating_sub(limit);
    &sorted_asc[start..end]
}

pub fn thread_query(message_id: &str, references: &str, in_reply_to: &str) -> Result<String> {
    let mut ids = Vec::new();
    for header in [message_id, references, in_reply_to] {
        for id in message_text::message_ids(header) {
            if !ids.iter().any(|existing: &String| existing == &id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return Err(anyhow!("Message has no Message-ID"));
    }
    ids.truncate(20);
    let mut keys = Vec::new();
    for id in &ids {
        let quoted = quote_imap(id);
        keys.push(format!("HEADER Message-ID {quoted}"));
        keys.push(format!("HEADER References {quoted}"));
        keys.push(format!("HEADER In-Reply-To {quoted}"));
    }
    Ok(or_search_keys(&keys))
}

fn or_search_keys(keys: &[String]) -> String {
    match keys {
        [] => "ALL".to_string(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("OR {first} {}", or_search_keys(rest)),
    }
}

pub fn build_imap_search(filter: &MessageFilter, allow_gmail_raw: bool) -> Result<String> {
    let mut criteria = Vec::new();
    let mut texts = Vec::new();
    if filter.unseen {
        criteria.push("UNSEEN".to_string());
    }
    if filter.flagged {
        criteria.push("FLAGGED".to_string());
    }
    if filter.answered {
        criteria.push("ANSWERED".to_string());
    }
    push_text(&mut criteria, &mut texts, "FROM", filter.from.as_deref());
    push_text(&mut criteria, &mut texts, "TO", filter.to.as_deref());
    push_text(&mut criteria, &mut texts, "CC", filter.cc.as_deref());
    push_text(
        &mut criteria,
        &mut texts,
        "SUBJECT",
        filter.subject.as_deref(),
    );
    push_text(&mut criteria, &mut texts, "BODY", filter.body.as_deref());
    push_text(&mut criteria, &mut texts, "TEXT", filter.text.as_deref());
    if let Some(since) = filter.since.as_deref() {
        criteria.push(format!("SINCE {}", imap_date(since, "since")?));
    }
    if let Some(before) = filter.before.as_deref() {
        criteria.push(format!("BEFORE {}", imap_date(before, "before")?));
    }
    if let Some(larger) = filter.larger {
        criteria.push(format!("LARGER {larger}"));
    }
    if let Some(smaller) = filter.smaller {
        criteria.push(format!("SMALLER {smaller}"));
    }
    if let Some(raw) = filter
        .gmail_raw
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !allow_gmail_raw {
            return Err(anyhow!("gmail_raw is only supported for Gmail"));
        }
        texts.push(raw.to_string());
        criteria.push(format!("X-GM-RAW {}", quote_imap(raw)));
    }
    if criteria.is_empty() {
        return Ok("ALL".to_string());
    }
    if texts.iter().any(|value| !value.is_ascii()) {
        Ok(format!("CHARSET UTF-8 {}", criteria.join(" ")))
    } else {
        Ok(criteria.join(" "))
    }
}

fn push_text(criteria: &mut Vec<String>, texts: &mut Vec<String>, key: &str, value: Option<&str>) {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    texts.push(value.to_string());
    criteria.push(format!("{key} {}", quote_imap(value)));
}

fn quote_imap(value: &str) -> String {
    let mut escaped = String::new();
    for ch in value.chars() {
        if ch == '\n' || ch == '\r' || ch == '\0' {
            continue;
        }
        if ch == '\\' || ch == '"' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    format!("\"{escaped}\"")
}

fn imap_date(value: &str, name: &str) -> Result<String> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(anyhow!("{name} must be YYYY-MM-DD"));
    }
    let year: i32 = value[0..4]
        .parse()
        .map_err(|_| anyhow!("{name} must be YYYY-MM-DD"))?;
    let month: u32 = value[5..7]
        .parse()
        .map_err(|_| anyhow!("{name} must be YYYY-MM-DD"))?;
    let day: u32 = value[8..10]
        .parse()
        .map_err(|_| anyhow!("{name} must be YYYY-MM-DD"))?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(anyhow!("{name} must be YYYY-MM-DD"));
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    Ok(format!("{day:02}-{}-{year}", MONTHS[(month - 1) as usize]))
}

fn redact(client: &ImapClient, err: impl std::fmt::Display) -> String {
    let mut extra = vec![client.account.password.clone()];
    if let Some(secret) = &client.account.oauth_client_secret {
        extra.push(secret.clone());
    }
    client.secret.redact(&extra, err.to_string())
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TlsProfile {
    Default,
    Tls12,
}

impl TlsProfile {
    fn label(self) -> &'static str {
        match self {
            TlsProfile::Default => "default",
            TlsProfile::Tls12 => "tls12",
        }
    }
}

enum AttemptError {
    Transient(String),
    Fatal(String),
}

#[derive(Debug)]
struct AttemptRecord {
    profile: TlsProfile,
    addr: SocketAddr,
    error: String,
}

#[derive(Debug)]
enum ConnectFailure {
    Fatal {
        profile: TlsProfile,
        addr: SocketAddr,
        error: String,
        prior: Vec<AttemptRecord>,
    },
    Exhausted(Vec<AttemptRecord>),
}

fn order_socket_addrs(mut addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    addrs.sort_by_key(|addr| if addr.is_ipv4() { 0 } else { 1 });
    addrs
}

fn is_transient_connect_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof
            | ErrorKind::BrokenPipe
            | ErrorKind::TimedOut
            | ErrorKind::ConnectionRefused
    )
}

#[cfg(test)]
fn dial_in_order(addrs: &[SocketAddr], timeout: Duration) -> io::Result<TcpStream> {
    let mut errors = Vec::new();
    for addr in addrs {
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(err) if is_transient_connect_error(&err) => {
                errors.push(format!("{addr}: {err}"));
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        ErrorKind::ConnectionRefused,
        if errors.is_empty() {
            "no addresses".to_string()
        } else {
            errors.join("; ")
        },
    ))
}

fn first_tls_success<T, F>(addrs: &[SocketAddr], mut attempt: F) -> Result<T, ConnectFailure>
where
    F: FnMut(TlsProfile, SocketAddr) -> Result<T, AttemptError>,
{
    let mut prior = Vec::new();
    for profile in [TlsProfile::Default, TlsProfile::Tls12] {
        for addr in addrs {
            match attempt(profile, *addr) {
                Ok(value) => return Ok(value),
                Err(AttemptError::Transient(error)) => {
                    prior.push(AttemptRecord {
                        profile,
                        addr: *addr,
                        error,
                    });
                }
                Err(AttemptError::Fatal(error)) => {
                    return Err(ConnectFailure::Fatal {
                        profile,
                        addr: *addr,
                        error,
                        prior,
                    });
                }
            }
        }
    }
    Err(ConnectFailure::Exhausted(prior))
}

fn format_attempt(record: &AttemptRecord) -> String {
    format!(
        "{} ({}): {}",
        record.addr,
        record.profile.label(),
        record.error
    )
}

fn format_connect_failure(host: &str, port: u16, failure: &ConnectFailure) -> String {
    let detail = match failure {
        ConnectFailure::Fatal {
            profile,
            addr,
            error,
            prior,
        } => {
            let mut parts: Vec<String> = prior.iter().map(format_attempt).collect();
            parts.push(format!("{addr} ({}): {error}", profile.label()));
            parts.join("; ")
        }
        ConnectFailure::Exhausted(attempts) => {
            if attempts.is_empty() {
                "no addresses".to_string()
            } else {
                attempts
                    .iter()
                    .map(format_attempt)
                    .collect::<Vec<_>>()
                    .join("; ")
            }
        }
    };
    format!("Failed to connect to {host}:{port}: {detail}")
}

fn native_root_store() -> io::Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    for cert in rustls_connector::rustls_native_certs::load_native_certs()? {
        let _ = store.add(cert);
    }
    Ok(store)
}

fn tls_connector(profile: TlsProfile, roots: RootCertStore) -> RustlsConnector {
    let config = match profile {
        TlsProfile::Default => ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
        TlsProfile::Tls12 => ClientConfig::builder_with_protocol_versions(&[
            &rustls_connector::rustls::version::TLS12,
        ])
        .with_root_certificates(roots)
        .with_no_client_auth(),
    };
    config.into()
}

fn imap_error_transient(err: &imap::Error) -> bool {
    match err {
        imap::Error::Io(io_err) => is_transient_connect_error(io_err),
        imap::Error::RustlsHandshake(rustls_connector::HandshakeError::Failure(io_err)) => {
            is_transient_connect_error(io_err)
        }
        imap::Error::ConnectionLost => true,
        _ => false,
    }
}

fn dial_and_handshake(
    host: &str,
    addr: SocketAddr,
    connector: &RustlsConnector,
) -> Result<imap::Client<imap::Connection>, AttemptError> {
    let tcp = match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(err) if is_transient_connect_error(&err) => {
            return Err(AttemptError::Transient(err.to_string()));
        }
        Err(err) => return Err(AttemptError::Fatal(err.to_string())),
    };
    let tls = match connector.connect(host, tcp) {
        Ok(stream) => stream,
        Err(rustls_connector::HandshakeError::Failure(err)) if is_transient_connect_error(&err) => {
            return Err(AttemptError::Transient(format!("IO error: {err}")));
        }
        Err(err) => return Err(AttemptError::Fatal(err.to_string())),
    };
    let mut client = imap::Client::new(Box::new(tls) as imap::Connection);
    match client.read_greeting() {
        Ok(_) => Ok(client),
        Err(err) if imap_error_transient(&err) => Err(AttemptError::Transient(err.to_string())),
        Err(err) => Err(AttemptError::Fatal(err.to_string())),
    }
}

fn resolve_imap_addrs(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let addrs = order_socket_addrs(
        (host, port)
            .to_socket_addrs()
            .map_err(|err| anyhow!("Failed to connect to {host}:{port}: {err}"))?
            .collect(),
    );
    if addrs.is_empty() {
        return Err(anyhow!("Failed to connect to {host}:{port}: no addresses"));
    }
    Ok(addrs)
}

fn connect_implicit_tls(host: &str, port: u16) -> Result<imap::Client<imap::Connection>> {
    let addrs = resolve_imap_addrs(host, port)?;
    let roots =
        native_root_store().map_err(|err| anyhow!("Failed to connect to {host}:{port}: {err}"))?;
    let default_tls = tls_connector(TlsProfile::Default, roots.clone());
    let tls12 = tls_connector(TlsProfile::Tls12, roots);
    match first_tls_success(&addrs, |profile, addr| {
        let connector = match profile {
            TlsProfile::Default => &default_tls,
            TlsProfile::Tls12 => &tls12,
        };
        dial_and_handshake(host, addr, connector)
    }) {
        Ok(client) => Ok(client),
        Err(failure) => Err(anyhow!("{}", format_connect_failure(host, port, &failure))),
    }
}

fn connect(client: &ImapClient) -> Result<imap::Session<imap::Connection>> {
    let account = &client.account;
    let host = account
        .imap_host
        .as_deref()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| anyhow!("IMAP host not configured"))?;
    let port = account.imap_port.unwrap_or(993);
    let mode = imap_connection_mode(account.imap_security.as_ref(), port);
    let connection = if mode == ConnectionMode::Tls {
        connect_implicit_tls(host, port).map_err(|err| anyhow!("{}", redact(client, err)))?
    } else {
        ClientBuilder::new(host, port)
            .tls_kind(TlsKind::Rust)
            .mode(mode)
            .connect()
            .map_err(|err| {
                anyhow!(
                    "Failed to connect to {host}:{port}: {}",
                    redact(client, err)
                )
            })?
    };
    match &client.secret {
        AuthSecret::Password(password) => connection
            .login(&account.email, password)
            .map_err(|(err, _client)| anyhow!("Failed to authenticate: {}", redact(client, err))),
        AuthSecret::AccessToken(token) => {
            let auth = Xoauth2 {
                user: &account.email,
                token,
            };
            connection
                .authenticate("XOAUTH2", &auth)
                .map_err(|(err, _client)| {
                    anyhow!("Failed to authenticate: {}", redact(client, err))
                })
        }
    }
}

fn with_session<T>(
    client: &ImapClient,
    body: impl FnOnce(&mut imap::Session<imap::Connection>) -> Result<T>,
) -> Result<T> {
    let mut session = connect(client)?;
    let outcome = body(&mut session);
    if let Err(err) = session.logout() {
        tracing::warn!("IMAP logout failed: {}", redact(client, err));
    }
    outcome
}

fn list_mailboxes(
    client: &ImapClient,
    session: &mut imap::Session<imap::Connection>,
) -> Result<Vec<ListedMailbox>> {
    let folders = session
        .list(None, Some("*"))
        .map_err(|err| anyhow!("Failed to list folders: {}", redact(client, err)))?;
    Ok(folders
        .iter()
        .map(|folder| {
            let role = folder.attributes().iter().find_map(attribute_role);
            ListedMailbox {
                name: folder.name().to_string(),
                delimiter: folder.delimiter().map(str::to_string),
                role,
                selectable: !folder.attributes().iter().any(is_noselect),
            }
        })
        .collect())
}

fn list_folders_sync(client: &ImapClient) -> Result<Vec<ListedMailbox>> {
    with_session(client, |session| list_mailboxes(client, session))
}

fn list_messages_sync(client: &ImapClient, filter: &MessageFilter) -> Result<MessagePage> {
    let allow_gmail = crate::config::uses_gmail(&client.account);
    let query = build_imap_search(filter, allow_gmail)?;
    if filter.folder == "*" {
        return list_incoming_sync(client, filter, &query);
    }
    with_session(client, |session| {
        select_folder(client, session, &filter.folder)?;
        let uids = session
            .uid_search(&query)
            .map_err(|err| anyhow!("Failed to search messages: {}", redact(client, err)))?;
        let mut sorted: Vec<u32> = uids.into_iter().collect();
        sorted.sort_unstable();
        let total = sorted.len();
        let page = slice_page(&sorted, filter.limit, filter.offset);
        let messages = fetch_summaries(client, session, page)?;
        Ok(MessagePage {
            messages,
            total,
            folders: Vec::new(),
            errors: Vec::new(),
        })
    })
}

struct DatedHit {
    folder: String,
    uid: u32,
    date: i64,
}

fn list_incoming_sync(
    client: &ImapClient,
    filter: &MessageFilter,
    query: &str,
) -> Result<MessagePage> {
    with_session(client, |session| {
        let mailboxes = list_mailboxes(client, session)?;
        let names = incoming_folders(&mailboxes);
        let mut searched = Vec::new();
        let mut errors = Vec::new();
        let mut pending = Vec::new();
        for name in names {
            match search_folder_uids(client, session, &name, query) {
                Ok(uids) => {
                    searched.push(name.clone());
                    if !uids.is_empty() {
                        pending.push((name, uids));
                    }
                }
                Err(err) => errors.push(json!({ "folder": name, "error": err.to_string() })),
            }
        }
        let mut hits = Vec::new();
        for (name, uids) in pending {
            let dates = match fetch_internal_dates(client, session, &name, &uids) {
                Ok(dates) => dates,
                Err(err) => {
                    errors.push(json!({ "folder": name, "error": err.to_string() }));
                    HashMap::new()
                }
            };
            for uid in uids {
                let date = dates.get(&uid).copied().unwrap_or(0);
                hits.push(DatedHit {
                    folder: name.clone(),
                    uid,
                    date,
                });
            }
        }
        hits.sort_by(|left, right| {
            left.date
                .cmp(&right.date)
                .then(left.uid.cmp(&right.uid))
                .then(left.folder.cmp(&right.folder))
        });
        let total = hits.len();
        let page = slice_page(&hits, filter.limit, filter.offset);
        let messages = fetch_page_summaries(client, session, page, &mut errors)?;
        Ok(MessagePage {
            messages,
            total,
            folders: searched,
            errors,
        })
    })
}

fn search_folder_uids(
    client: &ImapClient,
    session: &mut imap::Session<imap::Connection>,
    folder: &str,
    query: &str,
) -> Result<Vec<u32>> {
    select_folder(client, session, folder)?;
    let uids = session
        .uid_search(query)
        .map_err(|err| anyhow!("Failed to search messages: {}", redact(client, err)))?;
    let mut sorted: Vec<u32> = uids.into_iter().collect();
    sorted.sort_unstable();
    Ok(sorted)
}

fn fetch_internal_dates(
    client: &ImapClient,
    session: &mut imap::Session<imap::Connection>,
    folder: &str,
    uids: &[u32],
) -> Result<HashMap<u32, i64>> {
    select_folder(client, session, folder)?;
    let mut dates = HashMap::new();
    for chunk in uids.chunks(200) {
        let set = chunk
            .iter()
            .map(|uid| uid.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let fetches = session
            .uid_fetch(set, "(UID INTERNALDATE)")
            .map_err(|err| anyhow!("Failed to read message dates: {}", redact(client, err)))?;
        for fetch in fetches.iter() {
            let Some(uid) = fetch.uid else {
                continue;
            };
            if let Some(date) = fetch.internal_date() {
                dates.insert(uid, date.timestamp());
            }
        }
    }
    Ok(dates)
}

fn fetch_page_summaries(
    client: &ImapClient,
    session: &mut imap::Session<imap::Connection>,
    page: &[DatedHit],
    errors: &mut Vec<Value>,
) -> Result<Vec<Value>> {
    let mut order: Vec<(String, Vec<u32>)> = Vec::new();
    for hit in page {
        if let Some((_, uids)) = order
            .iter_mut()
            .find(|(folder, _)| folder.eq_ignore_ascii_case(&hit.folder))
        {
            uids.push(hit.uid);
        } else {
            order.push((hit.folder.clone(), vec![hit.uid]));
        }
    }
    let mut fetched = HashMap::new();
    for (folder, uids) in order {
        match select_and_summarize(client, session, &folder, &uids) {
            Ok(messages) => {
                for message in messages {
                    let uid = message["uid"].as_u64().unwrap_or(0) as u32;
                    fetched.insert((folder.clone(), uid), message);
                }
            }
            Err(err) => errors.push(json!({ "folder": folder, "error": err.to_string() })),
        }
    }
    Ok(page
        .iter()
        .filter_map(|hit| fetched.get(&(hit.folder.clone(), hit.uid)).cloned())
        .collect())
}

fn select_and_summarize(
    client: &ImapClient,
    session: &mut imap::Session<imap::Connection>,
    folder: &str,
    uids: &[u32],
) -> Result<Vec<Value>> {
    select_folder(client, session, folder)?;
    let mut messages = fetch_summaries(client, session, uids)?;
    for message in &mut messages {
        message["folder"] = json!(folder);
    }
    Ok(messages)
}

fn fetch_summaries(
    client: &ImapClient,
    session: &mut imap::Session<imap::Connection>,
    uids: &[u32],
) -> Result<Vec<Value>> {
    if uids.is_empty() {
        return Ok(Vec::new());
    }
    let set = uids
        .iter()
        .map(|uid| uid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    if let Ok(fetches) = session.uid_fetch(set, "(UID FLAGS BODY.PEEK[HEADER] BODY.PEEK[1])") {
        let mut by_uid = HashMap::new();
        for fetch in fetches.iter() {
            let Some(uid) = fetch.uid else {
                continue;
            };
            by_uid.insert(uid, summary_json(client, uid, fetch)?);
        }
        if by_uid.len() == uids.len() {
            return Ok(uids
                .iter()
                .filter_map(|uid| by_uid.get(uid).cloned())
                .collect());
        }
    }
    let mut messages = Vec::new();
    for uid in uids {
        let fetches = session
            .uid_fetch(uid.to_string(), "(FLAGS BODY.PEEK[HEADER] BODY.PEEK[1])")
            .map_err(|err| anyhow!("Failed to fetch messages: {}", redact(client, err)))?;
        let mut summary = None;
        for fetch in fetches.iter() {
            summary = Some(summary_json(client, *uid, fetch)?);
        }
        if let Some(summary) = summary {
            messages.push(summary);
        }
    }
    Ok(messages)
}

fn summary_json(client: &ImapClient, uid: u32, fetch: &imap::types::Fetch<'_>) -> Result<Value> {
    let (seen, flagged, answered) = flag_bits(fetch.flags());
    let fields = fetch
        .header()
        .map(message_text::fields_from_header_bytes)
        .transpose()
        .map_err(|err| anyhow!("{}", redact(client, err)))?
        .unwrap_or_else(empty_fields);
    let snippet = fetch
        .section(&imap_proto::types::SectionPath::Part(vec![1], None))
        .or_else(|| fetch.text())
        .map(|text| message_text::snippet_from_bytes(snippet_prefix(text)))
        .unwrap_or_default();
    Ok(json!({
        "uid": uid,
        "from": fields.from,
        "subject": fields.subject,
        "date": fields.date,
        "message_id": fields.message_id,
        "seen": seen,
        "flagged": flagged,
        "answered": answered,
        "snippet": snippet,
    }))
}

fn snippet_prefix(text: &[u8]) -> &[u8] {
    let mut end = text.len().min(1024);
    while end > 0 && end < text.len() && text[end] & 0b1100_0000 == 0b1000_0000 {
        end -= 1;
    }
    &text[..end]
}

fn empty_fields() -> message_text::HeaderFields {
    message_text::fields_from_header_bytes(b"\r\n").unwrap_or_else(|_| message_text::HeaderFields {
        from: String::new(),
        to: String::new(),
        cc: String::new(),
        reply_to: String::new(),
        subject: String::new(),
        date: String::new(),
        message_id: String::new(),
        in_reply_to: String::new(),
        references: String::new(),
        list_unsubscribe: String::new(),
        list_unsubscribe_post: String::new(),
    })
}

fn flag_bits(flags: &[Flag<'_>]) -> (bool, bool, bool) {
    let mut seen = false;
    let mut flagged = false;
    let mut answered = false;
    for flag in flags {
        match flag {
            Flag::Seen => seen = true,
            Flag::Flagged => flagged = true,
            Flag::Answered => answered = true,
            _ => {}
        }
    }
    (seen, flagged, answered)
}

fn select_folder(
    client: &ImapClient,
    session: &mut imap::Session<imap::Connection>,
    folder: &str,
) -> Result<()> {
    session
        .select(folder)
        .map_err(|err| anyhow!("Folder not found: {folder}: {}", redact(client, err)))?;
    Ok(())
}

fn get_message_sync(client: &ImapClient, folder: &str, uid: u32) -> Result<FetchedMessage> {
    with_session(client, |session| {
        select_folder(client, session, folder)?;
        let fetches = session
            .uid_fetch(uid.to_string(), "(FLAGS BODY.PEEK[])")
            .map_err(|err| anyhow!("Failed to fetch message UID {uid}: {}", redact(client, err)))?;
        let mut raw = None;
        let mut seen = false;
        let mut flagged = false;
        let mut answered = false;
        for fetch in fetches.iter() {
            let (fetch_seen, fetch_flagged, fetch_answered) = flag_bits(fetch.flags());
            seen |= fetch_seen;
            flagged |= fetch_flagged;
            answered |= fetch_answered;
            if let Some(body) = fetch.body() {
                raw = Some(body.to_vec());
            }
        }
        let raw = raw.ok_or_else(|| anyhow!("Message not found"))?;
        let view = message_text::parse_message_view(&raw)?;
        Ok(FetchedMessage {
            uid,
            seen,
            flagged,
            answered,
            view,
        })
    })
}

fn set_flag_sync(
    client: &ImapClient,
    folder: &str,
    uids: &str,
    change: FlagChange,
) -> Result<Value> {
    let query = store_query(&change)?;
    let label = flag_label(&change);
    with_session(client, |session| {
        select_folder(client, session, folder)?;
        session
            .uid_store(uids, &query)
            .map_err(|err| anyhow!("Failed to update flags: {}", redact(client, err)))?;
        Ok(json!({
            "uids": uids,
            "folder": folder,
            "flag": label,
        }))
    })
}

fn gmail_labels_sync(
    client: &ImapClient,
    folder: &str,
    uids: &str,
    add: &[String],
    remove: &[String],
) -> Result<Value> {
    if !crate::config::uses_gmail(&client.account) {
        return Err(anyhow!("Gmail labels are only supported for Gmail"));
    }
    with_session(client, |session| {
        select_folder(client, session, folder)?;
        if !add.is_empty() {
            session
                .uid_store(uids, gmail_label_query(true, add)?)
                .map_err(|err| anyhow!("Failed to add Gmail labels: {}", redact(client, err)))?;
        }
        if !remove.is_empty() {
            session
                .uid_store(uids, gmail_label_query(false, remove)?)
                .map_err(|err| anyhow!("Failed to remove Gmail labels: {}", redact(client, err)))?;
        }
        Ok(json!({
            "uids": uids,
            "folder": folder,
            "labels_add": add,
            "labels_remove": remove,
        }))
    })
}

pub fn gmail_label_query(add: bool, labels: &[String]) -> Result<String> {
    if labels.is_empty() {
        return Err(anyhow!("labels must not be empty"));
    }
    let mut parts = Vec::new();
    for label in labels {
        if label
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '(' | ')'))
        {
            return Err(anyhow!("Invalid Gmail label"));
        }
        parts.push(quote_imap(label));
    }
    let sign = if add { "+" } else { "-" };
    Ok(format!("{sign}X-GM-LABELS ({})", parts.join(" ")))
}

fn move_message_sync(
    client: &ImapClient,
    folder: &str,
    uids: &str,
    to_folder: &str,
) -> Result<Value> {
    let to_folder = to_folder.trim();
    if to_folder.is_empty() {
        return Err(anyhow!("Missing 'to_folder' parameter"));
    }
    with_session(client, |session| {
        select_folder(client, session, folder)?;
        session
            .uid_mv(uids, to_folder)
            .map_err(|err| anyhow!("Failed to move message: {}", redact(client, err)))?;
        Ok(json!({
            "uids": uids,
            "from_folder": folder,
            "folder": to_folder,
        }))
    })
}

fn copy_message_sync(
    client: &ImapClient,
    folder: &str,
    uids: &str,
    to_folder: &str,
) -> Result<Value> {
    let to_folder = to_folder.trim();
    if to_folder.is_empty() {
        return Err(anyhow!("Missing 'to_folder' parameter"));
    }
    with_session(client, |session| {
        select_folder(client, session, folder)?;
        session
            .uid_copy(uids, to_folder)
            .map_err(|err| anyhow!("Failed to copy message: {}", redact(client, err)))?;
        Ok(json!({
            "uids": uids,
            "from_folder": folder,
            "folder": to_folder,
        }))
    })
}

fn delete_message_sync(
    client: &ImapClient,
    folder: &str,
    uids: &str,
    permanent: bool,
) -> Result<Value> {
    with_session(client, |session| {
        if permanent {
            select_folder(client, session, folder)?;
            session
                .uid_store(uids, "+FLAGS (\\Deleted)")
                .map_err(|err| anyhow!("Failed to delete message: {}", redact(client, err)))?;
            session
                .uid_expunge(uids)
                .map_err(|err| anyhow!("Failed to expunge message: {}", redact(client, err)))?;
            return Ok(json!({
                "uids": uids,
                "deleted": true,
                "permanent": true,
                "folder": folder,
            }));
        }
        let listed = list_mailboxes(client, session)?;
        let trash = choose_special_folder(MailboxRole::Trash, &listed)
            .ok_or_else(|| anyhow!("Trash folder not found"))?;
        if trash.eq_ignore_ascii_case(folder) {
            return Err(anyhow!(
                "Message is already in {trash}; set permanent to expunge it"
            ));
        }
        select_folder(client, session, folder)?;
        session
            .uid_mv(uids, &trash)
            .map_err(|err| anyhow!("Failed to move message to trash: {}", redact(client, err)))?;
        Ok(json!({
            "uids": uids,
            "deleted": true,
            "permanent": false,
            "folder": trash,
        }))
    })
}

fn archive_sync(client: &ImapClient, folder: &str, uids: &str) -> Result<Value> {
    if crate::config::uses_gmail(&client.account) {
        return gmail_labels_sync(client, folder, uids, &[], &["\\Inbox".to_string()]);
    }
    let target = special_folder(client, MailboxRole::Archive)?;
    move_message_sync(client, folder, uids, &target)
}

fn spam_sync(client: &ImapClient, folder: &str, uids: &str) -> Result<Value> {
    let target = special_folder(client, MailboxRole::Junk)?;
    move_message_sync(client, folder, uids, &target)
}

fn special_folder(client: &ImapClient, role: MailboxRole) -> Result<String> {
    with_session(client, |session| {
        let listed = list_mailboxes(client, session)?;
        choose_special_folder(role, &listed)
            .ok_or_else(|| anyhow!("Folder for {} was not found", role_name(role)))
    })
}

fn append_sync(
    client: &ImapClient,
    folder: &str,
    bytes: &[u8],
    seen: bool,
    draft: bool,
) -> Result<Option<u32>> {
    with_session(client, |session| {
        let mut command = session.append(folder, bytes);
        if seen {
            command.flag(Flag::Seen);
        }
        if draft {
            command.flag(Flag::Draft);
        }
        let appended = command
            .finish()
            .map_err(|err| anyhow!("Failed to append message: {}", redact(client, err)))?;
        Ok(first_appended_uid(&appended))
    })
}

fn first_appended_uid(appended: &imap::types::Appended) -> Option<u32> {
    let member = appended.uids.as_ref()?.first()?;
    match member {
        UidSetMember::Uid(uid) => Some(*uid),
        UidSetMember::UidRange(range) => Some(*range.start()),
    }
}

pub fn thread_folders(current: &str, folders: &[ListedMailbox]) -> Vec<String> {
    let mut names = vec![current.to_string()];
    if let Some(sent) = choose_special_folder(MailboxRole::Sent, folders) {
        push_folder(&mut names, &sent);
    }
    if let Some(all_mail) = folders.iter().find(|folder| is_all_mail(folder)) {
        push_folder(&mut names, &all_mail.name);
        return names;
    }
    for folder in folders {
        push_folder(&mut names, &folder.name);
    }
    names
}

fn push_folder(names: &mut Vec<String>, name: &str) {
    if names
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(name))
    {
        return;
    }
    names.push(name.to_string());
}

fn is_all_mail(folder: &ListedMailbox) -> bool {
    if folder.name.eq_ignore_ascii_case("[Gmail]/All Mail") {
        return true;
    }
    folder.role == Some(MailboxRole::Archive)
        && folder.name.to_ascii_lowercase().contains("all mail")
}

fn is_noselect(attr: &impl std::fmt::Debug) -> bool {
    format!("{attr:?}") == "NoSelect"
}

/// `*` searches mail that arrives: INBOX and user folders. Sent, Drafts, Trash,
/// Spam, and Archive stay out. Gmail All Mail already contains those labels, so
/// the search is All Mail plus Spam.
pub fn incoming_folders(folders: &[ListedMailbox]) -> Vec<String> {
    if let Some(all_mail) = folders
        .iter()
        .find(|folder| folder.selectable && is_all_mail(folder))
    {
        let mut names = vec![all_mail.name.clone()];
        let selectable = folders
            .iter()
            .filter(|folder| folder.selectable)
            .cloned()
            .collect::<Vec<_>>();
        if let Some(spam) = choose_special_folder(MailboxRole::Junk, &selectable) {
            push_folder(&mut names, &spam);
        }
        return names;
    }
    let mut names = Vec::new();
    for folder in folders.iter().filter(|folder| folder.selectable) {
        if is_incoming_excluded(folder) {
            continue;
        }
        push_folder(&mut names, &folder.name);
    }
    names
}

fn is_incoming_excluded(folder: &ListedMailbox) -> bool {
    matches!(
        folder.role,
        Some(
            MailboxRole::Sent
                | MailboxRole::Drafts
                | MailboxRole::Archive
                | MailboxRole::Junk
                | MailboxRole::Trash
        )
    ) || is_known_special(&folder.name)
}

pub fn dedupe_thread_messages(current_folder: &str, messages: Vec<Value>) -> Vec<Value> {
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut kept = Vec::new();
    for message in messages {
        let id = message_text::normalize_message_id(message["message_id"].as_str().unwrap_or(""));
        if id.is_empty() || id == "<>" {
            kept.push(message);
            continue;
        }
        let folder = message["folder"].as_str().unwrap_or("").to_string();
        if let Some(index) = index_by_id.get(&id).copied() {
            let existing = kept[index]["folder"].as_str().unwrap_or("");
            if !existing.eq_ignore_ascii_case(current_folder)
                && folder.eq_ignore_ascii_case(current_folder)
            {
                kept[index] = message;
            }
            continue;
        }
        index_by_id.insert(id, kept.len());
        kept.push(message);
    }
    kept
}

fn thread_sync(client: &ImapClient, folder: &str, uid: u32) -> Result<Value> {
    let fetched = get_message_sync(client, folder, uid)?;
    let query = thread_query(
        &fetched.view.headers.message_id,
        &fetched.view.headers.references,
        &fetched.view.headers.in_reply_to,
    )?;
    let listed = list_folders_sync(client)?;
    let mut messages = Vec::new();
    for name in thread_folders(folder, &listed) {
        messages.extend(search_folder(client, &name, &query)?);
    }
    let mut messages = dedupe_thread_messages(folder, messages);
    messages.sort_by(|left, right| {
        date_key(left["date"].as_str().unwrap_or(""))
            .cmp(&date_key(right["date"].as_str().unwrap_or("")))
    });
    Ok(json!({ "messages": messages }))
}

fn search_folder(client: &ImapClient, folder: &str, query: &str) -> Result<Vec<Value>> {
    with_session(client, |session| {
        if session.select(folder).is_err() {
            return Ok(Vec::new());
        }
        let uids = session
            .uid_search(query)
            .map_err(|err| anyhow!("Failed to search messages: {}", redact(client, err)))?;
        let mut sorted: Vec<u32> = uids.into_iter().collect();
        sorted.sort_unstable();
        let mut messages = fetch_summaries(client, session, &sorted)?;
        for message in &mut messages {
            message["folder"] = json!(folder);
        }
        Ok(messages)
    })
}

fn date_key(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc2822(value)
        .map(|date| date.timestamp())
        .unwrap_or(0)
}

fn validate_folder_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.contains('\n') || name.contains('\r') || name.contains('"') {
        return Err(anyhow!("Invalid folder name"));
    }
    Ok(name)
}

fn create_folder_sync(client: &ImapClient, name: &str) -> Result<Value> {
    let name = validate_folder_name(name)?.to_string();
    with_session(client, |session| {
        session
            .create(&name)
            .map_err(|err| anyhow!("Failed to create folder: {}", redact(client, err)))?;
        Ok(json!({ "folder": name, "created": true }))
    })
}

fn rename_folder_sync(client: &ImapClient, name: &str, new_name: &str) -> Result<Value> {
    let name = validate_folder_name(name)?.to_string();
    let new_name = validate_folder_name(new_name)?.to_string();
    with_session(client, |session| {
        session
            .rename(&name, &new_name)
            .map_err(|err| anyhow!("Failed to rename folder: {}", redact(client, err)))?;
        Ok(json!({ "folder": new_name, "renamed": true }))
    })
}

fn delete_folder_sync(client: &ImapClient, name: &str) -> Result<Value> {
    let name = validate_folder_name(name)?.to_string();
    let deleted = with_session(client, |session| {
        let listed = list_mailboxes(client, session)?;
        if listed.iter().any(|folder| {
            folder.name.eq_ignore_ascii_case(&name) && folder.role.is_some()
                || choose_special_folder(MailboxRole::Trash, &listed).as_deref()
                    == Some(folder.name.as_str())
                    && folder.name.eq_ignore_ascii_case(&name)
                || is_known_special(&folder.name) && folder.name.eq_ignore_ascii_case(&name)
        }) {
            return Err(anyhow!("Refusing to delete a special-use folder"));
        }
        session
            .delete(&name)
            .map_err(|err| anyhow!("Failed to delete folder: {}", redact(client, err)))?;
        Ok(json!({ "folder": name, "deleted": true }))
    });
    match deleted {
        Ok(value) => Ok(value),
        Err(err) if err.to_string().contains("Connection") => {
            let listed = list_folders_sync(client)?;
            if listed
                .iter()
                .any(|folder| folder.name.eq_ignore_ascii_case(&name))
            {
                Err(err)
            } else {
                Ok(json!({ "folder": name, "deleted": true }))
            }
        }
        Err(err) => Err(err),
    }
}

fn is_known_special(name: &str) -> bool {
    [
        MailboxRole::Sent,
        MailboxRole::Drafts,
        MailboxRole::Archive,
        MailboxRole::Junk,
        MailboxRole::Trash,
    ]
    .into_iter()
    .any(|role| {
        choose_special_folder(
            role,
            &[ListedMailbox {
                name: name.to_string(),
                delimiter: None,
                role: None,
                selectable: true,
            }],
        )
        .is_some()
    })
}

fn status_sync(client: &ImapClient, folder: Option<&str>) -> Result<Value> {
    with_session(client, |session| {
        let names = if let Some(folder) = folder {
            vec![folder.to_string()]
        } else {
            list_mailboxes(client, session)?
                .into_iter()
                .map(|folder| folder.name)
                .collect()
        };
        let mut folders = Vec::new();
        for name in names {
            let status = session
                .status(&name, "(MESSAGES UNSEEN UIDNEXT)")
                .map_err(|err| anyhow!("Failed to read folder status: {}", redact(client, err)))?;
            folders.push(json!({
                "name": name,
                "messages": status.exists,
                "unseen": status.unseen.unwrap_or(0),
                "uid_next": status.uid_next,
            }));
        }
        Ok(json!({ "folders": folders }))
    })
}

fn fetch_message(client: &ImapClient, folder: &str, uid: u32) -> Result<Vec<u8>> {
    with_session(client, |session| {
        select_folder(client, session, folder)?;
        let fetches = session
            .uid_fetch(uid.to_string(), "(BODY.PEEK[])")
            .map_err(|err| anyhow!("Failed to fetch message UID {uid}: {}", redact(client, err)))?;
        for fetch in fetches.iter() {
            if let Some(body) = fetch.body() {
                return Ok(body.to_vec());
            }
        }
        Err(anyhow!("Message not found"))
    })
}

fn list_attachments_sync(client: &ImapClient, folder: &str, uid: u32) -> Result<Vec<Value>> {
    let raw = fetch_message(client, folder, uid)?;
    let extracted = mime_attachments::extract_attachments(&raw)?;
    Ok(extracted
        .iter()
        .map(|part| {
            json!({
                "filename": mime_attachments::sanitize_filename(&part.filename),
                "content_type": part.content_type,
                "size": part.bytes.len(),
            })
        })
        .collect())
}

fn download_attachments_sync(
    client: &ImapClient,
    folder: &str,
    uid: u32,
    save_dir: &Path,
    filename: Option<&str>,
) -> Result<Value> {
    let raw = fetch_message(client, folder, uid)?;
    mime_attachments::save_message_attachments(&raw, save_dir, uid, filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_and_port_993_select_implicit_tls() {
        assert_eq!(
            imap_connection_mode(Some(&ImapSecurity::Ssl), 993),
            ConnectionMode::Tls
        );
        assert_eq!(
            imap_connection_mode(Some(&ImapSecurity::Tls), 143),
            ConnectionMode::Tls
        );
        assert_eq!(
            imap_connection_mode(Some(&ImapSecurity::Starttls), 143),
            ConnectionMode::StartTls
        );
        assert_eq!(
            imap_connection_mode(Some(&ImapSecurity::None), 143),
            ConnectionMode::Plaintext
        );
        assert_eq!(imap_connection_mode(None, 993), ConnectionMode::Tls);
    }

    #[test]
    fn search_uses_since_from_and_subject() {
        let mut filter = MessageFilter {
            from: Some("lab@example.com".to_string()),
            subject: Some("blood".to_string()),
            since: Some("2026-11-28".to_string()),
            ..MessageFilter::default()
        };
        assert_eq!(
            build_imap_search(&filter, false).unwrap(),
            "FROM \"lab@example.com\" SUBJECT \"blood\" SINCE 28-Nov-2026"
        );
        assert_eq!(
            build_imap_search(&MessageFilter::default(), false).unwrap(),
            "ALL"
        );
        filter = MessageFilter {
            unseen: true,
            ..MessageFilter::default()
        };
        assert_eq!(build_imap_search(&filter, false).unwrap(), "UNSEEN");
        filter = MessageFilter {
            from: Some("a@b.c".to_string()),
            unseen: true,
            to: Some("me@example.com".to_string()),
            before: Some("2026-12-01".to_string()),
            flagged: true,
            larger: Some(1000),
            offset: 20,
            limit: 5,
            ..MessageFilter::default()
        };
        assert_eq!(
            build_imap_search(&filter, false).unwrap(),
            "UNSEEN FLAGGED FROM \"a@b.c\" TO \"me@example.com\" BEFORE 01-Dec-2026 LARGER 1000"
        );
        let uids = [1, 2, 3, 4, 5];
        assert_eq!(slice_page(&uids, 2, 1), &[3, 4]);
        assert!(build_imap_search(
            &MessageFilter {
                gmail_raw: Some("is:unread".to_string()),
                ..MessageFilter::default()
            },
            false
        )
        .is_err());
        assert!(build_imap_search(
            &MessageFilter {
                since: Some("28-11-2026".to_string()),
                ..MessageFilter::default()
            },
            false
        )
        .is_err());
        assert_eq!(
            thread_query("<abc@example.com>", "<old@example.com>", "").unwrap(),
            "OR HEADER Message-ID \"<abc@example.com>\" OR HEADER References \"<abc@example.com>\" OR HEADER In-Reply-To \"<abc@example.com>\" OR HEADER Message-ID \"<old@example.com>\" OR HEADER References \"<old@example.com>\" HEADER In-Reply-To \"<old@example.com>\""
        );
    }

    #[test]
    fn store_query_and_trash_folder_follow_the_flag_and_special_use() {
        assert_eq!(store_query(&FlagChange::Seen).unwrap(), "+FLAGS (\\Seen)");
        assert_eq!(store_query(&FlagChange::Unseen).unwrap(), "-FLAGS (\\Seen)");
        assert_eq!(
            store_query(&FlagChange::Flagged).unwrap(),
            "+FLAGS (\\Flagged)"
        );
        assert_eq!(
            store_query(&FlagChange::Answered).unwrap(),
            "+FLAGS (\\Answered)"
        );
        assert_eq!(
            store_query(&FlagChange::Keyword {
                name: "$Work".to_string(),
                add: true
            })
            .unwrap(),
            "+FLAGS ($Work)"
        );
        assert!(store_query(&FlagChange::Keyword {
            name: "bad flag".to_string(),
            add: true
        })
        .is_err());
        assert_eq!(parse_flag_change("seen").unwrap(), FlagChange::Seen);
        assert!(parse_flag_change("deleted").is_err());
        assert_eq!(
            gmail_label_query(false, &["\\Inbox".to_string()]).unwrap(),
            "-X-GM-LABELS (\"\\\\Inbox\")"
        );

        let folders = vec![
            ListedMailbox {
                name: "Trash".to_string(),
                delimiter: Some("/".to_string()),
                role: None,
                selectable: true,
            },
            ListedMailbox {
                name: "Deleted Items".to_string(),
                delimiter: None,
                role: Some(MailboxRole::Trash),
                selectable: true,
            },
        ];
        assert_eq!(
            choose_special_folder(MailboxRole::Trash, &folders).as_deref(),
            Some("Deleted Items")
        );
        assert_eq!(
            choose_special_folder(
                MailboxRole::Trash,
                &[ListedMailbox {
                    name: "[Gmail]/Trash".to_string(),
                    delimiter: None,
                    role: None,
                    selectable: true,
                }]
            )
            .as_deref(),
            Some("[Gmail]/Trash")
        );
        assert_eq!(
            choose_special_folder(
                MailboxRole::Sent,
                &[ListedMailbox {
                    name: "Sent".to_string(),
                    delimiter: None,
                    role: None,
                    selectable: true,
                }]
            )
            .as_deref(),
            Some("Sent")
        );
        let mailboxes = vec![
            ListedMailbox {
                name: "INBOX".to_string(),
                delimiter: None,
                role: None,
                selectable: true,
            },
            ListedMailbox {
                name: "Sent".to_string(),
                delimiter: None,
                role: Some(MailboxRole::Sent),
                selectable: true,
            },
            ListedMailbox {
                name: "[Gmail]/All Mail".to_string(),
                delimiter: Some("/".to_string()),
                role: Some(MailboxRole::Archive),
                selectable: true,
            },
            ListedMailbox {
                name: "Work".to_string(),
                delimiter: None,
                role: None,
                selectable: true,
            },
        ];
        assert_eq!(
            thread_folders("INBOX", &mailboxes),
            vec![
                "INBOX".to_string(),
                "Sent".to_string(),
                "[Gmail]/All Mail".to_string()
            ]
        );
        let plain = vec![
            ListedMailbox {
                name: "INBOX".to_string(),
                delimiter: None,
                role: None,
                selectable: true,
            },
            ListedMailbox {
                name: "Archive".to_string(),
                delimiter: None,
                role: Some(MailboxRole::Archive),
                selectable: true,
            },
            ListedMailbox {
                name: "Work".to_string(),
                delimiter: None,
                role: None,
                selectable: true,
            },
        ];
        assert_eq!(
            thread_folders("Work", &plain),
            vec![
                "Work".to_string(),
                "INBOX".to_string(),
                "Archive".to_string()
            ]
        );
        let duplicate = dedupe_thread_messages(
            "INBOX",
            vec![
                json!({"message_id": "<a@b>", "folder": "Sent", "uid": 1}),
                json!({"message_id": "<a@b>", "folder": "INBOX", "uid": 2}),
                json!({"message_id": "", "folder": "INBOX", "uid": 3}),
            ],
        );
        assert_eq!(snippet_prefix("ё".repeat(600).as_bytes()).len(), 1024);
        let mut cut = vec![b'a'; 1023];
        cut.extend_from_slice("ё".as_bytes());
        assert_eq!(snippet_prefix(&cut).len(), 1023);
        assert_eq!(duplicate.len(), 2);
        assert_eq!(duplicate[0]["uid"], 2);
        assert_eq!(duplicate[1]["uid"], 3);
        assert!(choose_special_folder(
            MailboxRole::Trash,
            &[ListedMailbox {
                name: "INBOX".to_string(),
                delimiter: None,
                role: None,
                selectable: true,
            }]
        )
        .is_none());
    }

    #[test]
    fn incoming_folders_cover_user_mail_and_gmail_without_duplicates() {
        let gmail = vec![
            mailbox("INBOX", None, true),
            mailbox("[Gmail]", None, false),
            mailbox("[Gmail]/All Mail", None, true),
            mailbox("[Gmail]/Spam", Some(MailboxRole::Junk), true),
            mailbox("[Gmail]/Sent Mail", Some(MailboxRole::Sent), true),
            mailbox("Work", None, true),
        ];
        assert_eq!(
            incoming_folders(&gmail),
            vec!["[Gmail]/All Mail".to_string(), "[Gmail]/Spam".to_string()]
        );

        let plain = vec![
            mailbox("INBOX", None, true),
            mailbox("Work", None, true),
            mailbox("Sent", Some(MailboxRole::Sent), true),
            mailbox("Drafts", None, true),
            mailbox("Trash", None, true),
            mailbox("Spam", None, true),
            mailbox("Archive", Some(MailboxRole::Archive), true),
            mailbox("Parent", None, false),
        ];
        assert_eq!(
            incoming_folders(&plain),
            vec!["INBOX".to_string(), "Work".to_string()]
        );
    }

    fn mailbox(name: &str, role: Option<MailboxRole>, selectable: bool) -> ListedMailbox {
        ListedMailbox {
            name: name.to_string(),
            delimiter: None,
            role,
            selectable,
        }
    }

    #[test]
    fn auth_errors_do_not_keep_the_password() {
        let account = Account {
            email: "user@yandex.ru".to_string(),
            password: "app-secret".to_string(),
            imap_host: None,
            imap_port: None,
            imap_security: None,
            smtp_host: None,
            smtp_port: None,
            smtp_security: None,
            aliases: None,
            enabled: true,
            auth: crate::config::AuthMethod::Password,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_token_file: None,
        };
        let text = redact(&ImapClient::new(account), "login failed for app-secret");
        assert!(!text.contains("app-secret"));
        assert!(text.contains("***"));
    }

    #[test]
    fn ipv4_addresses_come_first() {
        let v6: std::net::SocketAddr = "[2001:db8::1]:993".parse().unwrap();
        let v4: std::net::SocketAddr = "192.0.2.1:993".parse().unwrap();
        assert_eq!(order_socket_addrs(vec![v6, v4]), vec![v4, v6]);
    }

    #[test]
    fn tls_fallback_retries_reset_then_uses_tls12() {
        let first: std::net::SocketAddr = "192.0.2.1:993".parse().unwrap();
        let second: std::net::SocketAddr = "192.0.2.2:993".parse().unwrap();
        let mut calls = Vec::new();
        let result = first_tls_success(&[first, second], |profile, addr| {
            calls.push((profile, addr));
            if profile == TlsProfile::Tls12 && addr == second {
                Ok("connected")
            } else {
                Err(AttemptError::Transient("reset".to_string()))
            }
        });
        assert_eq!(result.unwrap(), "connected");
        assert_eq!(
            calls,
            vec![
                (TlsProfile::Default, first),
                (TlsProfile::Default, second),
                (TlsProfile::Tls12, first),
                (TlsProfile::Tls12, second),
            ]
        );
    }

    #[test]
    fn tls_fallback_stops_on_certificate_error() {
        let first: std::net::SocketAddr = "192.0.2.1:993".parse().unwrap();
        let second: std::net::SocketAddr = "192.0.2.2:993".parse().unwrap();
        let mut calls = 0;
        let result: std::result::Result<&str, ConnectFailure> =
            first_tls_success(&[first, second], |_profile, _addr| {
                calls += 1;
                if calls == 1 {
                    Err(AttemptError::Transient("reset".to_string()))
                } else {
                    Err(AttemptError::Fatal("invalid certificate".to_string()))
                }
            });
        match result {
            Err(ConnectFailure::Fatal {
                profile,
                addr,
                error,
                prior,
            }) => {
                assert_eq!(profile, TlsProfile::Default);
                assert_eq!(addr, second);
                assert_eq!(error, "invalid certificate");
                assert_eq!(prior.len(), 1);
                assert_eq!(prior[0].addr, first);
                assert_eq!(prior[0].profile, TlsProfile::Default);
            }
            Err(ConnectFailure::Exhausted(_)) => panic!("certificate error must stop the walk"),
            Ok(_) => panic!("certificate error must stop the walk"),
        }
        assert_eq!(calls, 2);
    }

    #[test]
    fn dial_skips_closed_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open = listener.local_addr().unwrap();
        let closed = {
            let temporary = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = temporary.local_addr().unwrap();
            drop(temporary);
            addr
        };
        let stream = dial_in_order(&[closed, open], std::time::Duration::from_secs(2)).unwrap();
        assert_eq!(stream.peer_addr().unwrap().port(), open.port());
        drop(listener.accept());
    }
}
