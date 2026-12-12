# System Architecture

`computer-use-everythings` is designed as a **Host-Level GUI Meta-Orchestrator MCP Server** built in Rust (`rmcp` + Tokio + `chromiumoxide` + native OS FFI + Tauri v2). Its primary design goal is to orchestrate real desktop software and multiple GUI AI clients concurrently without stealing user focus or mouse control.

---

## 1. Three-Layer Hybrid Routing

Every action is routed to the lowest-intrusion layer capable of completing it:

| Layer | Mechanism | Focus Stealing | Concurrency | Typical Targets |
| --- | --- | --- | --- | --- |
| **L1: Protocol & Process** | CDP (`chromiumoxide`), Shell (`tokio::process` with Unix process-group cleanup), Offline Excel (`calamine`/`umya-spreadsheet`) & Live Excel (AppleScript / Windows COM) | **None (0%)** | Full parallel across distinct targets | Antigravity, Claude Desktop, Cursor, Chrome, Electron apps, CLI, Excel |
| **L2: OS Accessibility Tree** | Native macOS `AXUIElement` / `AXPress` / `AXManualAccessibility`; Native Windows `UIAutomation` (`UIInvokePattern`, `UIValuePattern`, `UITreeWalker`) + `PostMessageW` | **None / Minimal** | Per-app serialized | Native macOS & Windows apps |
| **L3: Native Input Fallback** | Native macOS `CGEvent` / Windows `SendInput` with `0..1000` normalized coordinates (HiDPI / multi-monitor virtual screen aware) and automatic cursor-position restoration | Cursor restored (no focus switch unless `focus` is called) | Globally serialized (Tier-2 + Tier-3) | Custom-drawn canvases, Shadow-DOM controls (`force_mouse=true`), legacy apps |

> Note: `observe_screen(mode="vision")` intentionally returns lightweight screen metadata and delegates visual reasoning to the Leader Agent's native multimodal vision rather than bundling a heavy local OCR/OmniParser sidecar.

---

## 2. Three-Tier Concurrency Lock Model (`crates/mcp-server/src/concurrency.rs`)

Resource contention across concurrent tool calls is stratified into three tiers with a strict canonical lock order (**Tier-2 before Tier-3**) to prevent deadlocks:

1. **Tier 1 — Lock-Free Full Concurrency**
   - Multi-window CDP target discovery & waiting (`list_cdp_targets`, `wait_tasks`)
   - Shell execution (`exec_command`)
   - *Key invariant*: CDP text injection uses `Input.insertText` / DOM events — **never** the system clipboard, so concurrent dispatches never corrupt each other's text.
2. **Tier 2 — Per-Application / Per-Target / Per-File Serial Lock**
   - Implemented via bounded `DashMap<String, Arc<tokio::sync::Mutex<()>>>` (idle entries with `Arc::strong_count == 1` are automatically evicted).
   - Shared across tools touching the same target:
     - `dispatch_task`, `cdp_observe`, and `cdp_action` share `SubAgentOrchestrator::target_lock(target_id)`.
     - `excel_control(read_offline / write_offline)` canonicalizes paths first (`validate_and_canonicalize_excel_path`) so OS aliases like `/tmp/a.xlsx` and `/private/tmp/a.xlsx` serialize on the exact same `xlsx:{canonical_path}` lock.
     - `window_control`, `observe_screen`, and scoped `gui_action` share normalized `lock_app(app)`.
3. **Tier 3 — Global Exclusive Lock**
   - Implemented via a single `Arc<tokio::sync::Mutex<()>>`.
   - Strictly guards physical HID input (`gui_action`) and foreground focus switches (`window_control(focus)`).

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

### Key Reliability Guarantees
- **Race-Free Waiting**: `wait_single_task` pins and enables `Notify::notified()` *before* checking task state, preventing Tokio `notify_waiters()` lost wakeups.
- **Strict Target Selection**: `select_page` matches exact `page_id` and fails cleanly instead of falling back to an arbitrary browser tab.
- **Bounded Execution & Memory**: All CDP connects/evals enforce explicit timeouts + `CancellationToken` selection; completed tasks and notifiers are pruned beyond `MAX_RETAINED_TASKS`.

---

## 4. Safety Guard, HTTP Security & Global Kill Switch (`crates/mcp-server`)

Because `cue-mcp` operates directly on the host OS without a sandbox, defense-in-depth is enforced at every boundary:

1. **Global Kill Switch (`CancellationToken`)**:
   - Checked across all 12 MCP tools (`preflight_permissions`, `exec_command`, `window_control`, `observe_screen`, `gui_action`, `list_cdp_targets`, `dispatch_task`, `wait_tasks`, `cdp_observe`, `cdp_action`, `excel_control`, `kill_switch`).
   - Triggering cancels every child token immediately and kills Unix shell process groups (`process_group(0)` + `SIGKILL` to `-pgid`).
   - **Out-of-Band Reset**: LLMs cannot self-reset `kill_switch(reset)` over MCP by default; reset requires the authenticated HTTP `/admin/kill-switch` endpoint, Desktop UI, server restart, or explicit `CUE_ALLOW_MCP_KILL_RESET=1`.
2. **Shell-Aware `SafetyGuard` (`crates/mcp-server/src/safety.rs`)**:
   - Parses shell quotes, escapes, pipelines, and `$(...)`/backtick substitutions to intercept destructive deletions (`rm -rf`, `rm -r -f`, `find -delete`, `shred`, `unlink`, script `rmtree`), piped shell execution (`curl | sh/zsh`, `base64 | sh`, `eval`), privilege escalation (`sudo`, `su`, `launchctl`, `security`, `chmod 777`, `DYLD_INSERT_LIBRARIES`), disk formatting, power changes, and sensitive credential reads — while allowing benign quoted dev commands like `echo 'rm -rf /'` and `grep 'sudo'`.
   - Uses `ImGateway` (`DenyByDefaultGateway` by default; optional Feishu/Telegram card builders in `crates/im-gateway`).
3. **Hardened Streamable HTTP (`crates/mcp-server/src/main.rs`)**:
   - Validates `Host` and `Origin` headers on all routes (including `/health`) to prevent DNS rebinding and cross-origin CSRF.
   - Enforces constant-time Bearer token auth (`CUE_HTTP_TOKEN` or auto-generated ephemeral token) unless `--no-auth` is explicitly passed on loopback.
   - Refuses non-loopback `--bind` unless both `--allow-remote` and an explicit Bearer token are configured.

---

## 5. Crate Dependency Graph

```text
cue-desktop (crates/desktop-ui) ──▶ cue-os-driver, cue-cdp-agent, reqwest, tauri
cue-mcp     (crates/mcp-server) ──▶ cue-os-driver, cue-cdp-agent, cue-im-gateway, rmcp, axum
cue-cdp-agent                   ──▶ chromiumoxide, reqwest, dashmap, tokio, tokio-util
cue-os-driver                   ──▶ calamine, umya-spreadsheet, tokio (macOS FFI / Windows UIA+Win32)
cue-im-gateway                  ──▶ reqwest, serde, async-trait
```
