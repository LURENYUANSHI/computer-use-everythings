#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use cue_cdp_agent::{discover_targets, parse_ports_env, CdpTargetInfo};
use cue_os_driver::{create_os_driver, LaunchResult, PermissionStatus};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Serialize)]
struct ConfigWriteResult {
    client: String,
    path: String,
    written: bool,
    snippet: Value,
}

#[tauri::command]
async fn check_permissions() -> Result<PermissionStatus, String> {
    let driver = create_os_driver();
    driver.check_permissions().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn request_permissions(open_settings: bool) -> Result<PermissionStatus, String> {
    let driver = create_os_driver();
    driver
        .request_permissions(open_settings)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn scan_cdp_targets() -> Result<Vec<CdpTargetInfo>, String> {
    let ports = parse_ports_env();
    Ok(discover_targets(&ports).await)
}

#[tauri::command]
async fn launch_app_with_cdp(app: String, port: u16) -> Result<LaunchResult, String> {
    let driver = create_os_driver();
    driver
        .launch_app(&app, Some(port), &[])
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn write_mcp_config(
    client: String,
    binary_path: String,
    dry_run: bool,
) -> Result<ConfigWriteResult, String> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(|_| "Could not resolve home directory".to_string())?;

    let target_path = match client.as_str() {
        "claude-desktop" => {
            #[cfg(target_os = "macos")]
            {
                home.join("Library/Application Support/Claude/claude_desktop_config.json")
            }
            #[cfg(target_os = "windows")]
            {
                home.join("AppData/Roaming/Claude/claude_desktop_config.json")
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                home.join(".config/Claude/claude_desktop_config.json")
            }
        }
        "cursor" => home.join(".cursor/mcp.json"),
        "antigravity" => home.join(".gemini/antigravity/mcp_config.json"),
        other => return Err(format!("Unknown MCP client `{other}`")),
    };

    let entry = json!({
        "command": binary_path,
        "args": ["--transport", "stdio"],
        "env": {
            "CUE_CDP_PORTS": "9222,9223,9224,9225",
            "RUST_LOG": "info"
        }
    });

    let mut root: Value = if target_path.exists() {
        let raw = std::fs::read_to_string(&target_path).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };

    if !root.is_object() {
        root = json!({});
    }
    let servers = root
        .as_object_mut()
        .unwrap()
        .entry("mcpServers")
        .or_insert_with(|| json!({}));
    if let Some(map) = servers.as_object_mut() {
        map.insert("computer-use-everythings".to_string(), entry.clone());
    }

    if !dry_run {
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
        std::fs::write(&target_path, pretty).map_err(|e| e.to_string())?;
    }

    Ok(ConfigWriteResult {
        client,
        path: target_path.display().to_string(),
        written: !dry_run,
        snippet: json!({ "mcpServers": { "computer-use-everythings": entry } }),
    })
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            check_permissions,
            request_permissions,
            scan_cdp_targets,
            launch_app_with_cdp,
            write_mcp_config
        ])
        .run(tauri::generate_context!())
        .expect("error while running cue-desktop");
}
