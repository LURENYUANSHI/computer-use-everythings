use std::sync::Arc;

use cue_cdp_agent::{
    observe_cdp_dom, perform_cdp_action, CdpDomActionRequest, DispatchRequest, SubAgentOrchestrator,
};
use cue_os_driver::{
    excel::{live_excel_action, read_workbook_offline, write_workbook_offline, CellWrite},
    GuiActionKind, GuiActionRequest, NormalizedPoint, ObserveMode, OsDriver,
};
use rmcp::{handler::server::wrapper::Parameters, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::json;

use crate::concurrency::ConcurrencyManager;
use crate::safety::SafetyGuard;

#[derive(Clone)]
pub struct CueMcpServer {
    pub os_driver: Arc<dyn OsDriver>,
    pub orchestrator: SubAgentOrchestrator,
    pub locks: ConcurrencyManager,
    pub safety: SafetyGuard,
}

impl CueMcpServer {
    pub fn new(os_driver: Arc<dyn OsDriver>, safety: SafetyGuard) -> Self {
        Self {
            os_driver,
            orchestrator: SubAgentOrchestrator::new(),
            locks: ConcurrencyManager::new(),
            safety,
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExecCommandParams {
    /// Shell command to execute on the host machine (L1 lock-free layer).
    pub command: String,
    /// Optional working directory.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Execution timeout in milliseconds (default: 30000).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WindowControlParams {
    /// Operation: "list", "launch", "focus", or "close".
    pub action: String,
    /// Target application name, path, or window title (required for launch/focus/close).
    #[serde(default)]
    pub app: Option<String>,
    /// Optional `--remote-debugging-port` when launching an Electron/Chromium AI desktop app.
    #[serde(default)]
    pub cdp_port: Option<u16>,
    /// Extra CLI arguments forwarded on `launch`.
    #[serde(default)]
    pub extra_args: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ObserveScreenParams {
    /// Observation mode: "tree" (default, low-token AX JSON), "vision", or "hybrid".
    #[serde(default)]
    pub mode: Option<String>,
    /// Optional target application name to scope the observation.
    #[serde(default)]
    pub target_app: Option<String>,
    /// Optional substring query to filter AX elements (e.g. "软件设计师", "下载").
    #[serde(default)]
    pub query: Option<String>,
    /// Maximum Accessibility tree traversal depth (1..=35, default: 22 for Electron AXWebArea).
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// When true (default), returns an ultra-compact single-line-per-element text format (~85% fewer tokens, avoids tool output truncation). Set false for full JSON.
    #[serde(default)]
    pub compact: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GuiActionParams {
    /// Action kind: "click", "double_click", "right_click", "type_text", "key_press", or "scroll".
    pub action: String,
    /// Optional target application name.
    #[serde(default)]
    pub target_app: Option<String>,
    /// Preferred L2 Accessibility element ID from `observe_screen` (e.g. "ax-12").
    #[serde(default)]
    pub element_id: Option<String>,
    /// Optional visible label/text to match in the target app's live AX tree (e.g. "软件设计师", "下载").
    #[serde(default)]
    pub text_match: Option<String>,
    /// Optional normalized X coordinate in `0..=1000` (HiDPI-safe).
    #[serde(default)]
    pub x_norm: Option<f64>,
    /// Optional normalized Y coordinate in `0..=1000` (HiDPI-safe).
    #[serde(default)]
    pub y_norm: Option<f64>,
    /// Text to type (for `type_text`).
    #[serde(default)]
    pub text: Option<String>,
    /// Key name (for `key_press`).
    #[serde(default)]
    pub key: Option<String>,
    /// Scroll delta in pixels for `scroll` (negative = down, positive = up; default: -700 = ~1 viewport).
    #[serde(default)]
    pub delta_y: Option<i32>,
    /// When true, bypasses L2 AXPress/InvokePattern and dispatches L3 cursor-restoring mouse click directly at the element's center (helpful for Shadow-DOM web elements like Reddit).
    #[serde(default)]
    pub force_mouse: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListCdpTargetsParams {
    /// Optional explicit list of local ports to probe (defaults to CUE_CDP_PORTS or 9222..=9229).
    #[serde(default)]
    pub ports: Option<Vec<u16>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DispatchTaskParams {
    /// Target CDP ID from `list_cdp_targets` (e.g. "9222:PAGE_ID"), port ("9222"), or profile ("antigravity", "claude-desktop").
    pub target_id: String,
    /// Prompt text to inject silently into the AI desktop sub-agent (never uses OS clipboard).
    pub prompt: String,
    /// Optional app profile override ("antigravity", "claude-desktop", "cursor", "chatgpt", "generic-electron").
    #[serde(default)]
    pub profile_override: Option<String>,
    /// Maximum wait timeout in milliseconds (default: 120000).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitTasksParams {
    /// List of `task_id`s returned by `dispatch_task` to await concurrently.
    pub task_ids: Vec<String>,
    /// Maximum wait timeout in milliseconds (default: 120000).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CdpObserveParams {
    /// Target CDP ID from `list_cdp_targets` (e.g. "9222:PAGE_ID"), port ("9222"), or window title substring.
    pub target_id: String,
    /// Optional substring filter to locate specific visible elements (e.g. "软件设计师", "下载").
    #[serde(default)]
    pub query: Option<String>,
    /// Maximum number of DOM elements to return (1..=200, default: 60).
    #[serde(default)]
    pub max_elements: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CdpActionParams {
    /// Target CDP ID from `list_cdp_targets`, port ("9222"), or window title substring.
    pub target_id: String,
    /// Action: "click", "double_click", "right_click", "hover", "type_text", "press_key", or "scroll".
    pub action: String,
    /// CSS selector (e.g. `[data-cue-id="cue-3"]` returned by `cdp_observe`).
    #[serde(default)]
    pub selector: Option<String>,
    /// Visible text, title, or aria-label to match (e.g. "软件设计师", "资源声明.txt", "下载").
    #[serde(default)]
    pub text_match: Option<String>,
    /// Require exact text equality instead of substring match (default: false).
    #[serde(default)]
    pub exact_match: Option<bool>,
    /// Text to inject via CDP `Input.insertText` (for `type_text`, never touches OS clipboard).
    #[serde(default)]
    pub input_text: Option<String>,
    /// Key name for `press_key` (e.g. "Enter", "Escape").
    #[serde(default)]
    pub key: Option<String>,
    /// Scroll delta Y in pixels (for `scroll`, default: 400).
    #[serde(default)]
    pub delta_y: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PreflightPermissionsParams {
    /// When true (default), triggers native OS permission prompts (e.g. macOS Accessibility & Screen Recording) immediately if missing.
    #[serde(default)]
    pub prompt: Option<bool>,
    /// When true, automatically opens OS Privacy & Security settings to the missing permission pane.
    #[serde(default)]
    pub open_settings: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExcelCellParam {
    /// A1-style cell coordinate (e.g. "A1", "B2").
    pub cell: String,
    /// Literal value to write.
    #[serde(default)]
    pub value: Option<String>,
    /// Excel formula (e.g. "=SUM(B2:B10)").
    #[serde(default)]
    pub formula: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExcelControlParams {
    /// Action: "read_offline", "write_offline", "live_list_open", "live_read", or "live_write".
    pub action: String,
    /// File path for offline Excel read/write (`.xlsx`, `.xlsm`, `.xls`, `.ods`).
    #[serde(default)]
    pub path: Option<String>,
    /// Optional worksheet name.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Maximum rows to return for `read_offline` (1..=2000, default: 200).
    #[serde(default)]
    pub max_rows: Option<usize>,
    /// Cells/formulas to write for `write_offline`.
    #[serde(default)]
    pub cells: Option<Vec<ExcelCellParam>>,
    /// Create workbook automatically if missing for `write_offline` (default: true).
    #[serde(default)]
    pub create_if_missing: Option<bool>,
    /// Cell or range (e.g. "A1" or "A1:E10") for `live_read` / `live_write`.
    #[serde(default)]
    pub range_or_cell: Option<String>,
    /// Cell value or formula string for `live_write`.
    #[serde(default)]
    pub value: Option<String>,
    /// Whether to save the active workbook after `live_write` (default: false).
    #[serde(default)]
    pub save: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct KillSwitchParams {
    /// Action: "status" (default), "trigger" (emergency stop all tasks), or "reset".
    #[serde(default)]
    pub action: Option<String>,
    /// Optional reason recorded when triggering the kill switch.
    #[serde(default)]
    pub reason: Option<String>,
}

#[tool_router(server_handler)]
impl CueMcpServer {
    #[tool(
        description = "Upfront Permission Preflight — CALL THIS FIRST before starting any L2/L3 GUI workflow. Checks host Accessibility & Screen Recording permissions and triggers native OS permission prompts up front so automation never stalls mid-task."
    )]
    async fn preflight_permissions(
        &self,
        Parameters(params): Parameters<PreflightPermissionsParams>,
    ) -> String {
        let should_prompt = params.prompt.unwrap_or(true);
        let open_settings = params.open_settings.unwrap_or(false);
        let res = if should_prompt {
            self.os_driver.request_permissions(open_settings).await
        } else {
            self.os_driver.check_permissions().await
        };
        match res {
            Ok(status) => json!({
                "ok": status.all_granted,
                "permissions": status,
                "next_step": if status.all_granted {
                    "All host permissions granted. Safe to proceed with L1/L2/L3 orchestration."
                } else {
                    "Grant the missing OS permissions now before invoking observe_screen or gui_action. (L1 CDP tools still work immediately.)"
                }
            })
            .to_string(),
            Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
        }
    }

    #[tool(
        description = "L1 Lock-Free Shell Execution. Runs a command directly on the host OS with timeout, SafetyGuard high-risk interception, and Global Kill Switch cancellation."
    )]
    async fn exec_command(&self, Parameters(params): Parameters<ExecCommandParams>) -> String {
        if let Err(blocked) = self.safety.authorize_command(&params.command).await {
            return json!({ "ok": false, "blocked": true, "error": blocked }).to_string();
        }

        let token = self.safety.child_token();
        let timeout_ms = params.timeout_ms.unwrap_or(30_000).clamp(1_000, 600_000);

        match self
            .os_driver
            .exec_command(&params.command, params.cwd.as_deref(), timeout_ms, token)
            .await
        {
            Ok(res) => json!({ "ok": res.exit_code == 0, "result": res }).to_string(),
            Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
        }
    }

    #[tool(
        description = "L1/L2 Window Control. List visible host windows, launch an app (optionally with `--remote-debugging-port` for silent CDP control), focus, or close a window."
    )]
    async fn window_control(&self, Parameters(params): Parameters<WindowControlParams>) -> String {
        if self.safety.is_killed() {
            return json!({ "ok": false, "error": "Global Kill Switch is active" }).to_string();
        }

        match params.action.to_lowercase().as_str() {
            "list" => match self.os_driver.list_windows().await {
                Ok(windows) => json!({ "ok": true, "windows": windows }).to_string(),
                Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
            },
            "launch" => {
                let Some(app) = params.app.as_deref() else {
                    return json!({ "ok": false, "error": "`app` is required for launch" }).to_string();
                };
                let _guard = self.locks.lock_app(app).await;
                let extra = params.extra_args.unwrap_or_default();
                match self.os_driver.launch_app(app, params.cdp_port, &extra).await {
                    Ok(res) => json!({ "ok": true, "launched": res }).to_string(),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
                }
            }
            "focus" => {
                let Some(app) = params.app.as_deref() else {
                    return json!({ "ok": false, "error": "`app` is required for focus" }).to_string();
                };
                // Foreground focus switching uses the Tier-3 global lock
                let _guard = self.locks.lock_global_input().await;
                match self.os_driver.focus_window(app).await {
                    Ok(msg) => json!({ "ok": true, "detail": msg }).to_string(),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
                }
            }
            "close" => {
                let Some(app) = params.app.as_deref() else {
                    return json!({ "ok": false, "error": "`app` is required for close" }).to_string();
                };
                let _guard = self.locks.lock_app(app).await;
                match self.os_driver.close_window(app).await {
                    Ok(msg) => json!({ "ok": true, "detail": msg }).to_string(),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
                }
            }
            other => json!({
                "ok": false,
                "error": format!("unsupported action `{other}`; expected list, launch, focus, or close")
            })
            .to_string(),
        }
    }

    #[tool(
        description = "L2/L3 Screen Observation. Defaults to `tree` (compact OS Accessibility JSON to minimize tokens); also supports `vision` and `hybrid`."
    )]
    async fn observe_screen(&self, Parameters(params): Parameters<ObserveScreenParams>) -> String {
        if self.safety.is_killed() {
            return json!({ "ok": false, "error": "Global Kill Switch is active" }).to_string();
        }

        if let Ok(perms) = self.os_driver.check_permissions().await {
            if perms.platform == "macos" && !perms.accessibility_granted {
                return json!({
                    "ok": false,
                    "needs_permission": true,
                    "permissions": perms,
                    "error": "Accessibility permission not granted yet. Call `preflight_permissions(prompt=true, open_settings=true)` first so the user grants permissions up front instead of mid-task."
                })
                .to_string();
            }
        }

        let mode = match params
            .mode
            .as_deref()
            .unwrap_or("tree")
            .to_lowercase()
            .as_str()
        {
            "vision" => ObserveMode::Vision,
            "hybrid" => ObserveMode::Hybrid,
            _ => ObserveMode::Tree,
        };
        let depth = params.max_depth.unwrap_or(22).clamp(1, 35);

        let _app_guard = match params.target_app.as_deref() {
            Some(app) => Some(self.locks.lock_app(app).await),
            None => None,
        };

        let compact = params.compact.unwrap_or(true);
        match self
            .os_driver
            .observe_screen(
                mode,
                params.target_app.as_deref(),
                params.query.as_deref(),
                depth,
            )
            .await
        {
            Ok(obs) if compact => format_compact_observation(&obs),
            Ok(obs) => json!({ "ok": true, "observation": obs }).to_string(),
            Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
        }
    }

    #[tool(
        description = "L2/L3 Unified GUI Action (Tier-3 globally serialized). Prefers `element_id` from Accessibility tree, or accepts HiDPI-safe `0..=1000` normalized coordinates (`x_norm`, `y_norm`)."
    )]
    async fn gui_action(&self, Parameters(params): Parameters<GuiActionParams>) -> String {
        if self.safety.is_killed() {
            return json!({ "ok": false, "error": "Global Kill Switch is active" }).to_string();
        }

        if let Ok(perms) = self.os_driver.check_permissions().await {
            if perms.platform == "macos" && !perms.accessibility_granted {
                return json!({
                    "ok": false,
                    "needs_permission": true,
                    "permissions": perms,
                    "error": "Accessibility permission not granted yet. Call `preflight_permissions(prompt=true, open_settings=true)` first before executing GUI actions."
                })
                .to_string();
            }
        }

        let action = match params.action.to_lowercase().as_str() {
            "click" => GuiActionKind::Click,
            "double_click" => GuiActionKind::DoubleClick,
            "right_click" => GuiActionKind::RightClick,
            "type_text" => GuiActionKind::TypeText,
            "key_press" => GuiActionKind::KeyPress,
            "scroll" => GuiActionKind::Scroll,
            other => {
                return json!({ "ok": false, "error": format!("unknown gui_action `{other}`") })
                    .to_string();
            }
        };

        let point = match (params.x_norm, params.y_norm) {
            (Some(x), Some(y)) => match NormalizedPoint::new(x, y) {
                Ok(p) => Some(p),
                Err(e) => return json!({ "ok": false, "error": e.to_string() }).to_string(),
            },
            _ => None,
        };

        let req = GuiActionRequest {
            action,
            target_app: params.target_app,
            element_id: params.element_id,
            text_match: params.text_match,
            point,
            text: params.text,
            key: params.key,
            delta_y: params.delta_y,
            force_mouse: params.force_mouse,
        };

        // Tier-3 global serial lock protects real mouse/keyboard interactions
        let _global_guard = self.locks.lock_global_input().await;

        match self.os_driver.gui_action(&req).await {
            Ok(res) => json!({ "ok": true, "result": res }).to_string(),
            Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
        }
    }

    #[tool(
        description = "L1 CDP Discovery. Scans local debugging ports (default 9222..=9229) to find running AI desktop apps (Antigravity, Claude Desktop, Cursor, ChatGPT, Electron) ready for silent background orchestration."
    )]
    async fn list_cdp_targets(
        &self,
        Parameters(params): Parameters<ListCdpTargetsParams>,
    ) -> String {
        let targets = self.orchestrator.discover(params.ports.as_deref()).await;
        json!({
            "ok": true,
            "count": targets.len(),
            "targets": targets,
            "hint": if targets.is_empty() {
                "No CDP targets found. Launch apps with `--remote-debugging-port=9222` (see install.md)."
            } else {
                "Use `target_id` with `dispatch_task` to run concurrent background sub-agent prompts."
            }
        })
        .to_string()
    }

    #[tool(
        description = "L1 Async Sub-Agent Dispatch. Silently injects a prompt into a CDP-enabled AI desktop app (no focus hijack, no clipboard) and immediately returns a `task_id`. Call `dispatch_task` multiple times across different windows, then collect all replies concurrently with `wait_tasks`."
    )]
    async fn dispatch_task(&self, Parameters(params): Parameters<DispatchTaskParams>) -> String {
        let token = self.safety.child_token();
        let req = DispatchRequest {
            target_id: params.target_id,
            prompt: params.prompt,
            profile_override: params.profile_override,
            timeout_ms: params.timeout_ms.unwrap_or(120_000),
        };

        match self.orchestrator.dispatch_task(req, token).await {
            Ok(receipt) => json!({ "ok": true, "receipt": receipt }).to_string(),
            Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
        }
    }

    #[tool(
        description = "L1 Concurrent Sub-Agent Join. Concurrently awaits one or more `task_id`s from `dispatch_task` through the Generating -> Stabilizing -> Completed state machine and returns their full Markdown replies."
    )]
    async fn wait_tasks(&self, Parameters(params): Parameters<WaitTasksParams>) -> String {
        let token = self.safety.child_token();
        let timeout_ms = params.timeout_ms.unwrap_or(120_000).clamp(1_000, 600_000);
        let results = self
            .orchestrator
            .wait_tasks(&params.task_ids, timeout_ms, token)
            .await;

        json!({
            "ok": true,
            "completed_count": results.iter().filter(|t| t.state == cue_cdp_agent::TaskState::Completed).count(),
            "tasks": results
        })
        .to_string()
    }

    #[tool(
        description = "L1 Silent Electron/Chromium DOM Observation. Inspects visible interactive elements and text inside any CDP-enabled desktop app (e.g., BaiduNetdisk, Antigravity, Claude, Slack) without stealing OS focus or taking screenshots."
    )]
    async fn cdp_observe(&self, Parameters(params): Parameters<CdpObserveParams>) -> String {
        if self.safety.is_killed() {
            return json!({ "ok": false, "error": "Global Kill Switch is active" }).to_string();
        }
        let target = match self
            .orchestrator
            .resolve_target_info(&params.target_id)
            .await
        {
            Ok(t) => t,
            Err(e) => return json!({ "ok": false, "error": e.to_string() }).to_string(),
        };
        let token = self.safety.child_token();
        let limit = params.max_elements.unwrap_or(60).clamp(1, 200);
        match observe_cdp_dom(&target, params.query.as_deref(), limit, token).await {
            Ok(snapshot) => json!({ "ok": true, "snapshot": snapshot }).to_string(),
            Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
        }
    }

    #[tool(
        description = "L1 Silent Electron/Chromium GUI Action (Per-Target Serial). Clicks, double-clicks, right-clicks, hovers, types, presses keys, or scrolls inside any CDP-enabled desktop app via CDP input events — zero OS focus hijack, zero mouse cursor hijack, zero clipboard contention."
    )]
    async fn cdp_action(&self, Parameters(params): Parameters<CdpActionParams>) -> String {
        if self.safety.is_killed() {
            return json!({ "ok": false, "error": "Global Kill Switch is active" }).to_string();
        }
        let target = match self
            .orchestrator
            .resolve_target_info(&params.target_id)
            .await
        {
            Ok(t) => t,
            Err(e) => return json!({ "ok": false, "error": e.to_string() }).to_string(),
        };
        let _guard = self.locks.lock_app(&target.target_id).await;
        let token = self.safety.child_token();
        let req = CdpDomActionRequest {
            target_id: target.target_id.clone(),
            action: params.action,
            selector: params.selector,
            text_match: params.text_match,
            exact_match: params.exact_match.unwrap_or(false),
            input_text: params.input_text,
            key: params.key,
            delta_y: params.delta_y,
        };
        match perform_cdp_action(&target, &req, token).await {
            Ok(res) => json!({ "ok": true, "result": res }).to_string(),
            Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
        }
    }

    #[tool(
        description = "L1/L2 Excel Automation. Supports lock-free offline `.xlsx`/`.xls`/`.ods` reading (`read_offline` via calamine) and editing (`write_offline` via umya-spreadsheet), plus live Microsoft Excel process control (`live_list_open`, `live_read`, `live_write` via macOS AppleScript or Windows COM) without stealing focus."
    )]
    async fn excel_control(&self, Parameters(params): Parameters<ExcelControlParams>) -> String {
        if self.safety.is_killed() {
            return json!({ "ok": false, "error": "Global Kill Switch is active" }).to_string();
        }

        match params.action.to_lowercase().as_str() {
            "read_offline" => {
                let Some(path) = params.path else {
                    return json!({ "ok": false, "error": "`path` is required for read_offline" })
                        .to_string();
                };
                let max_rows = params.max_rows.unwrap_or(200);
                match read_workbook_offline(path, params.sheet, max_rows).await {
                    Ok(res) => json!({ "ok": true, "workbook": res }).to_string(),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
                }
            }
            "write_offline" => {
                let Some(path) = params.path else {
                    return json!({ "ok": false, "error": "`path` is required for write_offline" })
                        .to_string();
                };
                // Per-file Tier-2 lock prevents concurrent writes to the exact same .xlsx file
                let _guard = self.locks.lock_app(&format!("xlsx:{path}")).await;
                let cells: Vec<CellWrite> = params
                    .cells
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| CellWrite {
                        cell: c.cell,
                        value: c.value,
                        formula: c.formula,
                    })
                    .collect();
                let create_if_missing = params.create_if_missing.unwrap_or(true);
                match write_workbook_offline(path, params.sheet, cells, create_if_missing).await {
                    Ok(res) => json!({ "ok": true, "result": res }).to_string(),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
                }
            }
            "live_list_open" | "live_read" | "live_write" => {
                let _guard = self.locks.lock_app("microsoft-excel").await;
                let live_act = params.action.trim_start_matches("live_");
                let mapped = if live_act == "list_open" {
                    "list_open"
                } else {
                    params.action.as_str()
                };
                match live_excel_action(
                    mapped,
                    params.sheet.as_deref(),
                    params.range_or_cell.as_deref(),
                    params.value.as_deref(),
                    params.save.unwrap_or(false),
                )
                .await
                {
                    Ok(res) => json!({ "ok": true, "result": res }).to_string(),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }).to_string(),
                }
            }
            other => json!({
                "ok": false,
                "error": format!("unsupported excel_control action `{other}`; expected read_offline, write_offline, live_list_open, live_read, or live_write")
            })
            .to_string(),
        }
    }

    #[tool(
        description = "Global Emergency Brake (Kill Switch). Query status, trigger immediate cancellation of all running shell commands and background sub-agent tasks via CancellationToken, or reset after inspection."
    )]
    async fn kill_switch(&self, Parameters(params): Parameters<KillSwitchParams>) -> String {
        let action = params.action.as_deref().unwrap_or("status").to_lowercase();
        let status = match action.as_str() {
            "trigger" | "stop" | "abort" => self.safety.trigger_kill(
                params
                    .reason
                    .unwrap_or_else(|| "triggered via MCP tool".into()),
            ),
            "reset" | "resume" => self.safety.reset_kill(),
            _ => self.safety.status(),
        };
        json!({
            "ok": true,
            "kill_switch": status,
            "active_tasks": self.orchestrator.list_tasks().len(),
            "tracked_app_locks": self.locks.tracked_app_locks()
        })
        .to_string()
    }
}

/// Formats a `ScreenObservation` into an ultra-compact single-line-per-element text view
/// (~85% fewer tokens than raw JSON, preventing LLM tool-output spill-to-disk).
/// Coordinates `@(nx,ny)` are pre-normalized to `0..=1000` for immediate `gui_action` reuse.
fn format_compact_observation(obs: &cue_os_driver::ScreenObservation) -> String {
    let sw = obs.screen_width.max(1) as f64;
    let sh = obs.screen_height.max(1) as f64;
    let app = obs.target_app.as_deref().unwrap_or("frontmost");

    let mut lines = Vec::new();
    let count = obs.tree.as_ref().map(|t| t.children.len()).unwrap_or(0);
    lines.push(format!(
        "# Screen {}x{} | App: {} | Nodes: {} | Coords: 0..1000 normalized",
        obs.screen_width, obs.screen_height, app, count
    ));

    if let Some(ref root) = obs.tree {
        for node in &root.children {
            let short_role = node.role.strip_prefix("AX").unwrap_or(&node.role);
            let clean_name = node.name.replace('\n', " ");
            if let Some(ref b) = node.bounds {
                let nx = ((((b.x as f64) + (b.width as f64) / 2.0) / sw) * 1000.0)
                    .clamp(0.0, 1000.0)
                    .round() as i32;
                let ny = ((((b.y as f64) + (b.height as f64) / 2.0) / sh) * 1000.0)
                    .clamp(0.0, 1000.0)
                    .round() as i32;
                lines.push(format!(
                    "[{}] {} \"{}\" @({},{})",
                    node.element_id, short_role, clean_name, nx, ny
                ));
            } else {
                lines.push(format!(
                    "[{}] {} \"{}\"",
                    node.element_id, short_role, clean_name
                ));
            }
        }
    } else {
        lines.push(format!("Note: {}", obs.note));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cue_os_driver::{Rect, ScreenObservation, UiNode};

    #[test]
    fn compact_observation_formats_normalized_centers_cleanly() {
        let obs = ScreenObservation {
            mode: ObserveMode::Tree,
            target_app: Some("Google Chrome".into()),
            tree: Some(UiNode {
                element_id: "root".into(),
                role: "AXApplication".into(),
                name: "Google Chrome".into(),
                value: None,
                bounds: None,
                children: vec![UiNode {
                    element_id: "ax-0".into(),
                    role: "AXLink".into(),
                    name: "Reddit Post".into(),
                    value: None,
                    bounds: Some(Rect {
                        x: 400,
                        y: 450,
                        width: 200,
                        height: 100,
                    }),
                    children: vec![],
                }],
            }),
            screen_width: 1000,
            screen_height: 1000,
            note: "ok".into(),
        };

        let out = format_compact_observation(&obs);
        assert!(out.contains("# Screen 1000x1000 | App: Google Chrome | Nodes: 1"));
        assert!(out.contains("[ax-0] Link \"Reddit Post\" @(500,500)"));
    }
}
