mod concurrency;
mod safety;
mod server;

use std::sync::Arc;

use anyhow::Result;
use axum::routing::get;
use axum::Router;
use clap::Parser;
use cue_cdp_agent::{discover_targets, parse_ports_env};
use cue_os_driver::create_os_driver;
use rmcp::{
    transport::{
        stdio,
        streamable_http_server::{
            session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
        },
    },
    ServiceExt,
};
use serde_json::json;
use tracing_subscriber::EnvFilter;

use crate::safety::SafetyGuard;
use crate::server::CueMcpServer;

#[derive(Debug, Parser)]
#[command(
    name = "cue-mcp",
    version,
    about = "computer-use-everythings: Host-Level GUI Meta-Orchestrator MCP Server"
)]
struct Cli {
    /// Transport mode (`stdio` or `http` for MCP Streamable HTTP).
    #[arg(long, default_value = "stdio")]
    transport: String,

    /// Bind address when using `--transport http` (default: 127.0.0.1:8787).
    #[arg(long, default_value = "127.0.0.1:8787")]
    bind: String,

    /// Scan local CDP ports and print discovered AI desktop targets as JSON, then exit.
    #[arg(long)]
    scan_cdp: bool,

    /// Check host OS Accessibility & Screen Recording permissions as JSON, then exit.
    #[arg(long)]
    check_permissions: bool,

    /// Proactively request missing host OS permissions (triggers native OS dialog & opens Privacy settings), then exit.
    #[arg(long)]
    request_permissions: bool,

    /// Print a ready-to-paste `mcpServers` JSON config snippet pointing to this binary, then exit.
    #[arg(long)]
    print_mcp_config: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Always write logs to stderr so stdout stays strictly clean for MCP JSON-RPC frames.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    if cli.scan_cdp {
        let ports = parse_ports_env();
        let targets = discover_targets(&ports).await;
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "scanned_ports": ports,
                "count": targets.len(),
                "targets": targets
            }))?
        );
        return Ok(());
    }

    if cli.check_permissions {
        let driver = create_os_driver();
        let status = driver.check_permissions().await?;
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    if cli.request_permissions {
        let driver = create_os_driver();
        let status = driver.request_permissions(true).await?;
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }

    if cli.print_mcp_config {
        let exe_path = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "cue-mcp".to_string());
        let snippet = json!({
            "mcpServers": {
                "computer-use-everythings": {
                    "command": exe_path,
                    "args": ["--transport", "stdio"],
                    "env": {
                        "CUE_CDP_PORTS": "9222,9223,9224,9225",
                        "RUST_LOG": "info"
                    }
                }
            }
        });
        println!("{}", serde_json::to_string_pretty(&snippet)?);
        return Ok(());
    }

    let os_driver = create_os_driver();

    // Upfront startup permission preflight so missing permissions are surfaced immediately, not mid-task.
    if let Ok(perms) = os_driver.check_permissions().await {
        if !perms.all_granted {
            tracing::warn!(
                platform = %perms.platform,
                accessibility = perms.accessibility_granted,
                screen_recording = perms.screen_recording_granted,
                "Host OS permissions incomplete at startup. Run `cue-mcp --request-permissions` or call `preflight_permissions` first."
            );
            if std::env::var("CUE_AUTO_REQUEST_PERMISSIONS").as_deref() == Ok("1") {
                let _ = os_driver.request_permissions(false).await;
            }
        } else {
            tracing::info!(
                platform = %perms.platform,
                "Startup permission preflight passed (Accessibility & Screen Recording granted)."
            );
        }
    }

    let safety = SafetyGuard::with_default_gateway();
    let mcp_server = CueMcpServer::new(os_driver, safety);

    match cli.transport.to_lowercase().as_str() {
        "stdio" => {
            tracing::info!("Starting computer-use-everythings MCP server (transport=stdio)");
            let service = mcp_server.serve(stdio()).await?;
            service.waiting().await?;
        }
        "http" | "streamable-http" => {
            let server_for_factory = mcp_server.clone();
            let http_service = StreamableHttpService::new(
                move || Ok(server_for_factory.clone()),
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default(),
            );
            let app = Router::new()
                .route("/health", get(|| async { "ok" }))
                .nest_service("/mcp", http_service);

            let listener = tokio::net::TcpListener::bind(&cli.bind).await?;
            tracing::info!(
                bind = %cli.bind,
                endpoint = %format!("http://{}/mcp", cli.bind),
                "Starting computer-use-everythings MCP server (transport=streamable-http)"
            );
            axum::serve(listener, app).await?;
        }
        other => {
            anyhow::bail!("Unsupported transport `{other}`; expected `stdio` or `http`.");
        }
    }
    Ok(())
}
