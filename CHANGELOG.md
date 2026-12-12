# Changelog

All notable changes to `computer-use-everythings` will be documented in this file.

## [0.2.0] - 2026-12-12

### Added
- **Native macOS L2/L3 Driver (`crates/os-driver/src/macos.rs`)**:
  - Pure Rust FFI against `ApplicationServices`, `CoreFoundation`, and `CoreGraphics`.
  - Automatic Electron/Chromium `AXManualAccessibility` activation, silent background `AXPress`/`AXShowMenu`, cursor-restoring `CGEvent` fallback, and 500-char safe text truncation.
  - Upfront permission preflight (`AXIsProcessTrustedWithOptions` + `CGRequestScreenCaptureAccess`), `preflight_permissions` MCP tool, `--request-permissions` CLI flag, and Tauri Step-1 auto-preflight.
- **Native Windows L2/L3 Driver (`crates/os-driver/src/windows.rs`)**:
  - Native `uiautomation` (`UITreeWalker`, `UIInvokePattern`, `UIValuePattern`), silent `PostMessageW` background click/text/close, `CreateDesktopW` hidden desktop (`HiddenDesktop`), and cursor-restoring `SendInput` fallback.
- **Excel Automation (`crates/os-driver/src/excel.rs`, `excel_control` MCP tool)**:
  - Lock-free offline `.xlsx`/`.xls`/`.ods` reading (`calamine`) and `.xlsx` creation/editing with formulas (`umya-spreadsheet`).
  - Live Microsoft Excel process automation via macOS AppleScript and Windows COM (`GetActiveObject("Excel.Application")`).
- **Universal L1 CDP DOM Tools (`crates/cdp-agent/src/dom_ui.rs`)**:
  - `cdp_observe` and `cdp_action` for focus-free background control of any CDP-enabled Electron/Chromium app.
- **MCP Streamable HTTP Transport (`crates/mcp-server/src/main.rs`)**:
  - `--transport http --bind 127.0.0.1:8787` serving `/mcp` via `rmcp` `StreamableHttpService` + `axum` alongside `/health`.

## [0.1.0] - 2026-12-11

### Added
- Initial Cargo Workspace architecture (`cue-mcp`, `cue-cdp-agent`, `cue-os-driver`, `cue-im-gateway`, `cue-desktop`).
- **MCP Server (`cue-mcp`)** powered by `rmcp` over `stdio` transport with 8 high-cohesion tools:
  - `exec_command`, `window_control`, `observe_screen`, `gui_action`, `list_cdp_targets`, `dispatch_task`, `wait_tasks`, `kill_switch`.
- **Three-Tier Concurrency Lock Manager**: lock-free L1 execution, per-app `DashMap` serialization, and global Tier-3 input serialization.
- **SafetyGuard & Global Kill Switch**: `CancellationToken`-based emergency stop + high-risk command interception middleware.
- **CDP Sub-Agent Orchestrator (`cue-cdp-agent`)**: concurrent local port discovery, built-in AI app profiles (`antigravity`, `claude-desktop`, `cursor`, `chatgpt`, `generic-electron`), clipboard-free prompt injection, and `Generating -> Stabilizing -> Completed` state machine.
- **Cross-Platform OS Driver (`cue-os-driver`)**: `OsDriver` trait with macOS (`osascript`/JXA + AX), Windows (PowerShell/UIA), and Linux stub backends, plus `0..=1000` normalized coordinate validation.
- **IM Gateway Plugin (`cue-im-gateway`)**: pluggable `ImGateway` trait with Feishu (Lark) interactive approval card builder, Telegram inline keyboard skeleton, and deny-by-default fallback.
- **Tauri Desktop Onboarding Wizard (`cue-desktop`)**: 3-step setup UI (permissions -> CDP app launcher & scanner -> one-click MCP config writer).
- **AI-First Installation (`install.md`)**, bilingual documentation (`README.md` / `README_ZH.md`), `ARCHITECTURE.md`, `SECURITY.md`, `CONTRIBUTING.md`, and GitHub Actions CI.
