<div align="center">

# computer-use-everythings

**Host-Level GUI Meta-Orchestrator MCP Server — Non-Sandboxed, Focus-Free, Truly Concurrent.**

Turn every local GUI app on your machine — especially desktop AI clients (**Antigravity**, **Claude Desktop**, **Cursor**, **ChatGPT**) and productivity software (**Excel**, native macOS/Windows apps) — into concurrently orchestratable sub-agents and tools for your Leader Agent.

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Tauri-orange.svg)](#workspace-layout)
[![MCP](https://img.shields.io/badge/Protocol-MCP%20(rmcp)-brightgreen.svg)](#mcp-tool-reference)
[![Platform](https://img.shields.io/badge/Platform-macOS%20%7C%20Windows-lightgrey.svg)](#roadmap)

[English](README.md) · [简体中文](README_ZH.md) · [AI-First Install (`install.md`)](install.md) · [Architecture](ARCHITECTURE.md)

</div>

---

## Why `computer-use-everythings`?

Traditional "Computer Use" agents hijack your mouse, fight you for window focus, burn massive vision tokens taking screenshots of every click, or live trapped inside isolated Docker sandboxes disconnected from your real apps and login sessions.

**`computer-use-everythings` takes a completely different approach:**

- **Host-Native, Zero Sandbox**: Connects directly to your real OS, real desktop apps, and real authenticated workspaces.
- **Beyond CLI-Only Agents**: Orchestrate GUI-first AI desktop clients (Antigravity, Claude Desktop, Cursor, etc.) as parallel **Sub-agents** alongside any local desktop app.
- **No Mouse Hijacking & True Concurrency**: Keep working normally in the foreground while your agents dispatch prompts, inspect DOM/accessibility trees, and collect results silently in the background.
- **Three-Layer Hybrid Routing** *(pushing physical mouse usage below 10%)*:
  - **L1 — Protocol & Process Layer (100% silent, cross-platform)**: Chrome DevTools Protocol (CDP) for Electron/Chromium AI apps, native shell execution, offline/COM/JXA Excel automation.
  - **L2 — OS Accessibility Tree Layer (background control-level)**: macOS `AXUIElement` / `AXPress` and Windows `UIA` (`InvokePattern` / `ValuePattern`) + `PostMessage`.
  - **L3 — Vision & Input Fallback**: Normalized `0..1000` coordinate actions (HiDPI-safe), element-first targeting, and globally serialized input fallback only when L1/L2 cannot reach custom-drawn UI.
- **Built-In Safety & Security Controls**:
  - **Global Kill Switch** backed by Tokio `CancellationToken` to halt every queued or active task across all 12 tools (with out-of-band reset protection via `/admin/kill-switch` or Desktop UI so an LLM cannot self-reset).
  - **Shell-Aware `SafetyGuard`** with quote/pipe/substitution parsing to block destructive commands (`rm -rf`, `find -delete`, piped shells, `sudo`/`su`, credential reads) without false positives on benign dev commands (`echo 'rm -rf /'`, `grep 'sudo'`), plus pluggable `ImGateway` trait (**Feishu/Lark** & **Telegram** card builders, fail-closed by default).
  - **Hardened Streamable HTTP** with `Host` + `Origin` validation, mandatory Bearer token authentication, and loopback-only bind protection by default.
- **Ultra-Low Onboarding Friction**:
  - **AI-First Setup**: Hand [`install.md`](install.md) directly to your AI assistant to build, launch apps with debugging ports, and configure MCP automatically.
  - **Tauri Desktop Wizard**: Lightweight 3-step onboarding UI + tray app (`crates/desktop-ui`).

---

## Architecture Overview

```mermaid
flowchart TB
    Leader["Leader Agent / MCP Client<br/>(Antigravity, Claude, Cursor, Mobile IM)"]
    Leader -->|"MCP (stdio / Streamable HTTP)"| Server["cue-mcp (crates/mcp-server)"]

    subgraph Core["MCP Server Core"]
        Guard["SafetyGuard & Global Kill Switch<br/>(CancellationToken + High-Risk Policy)"]
        Locks["3-Tier Concurrency Lock Manager<br/>(Lock-Free | Per-App DashMap | Global Mutex)"]
    end

    Server --> Guard --> Locks

    Locks -->|"Tier 1: Lock-Free"| L1["L1: CDP Sub-Agent Orchestrator<br/>(crates/cdp-agent + chromiumoxide)<br/>+ Shell / Offline Excel"]
    Locks -->|"Tier 2: Per-App Serial"| L2["L2: OS Accessibility Driver<br/>(crates/os-driver)<br/>macOS AX / Windows UIA"]
    Locks -->|"Tier 3: Global Serial"| L3["L3: Vision & Input Fallback<br/>(0~1000 Normalized Coords)"]

    Guard -.->|"High-Risk Approval Card"| IM["IM Gateway Plugin<br/>(crates/im-gateway: Feishu / Telegram)"]
    UI["Tauri Setup Wizard & Tray<br/>(crates/desktop-ui)"] -.-> Server
```

See [ARCHITECTURE.md](ARCHITECTURE.md) for full details on the concurrency lock hierarchy, CDP Sub-agent state machine, and safety controls.

---

## Quick Start

### Option A: AI-First Setup (Recommended)

Simply send this prompt directly to your AI assistant (**Codex / Claude / Antigravity / Cursor**):

> "Read `install.md` in https://github.com/LURENYUANSHI/computer-use-everythings and help me compile `computer-use-everythings`, configure app debugging ports, and connect the MCP server."

### Option B: Manual Build & Run

#### 1. Build the MCP Server (`cue-mcp`)
```bash
git clone https://github.com/LURENYUANSHI/computer-use-everythings.git
cd computer-use-everythings
cargo build -p cue-mcp --release
```

#### 2. Launch Target AI Desktop Apps with CDP Enabled
Launch Electron-based AI desktop apps with a local debugging port so `cdp-agent` can orchestrate them silently in the background without touching your mouse or clipboard:

```bash
# macOS examples
open -a "Antigravity" --args --remote-debugging-port=9222
open -a "Claude" --args --remote-debugging-port=9223

# Verify discovered CDP targets
./target/release/cue-mcp --scan-cdp
```

#### 3. Register in Your MCP Client
Add `cue-mcp` to your MCP configuration (e.g., `claude_desktop_config.json` or Antigravity/Cursor MCP settings):

```json
{
  "mcpServers": {
    "computer-use-everythings": {
      "command": "/absolute/path/to/computer-use-everythings/target/release/cue-mcp",
      "args": ["--transport", "stdio"]
    }
  }
}
```

Or auto-write the configuration using the built-in helper:
```bash
./target/release/cue-mcp --print-mcp-config
```

---

## MCP Tool Reference

| Tool | Layer | Concurrency Tier | Description |
| --- | --- | --- | --- |
| `preflight_permissions` | Core | Lock-Free | **Call first!** Verifies Accessibility & Screen Recording permissions and triggers native OS prompts up front so tasks never stall mid-run. |
| `exec_command` | L1 | Lock-Free | Execute host shell commands with timeout, cancellation, and high-risk policy checks. |
| `list_cdp_targets` | L1 | Lock-Free | Auto-discover running Electron/Chromium AI desktop windows listening on CDP ports. |
| `cdp_observe` | L1 | Per-Target Serial | Silently inspect visible interactive DOM elements (including open Shadow DOM) inside any CDP-enabled Electron/Chromium app (zero focus hijack). |
| `cdp_action` | L1 | Per-Target Serial | Silently click, double-click, right-click, hover, type, press keys, scroll, or open `new_tab` inside any CDP-enabled desktop app via CDP events. |
| `dispatch_task` | L1 | Per-Target Serial | Silently inject a prompt into a target AI desktop app (no clipboard, no focus hijack) and immediately return a `task_id`. |
| `wait_tasks` | L1 | Lock-Free | Concurrently await one or more `task_id`s through the `Generating -> Stabilizing -> Completed` state machine and collect full Markdown replies. |
| `window_control` | L1/L2 | Per-App / Global | List windows, launch apps (optionally with `--remote-debugging-port`), focus (Tier-2+3), or gracefully close windows. |
| `observe_screen` | L2/L3 | Per-App Serial | Capture compact OS Accessibility text (`tree`, default token-saver), full JSON (`compact=false`), or `vision`/`hybrid` metadata. |
| `gui_action` | L2/L3 | Per-App + Global Serial | Unified GUI action supporting `element_id` priority, `0..1000` normalized coordinates (HiDPI-safe), modifier key combos (`cmd+c`/`ctrl+a`), and cursor-restoring fallback. |
| `excel_control` | L1/L2 | Per-File / Per-App Serial | Offline `.xlsx`/`.xls`/`.ods` read (`calamine`) & atomic write/formulas (`umya-spreadsheet`) with canonical path locking, plus live Microsoft Excel automation (macOS AppleScript / Windows COM). |
| `kill_switch` | Core | Immediate | Query or trigger the global emergency brake (`CancellationToken`); reset requires out-of-band operator control. |

---

## Workspace Layout

```text
computer-use-everythings/
├── Cargo.toml                 # Cargo Workspace root
├── install.md                 # AI-First installation & onboarding spec
├── ARCHITECTURE.md            # Deep-dive system architecture
├── README.md / README_ZH.md   # Bilingual documentation
└── crates/
    ├── mcp-server/            # `cue-mcp` binary: rmcp server, tools, 3-tier locks, SafetyGuard
    ├── cdp-agent/             # chromiumoxide CDP discovery, profile registry & Sub-agent state machine
    ├── os-driver/             # Cross-platform OsDriver trait (macOS / Windows / stub backends)
    ├── im-gateway/            # Optional Feishu (Lark) & Telegram remote command / approval card gateway
    └── desktop-ui/            # Tauri v2 3-step setup wizard, live task monitor & kill switch UI
```

---

## Roadmap

- [x] **v0.1 MVP Foundation**
  - Cargo Workspace (`mcp-server`, `cdp-agent`, `os-driver`, `im-gateway`, `desktop-ui`)
  - `rmcp` MCP Server (`stdio` transport) with 8 high-cohesion tools
  - 3-Tier Tokio Concurrency Lock Manager (`DashMap` + `Mutex`)
  - `SafetyGuard` high-risk command interception + Global Kill Switch (`CancellationToken`)
  - `cdp-agent` auto-discovery & concurrent Sub-agent lifecycle state machine (`dispatch_task` / `wait_tasks`)
  - Tauri 3-step onboarding wizard UI & AI-First `install.md`
- [x] **v0.2 Deep OS Accessibility, Office Suite & Streamable HTTP**
  - Native macOS `AXUIElement` / `AXPress` / `AXManualAccessibility` background tree traversal, upfront permission preflight (`preflight_permissions` & `--request-permissions`), and cursor-restoring `CGEvent` fallback
  - Native Windows `UIA` (`UIInvokePattern` / `UIValuePattern` / `UITreeWalker`) + silent `PostMessageW` + isolated hidden desktop (`CreateDesktopW`)
  - Offline Excel (`calamine` / `umya-spreadsheet`) + Live Microsoft Excel process control (macOS AppleScript / Windows COM) via `excel_control`
  - Universal L1 Electron/Chromium DOM control (`cdp_observe` / `cdp_action`) & MCP **Streamable HTTP** transport (`--transport http --bind 127.0.0.1:8787`)

> **Design Philosophy**: Stay lean and focused as a pure **Host-Level MCP Server** — built to plug directly into your **Codex**, **Claude**, **Antigravity**, and **Cursor** workflows without bloated sidecar services.

---

## Contributing

Contributions are warmly welcome! Check out [CONTRIBUTING.md](CONTRIBUTING.md) to get started, especially for adding new AI desktop app profiles or OS accessibility adapters.

## License

MIT License — see [LICENSE](LICENSE).
