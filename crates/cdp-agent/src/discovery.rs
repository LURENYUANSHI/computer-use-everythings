use std::path::PathBuf;
use std::time::Duration;

use chromiumoxide::browser::Browser;
use futures::future::join_all;
use futures::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::profiles::AppProfile;

pub const DEFAULT_CDP_PORTS: &[u16] = &[9222, 9223, 9224, 9225, 9226, 9227, 9228, 9229];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpTargetInfo {
    /// Stable target identifier (`port:page_id`).
    pub target_id: String,
    pub port: u16,
    pub page_id: String,
    pub title: String,
    pub url: String,
    pub profile_id: String,
    pub browser_ws_url: String,
    pub page_ws_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JsonVersionResp {
    #[serde(rename = "webSocketDebuggerUrl")]
    web_socket_debugger_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JsonTargetResp {
    id: String,
    #[serde(rename = "type")]
    target_type: String,
    title: String,
    url: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    web_socket_debugger_url: Option<String>,
}

/// Parses comma-separated port list (e.g. `CUE_CDP_PORTS="9222,9223"`), falling back to defaults.
pub fn parse_ports_env() -> Vec<u16> {
    if let Ok(raw) = std::env::var("CUE_CDP_PORTS") {
        let parsed: Vec<u16> = raw
            .split(',')
            .filter_map(|s| s.trim().parse::<u16>().ok())
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    DEFAULT_CDP_PORTS.to_vec()
}

/// Concurrently probes local CDP debugging ports AND modern Chrome `DevToolsActivePort` files
/// to discover Electron/Chromium desktop & browser targets.
pub async fn discover_targets(ports: &[u16]) -> Vec<CdpTargetInfo> {
    let client = Client::builder()
        .timeout(Duration::from_millis(400))
        .build()
        .ok();

    let http_fut = async {
        let Some(ref c) = client else {
            return vec![];
        };
        let probes = ports.iter().copied().map(|port| probe_port(c, port));
        join_all(probes)
            .await
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    };

    let active_port_fut = discover_from_devtools_active_port();
    let (mut targets, active_targets) = tokio::join!(http_fut, active_port_fut);

    for t in active_targets {
        if !targets
            .iter()
            .any(|existing| existing.target_id == t.target_id)
        {
            targets.push(t);
        }
    }
    targets
}

fn candidate_devtools_active_port_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .ok();

    if let Some(h) = home {
        #[cfg(target_os = "macos")]
        {
            paths.push(h.join("Library/Application Support/Google/Chrome/DevToolsActivePort"));
            paths.push(
                h.join("Library/Application Support/Google/Chrome Canary/DevToolsActivePort"),
            );
            paths.push(h.join("Library/Application Support/Microsoft Edge/DevToolsActivePort"));
        }
        #[cfg(target_os = "windows")]
        {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                let base = PathBuf::from(local);
                paths.push(base.join("Google/Chrome/User Data/DevToolsActivePort"));
                paths.push(base.join("Microsoft/Edge/User Data/DevToolsActivePort"));
            }
            let _ = h;
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            paths.push(h.join(".config/google-chrome/DevToolsActivePort"));
            paths.push(h.join(".config/chromium/DevToolsActivePort"));
        }
    }
    paths
}

async fn discover_from_devtools_active_port() -> Vec<CdpTargetInfo> {
    if std::env::var("CUE_CHROME_AUTOCONNECT").as_deref() != Ok("1") {
        return vec![];
    }
    let mut out = Vec::new();
    for path in candidate_devtools_active_port_paths() {
        let Ok(content) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let mut lines = content.lines();
        let Some(port) = lines.next().and_then(|l| l.trim().parse::<u16>().ok()) else {
            continue;
        };
        let Some(ws_path) = lines
            .next()
            .map(|l| l.trim())
            .filter(|l| l.starts_with('/'))
        else {
            continue;
        };
        let browser_ws_url = format!("ws://127.0.0.1:{port}{ws_path}");

        let Ok(Ok((mut browser, mut handler))) = timeout(
            Duration::from_millis(1200),
            Browser::connect(&browser_ws_url),
        )
        .await
        else {
            continue;
        };

        let handler_task = tokio::spawn(async move {
            while let Some(ev) = handler.next().await {
                if ev.is_err() {
                    break;
                }
            }
        });

        if let Ok(Ok(infos)) = timeout(Duration::from_millis(1200), browser.fetch_targets()).await {
            for info in infos {
                if info.r#type == "page" && !info.url.starts_with("devtools://") {
                    let page_id: String = info.target_id.into();
                    let profile = AppProfile::detect(&info.title, &info.url);
                    out.push(CdpTargetInfo {
                        target_id: format!("{port}:{page_id}"),
                        port,
                        page_id,
                        title: info.title,
                        url: info.url,
                        profile_id: profile.id,
                        browser_ws_url: browser_ws_url.clone(),
                        page_ws_url: None,
                    });
                }
            }
        }
        handler_task.abort();
    }
    out
}

async fn probe_port(client: &Client, port: u16) -> Vec<CdpTargetInfo> {
    let version_url = format!("http://127.0.0.1:{port}/json/version");
    let list_url = format!("http://127.0.0.1:{port}/json/list");

    let browser_ws = match client.get(&version_url).send().await {
        Ok(resp) if resp.status().is_success() => resp
            .json::<JsonVersionResp>()
            .await
            .ok()
            .and_then(|v| v.web_socket_debugger_url),
        _ => return vec![],
    };

    let Some(browser_ws_url) = browser_ws else {
        return vec![];
    };

    let targets = match client.get(&list_url).send().await {
        Ok(resp) if resp.status().is_success() => {
            resp.json::<Vec<JsonTargetResp>>().await.unwrap_or_default()
        }
        _ => return vec![],
    };

    targets
        .into_iter()
        .filter(|t| t.target_type == "page" && !t.url.starts_with("devtools://"))
        .map(|t| {
            let profile = AppProfile::detect(&t.title, &t.url);
            CdpTargetInfo {
                target_id: format!("{port}:{}", t.id),
                port,
                page_id: t.id,
                title: t.title,
                url: t.url,
                profile_id: profile.id,
                browser_ws_url: browser_ws_url.clone(),
                page_ws_url: t.web_socket_debugger_url,
            }
        })
        .collect()
}
