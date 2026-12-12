use std::collections::HashSet;
use std::sync::Arc;

use cue_cdp_agent::{
    observe_cdp_dom, perform_cdp_action, CdpDomActionRequest, DispatchRequest, SubAgentOrchestrator,
};
use cue_os_driver::{
    excel::{
        live_excel_action, read_workbook_offline, validate_and_canonicalize_excel_path,
        write_workbook_offline, CellWrite,
    },
    GuiActionKind, GuiActionRequest, NormalizedPoint, ObserveMode, OsDriver,
};
use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock, Implementation, InitializeResult, ServerCapabilities},
    schemars, tool, tool_handler, tool_router, ServerHandler,
};
use serde::Deserialize;
use serde_json::{json, Value};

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

fn ok_json(value: Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

fn ok_text(text: String) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text)])
}

fn err_json(value: Value) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(value.to_string())])
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExecCommandParams {
    /// Shell command to execute on the host machine (L1 lock-free layer).
    pub command: String,
    /// Optional working directory.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Execution timeout in milliseconds (1000..=600000, default: 30000).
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
    /// Optional `--remote-debugging-port` (1..=65535) when launching an Electron/Chromium app.
    #[serde(default)]
    pub cdp_port: Option<u16>,
    /// Extra CLI arguments forwarded on `launch`.
    #[serde(default)]
    pub extra_args: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ObserveScreenParams {
    /// Observation mode: "tree" (default, low-token AX text/JSON), "vision", or "hybrid".
    #[serde(default)]
    pub mode: Option<String>,
    /// Optional target application name to scope the observation.
    #[serde(default)]
    pub target_app: Option<String>,
    /// Optional substring query to filter AX elements (e.g. "软件设计师", "下载").
    #[serde(default)]
    pub query: Option<String>,
    /// Maximum Accessibility tree traversal depth (1..=35, default: 22).
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// When true (default), returns compact single-line-per-element text (~60-85% fewer tokens). Set false for full JSON.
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
    /// Optional visible label/text to match in the target app's live AX tree.
    #[serde(default)]
    pub text_match: Option<String>,
    /// Optional normalized X coordinate in `0..=1000` (must be paired with `y_norm`).
    #[serde(default)]
    pub x_norm: Option<f64>,
    /// Optional normalized Y coordinate in `0..=1000` (must be paired with `x_norm`).
    #[serde(default)]
    pub y_norm: Option<f64>,
    /// Text to type (for `type_text`).
    #[serde(default)]
    pub text: Option<String>,
    /// Key name or combo (for `key_press`, e.g. "enter", "cmd+c", "ctrl+a").
    #[serde(default)]
    pub key: Option<String>,
    /// Scroll delta in pixels for `scroll` (-5000..=5000; negative = down, positive = up; default: -700).
    #[serde(default)]
    pub delta_y: Option<i32>,
    /// When true, bypasses L2 AXPress/InvokePattern and dispatches L3 cursor-restoring mouse click directly.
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
    /// Maximum wait timeout in milliseconds (5000..=600000, default: 120000).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitTasksParams {
    /// Non-empty list of `task_id`s returned by `dispatch_task` to await concurrently.
    pub task_ids: Vec<String>,
    /// Maximum wait timeout in milliseconds (1000..=600000, default: 120000).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CdpObserveParams {
    /// Target CDP ID from `list_cdp_targets` (e.g. "9222:PAGE_ID"), port ("9222"), or window title substring.
    pub target_id: String,
    /// Optional substring filter to locate specific visible elements.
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
    /// Action: "click", "double_click", "right_click", "hover", "type_text", "press_key", "scroll", or "new_tab".
    pub action: String,
    /// CSS selector (e.g. `[data-cue-id="cue-3"]` returned by `cdp_observe`).
    #[serde(default)]
    pub selector: Option<String>,
    /// Visible text, title, or aria-label to match.
    #[serde(default)]
    pub text_match: Option<String>,
    /// Require exact text equality instead of substring match (default: false).
    #[serde(default)]
    pub exact_match: Option<bool>,
    /// Text to inject via CDP `Input.insertText` (for `type_text`) or URL (for `new_tab`).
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
    /// When true (default), triggers native OS permission prompts immediately if missing.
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
    /// Cell value string for `live_write`.
    #[serde(default)]
    pub value: Option<String>,
    /// Whether to save the active workbook after `live_write` (default: false).
    #[serde(default)]
    pub save: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct KillSwitchParams {
    /// Action: "status" (default), "trigger" (emergency stop all tasks), or "reset" (requires out-of-band opt-in).
    #[serde(default)]
    pub action: Option<String>,
    /// Optional reason recorded when triggering the kill switch.
    #[serde(default)]
    pub reason: Option<String>,
}

#[tool_router]
impl CueMcpServer {
    #[tool(
        description = "Upfront Permission Preflight — CALL THIS FIRST before starting any L2/L3 GUI workflow. Checks host Accessibility & Screen Recording permissions and triggers native OS permission prompts up front so automation never stalls mid-task."
    )]
    async fn preflight_permissions(
        &self,
        Parameters(params): Parameters<PreflightPermissionsParams>,
    ) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }
        let should_prompt = params.prompt.unwrap_or(true);
        let open_settings = params.open_settings.unwrap_or(false);
        let res = if should_prompt {
            self.os_driver.request_permissions(open_settings).await
        } else {
            self.os_driver.check_permissions().await
        };
        match res {
            Ok(status) => ok_json(json!({
                "ok": status.all_granted,
                "permissions": status,
                "next_step": if status.all_granted {
                    "All host permissions granted. Safe to proceed with L1/L2/L3 orchestration."
                } else {
                    "Grant the missing OS permissions now before invoking observe_screen or gui_action. (L1 CDP tools still work immediately.)"
                }
            })),
            Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
        }
    }

    #[tool(
        description = "L1 Lock-Free Shell Execution. Runs a command directly on the host OS with process-group cleanup, output truncation, SafetyGuard high-risk interception, and Global Kill Switch cancellation."
    )]
    async fn exec_command(
        &self,
        Parameters(params): Parameters<ExecCommandParams>,
    ) -> CallToolResult {
        if let Err(blocked) = self.safety.authorize_command(&params.command).await {
            return err_json(json!({ "ok": false, "blocked": true, "error": blocked }));
        }

        let token = self.safety.child_token();
        let timeout_ms = params.timeout_ms.unwrap_or(30_000).clamp(1_000, 600_000);

        match self
            .os_driver
            .exec_command(&params.command, params.cwd.as_deref(), timeout_ms, token)
            .await
        {
            Ok(res) if res.exit_code == 0 => ok_json(json!({ "ok": true, "result": res })),
            Ok(res) => err_json(json!({ "ok": false, "result": res })),
            Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
        }
    }

    #[tool(
        description = "L1/L2 Window Control. List visible host windows, launch an app (optionally with `--remote-debugging-port` for silent CDP control), focus, or close a window."
    )]
    async fn window_control(
        &self,
        Parameters(params): Parameters<WindowControlParams>,
    ) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }

        match params.action.trim().to_ascii_lowercase().as_str() {
            "list" => match self.os_driver.list_windows().await {
                Ok(windows) => ok_json(json!({ "ok": true, "windows": windows })),
                Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
            },
            "launch" => {
                let Some(app) = params
                    .app
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return err_json(
                        json!({ "ok": false, "error": "`app` is required and must be non-empty for launch" }),
                    );
                };
                if params.cdp_port == Some(0) {
                    return err_json(
                        json!({ "ok": false, "error": "`cdp_port` must be in 1..=65535" }),
                    );
                }
                let _guard = self.locks.lock_app(app).await;
                let extra = params.extra_args.unwrap_or_default();
                match self
                    .os_driver
                    .launch_app(app, params.cdp_port, &extra)
                    .await
                {
                    Ok(res) => ok_json(json!({ "ok": true, "launched": res })),
                    Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
                }
            }
            "focus" => {
                let Some(app) = params
                    .app
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return err_json(
                        json!({ "ok": false, "error": "`app` is required and must be non-empty for focus" }),
                    );
                };
                // Canonical lock order: Tier-2 per-app lock BEFORE Tier-3 global lock
                let _app_guard = self.locks.lock_app(app).await;
                let _global_guard = self.locks.lock_global_input().await;
                match self.os_driver.focus_window(app).await {
                    Ok(msg) => ok_json(json!({ "ok": true, "detail": msg })),
                    Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
                }
            }
            "close" => {
                let Some(app) = params
                    .app
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return err_json(
                        json!({ "ok": false, "error": "`app` is required and must be non-empty for close" }),
                    );
                };
                let _guard = self.locks.lock_app(app).await;
                match self.os_driver.close_window(app).await {
                    Ok(msg) => ok_json(json!({ "ok": true, "detail": msg })),
                    Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
                }
            }
            other => err_json(json!({
                "ok": false,
                "error": format!("unsupported action `{other}`; expected list, launch, focus, or close")
            })),
        }
    }

    #[tool(
        description = "L2/L3 Screen Observation. Defaults to `tree` (compact OS Accessibility text to minimize tokens); also supports `vision` and `hybrid`."
    )]
    async fn observe_screen(
        &self,
        Parameters(params): Parameters<ObserveScreenParams>,
    ) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }

        if let Ok(perms) = self.os_driver.check_permissions().await {
            if perms.platform == "macos" && !perms.accessibility_granted {
                return err_json(json!({
                    "ok": false,
                    "needs_permission": true,
                    "permissions": perms,
                    "error": "Accessibility permission not granted yet. Call `preflight_permissions(prompt=true, open_settings=true)` first."
                }));
            }
        }

        let mode = match params
            .mode
            .as_deref()
            .unwrap_or("tree")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "tree" => ObserveMode::Tree,
            "vision" => ObserveMode::Vision,
            "hybrid" => ObserveMode::Hybrid,
            other => {
                return err_json(json!({
                    "ok": false,
                    "error": format!("unsupported observe_screen mode `{other}`; expected tree, vision, or hybrid")
                }));
            }
        };

        if let Some(d) = params.max_depth {
            if d == 0 {
                return err_json(json!({
                    "ok": false,
                    "error": "`max_depth` must be >= 1 (1..=35)"
                }));
            }
        }
        let depth = params.max_depth.unwrap_or(22).clamp(1, 35);

        if let Some(ref raw_app) = params.target_app {
            if raw_app.trim().is_empty() {
                return err_json(json!({
                    "ok": false,
                    "error": "`target_app` must not be empty when provided"
                }));
            }
        }
        let target_app = params.target_app.as_deref().map(str::trim);

        let _app_guard = match target_app {
            Some(app) => Some(self.locks.lock_app(app).await),
            None => None,
        };

        let compact = params.compact.unwrap_or(true);
        match self
            .os_driver
            .observe_screen(mode, target_app, params.query.as_deref(), depth)
            .await
        {
            Ok(obs) if compact => ok_text(format_compact_observation(&obs)),
            Ok(obs) => ok_json(json!({ "ok": true, "observation": obs })),
            Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
        }
    }

    #[tool(
        description = "L2/L3 Unified GUI Action (Tier-2 + Tier-3 serialized). Prefers `element_id` from Accessibility tree, or accepts HiDPI-safe `0..=1000` normalized coordinates (`x_norm`, `y_norm`)."
    )]
    async fn gui_action(&self, Parameters(params): Parameters<GuiActionParams>) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }

        if let Ok(perms) = self.os_driver.check_permissions().await {
            if perms.platform == "macos" && !perms.accessibility_granted {
                return err_json(json!({
                    "ok": false,
                    "needs_permission": true,
                    "permissions": perms,
                    "error": "Accessibility permission not granted yet. Call `preflight_permissions(prompt=true, open_settings=true)` first."
                }));
            }
        }

        let action = match params.action.trim().to_ascii_lowercase().as_str() {
            "click" => GuiActionKind::Click,
            "double_click" => GuiActionKind::DoubleClick,
            "right_click" => GuiActionKind::RightClick,
            "type_text" => GuiActionKind::TypeText,
            "key_press" => GuiActionKind::KeyPress,
            "scroll" => GuiActionKind::Scroll,
            other => {
                return err_json(
                    json!({ "ok": false, "error": format!("unknown gui_action `{other}`") }),
                );
            }
        };

        let point = match (params.x_norm, params.y_norm) {
            (Some(x), Some(y)) => {
                if !x.is_finite() || !y.is_finite() {
                    return err_json(
                        json!({ "ok": false, "error": "x_norm and y_norm must be finite numbers in 0..=1000" }),
                    );
                }
                match NormalizedPoint::new(x, y) {
                    Ok(p) => Some(p),
                    Err(e) => return err_json(json!({ "ok": false, "error": e.to_string() })),
                }
            }
            (Some(_), None) | (None, Some(_)) => {
                return err_json(json!({
                    "ok": false,
                    "error": "both `x_norm` and `y_norm` must be provided together"
                }));
            }
            (None, None) => None,
        };

        let clamped_delta = params.delta_y.map(|d| d.clamp(-5_000, 5_000));
        let target_app_clean = params
            .target_app
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let req = GuiActionRequest {
            action,
            target_app: target_app_clean.clone(),
            element_id: params.element_id,
            text_match: params.text_match,
            point,
            text: params.text,
            key: params.key,
            delta_y: clamped_delta,
            force_mouse: params.force_mouse,
        };

        // Canonical lock order: Tier-2 per-app lock (if scoped) BEFORE Tier-3 global lock
        let _app_guard = match target_app_clean.as_deref() {
            Some(app) => Some(self.locks.lock_app(app).await),
            None => None,
        };
        let _global_guard = self.locks.lock_global_input().await;

        match self.os_driver.gui_action(&req).await {
            Ok(res) => ok_json(json!({ "ok": true, "result": res })),
            Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
        }
    }

    #[tool(
        description = "L1 CDP Discovery. Scans local debugging ports (default 9222..=9229) to find running AI desktop apps (Antigravity, Claude Desktop, Cursor, ChatGPT, Electron) ready for silent background orchestration."
    )]
    async fn list_cdp_targets(
        &self,
        Parameters(params): Parameters<ListCdpTargetsParams>,
    ) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }
        let targets = self.orchestrator.discover(params.ports.as_deref()).await;
        ok_json(json!({
            "ok": true,
            "count": targets.len(),
            "targets": targets,
            "hint": if targets.is_empty() {
                "No CDP targets found. Launch apps with `--remote-debugging-port=9222` (see install.md)."
            } else {
                "Use `target_id` with `dispatch_task` to run concurrent background sub-agent prompts."
            }
        }))
    }

    #[tool(
        description = "L1 Async Sub-Agent Dispatch. Silently injects a prompt into a CDP-enabled AI desktop app (no focus hijack, no clipboard) and immediately returns a `task_id`. Call `dispatch_task` multiple times across different windows, then collect all replies concurrently with `wait_tasks`."
    )]
    async fn dispatch_task(
        &self,
        Parameters(params): Parameters<DispatchTaskParams>,
    ) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }
        let token = self.safety.child_token();
        let req = DispatchRequest {
            target_id: params.target_id,
            prompt: params.prompt,
            profile_override: params.profile_override,
            timeout_ms: params.timeout_ms.unwrap_or(120_000).clamp(5_000, 600_000),
        };

        match self.orchestrator.dispatch_task(req, token).await {
            Ok(receipt) => ok_json(json!({ "ok": true, "receipt": receipt })),
            Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
        }
    }

    #[tool(
        description = "L1 Concurrent Sub-Agent Join. Concurrently awaits one or more `task_id`s from `dispatch_task` through the Generating -> Stabilizing -> Completed state machine and returns their full Markdown replies."
    )]
    async fn wait_tasks(&self, Parameters(params): Parameters<WaitTasksParams>) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }
        if params.task_ids.is_empty() {
            return err_json(
                json!({ "ok": false, "error": "`task_ids` must contain at least one task_id" }),
            );
        }
        let mut seen = HashSet::new();
        let dedup_ids: Vec<String> = params
            .task_ids
            .into_iter()
            .filter(|id| !id.trim().is_empty() && seen.insert(id.clone()))
            .collect();
        if dedup_ids.is_empty() {
            return err_json(
                json!({ "ok": false, "error": "`task_ids` contains no non-empty IDs" }),
            );
        }

        let token = self.safety.child_token();
        let timeout_ms = params.timeout_ms.unwrap_or(120_000).clamp(1_000, 600_000);
        let results = self
            .orchestrator
            .wait_tasks(&dedup_ids, timeout_ms, token)
            .await;

        let all_ok = results
            .iter()
            .all(|t| t.state == cue_cdp_agent::TaskState::Completed);
        let payload = json!({
            "ok": all_ok,
            "completed_count": results.iter().filter(|t| t.state == cue_cdp_agent::TaskState::Completed).count(),
            "tasks": results
        });
        if all_ok {
            ok_json(payload)
        } else {
            err_json(payload)
        }
    }

    #[tool(
        description = "L1 Silent Electron/Chromium DOM Observation. Inspects visible interactive elements and text inside any CDP-enabled desktop app without stealing OS focus or taking screenshots."
    )]
    async fn cdp_observe(
        &self,
        Parameters(params): Parameters<CdpObserveParams>,
    ) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }
        if params.target_id.trim().is_empty() {
            return err_json(json!({ "ok": false, "error": "`target_id` must not be empty" }));
        }
        let target = match self
            .orchestrator
            .resolve_target_info(&params.target_id)
            .await
        {
            Ok(t) => t,
            Err(e) => return err_json(json!({ "ok": false, "error": e.to_string() })),
        };
        // Share the exact same per-target mutex used by `dispatch_task` and `cdp_action`
        let target_lock = self.orchestrator.target_lock(&target.target_id);
        let _guard = target_lock.lock_owned().await;

        let token = self.safety.child_token();
        let limit = params.max_elements.unwrap_or(60).clamp(1, 200);
        match observe_cdp_dom(&target, params.query.as_deref(), limit, token).await {
            Ok(snapshot) => ok_json(json!({ "ok": true, "snapshot": snapshot })),
            Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
        }
    }

    #[tool(
        description = "L1 Silent Electron/Chromium GUI Action (Per-Target Serial). Clicks, double-clicks, right-clicks, hovers, types, presses keys, or scrolls inside any CDP-enabled desktop app via CDP input events — zero OS focus hijack, zero mouse cursor hijack, zero clipboard contention."
    )]
    async fn cdp_action(&self, Parameters(params): Parameters<CdpActionParams>) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }
        if params.target_id.trim().is_empty() {
            return err_json(json!({ "ok": false, "error": "`target_id` must not be empty" }));
        }
        let target = match self
            .orchestrator
            .resolve_target_info(&params.target_id)
            .await
        {
            Ok(t) => t,
            Err(e) => return err_json(json!({ "ok": false, "error": e.to_string() })),
        };
        // Unified Tier-2 per-CDP-target lock shared with `dispatch_task` and `cdp_observe`
        let target_lock = self.orchestrator.target_lock(&target.target_id);
        let _guard = target_lock.lock_owned().await;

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
            Ok(res) => ok_json(json!({ "ok": true, "result": res })),
            Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
        }
    }

    #[tool(
        description = "L1/L2 Excel Automation. Supports offline `.xlsx`/`.xls`/`.ods` reading (`read_offline` via calamine) and editing (`write_offline` via umya-spreadsheet) with canonical path locking, plus live Microsoft Excel process control (`live_list_open`, `live_read`, `live_write`)."
    )]
    async fn excel_control(
        &self,
        Parameters(params): Parameters<ExcelControlParams>,
    ) -> CallToolResult {
        if self.safety.is_killed() {
            return err_json(json!({ "ok": false, "error": "Global Kill Switch is active" }));
        }

        let action_lower = params.action.trim().to_ascii_lowercase();
        match action_lower.as_str() {
            "read_offline" => {
                let Some(path) = params.path else {
                    return err_json(
                        json!({ "ok": false, "error": "`path` is required for read_offline" }),
                    );
                };
                let canon = match validate_and_canonicalize_excel_path(&path, false) {
                    Ok(p) => p,
                    Err(e) => return err_json(json!({ "ok": false, "error": e.to_string() })),
                };
                let canon_str = canon.display().to_string();
                let _guard = self.locks.lock_app(&format!("xlsx:{canon_str}")).await;
                let max_rows = params.max_rows.unwrap_or(200);
                match read_workbook_offline(canon_str, params.sheet, max_rows).await {
                    Ok(res) => ok_json(json!({ "ok": true, "workbook": res })),
                    Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
                }
            }
            "write_offline" => {
                let Some(path) = params.path else {
                    return err_json(
                        json!({ "ok": false, "error": "`path` is required for write_offline" }),
                    );
                };
                // Canonicalize BEFORE acquiring Tier-2 lock so `/tmp/x.xlsx` and `/private/tmp/x.xlsx`
                // share the exact same lock key and never race!
                let canon = match validate_and_canonicalize_excel_path(&path, true) {
                    Ok(p) => p,
                    Err(e) => return err_json(json!({ "ok": false, "error": e.to_string() })),
                };
                let canon_str = canon.display().to_string();
                let _guard = self.locks.lock_app(&format!("xlsx:{canon_str}")).await;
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
                match write_workbook_offline(canon_str, params.sheet, cells, create_if_missing)
                    .await
                {
                    Ok(res) => ok_json(json!({ "ok": true, "result": res })),
                    Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
                }
            }
            "live_list_open" | "live_read" | "live_write" => {
                let _guard = self.locks.lock_app("microsoft-excel").await;
                let mapped = if action_lower == "live_list_open" {
                    "list_open"
                } else {
                    action_lower.as_str()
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
                    Ok(res) => ok_json(json!({ "ok": true, "result": res })),
                    Err(e) => err_json(json!({ "ok": false, "error": e.to_string() })),
                }
            }
            other => err_json(json!({
                "ok": false,
                "error": format!("unsupported excel_control action `{other}`; expected read_offline, write_offline, live_list_open, live_read, or live_write")
            })),
        }
    }

    #[tool(
        description = "Global Emergency Brake (Kill Switch). Query status or trigger immediate cancellation of all running shell commands and background sub-agent tasks via CancellationToken. Resetting requires out-of-band operator action (HTTP /admin/kill-switch, Desktop UI, or CUE_ALLOW_MCP_KILL_RESET=1)."
    )]
    async fn kill_switch(
        &self,
        Parameters(params): Parameters<KillSwitchParams>,
    ) -> CallToolResult {
        let action = params
            .action
            .as_deref()
            .unwrap_or("status")
            .trim()
            .to_ascii_lowercase();
        match action.as_str() {
            "trigger" | "stop" | "abort" => {
                let status = self.safety.trigger_kill(
                    params
                        .reason
                        .unwrap_or_else(|| "triggered via MCP tool".into()),
                );
                ok_json(json!({
                    "ok": true,
                    "kill_switch": status,
                    "active_tasks": self.orchestrator.active_task_count(),
                    "tracked_app_locks": self.locks.tracked_app_locks()
                }))
            }
            "reset" | "resume" => {
                if std::env::var("CUE_ALLOW_MCP_KILL_RESET").as_deref() != Ok("1") {
                    return err_json(json!({
                        "ok": false,
                        "blocked": true,
                        "kill_switch": self.safety.status(),
                        "error": "Kill Switch cannot be self-reset by an LLM over MCP. Reset out-of-band via Desktop UI, authenticated POST /admin/kill-switch, server restart, or set CUE_ALLOW_MCP_KILL_RESET=1 for local dev."
                    }));
                }
                let status = self.safety.reset_kill();
                ok_json(json!({
                    "ok": true,
                    "kill_switch": status,
                    "active_tasks": self.orchestrator.active_task_count(),
                    "tracked_app_locks": self.locks.tracked_app_locks()
                }))
            }
            "status" => ok_json(json!({
                "ok": true,
                "kill_switch": self.safety.status(),
                "active_tasks": self.orchestrator.active_task_count(),
                "tracked_app_locks": self.locks.tracked_app_locks()
            })),
            other => err_json(json!({
                "ok": false,
                "error": format!("unsupported kill_switch action `{other}`; expected status, trigger, or reset")
            })),
        }
    }
}

#[tool_handler]
impl ServerHandler for CueMcpServer {
    fn get_info(&self) -> InitializeResult {
        let mut info = InitializeResult::default();
        info.server_info = Implementation::new("cue-mcp", env!("CARGO_PKG_VERSION"));
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(
            "computer-use-everythings host-level MCP server. Call preflight_permissions first before L2/L3 GUI workflows; prefer L1 shell, Excel, and CDP tools whenever available."
                .into(),
        );
        info
    }
}

/// Formats a `ScreenObservation` into an ultra-compact single-line-per-element text view
/// (~60-85% fewer tokens than raw JSON, preventing LLM tool-output spill-to-disk).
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
                let raw_nx = (((b.x as f64) + (b.width as f64) / 2.0) / sw) * 1000.0;
                let raw_ny = (((b.y as f64) + (b.height as f64) / 2.0) / sh) * 1000.0;
                let offscreen =
                    !(0.0..=1000.0).contains(&raw_nx) || !(0.0..=1000.0).contains(&raw_ny);
                if offscreen {
                    lines.push(format!(
                        "[{}] {} \"{}\" [offscreen]",
                        node.element_id, short_role, clean_name
                    ));
                } else {
                    lines.push(format!(
                        "[{}] {} \"{}\" @({},{})",
                        node.element_id,
                        short_role,
                        clean_name,
                        raw_nx.round() as i32,
                        raw_ny.round() as i32
                    ));
                }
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
    fn compact_observation_formats_normalized_centers_and_marks_offscreen() {
        let obs = ScreenObservation {
            mode: ObserveMode::Tree,
            target_app: Some("Google Chrome".into()),
            tree: Some(UiNode {
                element_id: "root".into(),
                role: "AXApplication".into(),
                name: "Google Chrome".into(),
                value: None,
                bounds: None,
                children: vec![
                    UiNode {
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
                    },
                    UiNode {
                        element_id: "ax-1".into(),
                        role: "AXStaticText".into(),
                        name: "Hidden Row".into(),
                        value: None,
                        bounds: Some(Rect {
                            x: 100,
                            y: 1200,
                            width: 200,
                            height: 20,
                        }),
                        children: vec![],
                    },
                ],
            }),
            screen_width: 1000,
            screen_height: 1000,
            note: "ok".into(),
        };

        let out = format_compact_observation(&obs);
        assert!(out.contains("# Screen 1000x1000 | App: Google Chrome | Nodes: 2"));
        assert!(out.contains("[ax-0] Link \"Reddit Post\" @(500,500)"));
        assert!(out.contains("[ax-1] StaticText \"Hidden Row\" [offscreen]"));
    }

    #[test]
    fn server_info_reports_cue_mcp_and_package_version() {
        let srv = CueMcpServer::new(
            cue_os_driver::create_os_driver(),
            SafetyGuard::with_default_gateway(),
        );
        let info = srv.get_info();
        assert_eq!(info.server_info.name, "cue-mcp");
        assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
    }
}
