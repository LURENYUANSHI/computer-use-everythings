# System Architecture

`computer-use-everythings` is designed as a **Host-Level GUI Meta-Orchestrator** built in Rust (`rmcp` + Tokio + `chromiumoxide` + Tauri). Its primary design goal is to orchestrate real desktop software and multiple GUI AI clients concurrently without stealing user focus or mouse control.

---

## 1. Three-Layer Hybrid Routing

Every action is routed to the lowest-intrusion layer capable of completing it:

| Layer | Mechanism | Focus Stealing | Concurrency | Typical Targets |
| --- | --- | --- | --- | --- |
| **L1: Protocol & Process** | CDP (`chromiumoxide`), Shell (`tokio::process`), Offline/COM/JXA Office APIs | **None (0%)** | Full parallel across targets | Antigravity, Claude Desktop, Cursor, Electron apps, CLI, Excel |
| **L2: OS Accessibility Tree** | macOS `AXUIElement` / `AXPress`; Windows `UIA` (`InvokePattern`, `ValuePattern`) + `PostMessage` | **Minimal / None** | Per-app serialized | Native macOS & Windows apps |
| **L3: Vision & Real Input** | OmniParser (SoM) + `xcap` + `enigo` + `0..1000` normalized coordinates | Restores focus / isolated session | Globally serialized | Custom-drawn canvases, games, legacy apps |

---

## 2. Three-Tier Concurrency Lock Model (`crates/mcp-server/src/concurrency.rs`)

Because multiple sub-agents and tools can be invoked in parallel by a Leader Agent, resource contention is explicitly stratified into three tiers:

1. **Tier 1 — Lock-Free Full Concurrency**
   - Multi-window CDP queries & waiting (`wait_tasks`, `list_cdp_targets`)
   - Shell execution (`exec_command`)
   - IM gateway messages & offline file processing
   - *Key invariant*: CDP text injection uses `Input.insertText` / DOM mutation — **never** the system clipboard (`arboard`), so concurrent dispatches never corrupt each other's text.
2. **Tier 2 — Per-Application / Per-Target Serial Lock**
   - Implemented via `DashMap<String, Arc<tokio::sync::Mutex<()>>>`.
   - Two prompts sent to the *same* AI window or two mutations on the *same* Excel workbook queue cleanly in order, while operations targeting *different* windows execute simultaneously.
3. **Tier 3 — Global Exclusive Lock**
   - Implemented via a single `Arc<tokio::sync::Mutex<()>>`.
   - Strictly guards physical input (`enigo`), OS clipboard (`arboard`), and foreground focus switches.

---

## 3. CDP Sub-Agent Lifecycle State Machine (`crates/cdp-agent`)

Orchestrating GUI AI clients asynchronously uses two MCP primitives: `dispatch_task` (non-blocking) and `wait_tasks` (concurrent join).

```mermaid
stateDiagram-v2
    [*] --> Queued: dispatch_task()
    Queued --> Dispatching: Acquire Per-Target Lock
    Dispatching --> Generating: Inject prompt via CDP + submit
    Generating --> Stabilizing: Streaming indicator gone / DOM stops mutating
    Stabilizing --> Completed: Content stable for stability_window_ms
    Stabilizing --> Generating: New tokens detected
    Queued --> Cancelled: Kill Switch / Cancel
    Dispatching --> Cancelled: Kill Switch / Cancel
    Generating --> Cancelled: Kill Switch / Cancel
    Dispatching --> Failed: CDP / Selector Error
    Generating --> Failed: Timeout / Disconnected
```

### App Profiles (`crates/cdp-agent/src/profiles.rs`)
Each Electron/Chromium AI client has a declarative `AppProfile`:
- URL / title matchers for auto-classification (`Antigravity`, `Claude Desktop`, `Cursor`, `Generic Electron`)
- Candidate CSS selectors for prompt input (`contenteditable` / `textarea`), submit button, streaming/generating indicator, and latest assistant message container
- Stability window duration (e.g., 1200ms of unchanged text + no active stop-generating button) before declaring `Completed`.

---

## 4. Safety Guard & Global Kill Switch (`crates/mcp-server/src/safety.rs`)

Because `cue-mcp` operates directly on the host OS without a sandbox, defense-in-depth is mandatory:

1. **Global Kill Switch (`CancellationToken`)**:
   - Shared across the MCP server, all running shell processes, and all active CDP sub-agent polling tasks.
   - Triggerable via the `kill_switch` MCP tool, the Tauri desktop UI button, or (when enabled) a system-wide physical hotkey.
   - Triggering cancels every child token immediately and blocks new dispatches until explicitly reset.
2. **High-Risk Policy Interception**:
   - Inspects commands and GUI actions against a configurable policy (e.g., recursive deletes `rm -rf`, disk formatting, shutdown/reboot, piping remote scripts directly to shell, credential file reads).
   - When triggered, invokes the configured `ApprovalProvider` (default: deny-by-default with clear reason; pluggable: Feishu/Telegram interactive approval card or local Tauri confirmation dialog) while suspending the coroutine until approved, rejected, or cancelled.

---

## 5. Crate Dependency Graph

```text
cue-desktop (crates/desktop-ui) ──▶ cue-os-driver, cue-cdp-agent
cue-mcp     (crates/mcp-server) ──▶ cue-os-driver, cue-cdp-agent, cue-im-gateway
cue-cdp-agent                   ──▶ chromiumoxide, reqwest, tokio, tokio-util
cue-os-driver                   ──▶ tokio, serde (macOS AX / Windows UIA adapters)
cue-im-gateway                  ──▶ reqwest, tokio-tungstenite, serde
```
