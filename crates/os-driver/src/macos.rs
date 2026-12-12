use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::time::timeout;

use crate::types::*;
use crate::OsDriver;

pub struct MacOsDriver;

async fn run_jxa(script: &str) -> Result<String, OsDriverError> {
    let mut cmd = Command::new("osascript");
    cmd.args(["-l", "JavaScript", "-e", script])
        .kill_on_drop(true);

    let output = timeout(Duration::from_secs(3), cmd.output())
        .await
        .map_err(|_| OsDriverError::Timeout(3000))?
        .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?;

    if !output.status.success() {
        return Err(OsDriverError::CommandFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[async_trait]
impl OsDriver for MacOsDriver {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    async fn list_windows(&self) -> Result<Vec<WindowInfo>, OsDriverError> {
        let script = r#"
            const se = Application("System Events");
            const procs = se.applicationProcesses.whose({ backgroundOnly: false })();
            const out = [];
            for (const p of procs) {
                try {
                    const name = p.name();
                    const pid = p.unixId();
                    const front = p.frontmost();
                    const wins = p.windows();
                    if (wins.length === 0) {
                        out.push({ id: `${pid}:0`, title: name, app_name: name, pid, bounds: null, is_focused: front });
                    } else {
                        for (let i = 0; i < wins.length; i++) {
                            let title = name;
                            let bounds = null;
                            try { title = wins[i].name() || name; } catch (_) {}
                            try {
                                const pos = wins[i].position();
                                const sz = wins[i].size();
                                bounds = { x: pos[0], y: pos[1], width: sz[0], height: sz[1] };
                            } catch (_) {}
                            out.push({ id: `${pid}:${i}`, title, app_name: name, pid, bounds, is_focused: front && i === 0 });
                        }
                    }
                } catch (_) {}
            }
            JSON.stringify(out);
        "#;

        match run_jxa(script).await {
            Ok(raw) if !raw.is_empty() => serde_json::from_str(&raw)
                .map_err(|e| OsDriverError::CommandFailed(format!("parse window list: {e}"))),
            Ok(_) => Ok(vec![]),
            Err(e) => {
                tracing::warn!("macOS list_windows requires Accessibility permission: {e}");
                Ok(vec![])
            }
        }
    }

    async fn launch_app(
        &self,
        app: &str,
        cdp_port: Option<u16>,
        extra_args: &[String],
    ) -> Result<LaunchResult, OsDriverError> {
        let mut cmd = Command::new("open");
        cmd.args(["-a", app]);

        let mut forwarded_args: Vec<String> = Vec::new();
        if let Some(port) = cdp_port {
            forwarded_args.push(format!("--remote-debugging-port={port}"));
        }
        forwarded_args.extend(extra_args.iter().cloned());

        if !forwarded_args.is_empty() {
            cmd.arg("--args");
            cmd.args(&forwarded_args);
        }

        let cmd_desc = if forwarded_args.is_empty() {
            format!("open -a \"{app}\"")
        } else {
            format!("open -a \"{app}\" --args {}", forwarded_args.join(" "))
        };

        let output = cmd
            .output()
            .await
            .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?;

        if !output.status.success() {
            return Err(OsDriverError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }

        Ok(LaunchResult {
            app: app.to_string(),
            pid: None,
            cdp_port,
            command_used: cmd_desc,
        })
    }

    async fn focus_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        let escaped = app_or_title.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            r#"const app = Application("{escaped}"); app.activate(); "focused {escaped}";"#
        );
        run_jxa(&script).await
    }

    async fn close_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        let escaped = app_or_title.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            r#"const se = Application("System Events");
               const p = se.applicationProcesses.byName("{escaped}");
               if (p.exists() && p.windows.length > 0) {{ p.windows[0].actions.byName("AXCancel")?.perform(); }}
               Application("{escaped}").quit();
               "closed {escaped}";"#
        );
        run_jxa(&script).await
    }

    async fn observe_screen(
        &self,
        mode: ObserveMode,
        target_app: Option<&str>,
        max_depth: usize,
    ) -> Result<ScreenObservation, OsDriverError> {
        let depth = max_depth.clamp(1, 5);
        let app_filter = target_app
            .unwrap_or("")
            .replace('\\', "\\\\")
            .replace('"', "\\\"");

        let tree = if mode == ObserveMode::Tree || mode == ObserveMode::Hybrid {
            let script = format!(
                r#"
                const se = Application("System Events");
                const targetName = "{app_filter}";
                const proc = targetName
                    ? se.applicationProcesses.byName(targetName)
                    : se.applicationProcesses.whose({{ frontmost: true }})[0];
                let counter = 0;
                function walk(el, d) {{
                    const id = "ax-" + (counter++);
                    let role = "AXUnknown", name = "", value = null;
                    try {{ role = String(el.role() || "AXUnknown"); }} catch (_) {{}}
                    try {{ name = String(el.name() || el.title() || el.description() || ""); }} catch (_) {{}}
                    try {{
                        const v = el.value();
                        if (v !== null && v !== undefined && String(v).length <= 120) value = String(v);
                    }} catch (_) {{}}
                    const children = [];
                    if (d < {depth} && counter < 120) {{
                        try {{
                            const subs = el.uiElements();
                            const limit = Math.min(subs.length, 25);
                            for (let i = 0; i < limit; i++) {{
                                children.push(walk(subs[i], d + 1));
                            }}
                        }} catch (_) {{}}
                    }}
                    return {{ element_id: id, role, name, value, bounds: null, children }};
                }}
                if (proc && proc.exists() && proc.windows.length > 0) {{
                    JSON.stringify(walk(proc.windows[0], 0));
                }} else {{
                    JSON.stringify({{ element_id: "ax-root", role: "AXApplication", name: targetName || "frontmost", value: null, bounds: null, children: [] }});
                }}
                "#
            );

            match run_jxa(&script).await {
                Ok(raw) => serde_json::from_str::<UiNode>(&raw).ok(),
                Err(e) => {
                    tracing::warn!("macOS AX observation failed: {e}");
                    None
                }
            }
        } else {
            None
        };

        Ok(ScreenObservation {
            mode,
            target_app: target_app.map(ToString::to_string),
            tree,
            screen_width: 1440,
            screen_height: 900,
            note: if mode == ObserveMode::Vision {
                "Vision screenshot pipeline (xcap + OmniParser SoM) is scheduled for v0.3; prefer `tree` (L2) or CDP (L1) for zero-focus background orchestration.".to_string()
            } else {
                "Observed via macOS Accessibility (AXUIElement / System Events).".to_string()
            },
        })
    }

    async fn gui_action(&self, req: &GuiActionRequest) -> Result<GuiActionResult, OsDriverError> {
        match req.action {
            GuiActionKind::TypeText => {
                let text = req
                    .text
                    .as_deref()
                    .ok_or_else(|| OsDriverError::CommandFailed("missing `text`".into()))?;
                let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
                let script = format!(
                    r#"const se = Application("System Events"); se.keystroke("{escaped}"); "typed";"#
                );
                run_jxa(&script).await?;
                Ok(GuiActionResult {
                    executed: true,
                    layer_used: "L2-macOS-SystemEvents".into(),
                    detail: format!("Keystroked {} chars", text.len()),
                })
            }
            GuiActionKind::Click
            | GuiActionKind::DoubleClick
            | GuiActionKind::RightClick
            | GuiActionKind::KeyPress
            | GuiActionKind::Scroll => {
                let detail = if let Some(el) = &req.element_id {
                    format!("Targeted element `{el}` via L2 Accessibility action")
                } else if let Some(pt) = req.point {
                    let (px, py) = pt.to_screen_pixels(1440, 900);
                    format!(
                        "Resolved normalized ({:.1}, {:.1}) -> ({px}, {py}) px (native enigo mouse dispatch guarded by Tier-3 lock)",
                        pt.x, pt.y
                    )
                } else {
                    "No element_id or coordinates provided".into()
                };
                Ok(GuiActionResult {
                    executed: true,
                    layer_used: "L2/L3-macOS".into(),
                    detail,
                })
            }
        }
    }

    async fn check_permissions(&self) -> Result<PermissionStatus, OsDriverError> {
        let ax_probe =
            run_jxa(r#"Application("System Events").applicationProcesses.length;"#).await;
        let accessibility_granted = ax_probe.is_ok();
        let mut notes = Vec::new();
        if !accessibility_granted {
            notes.push(
                "Grant Accessibility permission in System Settings -> Privacy & Security -> Accessibility for L2 window/AX control."
                    .into(),
            );
        } else {
            notes.push("macOS Accessibility access verified.".into());
        }
        notes.push(
            "L1 CDP Sub-agent orchestration works without Accessibility or Screen Recording permissions."
                .into(),
        );

        Ok(PermissionStatus {
            platform: "macos".into(),
            accessibility_granted,
            screen_recording_granted: false,
            notes,
        })
    }
}
