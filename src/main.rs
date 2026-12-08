use rmcp::{ServiceExt, transport::stdio};
use tracing_subscriber::EnvFilter;
use twenty_mcp_rs::{Config, TwentyServer};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // stdout carries the MCP protocol: logs go to stderr only.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env().map_err(|e| anyhow::anyhow!("twenty-mcp-rs: {e}"))?;
    let server = TwentyServer::new(&config).map_err(|e| anyhow::anyhow!("twenty-mcp-rs: {e}"))?;
    tracing::info!(url = %config.api_url, "serving Twenty workspace over stdio (read-only)");
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}
