pub mod excel;
pub mod types;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod stub;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::HiddenDesktop;

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::time::{timeout, Duration};
use tokio_util::sync::CancellationToken;

pub use types::*;

#[async_trait]
pub trait OsDriver: Send + Sync {
    fn platform_name(&self) -> &'static str;

    async fn exec_command(
        &self,
        command: &str,
        cwd: Option<&str>,
        timeout_ms: u64,
        cancel: CancellationToken,
    ) -> Result<CommandResult, OsDriverError> {
        exec_shell_command(command, cwd, timeout_ms, cancel).await
    }

    async fn list_windows(&self) -> Result<Vec<WindowInfo>, OsDriverError>;

    async fn launch_app(
        &self,
        app: &str,
        cdp_port: Option<u16>,
        extra_args: &[String],
    ) -> Result<LaunchResult, OsDriverError>;

    async fn focus_window(&self, app_or_title: &str) -> Result<String, OsDriverError>;

    async fn close_window(&self, app_or_title: &str) -> Result<String, OsDriverError>;

    async fn observe_screen(
        &self,
        mode: ObserveMode,
        target_app: Option<&str>,
        query: Option<&str>,
        max_depth: usize,
    ) -> Result<ScreenObservation, OsDriverError>;

    async fn gui_action(&self, req: &GuiActionRequest) -> Result<GuiActionResult, OsDriverError>;

    async fn check_permissions(&self) -> Result<PermissionStatus, OsDriverError>;

    /// Upfront permission preflight: checks required host permissions and, when missing,
    /// triggers native OS permission prompts (and optionally opens System Settings)
    /// BEFORE any GUI automation starts so workflows never stall mid-task.
    async fn request_permissions(
        &self,
        open_settings: bool,
    ) -> Result<PermissionStatus, OsDriverError> {
        let _ = open_settings;
        self.check_permissions().await
    }
}

/// Returns the platform-appropriate `OsDriver` implementation.
pub fn create_os_driver() -> Arc<dyn OsDriver> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacOsDriver::new())
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows::WindowsDriver::new())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Arc::new(stub::StubDriver)
    }
}

/// Shared L1 shell execution with timeout and `CancellationToken` support.
pub async fn exec_shell_command(
    command: &str,
    cwd: Option<&str>,
    timeout_ms: u64,
    cancel: CancellationToken,
) -> Result<CommandResult, OsDriverError> {
    if cancel.is_cancelled() {
        return Err(OsDriverError::Cancelled);
    }

    let start = Instant::now();

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", command]);
        c
    };

    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.kill_on_drop(true);

    let child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?;

    let wait_fut = child.wait_with_output();

    tokio::select! {
        _ = cancel.cancelled() => {
            Err(OsDriverError::Cancelled)
        }
        res = timeout(Duration::from_millis(timeout_ms), wait_fut) => {
            match res {
                Ok(Ok(output)) => {
                    Ok(CommandResult {
                        exit_code: output.status.code().unwrap_or(-1),
                        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                        duration_ms: start.elapsed().as_millis() as u64,
                        timed_out: false,
                    })
                }
                Ok(Err(e)) => Err(OsDriverError::CommandFailed(e.to_string())),
                Err(_) => Err(OsDriverError::Timeout(timeout_ms)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_point_validates_bounds_and_maps_pixels() {
        let p = NormalizedPoint::new(500.0, 250.0).unwrap();
        assert_eq!(p.to_screen_pixels(1920, 1080), (960, 270));

        assert!(NormalizedPoint::new(-1.0, 100.0).is_err());
        assert!(NormalizedPoint::new(1000.1, 100.0).is_err());
    }

    #[tokio::test]
    async fn exec_shell_command_runs_and_respects_cancellation() {
        let token = CancellationToken::new();
        let res = exec_shell_command("echo cue-ok", None, 5000, token.clone())
            .await
            .unwrap();
        assert_eq!(res.exit_code, 0);
        assert!(res.stdout.trim().contains("cue-ok"));

        token.cancel();
        let err = exec_shell_command("echo never", None, 5000, token)
            .await
            .unwrap_err();
        assert!(matches!(err, OsDriverError::Cancelled));
    }
}
