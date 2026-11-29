mod auth;
mod config;
mod email;
mod mcp;
mod tools;

use crate::config::load_accounts;
use crate::mcp::McpServer;
use anyhow::Result;
use clap::{Parser, Subcommand};
use std::sync::Arc;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

#[derive(Parser)]
#[command(name = "mcp-mail", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in with OAuth and store a refresh token.
    Auth { account: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // Initialize logging to stderr
    tracing_subscriber::registry()
        .with(fmt::layer().with_writer(std::io::stderr))
        .with(EnvFilter::from_default_env().add_directive(tracing::Level::INFO.into()))
        .init();

    if let Some(Command::Auth { account }) = cli.command {
        let config = load_accounts()?;
        return crate::auth::run_login(&config, &account).await;
    }

    tracing::info!("Starting mcp-mail-rust server...");

    let config = match load_accounts() {
        Ok(c) => Arc::new(c),
        Err(e) => {
            tracing::error!("Failed to load accounts: {e:#}");
            return Err(e);
        }
    };

    let server = McpServer::new(config);
    server.run().await?;

    tracing::info!("Server shut down.");
    Ok(())
}
