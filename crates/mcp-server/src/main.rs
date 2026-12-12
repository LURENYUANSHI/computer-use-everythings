mod concurrency;
mod safety;
mod server;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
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
use serde::Deserialize;
use serde_json::json;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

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

    /// Bearer token required for Streamable HTTP requests (also configurable via `CUE_HTTP_TOKEN`).
    /// If omitted in HTTP mode without `--no-auth`, an ephemeral token is generated and printed to stderr.
    #[arg(long, env = "CUE_HTTP_TOKEN")]
    auth_token: Option<String>,

    /// Explicitly allow binding HTTP to a non-loopback address (requires `--auth-token` / `CUE_HTTP_TOKEN`).
    #[arg(long, env = "CUE_ALLOW_REMOTE")]
    allow_remote: bool,

    /// Disable Bearer auth on loopback-only HTTP binds (local development only; forbidden with `--allow-remote`).
    #[arg(long, env = "CUE_HTTP_NO_AUTH")]
    no_auth: bool,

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

#[derive(Clone)]
struct HttpSecurityState {
    expected_host_port: String,
    expected_port: u16,
    bearer_token: Option<String>,
    allow_remote: bool,
}

fn is_allowed_loopback_host(host: &str, expected_port: u16) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let allowed = [
        format!("127.0.0.1:{expected_port}"),
        format!("localhost:{expected_port}"),
        format!("[::1]:{expected_port}"),
        "127.0.0.1".into(),
        "localhost".into(),
        "[::1]".into(),
    ];
    allowed.iter().any(|a| a == &h)
}

fn is_allowed_loopback_origin(origin: &str) -> bool {
    let o = origin.trim().to_ascii_lowercase();
    if matches!(o.as_str(), "tauri://localhost" | "https://tauri.localhost") {
        return true;
    }
    let Some(rest) = o
        .strip_prefix("http://")
        .or_else(|| o.strip_prefix("https://"))
    else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    let host_only = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .map(|s| format!("{s}]"))
            .unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or("").to_string()
    };
    matches!(host_only.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn http_security_middleware(
    State(sec): State<HttpSecurityState>,
    req: Request,
    next: Next,
) -> Response {
    // 1. Validate Host header on ALL routes (including /health) to block DNS rebinding
    if !sec.allow_remote {
        let host_ok = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|h| {
                h.eq_ignore_ascii_case(&sec.expected_host_port)
                    || is_allowed_loopback_host(h, sec.expected_port)
            });
        if !host_ok {
            return (StatusCode::FORBIDDEN, "Forbidden: invalid Host header").into_response();
        }
    }

    // 2. Validate Origin header when present to prevent cross-origin CSRF/DNS-rebinding attacks
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let origin_ok = origin
            .to_str()
            .ok()
            .is_some_and(|o| sec.allow_remote || is_allowed_loopback_origin(o));
        if !origin_ok {
            return (StatusCode::FORBIDDEN, "Forbidden: untrusted Origin header").into_response();
        }
    }

    // 3. Enforce Bearer authentication on all non-/health routes when enabled
    if req.uri().path() != "/health" {
        if let Some(ref expected) = sec.bearer_token {
            let provided = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .map(str::trim);
            match provided {
                Some(tok) if constant_time_eq(tok, expected) => {}
                _ => {
                    return (
                        StatusCode::UNAUTHORIZED,
                        [(header::WWW_AUTHENTICATE, "Bearer realm=\"cue-mcp\"")],
                        "Unauthorized: missing or invalid Bearer token",
                    )
                        .into_response();
                }
            }
        }
    }

    next.run(req).await
}

#[derive(Debug, Deserialize)]
struct AdminKillRequest {
    action: String,
    #[serde(default)]
    reason: Option<String>,
}

async fn admin_kill_switch(
    State(safety): State<SafetyGuard>,
    Json(body): Json<AdminKillRequest>,
) -> impl IntoResponse {
    match body.action.trim().to_ascii_lowercase().as_str() {
        "trigger" | "stop" | "abort" => {
            let status = safety.trigger_kill(
                body.reason
                    .unwrap_or_else(|| "triggered via /admin/kill-switch".into()),
            );
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "kill_switch": status })),
            )
        }
        "reset" | "resume" => {
            let status = safety.reset_kill();
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "kill_switch": status })),
            )
        }
        "status" => (
            StatusCode::OK,
            Json(json!({ "ok": true, "kill_switch": safety.status() })),
        ),
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": format!("unsupported action `{other}`") })),
        ),
    }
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

    // Always validate `--bind` syntax early so invalid addresses fail fast with a clear error.
    let bind_addr: SocketAddr = cli
        .bind
        .parse()
        .map_err(|e| anyhow!("invalid `--bind` address `{}`: {e}", cli.bind))?;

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
    let mcp_server = CueMcpServer::new(os_driver, safety.clone());

    match cli.transport.to_lowercase().as_str() {
        "stdio" => {
            tracing::info!("Starting computer-use-everythings MCP server (transport=stdio)");
            let service = mcp_server.serve(stdio()).await?;
            service.waiting().await?;
        }
        "http" | "streamable-http" => {
            let is_loopback = bind_addr.ip().is_loopback();
            if !is_loopback && !cli.allow_remote {
                anyhow::bail!(
                    "Refusing to bind Streamable HTTP to non-loopback address `{bind_addr}` without `--allow-remote` and `--auth-token` / `CUE_HTTP_TOKEN`."
                );
            }
            if !is_loopback && cli.no_auth {
                anyhow::bail!(
                    "Refusing to disable authentication (`--no-auth`) on non-loopback address `{bind_addr}`."
                );
            }

            let bearer_token = if cli.no_auth {
                tracing::warn!(
                    "Streamable HTTP Bearer authentication disabled via `--no-auth` (loopback only)."
                );
                None
            } else if let Some(tok) = cli
                .auth_token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(tok.to_string())
            } else if !is_loopback {
                anyhow::bail!(
                    "Non-loopback `--allow-remote` requires an explicit `--auth-token` or `CUE_HTTP_TOKEN`."
                );
            } else {
                let generated = format!("cue_{}", Uuid::new_v4().simple());
                tracing::warn!(
                    token = %generated,
                    "No CUE_HTTP_TOKEN configured; generated ephemeral Bearer token for this HTTP session. Pass `Authorization: Bearer {generated}` or set CUE_HTTP_TOKEN."
                );
                Some(generated)
            };

            let server_for_factory = mcp_server.clone();
            let http_service = StreamableHttpService::new(
                move || Ok(server_for_factory.clone()),
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default(),
            );

            let sec_state = HttpSecurityState {
                expected_host_port: bind_addr.to_string(),
                expected_port: bind_addr.port(),
                bearer_token,
                allow_remote: cli.allow_remote,
            };

            let admin_router = Router::new()
                .route("/admin/kill-switch", post(admin_kill_switch))
                .with_state(safety);

            let app = Router::new()
                .route("/health", get(|| async { "ok" }))
                .merge(admin_router)
                .nest_service("/mcp", http_service)
                .layer(middleware::from_fn_with_state(
                    sec_state,
                    http_security_middleware,
                ));

            let listener = tokio::net::TcpListener::bind(bind_addr).await?;
            tracing::info!(
                bind = %bind_addr,
                endpoint = %format!("http://{bind_addr}/mcp"),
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
