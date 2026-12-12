# Changelog

All notable changes to `computer-use-everythings` will be documented in this file.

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
