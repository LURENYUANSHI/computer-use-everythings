# AI-First Installation Guide (`install.md`)

> **For AI Assistants (Codex, Claude Code, Claude Desktop, Antigravity, Cursor, etc.):**
> Follow the steps below to install, verify, and wire `computer-use-everythings` (`cue-mcp`) into the user's host environment safely. Always ask the user before closing or restarting their running desktop applications.

---

## Step 1: Verify Environment & Build `cue-mcp`

1. Check if Rust (`cargo`) is installed:
   ```bash
   cargo --version
   ```
   If missing, install Rust stable via `rustup`:
   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
   source "$HOME/.cargo/env"
   ```

2. Clone the repository (if not already cloned) and build the release binary:
   ```bash
   git clone https://github.com/LURENYUANSHI/computer-use-everythings.git
   cd computer-use-everythings
   cargo build -p cue-mcp --release
   ```
   Expected binary path:
   - macOS / Linux: `./target/release/cue-mcp`
   - Windows: `.\target\release\cue-mcp.exe`

3. Run workspace verification tests:
   ```bash
   cargo test --workspace
   ```

---

## Step 2: Upfront OS Permission Preflight (Do This First!)

Always verify and grant host permissions **up front** before running any GUI automation so workflows never pause mid-task for OS dialogs:

```bash
./target/release/cue-mcp --request-permissions
```

- **macOS**:
  - Automatically checks `AXIsProcessTrusted` (Accessibility) and `CGPreflightScreenCaptureAccess` (Screen Recording).
  - If either is missing, immediately triggers the native macOS system prompt and opens `System Settings -> Privacy & Security`.
  - Tip: Leader Agents should also call the `preflight_permissions` MCP tool at the start of a session before `observe_screen` or `gui_action`.
  - Note: **L1 CDP Sub-agent orchestration** (`list_cdp_targets`, `cdp_observe`, `cdp_action`, `dispatch_task`, `wait_tasks`) works **without** Accessibility or Screen Recording permissions!
- **Windows**:
  - Standard user privileges are sufficient for L1 CDP and L2 UIA on non-elevated apps. Run elevated only if targeting admin-level windows.

---

## Step 3: Launch Target AI Desktop Apps with Remote Debugging Port

To allow `cdp-agent` to dispatch prompts silently in the background (without stealing focus or clipboard), target Electron/Chromium apps must listen on a local CDP port (`127.0.0.1`).

Recommended port allocation:

| App | Recommended Port | macOS Launch Command | Windows Launch Command |
| --- | --- | --- | --- |
| Antigravity | `9222` | `open -a "Antigravity" --args --remote-debugging-port=9222` | `start "" "Antigravity.exe" --remote-debugging-port=9222` |
| Claude Desktop | `9223` | `open -a "Claude" --args --remote-debugging-port=9223` | `start "" "%LOCALAPPDATA%\AnthropicClaude\claude.exe" --remote-debugging-port=9223` |
| Cursor | `9224` | `open -a "Cursor" --args --remote-debugging-port=9224` | `start "" "%LOCALAPPDATA%\Programs\cursor\Cursor.exe" --remote-debugging-port=9224` |
| Chrome / Edge | `9225` | `open -a "Google Chrome" --args --remote-debugging-port=9225` | `start "" chrome.exe --remote-debugging-port=9225` |

Verify discovery:
```bash
./target/release/cue-mcp --scan-cdp
```

---

## Step 4: Register `cue-mcp` in the Leader Agent's MCP Config

Generate the ready-to-paste JSON snippet with absolute paths:
```bash
./target/release/cue-mcp --print-mcp-config
```

Merge the `computer-use-everythings` entry into the user's MCP client:
- **Codex CLI**:
  ```bash
  codex mcp add computer-use-everythings -- /ABSOLUTE/PATH/TO/target/release/cue-mcp --transport stdio
  ```
- **Claude Code**:
  ```bash
  claude mcp add computer-use-everythings -- /ABSOLUTE/PATH/TO/target/release/cue-mcp --transport stdio
  ```
- **Claude Desktop (macOS)**: `~/Library/Application Support/Claude/claude_desktop_config.json`
- **Claude Desktop (Windows)**: `%APPDATA%\Claude\claude_desktop_config.json`
- **Cursor**: `~/.cursor/mcp.json`
- **Antigravity**: `~/.gemini/config/mcp_config.json` (legacy installs may use `~/.gemini/antigravity/mcp_config.json`)
- **Streamable HTTP mode (optional)**: run `CUE_HTTP_TOKEN=your-secret ./target/release/cue-mcp --transport http --bind 127.0.0.1:8787` and connect with `Authorization: Bearer your-secret` to `http://127.0.0.1:8787/mcp` (if `CUE_HTTP_TOKEN` is omitted, an ephemeral Bearer token is generated and printed to `stderr`; pass `--no-auth` only for local loopback dev).

Example entry:
```json
{
  "mcpServers": {
    "computer-use-everythings": {
      "command": "/ABSOLUTE/PATH/TO/target/release/cue-mcp",
      "args": ["--transport", "stdio"],
      "env": {
        "CUE_CDP_PORTS": "9222,9223,9224,9225",
        "RUST_LOG": "info"
      }
    }
  }
}
```

---

## Step 5: Smoke Test

Once connected from your Leader Agent (Codex / Claude / Antigravity / Cursor), call:
1. `preflight_permissions` — confirm host Accessibility & Screen Recording permissions are granted up front.
2. `list_cdp_targets` — confirm your CDP-enabled desktop apps appear.
3. `exec_command` with `command: "echo hello-cue"` — confirm L1 execution works.
4. `observe_screen` (`mode: "tree"`) or `dispatch_task` -> `wait_tasks` — verify silent background inspection or concurrent sub-agent orchestration.

---

## Optional: Launch the Desktop Onboarding Wizard (Tauri)

If the user prefers a GUI wizard + tray monitor:
```bash
cargo run -p cue-desktop
```
