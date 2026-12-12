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
        _cdp_port: Option<u16>,
        _extra_args: &[String],
    ) -> Result<LaunchResult, OsDriverError> {
        Err(OsDriverError::Unsupported(format!(
            "launch_app(`{app}`) requires macOS or Windows; use exec_command on Linux"
        )))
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
        _target_app: Option<&str>,
        _query: Option<&str>,
        _max_depth: usize,
    ) -> Result<ScreenObservation, OsDriverError> {
        Err(OsDriverError::Unsupported(format!(
            "observe_screen({mode:?}) requires macOS (AXUIElement) or Windows (UIAutomation); L1 shell, CDP, and offline Excel remain active on {}",
            std::env::consts::OS
        )))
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
