use std::time::Duration;

use futures::future::join_all;
use reqwest::Client;
use serde::{Deserialize, Serialize};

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

/// Concurrently probes local CDP debugging ports to discover Electron/Chromium AI desktop targets.
pub async fn discover_targets(ports: &[u16]) -> Vec<CdpTargetInfo> {
    let client = match Client::builder()
        .timeout(Duration::from_millis(400))
        .build()
    {
        Ok(c) => c,
        Err(_) => return vec![],
    };

    let probes = ports.iter().copied().map(|port| probe_port(&client, port));
    let nested = join_all(probes).await;
    nested.into_iter().flatten().collect()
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
