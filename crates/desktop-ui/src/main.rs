#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};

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

#[derive(Serialize)]
struct EmergencyStopResult {
    triggered: bool,
    method: String,
    detail: String,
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
fn default_binary_path() -> String {
    let bin_name = if cfg!(target_os = "windows") {
        "cue-mcp.exe"
    } else {
        "cue-mcp"
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(bin_name);
            if sibling.exists() {
                return sibling
                    .canonicalize()
                    .unwrap_or(sibling)
                    .display()
                    .to_string();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let candidate = cwd.join("target").join("release").join(bin_name);
        if candidate.exists() {
            return candidate
                .canonicalize()
                .unwrap_or(candidate)
                .display()
                .to_string();
        }
        return candidate.display().to_string();
    }
    bin_name.to_string()
}

/// Strips JSONC (`//`, `/* ... */`) comments and trailing commas so user-edited MCP configs
/// (such as Cursor / VS Code / Antigravity JSONC files) parse cleanly without data loss.
fn strip_jsonc(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut no_comments = String::with_capacity(input.len());
    let mut i = 0;
    let mut in_str = false;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            no_comments.push(c);
            if c == '\\' && i + 1 < chars.len() {
                no_comments.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            no_comments.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        no_comments.push(c);
        i += 1;
    }

    // Remove trailing commas before `}` or `]` outside strings
    let nc: Vec<char> = no_comments.chars().collect();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0;
    let mut str_mode = false;
    while j < nc.len() {
        let c = nc[j];
        if str_mode {
            out.push(c);
            if c == '\\' && j + 1 < nc.len() {
                out.push(nc[j + 1]);
                j += 2;
                continue;
            }
            if c == '"' {
                str_mode = false;
            }
            j += 1;
            continue;
        }
        if c == '"' {
            str_mode = true;
            out.push(c);
            j += 1;
            continue;
        }
        if c == ',' {
            let mut k = j + 1;
            while k < nc.len() && nc[k].is_whitespace() {
                k += 1;
            }
            if k < nc.len() && (nc[k] == '}' || nc[k] == ']') {
                j += 1;
                continue;
            }
        }
        out.push(c);
        j += 1;
    }
    out
}

fn resolve_client_config_path(client: &str) -> Result<PathBuf, String> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(|_| "Could not resolve home directory".to_string())?;

    match client {
        "claude-desktop" => {
            #[cfg(target_os = "macos")]
            {
                Ok(home.join("Library/Application Support/Claude/claude_desktop_config.json"))
            }
            #[cfg(target_os = "windows")]
            {
                let appdata = std::env::var("APPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| home.join("AppData/Roaming"));
                Ok(appdata.join("Claude/claude_desktop_config.json"))
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                Ok(home.join(".config/Claude/claude_desktop_config.json"))
            }
        }
        "cursor" => Ok(home.join(".cursor/mcp.json")),
        "antigravity" => Ok(home.join(".gemini/config/mcp_config.json")),
        other => Err(format!(
            "Unknown MCP client `{other}`; expected antigravity, claude-desktop, or cursor"
        )),
    }
}

fn merge_mcp_config_at(
    target_path: &Path,
    binary_path: &str,
    dry_run: bool,
) -> Result<Value, String> {
    let trimmed_bin = binary_path.trim();
    if trimmed_bin.is_empty() {
        return Err("binary_path must not be empty".to_string());
    }

    let resolved_bin = if dry_run {
        let p = Path::new(trimmed_bin);
        if p.exists() {
            p.canonicalize()
                .unwrap_or_else(|_| p.to_path_buf())
                .display()
                .to_string()
        } else {
            trimmed_bin.to_string()
        }
    } else {
        let p = Path::new(trimmed_bin);
        if !p.is_file() {
            return Err(format!(
                "cue-mcp binary not found at `{trimmed_bin}`. Build it first with `cargo build -p cue-mcp --release`."
            ));
        }
        p.canonicalize()
            .map_err(|e| format!("failed to canonicalize binary_path `{trimmed_bin}`: {e}"))?
            .display()
            .to_string()
    };

    if let Ok(meta) = std::fs::symlink_metadata(target_path) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing to overwrite symlink MCP config at `{}`",
                target_path.display()
            ));
        }
    }

    let entry = json!({
        "command": resolved_bin,
        "args": ["--transport", "stdio"],
        "env": {
            "CUE_CDP_PORTS": "9222,9223,9224,9225",
            "RUST_LOG": "info"
        }
    });

    let mut root: Value = if target_path.exists() {
        let raw = std::fs::read_to_string(target_path).map_err(|e| e.to_string())?;
        if raw.trim().is_empty() {
            json!({})
        } else {
            let cleaned = strip_jsonc(&raw);
            serde_json::from_str(&cleaned).map_err(|e| {
                format!(
                    "existing config `{}` is not valid JSON/JSONC ({e}); refusing to overwrite existing settings",
                    target_path.display()
                )
            })?
        }
    } else {
        json!({})
    };

    let Some(obj) = root.as_object_mut() else {
        return Err(format!(
            "existing config `{}` root is not a JSON object; refusing to overwrite",
            target_path.display()
        ));
    };
    let servers = obj.entry("mcpServers").or_insert_with(|| json!({}));
    let Some(map) = servers.as_object_mut() else {
        return Err("existing `mcpServers` field is not a JSON object".to_string());
    };
    map.insert("computer-use-everythings".to_string(), entry.clone());

    if !dry_run {
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
        // Atomic write via sibling temp file + rename
        let tmp_name = format!(
            ".{}.cue_tmp_{}",
            target_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("mcp_config.json"),
            std::process::id()
        );
        let tmp_path = target_path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, pretty).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::rename(&tmp_path, target_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("failed to commit config: {e}"));
        }
    }

    Ok(json!({ "mcpServers": { "computer-use-everythings": entry } }))
}

#[tauri::command]
async fn write_mcp_config(
    client: String,
    binary_path: String,
    dry_run: bool,
) -> Result<ConfigWriteResult, String> {
    let target_path = resolve_client_config_path(&client)?;
    let snippet = merge_mcp_config_at(&target_path, &binary_path, dry_run)?;
    Ok(ConfigWriteResult {
        client,
        path: target_path.display().to_string(),
        written: !dry_run,
        snippet,
    })
}

/// Real Emergency Stop handler:
/// 1. Attempts authenticated `POST http://<bind>/admin/kill-switch` against a running HTTP `cue-mcp`.
/// 2. Falls back to sending SIGTERM / taskkill to any running local `cue-mcp` stdio server processes.
#[tauri::command]
async fn trigger_emergency_stop(reason: Option<String>) -> Result<EmergencyStopResult, String> {
    let reason_str = reason
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Emergency Stop pressed in cue-desktop UI".into());

    let bind = std::env::var("CUE_HTTP_BIND").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let url = format!("http://{bind}/admin/kill-switch");
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(1))
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;

    let mut req = client.post(&url).json(&json!({
        "action": "trigger",
        "reason": reason_str,
    }));
    if let Ok(token) = std::env::var("CUE_HTTP_TOKEN") {
        if !token.trim().is_empty() {
            req = req.bearer_auth(token.trim());
        }
    }

    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            return Ok(EmergencyStopResult {
                triggered: true,
                method: "http-admin-kill-switch".into(),
                detail: format!("Triggered live Kill Switch at {url}"),
            });
        }
    }

    // Fallback: stop any running local `cue-mcp` stdio processes cleanly
    #[cfg(unix)]
    {
        let out = tokio::process::Command::new("pkill")
            .args(["-TERM", "-x", "cue-mcp"])
            .output()
            .await
            .map_err(|e| format!("failed to invoke pkill: {e}"))?;
        if out.status.success() {
            return Ok(EmergencyStopResult {
                triggered: true,
                method: "process-sigterm".into(),
                detail: "Sent SIGTERM to running local `cue-mcp` process(es).".into(),
            });
        }
    }
    #[cfg(target_os = "windows")]
    {
        let out = tokio::process::Command::new("taskkill")
            .args(["/IM", "cue-mcp.exe", "/F"])
            .output()
            .await
            .map_err(|e| format!("failed to invoke taskkill: {e}"))?;
        if out.status.success() {
            return Ok(EmergencyStopResult {
                triggered: true,
                method: "process-taskkill".into(),
                detail: "Terminated running local `cue-mcp.exe` process(es).".into(),
            });
        }
    }

    Ok(EmergencyStopResult {
        triggered: false,
        method: "none".into(),
        detail: format!(
            "No running `cue-mcp` HTTP server at {url} or local `cue-mcp` process was found."
        ),
    })
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            check_permissions,
            request_permissions,
            scan_cdp_targets,
            launch_app_with_cdp,
            default_binary_path,
            write_mcp_config,
            trigger_emergency_stop
        ])
        .run(tauri::generate_context!())
        .expect("error while running cue-desktop");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_jsonc_handles_comments_and_trailing_commas() {
        let raw = r#"{
            // line comment
            "mcpServers": {
                /* block comment */
                "other": { "command": "foo", },
            },
        }"#;
        let cleaned = strip_jsonc(raw);
        let v: Value = serde_json::from_str(&cleaned).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "foo");
    }

    #[test]
    fn merge_mcp_config_preserves_existing_and_refuses_corrupt_json() {
        let dir = std::env::temp_dir().join(format!("cue_desktop_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let fake_bin = dir.join("cue-mcp");
        std::fs::write(&fake_bin, "bin").unwrap();
        let cfg = dir.join("mcp_config.json");

        // Preserve existing JSONC server entry
        std::fs::write(
            &cfg,
            r#"{
                // user comment
                "mcpServers": { "existing": { "command": "/bin/echo", } }
            }"#,
        )
        .unwrap();
        merge_mcp_config_at(&cfg, &fake_bin.display().to_string(), false).unwrap();
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(written["mcpServers"]["existing"]["command"], "/bin/echo");
        assert!(written["mcpServers"]["computer-use-everythings"]["command"]
            .as_str()
            .unwrap()
            .ends_with("cue-mcp"));

        // Refuse to wipe corrupt JSON
        std::fs::write(&cfg, "{ not valid json !!!").unwrap();
        assert!(merge_mcp_config_at(&cfg, &fake_bin.display().to_string(), false).is_err());
        assert_eq!(
            std::fs::read_to_string(&cfg).unwrap(),
            "{ not valid json !!!"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_path_points_to_gemini_config() {
        let p = resolve_client_config_path("antigravity").unwrap();
        assert!(
            p.display()
                .to_string()
                .ends_with(".gemini/config/mcp_config.json")
                || p.display()
                    .to_string()
                    .ends_with(".gemini\\config\\mcp_config.json")
        );
    }
}
