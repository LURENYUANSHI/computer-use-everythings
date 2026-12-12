mod concurrency;
mod safety;
mod server;

use anyhow::Result;
use clap::Parser;
use cue_cdp_agent::{discover_targets, parse_ports_env};
use cue_os_driver::create_os_driver;
use rmcp::{transport::stdio, ServiceExt};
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
    /// Transport mode (`stdio`).
    #[arg(long, default_value = "stdio")]
    transport: String,

    /// Scan local CDP ports and print discovered AI desktop targets as JSON, then exit.
    #[arg(long)]
    scan_cdp: bool,

    /// Check host OS Accessibility & Screen Recording permissions as JSON, then exit.
    #[arg(long)]
    check_permissions: bool,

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

    if cli.transport != "stdio" {
        anyhow::bail!(
            "Unsupported transport `{}` in v0.1 (currently `stdio` is supported; Streamable HTTP is planned for v0.2).",
            cli.transport
        );
    }

    let os_driver = create_os_driver();
    let safety = SafetyGuard::with_default_gateway();
    let mcp_server = CueMcpServer::new(os_driver, safety);

    tracing::info!("Starting computer-use-everythings MCP server (transport=stdio)");
    let service = mcp_server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
