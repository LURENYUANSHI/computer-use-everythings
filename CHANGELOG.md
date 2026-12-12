# Changelog

All notable changes to `computer-use-everythings` will be documented in this file.

## [0.2.0] - 2026-12-12

### Security & Hardening (50-Agent QA Remediation)
- **Streamable HTTP Security (`crates/mcp-server/src/main.rs`)**: Added `Host` and `Origin` validation across all routes (including `/health`), mandatory constant-time Bearer token auth (`CUE_HTTP_TOKEN` or ephemeral token), non-loopback `--bind` guard (`--allow-remote` + token required), and authenticated `POST /admin/kill-switch`.
- **Shell-Aware `SafetyGuard` (`crates/mcp-server/src/safety.rs`)**: Replaced raw regex matching with a shell quote/escape/pipeline/substitution parser blocking `rm` flag variants, `find -delete`, `shred`/`unlink`, piped shells (`sh`/`zsh`/`bash`), `eval`, `su -`, `s""udo`, `launchctl`/`security`/`chmod 777`, and credential reads — with zero false positives on `echo 'rm -rf /'` or `grep 'sudo'`.
- **Kill Switch & Process Cleanup**: Enforced `is_killed()` across all 12 MCP tools, blocked LLM self-reset over MCP by default, added Unix `process_group(0)` + `SIGKILL` grandchild cleanup, and capped shell stdout/stderr at 64 KiB.
- **Excel & Path Safety (`crates/os-driver/src/excel.rs`)**: Added strict A1 coordinate (`A1..=XFD1048576`) and OOXML sheet-name validation (eliminating `umya-spreadsheet` panics), `..`/symlink/extension guards, canonical path locking (fixing `/tmp` vs `/private/tmp` write races), atomic writes, leading-zero preservation, stale formula `<v>` clearing, and env-var-isolated static PowerShell for Windows COM (eliminating smart-quote injection).
- **Concurrency & CDP (`crates/cdp-agent`, `crates/mcp-server`)**: Fixed Tokio `Notify` lost-wakeup race in `wait_single_task`, unified Tier-2 locks across `dispatch_task`/`cdp_observe`/`cdp_action`, added idle `DashMap`/task eviction, added CDP timeouts & cancellation, removed unsafe `pages.first()` fallback, cleared stale `data-cue-last-target`, and added open Shadow DOM piercing.
- **MCP Spec & Native OS Drivers**: Implemented `ServerHandler::get_info()` (`cue-mcp 0.2.0`) and `isError: true` on tool failures; added `CFGetTypeID` guards, modifier key combos (`cmd+c`), Emoji UTF-16 surrogate support, cold-start Electron retry, and safe `ps` lookup on macOS; implemented Windows `SendInput` `KeyPress`/`TypeText`, `ScreenToClient` `PostMessageW`, virtual-screen multi-monitor bounds, STA thread isolation, and `launch_app` guardrails; fixed Linux `StubDriver` to fail honestly instead of faking success.
- **Desktop UI, Build & CI**: Wired real `EMERGENCY STOP`, fixed Antigravity path to `~/.gemini/config/mcp_config.json`, added JSONC-preserving atomic config merge and strict CSP, unified `reqwest 0.13`, added `[profile.release]` (`strip`/`lto`/`codegen-units=1`), and enabled full-workspace multi-OS Clippy + tests in CI.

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
