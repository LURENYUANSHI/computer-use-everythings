use async_trait::async_trait;

use crate::types::*;
use crate::OsDriver;

pub struct StubDriver;

#[async_trait]
impl OsDriver for StubDriver {
    fn platform_name(&self) -> &'static str {
        std::env::consts::OS
    }

    async fn list_windows(&self) -> Result<Vec<WindowInfo>, OsDriverError> {
        Ok(vec![])
    }

    async fn launch_app(
        &self,
        app: &str,
        cdp_port: Option<u16>,
        extra_args: &[String],
    ) -> Result<LaunchResult, OsDriverError> {
        Ok(LaunchResult {
            app: app.to_string(),
            pid: None,
            cdp_port,
            command_used: format!("{app} {}", extra_args.join(" ")),
        })
    }

    async fn focus_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        Err(OsDriverError::Unsupported(format!(
            "focus_window({app_or_title}) is implemented for macOS and Windows"
        )))
    }

    async fn close_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        Err(OsDriverError::Unsupported(format!(
            "close_window({app_or_title}) is implemented for macOS and Windows"
        )))
    }

    async fn observe_screen(
        &self,
        mode: ObserveMode,
        target_app: Option<&str>,
        _query: Option<&str>,
        _max_depth: usize,
    ) -> Result<ScreenObservation, OsDriverError> {
        Ok(ScreenObservation {
            mode,
            target_app: target_app.map(ToString::to_string),
            tree: None,
            screen_width: 1920,
            screen_height: 1080,
            note: "Headless/non-macOS/non-Windows stub; L1 shell & CDP orchestration remain fully functional.".into(),
        })
    }

    async fn gui_action(&self, req: &GuiActionRequest) -> Result<GuiActionResult, OsDriverError> {
        Err(OsDriverError::Unsupported(format!(
            "gui_action({:?}) requires macOS or Windows",
            req.action
        )))
    }

    async fn check_permissions(&self) -> Result<PermissionStatus, OsDriverError> {
        Ok(PermissionStatus {
            platform: std::env::consts::OS.into(),
            accessibility_granted: false,
            screen_recording_granted: false,
            all_granted: false,
            prompted: false,
            notes: vec!["L1 CDP & shell orchestration active on this OS.".into()],
        })
    }
}
