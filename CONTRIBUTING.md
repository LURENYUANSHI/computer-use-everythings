# Contributing to computer-use-everythings

Thank you for your interest in contributing to **computer-use-everythings**! We welcome bug reports, app profile adapters, OS driver improvements, IM gateway plugins, documentation updates, and pull requests.

## Ways to Contribute

1. **AI Desktop App Profiles (`crates/cdp-agent/src/profiles.rs`)**: Add or update DOM selectors and completion heuristics for new Electron/Chromium-based AI desktop apps.
2. **OS Drivers (`crates/os-driver`)**: Improve macOS (`AXUIElement`) and Windows (`UIA` / `PostMessage` / COM) background control adapters.
3. **IM Gateways (`crates/im-gateway`)**: Build or extend Feishu (Lark), Telegram, WhatsApp, or Discord remote command & approval card connectors.
4. **Desktop Onboarding UX (`crates/desktop-ui`)**: Enhance the Tauri 3-step setup wizard and task monitor.
5. **Docs & Demos**: Improve `install.md`, translations, or share workflow demos.

## Local Development Setup

### Prerequisites
- Rust stable toolchain (`rustup` / `cargo` >= 1.80)
- macOS 13+ or Windows 10/11
- Optional: Tauri prerequisites for building `crates/desktop-ui`

### Build & Test
```bash
# Check core workspace crates
cargo check --workspace --exclude cue-desktop

# Run unit and integration tests
cargo test --workspace --exclude cue-desktop

# Lint & format
cargo fmt --all -- --check
cargo clippy --workspace --exclude cue-desktop --all-targets
```

### Running the MCP Server Locally
```bash
cargo run -p cue-mcp -- --transport stdio
```

## Pull Request Guidelines

- Keep PRs focused and well-scoped.
- Add unit tests for state-machine logic, lock tiers, safety policies, or parsers.
- Never hardcode secrets, tokens, or personal paths.
- Ensure `cargo fmt`, `cargo clippy`, and `cargo test` pass before submitting.
- Respect the project's safety-first philosophy: all destructive or high-risk actions must flow through `SafetyGuard` and honor `CancellationToken`.

## Code of Conduct

Be respectful, collaborative, and constructive. Help make host-level AI orchestration safer and easier for everyone.
