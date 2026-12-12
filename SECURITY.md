# Security Policy

## Threat Model

`computer-use-everythings` (`cue-mcp`) is intentionally **host-native and non-sandboxed** so your Leader Agent can orchestrate real desktop applications and local AI clients. Because it executes directly on your host OS, please follow these security practices:

1. **Bind CDP & Streamable HTTP to Loopback Only**:
   - Always bind `--remote-debugging-port` to `127.0.0.1` (Chromium/Electron's default).
   - `cue-mcp --transport http` refuses non-loopback `--bind` addresses unless `--allow-remote` **and** an explicit Bearer token (`--auth-token` / `CUE_HTTP_TOKEN`) are configured.
   - On loopback, Streamable HTTP validates `Host` and `Origin` headers across all routes and enforces Bearer authentication by default (auto-generating an ephemeral token printed to `stderr` if `CUE_HTTP_TOKEN` is unset).
2. **Keep `SafetyGuard` Active**:
   - Shell commands are parsed with quote/escape/pipeline awareness to block destructive deletes (`rm -rf`, `find -delete`, `shred`, `unlink`), piped shell execution (`curl | sh/zsh`, `base64 | sh`, `eval`), privilege escalation (`sudo`, `su`, `launchctl`, `security`, `chmod 777`, `LD_PRELOAD`/`DYLD_INSERT_LIBRARIES`), disk formatters, and sensitive credential reads.
   - Spreadsheet paths reject `..` traversal, symlinks, and non-spreadsheet extensions; Windows Live Excel passes dynamic values via environment variables into a static PowerShell script to eliminate quote/smart-quote injection.
   - `window_control(launch)` rejects shell interpreters (`cmd`, `powershell`, `wscript`, `mshta`) and dangerous browser command-prefix flags (`--gpu-launcher`, etc.).
3. **Use the Global Kill Switch (Out-of-Band Reset)**:
   - Invoke `kill_switch(action="trigger")` (or press **EMERGENCY STOP** in `cue-desktop`, or call authenticated `POST /admin/kill-switch`) to immediately cancel the root `CancellationToken`, block all 12 MCP tools, and terminate active Unix shell process groups.
   - By default, LLMs **cannot** self-reset the Kill Switch over MCP (`kill_switch(action="reset")` is rejected unless `CUE_ALLOW_MCP_KILL_RESET=1` is explicitly enabled).
4. **Least-Privilege IM Gateways**:
   - `cue-mcp` ships fail-closed (`DenyByDefaultGateway`). If extending `ImGateway` with Feishu/Telegram tokens, store secrets in environment variables or OS keychains — never commit them to Git.

## Reporting a Vulnerability

If you discover a security vulnerability (such as a `SafetyGuard` bypass, HTTP auth/Origin bypass, path traversal, or command injection), please **do not** open a public issue. Instead, report it privately via GitHub Security Advisories on this repository so we can coordinate a fix before disclosure.
