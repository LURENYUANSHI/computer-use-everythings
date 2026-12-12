# Security Policy

## Threat Model

`computer-use-everythings` (`cue-mcp`) is intentionally **host-native and non-sandboxed** so your Leader Agent can orchestrate real desktop applications and local AI clients. Because it executes directly on your host OS, please follow these security practices:

1. **Bind CDP Debugging Ports to Loopback Only**:
   - Always bind `--remote-debugging-port` to `127.0.0.1` (Chromium/Electron's default). Never expose CDP ports to `0.0.0.0` or untrusted networks.
2. **Keep `SafetyGuard` Enabled**:
   - Destructive shell patterns (`rm -rf`, disk formatting, `shutdown`, remote script piping, privilege escalation) are intercepted by `SafetyGuard` and denied by default unless approved via a configured `ImGateway`.
3. **Use the Global Kill Switch**:
   - Invoke `kill_switch` with `action: "trigger"` (or use the desktop wizard's Emergency Stop button) to immediately cancel the root `CancellationToken` and abort all running shell commands and CDP tasks.
4. **Least-Privilege IM Gateways**:
   - Store Feishu/Telegram tokens in environment variables or OS keychains — never commit them to Git.

## Reporting a Vulnerability

If you discover a security vulnerability (such as a SafetyGuard bypass, arbitrary remote code execution over CDP discovery, or privilege escalation), please **do not** open a public issue. Instead, report it privately via GitHub Security Advisories on this repository so we can coordinate a fix before disclosure.
