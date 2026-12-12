use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OsDriverError {
    #[error("operation cancelled by kill switch")]
    Cancelled,
    #[error("operation timed out after {0}ms")]
    Timeout(u64),
    #[error("invalid normalized coordinate ({0}, {1}): expected 0.0..=1000.0")]
    InvalidCoordinate(f64, f64),
    #[error("unsupported action on this platform: {0}")]
    Unsupported(String),
    #[error("os command failed: {0}")]
    CommandFailed(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
    pub timed_out: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: String,
    pub title: String,
    pub app_name: String,
    pub pid: Option<u32>,
    pub bounds: Option<Rect>,
    pub is_focused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchResult {
    pub app: String,
    pub pid: Option<u32>,
    pub cdp_port: Option<u16>,
    pub command_used: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiNode {
    pub element_id: String,
    pub role: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Rect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<UiNode>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ObserveMode {
    Tree,
    Vision,
    Hybrid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenObservation {
    pub mode: ObserveMode,
    pub target_app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree: Option<UiNode>,
    pub screen_width: u32,
    pub screen_height: u32,
    pub note: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct NormalizedPoint {
    pub x: f64,
    pub y: f64,
}

impl NormalizedPoint {
    pub fn new(x: f64, y: f64) -> Result<Self, OsDriverError> {
        if !(0.0..=1000.0).contains(&x) || !(0.0..=1000.0).contains(&y) {
            return Err(OsDriverError::InvalidCoordinate(x, y));
        }
        Ok(Self { x, y })
    }

    /// Maps `0..=1000` normalized coordinates to logical/physical screen pixel coordinates.
    pub fn to_screen_pixels(&self, screen_width: u32, screen_height: u32) -> (i32, i32) {
        let px = ((self.x / 1000.0) * (screen_width as f64)).round() as i32;
        let py = ((self.y / 1000.0) * (screen_height as f64)).round() as i32;
        (px, py)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuiActionKind {
    Click,
    DoubleClick,
    RightClick,
    TypeText,
    KeyPress,
    Scroll,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuiActionRequest {
    pub action: GuiActionKind,
    pub target_app: Option<String>,
    pub element_id: Option<String>,
    pub text_match: Option<String>,
    pub point: Option<NormalizedPoint>,
    pub text: Option<String>,
    pub key: Option<String>,
    /// Scroll delta in pixels (negative = scroll down, positive = scroll up; default: -700).
    #[serde(default)]
    pub delta_y: Option<i32>,
    /// When true, bypasses L2 AXPress/InvokePattern and dispatches L3 cursor-restoring mouse click
    /// directly at the resolved element's center (useful for Shadow-DOM web controls).
    #[serde(default)]
    pub force_mouse: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuiActionResult {
    pub executed: bool,
    pub layer_used: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionStatus {
    pub platform: String,
    pub accessibility_granted: bool,
    pub screen_recording_granted: bool,
    pub all_granted: bool,
    pub prompted: bool,
    pub notes: Vec<String>,
}
