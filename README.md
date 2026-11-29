# mcp-mail

MCP server for mail. It searches and reads messages over IMAP, changes flags, moves and deletes mail, replies, forwards, unsubscribes, saves attachments to disk, and sends mail over SMTP. Tool results contain file paths, not attachment bytes.

The server speaks JSON-RPC 2.0 on stdin and stdout. Logs go to stderr.

## Requirements

- Rust stable (the version used by `rustup` or your system toolchain)
- An IMAP and SMTP account, or a Gmail OAuth client

## Install

Build the release binary and put it on `PATH`:

```bash
cargo build --release
mkdir -p ~/.local/bin
cp target/release/mcp-mail ~/.local/bin/mcp-mail
```

Or install it with Cargo. The binary lands in `~/.cargo/bin`, which should already be on `PATH`:

```bash
cargo install --path . --locked
```

Check that the new binary is the one that will run:

```bash
command -v mcp-mail
mcp-mail --help
```

`mcp-mail` with no arguments starts the MCP server. `mcp-mail auth ACCOUNT` signs in with OAuth and stores a refresh token.

There is no `accounts.toml` in this repository. Create one yourself and point the server at it with `EMAIL_ACCOUNTS_FILE`. If that variable is unset, the server reads `accounts.toml` from its current working directory.

### Cursor

Add the server to `~/.cursor/mcp.json` (user-wide) or `.cursor/mcp.json` in a project. Restart Cursor or reload MCP servers after changing the file.

```json
{
  "mcpServers": {
    "email": {
      "command": "/Users/you/.local/bin/mcp-mail",
      "env": {
        "EMAIL_ACCOUNTS_FILE": "/Users/you/.config/mcp-mail/accounts.toml"
      }
    }
  }
}
```

Use the real path from `command -v mcp-mail`.

### OpenCode

```json
{
  "mcp": {
    "email": {
      "type": "local",
      "command": ["/Users/you/.local/bin/mcp-mail"],
      "environment": {
        "EMAIL_ACCOUNTS_FILE": "/Users/you/.config/mcp-mail/accounts.toml"
      }
    }
  }
}
```

After replacing the binary, restart the MCP client so it loads the new file. A client that already has the process running keeps the old one.

### One account without a file

```bash
EMAIL_CREDENTIALS='{"email":"user@yandex.ru","password":"app-password"}' mcp-mail
```

## Accounts

`accounts.toml` is a table named `accounts`. The table key is the account id:

```toml
[accounts.yandex-work]
email = "user@yandex.ru"
password = "app-password"
imap_host = "imap.yandex.ru"
imap_port = 993
imap_security = "ssl"
smtp_host = "smtp.yandex.ru"
smtp_port = 465
smtp_security = "ssl"
```

`smtp_security` and `imap_security`: `ssl` and `tls` open an encrypted connection immediately, `starttls` upgrades the connection, `none` leaves it plain. The host is a hostname only. The port belongs in `smtp_port` or `imap_port`.

Empty hosts and ports are filled in for Gmail, Outlook, Yahoo, iCloud, Zoho, and Yandex. An account is looked up by id and by address. `aliases` lists extra addresses that may be used as `from`.

## Environment

| Variable | Purpose |
| --- | --- |
| `EMAIL_ACCOUNTS_FILE` | Path to `accounts.toml`. This is checked first. |
| `ACCOUNTS_CONFIG_PATH` | Deprecated path to the same file. |
| `EMAIL_CREDENTIALS` | One account as JSON: `email`, `password`, and optional hosts. |
| `MCP_MAIL_IT` | `1` enables the GreenMail integration test. |
| `MCP_MAIL_SMTP_HOST` | GreenMail SMTP host. Default `127.0.0.1`. |
| `MCP_MAIL_SMTP_PORT` | GreenMail SMTP port. Default `3025`. |
| `MCP_MAIL_IMAP_HOST` | GreenMail IMAP host. Defaults to the SMTP host. |
| `MCP_MAIL_IMAP_PORT` | GreenMail IMAP port. Default `3143`. |
| `MCP_MAIL_IT_EMAIL` | Test mailbox. Default `user@example.com`. |
| `MCP_MAIL_IT_PASSWORD` | Test password. Default `secret`. |

GreenMail for `MCP_MAIL_IT=1` must accept a login equal to the full address. For `greenmail/standalone:2.1.3` that is `greenmail.users=user:secret@example.com` and `greenmail.users.login=EMAIL`, with SMTP on `3025` and IMAP on `3143`.

## Gmail without an app password

If the account has no App Passwords section, sign in with OAuth. The client id and secret come from Google Cloud, not from the mailbox password.

1. Open [Google Cloud Console](https://console.cloud.google.com/) and select or create a project.
2. Enable **Gmail API** under APIs & Services → Library.
3. Configure the consent screen. For a personal Gmail account keep the app **External** and in **Testing**, and add your address under Test users. For Google Workspace choose **Internal**: Google verification is not required and the refresh token does not expire after 7 days. A Workspace admin must allow the app.
4. Create credentials: APIs & Services → Credentials → Create credentials → OAuth client ID. Choose **Desktop app**.
5. Copy the **Client ID** (it ends with `.apps.googleusercontent.com`) and the **Client secret** into `accounts.toml`.

```toml
[accounts.gmail]
email = "me@gmail.com"
auth = "oauth2"
oauth_client_id = "....apps.googleusercontent.com"
oauth_client_secret = "..."
```

The requested scope is `https://mail.google.com/`.

```bash
EMAIL_ACCOUNTS_FILE=~/.config/mcp-mail/accounts.toml mcp-mail auth gmail
```

The command prints the sign-in URL on stderr, opens a browser, and receives the code on `http://127.0.0.1`. The refresh token is written to `~/.config/mcp-mail/tokens/gmail.json` with mode `0600`. Set `oauth_token_file` to store it somewhere else. Later runs refresh the access token and sign in to IMAP and SMTP with XOAUTH2. Gmail already stores a copy of sent mail, so `save_sent` defaults to false for Gmail.

## Tools

Each action is its own tool. `folder` is the mailbox that holds the message (default `INBOX`). Reading needs `uid`. `mark_messages`, `move_messages`, `copy_messages`, `delete_messages`, `archive_messages`, and `spam_messages` take `uid` or an array `uids`.

| Tool | What it does |
| --- | --- |
| `search_messages` | IMAP SEARCH. Filters: `from`, `to`, `cc`, `subject`, `body`, `text`, `since`, `before` (`YYYY-MM-DD`), `unseen`, `flagged`, `answered`, `larger`, `smaller`, `gmail_raw` (Gmail only), `limit` (default 20), `offset`. `folder` values `UNSEEN`, `FLAGGED`, and `ANSWERED` are read as that filter on `INBOX`. `folder` value `*` searches incoming mail: `INBOX` and user folders, skipping Sent, Drafts, Trash, Spam, and Archive. On Gmail, `*` searches `[Gmail]/All Mail` and Spam so a labeled message is returned once. To check mail, pass `folder` `*` and `unseen` true. Each message then includes `folder`. The response adds `folders` and `errors`. `limit` and `offset` apply to the merged list, newest first. Each message includes a `snippet` of at most 200 characters. The response is the messages plus `total`. Search does not set `\Seen`. |
| `read_message` | One message: headers, `seen`, `flagged`, `answered`, `body`, `truncated`, and `list_unsubscribe` URLs. A long body is cut at about 48 KB. Reading does not change `\Seen`. |
| `read_raw_message` | Every header, including `Received` and `Authentication-Results`. With `save_dir`, writes `{uid}_*.eml` and returns the path. |
| `read_thread` | Messages in the same conversation, matched by `Message-ID`, `References`, and `In-Reply-To`, sorted by date. When `[Gmail]/All Mail` exists, the search covers the current folder, Sent, and All Mail. Otherwise it covers every mailbox. The same message is returned once, preferring the folder you asked about. |
| `send_message` | `to`, `cc`, and `bcc` as a string or an array, plus `subject`, `body`, optional `html`, `attachments` (local paths, 25 MB combined), and `from` (the account address or an alias). A copy is appended to Sent. For Gmail, `save_sent` defaults to false. |
| `save_draft` | Same fields as `send_message`, but the message is appended to Drafts and is not sent. |
| `update_draft` | Replaces draft `uid`. Fields you omit stay as they are in the saved draft. The previous UID is expunged. The response `uid` is the new draft. `folder` defaults to Drafts. |
| `send_draft` | Sends draft `uid` and expunges it. `Bcc` is only on the SMTP envelope. A copy is appended to Sent, except Gmail where `save_sent` defaults to false. |
| `reply_message` | Reply to `uid`. `reply_all: true` adds the other recipients, except your own addresses. `quote: true` quotes the original text. `attachments` are local paths. The original message is marked `\Answered`. A copy is appended to Sent, except Gmail where `save_sent` defaults to false. |
| `forward_message` | Forward `uid` to `to`, including the original attachments. `attachments` adds more local files. The subject is `Fwd: …`. |
| `mark_messages` | `flag`: `seen` (read), `unseen` (unread), `flagged`, `unflagged`, `answered`, `unanswered`. `keyword` adds an IMAP keyword, `keyword_remove` clears one. `labels_add` and `labels_remove` apply to Gmail. |
| `move_messages` | `UID MOVE` into `to_folder`. |
| `copy_messages` | `UID COPY` into `to_folder`. The original message stays where it is. |
| `archive_messages` | Move to Archive. On Gmail this removes the Inbox label. |
| `spam_messages` | Move to Junk. |
| `delete_messages` | Without `permanent`, move to the `\Trash` mailbox (otherwise `Trash`, `Deleted`, `Deleted Items`, or `[Gmail]/Trash`). `permanent: true` sets `\Deleted` and runs `UID EXPUNGE` for those messages. |
| `unsubscribe_message` | When `List-Unsubscribe-Post: List-Unsubscribe=One-Click` and an https URL are present, POST `List-Unsubscribe=One-Click` and refuse a redirect to another host. Otherwise send the `mailto:` target. A plain https URL without one-click is not opened: the response is `unsubscribed: false` and the URL list. |

Mark one message read:

```json
{
  "account": "yandex-work",
  "folder": "INBOX",
  "uid": 42,
  "flag": "seen"
}
```

Call that object on `mark_messages`. Several messages use `uids` instead of `uid`. `flag: "unseen"` clears `\Seen`.

`list_folders` returns name, delimiter, and special-use role. `create_folder` takes `name`. `rename_folder` takes `name` and `new_name`. `delete_folder` refuses special-use folders. `folder_status` returns `messages`, `unseen`, and `uid_next` for `folder`, or for every folder when `folder` is omitted.

`list_accounts` returns id, address, aliases, provider, and auth method, without passwords or tokens. `test_account` checks the IMAP and SMTP login.

`config` still returns only the number of configured accounts.

`list_attachments` returns the filename, MIME type, and size of each attachment (`account`, `folder`, `uid`). It does not return the bytes.

`download_attachments` writes files into a directory and returns paths:

```json
{
  "account": "yandex-work",
  "folder": "INBOX",
  "uid": 42,
  "save_dir": "/tmp/lab-results",
  "filename": "result.pdf"
}
```

`save_dir` is required on every download call. Without `filename`, every attachment of the message is saved. The directory is created when it is missing. The on-disk name is `{uid}_{safe_name}`. The response contains `path`, `filename`, `size`, and `uid`, and does not contain the file bytes.
