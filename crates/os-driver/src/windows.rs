use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use uiautomation::patterns::{UIInvokePattern, UIValuePattern};
use uiautomation::{UIAutomation, UIElement, UITreeWalker};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    SetCursorPos, SetForegroundWindow, SM_CXSCREEN, SM_CYSCREEN, WM_CHAR, WM_CLOSE, WM_LBUTTONDOWN,
    WM_LBUTTONUP,
};

use crate::types::*;
use crate::OsDriver;

const DESKTOP_GENERIC_ALL: u32 = 0x1000_0000;

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn primary_screen_size() -> (u32, u32) {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        if w > 0 && h > 0 {
            (w as u32, h as u32)
        } else {
            (1920, 1080)
        }
    }
}

/// Manages an isolated Win32 hidden desktop (`CreateDesktopW`) for L3 background sessions
/// that must not interfere with the user's active desktop.
pub struct HiddenDesktop {
    handle: *mut core::ffi::c_void,
    pub name: String,
}

unsafe impl Send for HiddenDesktop {}
unsafe impl Sync for HiddenDesktop {}

impl HiddenDesktop {
    pub fn create(name: &str) -> Result<Self, OsDriverError> {
        let wide = to_wide_null(name);
        let handle = unsafe {
            CreateDesktopW(
                wide.as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                DESKTOP_GENERIC_ALL,
                ptr::null(),
            )
        };
        if handle.is_null() {
            return Err(OsDriverError::CommandFailed(format!(
                "CreateDesktopW(`{name}`) failed"
            )));
        }
        Ok(Self {
            handle,
            name: name.to_string(),
        })
    }
}

impl Drop for HiddenDesktop {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseDesktop(self.handle);
            }
        }
    }
}

struct EnumCtx {
    foreground: HWND,
    windows: Vec<(HWND, WindowInfo)>,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam as *mut EnumCtx);
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return 1;
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
    if copied <= 0 {
        return 1;
    }
    let title = String::from_utf16_lossy(&buf[..copied as usize]);
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);

    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let bounds = if GetWindowRect(hwnd, &mut rc) != 0 {
        Some(Rect {
            x: rc.left,
            y: rc.top,
            width: rc.right - rc.left,
            height: rc.bottom - rc.top,
        })
    } else {
        None
    };

    ctx.windows.push((
        hwnd,
        WindowInfo {
            id: format!("{pid}:{:x}", hwnd as usize),
            title: title.clone(),
            app_name: title,
            pid: Some(pid),
            bounds,
            is_focused: hwnd == ctx.foreground,
        },
    ));
    1
}

fn list_windows_native() -> Vec<(HWND, WindowInfo)> {
    let mut ctx = EnumCtx {
        foreground: unsafe { GetForegroundWindow() },
        windows: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(enum_windows_cb), &mut ctx as *mut EnumCtx as LPARAM);
    }
    ctx.windows
}

fn find_window_hwnd(app_or_title: &str) -> Option<(HWND, WindowInfo)> {
    let q = app_or_title.to_lowercase();
    list_windows_native().into_iter().find(|(_, info)| {
        info.title.to_lowercase().contains(&q) || info.app_name.to_lowercase().contains(&q)
    })
}

/// Sends a silent background click directly to a Win32 `HWND` via `PostMessageW` (no focus steal).
fn post_background_click(hwnd: HWND, client_x: i32, client_y: i32) -> bool {
    let lparam = ((client_y & 0xFFFF) << 16) | (client_x & 0xFFFF);
    unsafe {
        let r1 = PostMessageW(hwnd, WM_LBUTTONDOWN, 1, lparam as LPARAM);
        std::thread::sleep(Duration::from_millis(20));
        let r2 = PostMessageW(hwnd, WM_LBUTTONUP, 0, lparam as LPARAM);
        r1 != 0 && r2 != 0
    }
}

/// Sends Unicode characters directly to a Win32 `HWND` via `PostMessageW(WM_CHAR)` (no focus steal).
fn post_background_text(hwnd: HWND, text: &str) -> bool {
    let mut ok = true;
    unsafe {
        for ch in text.encode_utf16() {
            if PostMessageW(hwnd, WM_CHAR, ch as usize, 0) == 0 {
                ok = false;
            }
        }
    }
    ok
}

fn send_mouse_input_with_restore(x: i32, y: i32, right: bool, double: bool) {
    unsafe {
        let mut orig = POINT { x: 0, y: 0 };
        let had_orig = GetCursorPos(&mut orig) != 0;

        SetCursorPos(x, y);
        std::thread::sleep(Duration::from_millis(20));

        let (down_flag, up_flag) = if right {
            (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
        } else {
            (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
        };

        let clicks = if double { 2 } else { 1 };
        for _ in 0..clicks {
            let inputs = [
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: 0,
                            dwFlags: down_flag,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: 0,
                            dwFlags: up_flag,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
            ];
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
            std::thread::sleep(Duration::from_millis(35));
        }

        if had_orig {
            SetCursorPos(orig.x, orig.y);
        }
    }
}

fn send_scroll_input(x: i32, y: i32, delta: i32) {
    unsafe {
        SetCursorPos(x, y);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

#[derive(Debug, Clone)]
struct CachedUiaElement {
    target_app: Option<String>,
    name: String,
    bounds: Option<Rect>,
}

struct UiaWalkCtx<'a> {
    target_app: Option<&'a str>,
    query: Option<&'a str>,
    max_depth: usize,
    max_nodes: usize,
    counter: usize,
    nodes: Vec<UiNode>,
    cache: Vec<(String, CachedUiaElement)>,
}

fn element_bounds(el: &UIElement) -> Option<Rect> {
    let r = el.get_bounding_rectangle().ok()?;
    let w = r.get_width();
    let h = r.get_height();
    if w > 0 && h > 0 {
        Some(Rect {
            x: r.get_left(),
            y: r.get_top(),
            width: w,
            height: h,
        })
    } else {
        None
    }
}

fn walk_uia_tree(walker: &UITreeWalker, el: &UIElement, depth: usize, ctx: &mut UiaWalkCtx<'_>) {
    if ctx.nodes.len() >= ctx.max_nodes || depth > ctx.max_depth {
        return;
    }

    let raw_name = el.get_name().unwrap_or_default();
    let name = raw_name.trim();
    let role = el
        .get_control_type()
        .map(|ct| format!("{ct:?}"))
        .unwrap_or_else(|_| "Control".into());
    let bounds = element_bounds(el);

    let matches_query = match ctx.query {
        Some(q) if !q.is_empty() => name.to_lowercase().contains(&q.to_lowercase()),
        _ => !name.is_empty(),
    };

    if matches_query && !name.is_empty() {
        let display_name = if name.chars().count() > 500 {
            let t: String = name.chars().take(500).collect();
            format!("{t}…")
        } else {
            name.to_string()
        };
        let id = format!("uia-{}", ctx.counter);
        ctx.counter += 1;
        ctx.cache.push((
            id.clone(),
            CachedUiaElement {
                target_app: ctx.target_app.map(ToString::to_string),
                name: display_name.clone(),
                bounds: bounds.clone(),
            },
        ));
        ctx.nodes.push(UiNode {
            element_id: id,
            role,
            name: display_name,
            value: None,
            bounds,
            children: vec![],
        });
    }

    if let Ok(mut child) = walker.get_first_child(el) {
        loop {
            if ctx.nodes.len() >= ctx.max_nodes {
                break;
            }
            walk_uia_tree(walker, &child, depth + 1, ctx);
            match walker.get_next_sibling(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }
}

fn find_uia_root_for_app(
    automation: &UIAutomation,
    target_app: Option<&str>,
) -> Result<UIElement, OsDriverError> {
    let root = automation
        .get_root_element()
        .map_err(|e| OsDriverError::CommandFailed(format!("UIA get_root_element: {e}")))?;

    let Some(needle) = target_app.filter(|s| !s.is_empty()) else {
        return Ok(root);
    };

    let walker = automation
        .get_control_view_walker()
        .map_err(|e| OsDriverError::CommandFailed(format!("UIA walker: {e}")))?;
    let q = needle.to_lowercase();

    if let Ok(mut child) = walker.get_first_child(&root) {
        loop {
            let name = child.get_name().unwrap_or_default().to_lowercase();
            let class = child.get_classname().unwrap_or_default().to_lowercase();
            if name.contains(&q) || class.contains(&q) {
                return Ok(child);
            }
            match walker.get_next_sibling(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }
    Ok(root)
}

fn find_live_uia_element(
    walker: &UITreeWalker,
    el: &UIElement,
    depth: usize,
    max_depth: usize,
    needle: &str,
) -> Option<UIElement> {
    if depth > max_depth {
        return None;
    }
    let name = el.get_name().unwrap_or_default();
    if !name.is_empty() && name.to_lowercase().contains(&needle.to_lowercase()) {
        return Some(el.clone());
    }
    if let Ok(mut child) = walker.get_first_child(el) {
        loop {
            if let Some(found) = find_live_uia_element(walker, &child, depth + 1, max_depth, needle)
            {
                return Some(found);
            }
            match walker.get_next_sibling(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
    }
    None
}

#[derive(Default)]
pub struct WindowsDriver {
    cached_elements: Arc<Mutex<HashMap<String, CachedUiaElement>>>,
}

impl WindowsDriver {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl OsDriver for WindowsDriver {
    fn platform_name(&self) -> &'static str {
        "windows"
    }

    async fn list_windows(&self) -> Result<Vec<WindowInfo>, OsDriverError> {
        Ok(list_windows_native().into_iter().map(|(_, w)| w).collect())
    }

    async fn launch_app(
        &self,
        app: &str,
        cdp_port: Option<u16>,
        extra_args: &[String],
    ) -> Result<LaunchResult, OsDriverError> {
        let mut args: Vec<String> = Vec::new();
        if let Some(port) = cdp_port {
            args.push(format!("--remote-debugging-port={port}"));
        }
        args.extend(extra_args.iter().cloned());

        let child = Command::new(app)
            .args(&args)
            .spawn()
            .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?;

        Ok(LaunchResult {
            app: app.to_string(),
            pid: child.id(),
            cdp_port,
            command_used: format!("{app} {}", args.join(" ")),
        })
    }

    async fn focus_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        let Some((hwnd, info)) = find_window_hwnd(app_or_title) else {
            return Err(OsDriverError::CommandFailed(format!(
                "window matching `{app_or_title}` not found"
            )));
        };
        unsafe {
            SetForegroundWindow(hwnd);
        }
        Ok(format!("Focused `{}`", info.title))
    }

    async fn close_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        let Some((hwnd, info)) = find_window_hwnd(app_or_title) else {
            return Err(OsDriverError::CommandFailed(format!(
                "window matching `{app_or_title}` not found"
            )));
        };
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        Ok(format!("Posted WM_CLOSE silently to `{}`", info.title))
    }

    async fn observe_screen(
        &self,
        mode: ObserveMode,
        target_app: Option<&str>,
        query: Option<&str>,
        max_depth: usize,
    ) -> Result<ScreenObservation, OsDriverError> {
        let (screen_width, screen_height) = primary_screen_size();
        if mode == ObserveMode::Vision {
            return Ok(ScreenObservation {
                mode,
                target_app: target_app.map(ToString::to_string),
                tree: None,
                screen_width,
                screen_height,
                note: "Use `tree` (native Windows UIA) for low-token, background L2 control; pair with your Leader Agent's native vision if needed.".into(),
            });
        }

        let target_owned = target_app.map(ToString::to_string);
        let query_owned = query.map(ToString::to_string);
        let depth_limit = max_depth.clamp(1, 30);
        let cache_arc = self.cached_elements.clone();

        let root_node = tokio::task::spawn_blocking(move || {
            let automation = UIAutomation::new()
                .map_err(|e| OsDriverError::CommandFailed(format!("UIAutomation::new: {e}")))?;
            let walker = automation
                .get_control_view_walker()
                .map_err(|e| OsDriverError::CommandFailed(format!("UIA walker: {e}")))?;
            let scope = find_uia_root_for_app(&automation, target_owned.as_deref())?;

            let (nodes, cache) = {
                let mut ctx = UiaWalkCtx {
                    target_app: target_owned.as_deref(),
                    query: query_owned.as_deref(),
                    max_depth: depth_limit,
                    max_nodes: 120,
                    counter: 0,
                    nodes: Vec::new(),
                    cache: Vec::new(),
                };
                walk_uia_tree(&walker, &scope, 0, &mut ctx);
                (ctx.nodes, ctx.cache)
            };

            if let Ok(mut guard) = cache_arc.lock() {
                guard.clear();
                for (id, item) in cache {
                    guard.insert(id, item);
                }
            }

            Ok::<UiNode, OsDriverError>(UiNode {
                element_id: "uia-root".into(),
                role: "Window".into(),
                name: target_owned.unwrap_or_else(|| "Desktop".into()),
                value: None,
                bounds: element_bounds(&scope),
                children: nodes,
            })
        })
        .await
        .map_err(|e| OsDriverError::CommandFailed(e.to_string()))??;

        Ok(ScreenObservation {
            mode,
            target_app: target_app.map(ToString::to_string),
            tree: Some(root_node),
            screen_width,
            screen_height,
            note: "Observed silently via native Windows UIAutomation (UITreeWalker).".into(),
        })
    }

    async fn gui_action(&self, req: &GuiActionRequest) -> Result<GuiActionResult, OsDriverError> {
        let req_clone = req.clone();
        let cache_arc = self.cached_elements.clone();
        let (screen_w, screen_h) = primary_screen_size();

        tokio::task::spawn_blocking(move || {
            let cached = req_clone.element_id.as_deref().and_then(|eid| {
                cache_arc
                    .lock()
                    .ok()
                    .and_then(|map| map.get(eid).cloned())
            });

            let target_app = req_clone
                .target_app
                .clone()
                .or_else(|| cached.as_ref().and_then(|c| c.target_app.clone()));
            let needle = req_clone
                .text_match
                .clone()
                .or_else(|| cached.as_ref().map(|c| c.name.clone()));

            // Layer 2: Try native UIA InvokePattern / ValuePattern first (unless force_mouse=true)
            let force_mouse = req_clone.force_mouse.unwrap_or(false);
            if !force_mouse {
                if let Some(ref search) = needle {
                if let Ok(automation) = UIAutomation::new() {
                    if let (Ok(walker), Ok(scope)) = (
                        automation.get_control_view_walker(),
                        find_uia_root_for_app(&automation, target_app.as_deref()),
                    ) {
                        if let Some(el) = find_live_uia_element(&walker, &scope, 0, 24, search) {
                            match req_clone.action {
                                GuiActionKind::Click => {
                                    if let Ok(invoke) = el.get_pattern::<UIInvokePattern>() {
                                        if invoke.invoke().is_ok() {
                                            return Ok(GuiActionResult {
                                                executed: true,
                                                layer_used: "L2-Windows-UIInvokePattern".into(),
                                                detail: format!(
                                                    "Invoked background UIInvokePattern on `{search}`"
                                                ),
                                            });
                                        }
                                    }
                                }
                                GuiActionKind::TypeText => {
                                    if let Some(ref txt) = req_clone.text {
                                        if let Ok(val) = el.get_pattern::<UIValuePattern>() {
                                            if val.set_value(txt).is_ok() {
                                                return Ok(GuiActionResult {
                                                    executed: true,
                                                    layer_used: "L2-Windows-UIValuePattern".into(),
                                                    detail: format!(
                                                        "Set value via background UIValuePattern on `{search}`"
                                                    ),
                                                });
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            }

            // Layer 2b: Silent Win32 PostMessageW fallback for background text/click on target window
            if !force_mouse {
            if let Some(ref app_name) = target_app {
                if let Some((hwnd, info)) = find_window_hwnd(app_name) {
                    if matches!(req_clone.action, GuiActionKind::TypeText) {
                        if let Some(ref txt) = req_clone.text {
                            if post_background_text(hwnd, txt) {
                                return Ok(GuiActionResult {
                                    executed: true,
                                    layer_used: "L2-Windows-PostMessageW".into(),
                                    detail: format!(
                                        "Posted {} WM_CHAR messages silently to `{}`",
                                        txt.len(),
                                        info.title
                                    ),
                                });
                            }
                        }
                    } else if matches!(req_clone.action, GuiActionKind::Click) {
                        if let (Some(win_b), Some(el_b)) = (
                            info.bounds.as_ref(),
                            cached.as_ref().and_then(|c| c.bounds.as_ref()),
                        ) {
                            let cx = (el_b.x - win_b.x) + el_b.width / 2;
                            let cy = (el_b.y - win_b.y) + el_b.height / 2;
                            if cx > 0 && cy > 0 && post_background_click(hwnd, cx, cy) {
                                return Ok(GuiActionResult {
                                    executed: true,
                                    layer_used: "L2-Windows-PostMessageW".into(),
                                    detail: format!(
                                        "Posted background click at client ({cx}, {cy}) to `{}`",
                                        info.title
                                    ),
                                });
                            }
                        }
                    }
                }
            }
            }

            // Layer 3: SendInput cursor-restoring fallback
            let xy = if let Some(b) = cached.as_ref().and_then(|c| c.bounds.as_ref()) {
                Some((b.x + b.width / 2, b.y + b.height / 2))
            } else if let Some(pt) = req_clone.point {
                Some(pt.to_screen_pixels(screen_w, screen_h))
            } else {
                None
            };

            if let Some((cx, cy)) = xy {
                match req_clone.action {
                    GuiActionKind::Click => send_mouse_input_with_restore(cx, cy, false, false),
                    GuiActionKind::DoubleClick => {
                        send_mouse_input_with_restore(cx, cy, false, true)
                    }
                    GuiActionKind::RightClick => {
                        send_mouse_input_with_restore(cx, cy, true, false)
                    }
                    GuiActionKind::Scroll => {
                        let dy = req_clone.delta_y.unwrap_or(-700);
                        send_scroll_input(cx, cy, dy);
                    }
                    _ => {}
                }
                Ok(GuiActionResult {
                    executed: true,
                    layer_used: "L3-Windows-SendInput".into(),
                    detail: format!(
                        "Dispatched {:?} at ({cx}, {cy}) and restored cursor",
                        req_clone.action
                    ),
                })
            } else {
                Err(OsDriverError::CommandFailed(format!(
                    "could not resolve target for Windows gui_action {:?}",
                    req_clone.action
                )))
            }
        })
        .await
        .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?
    }

    async fn check_permissions(&self) -> Result<PermissionStatus, OsDriverError> {
        Ok(PermissionStatus {
            platform: "windows".into(),
            accessibility_granted: true,
            screen_recording_granted: true,
            all_granted: true,
            prompted: false,
            notes: vec![
                "Native Windows UIAutomation (InvokePattern / ValuePattern), PostMessageW, and CreateDesktopW are ready.".into(),
                "Run elevated only if orchestrating Administrator-level desktop windows.".into(),
            ],
        })
    }
}
