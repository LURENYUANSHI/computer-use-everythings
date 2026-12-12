use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use uiautomation::patterns::{UIInvokePattern, UIValuePattern};
use uiautomation::{UIAutomation, UIElement, UITreeWalker};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_END, VK_ESCAPE, VK_F1, VK_F10, VK_F11, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7,
    VK_F8, VK_F9, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    SetCursorPos, SetForegroundWindow, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_CHAR, WM_CLOSE, WM_LBUTTONDOWN,
    WM_LBUTTONUP,
};

use crate::types::*;
use crate::OsDriver;

const DESKTOP_GENERIC_ALL: u32 = 0x1000_0000;

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn virtual_screen_bounds() -> (i32, i32, u32, u32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw > 0 && vh > 0 {
            (vx, vy, vw as u32, vh as u32)
        } else {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w > 0 && h > 0 {
                (0, 0, w as u32, h as u32)
            } else {
                (0, 0, 1920, 1080)
            }
        }
    }
}

fn primary_screen_size() -> (u32, u32) {
    let (_, _, w, h) = virtual_screen_bounds();
    (w, h)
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
    std::panic::catch_unwind(|| {
        if lparam == 0 {
            return 0;
        }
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
    })
    .unwrap_or(0)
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
    let q = app_or_title.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    list_windows_native().into_iter().find(|(_, info)| {
        info.title.to_lowercase().contains(&q) || info.app_name.to_lowercase().contains(&q)
    })
}

/// Sends a silent background click directly to a Win32 `HWND` via `PostMessageW` (no focus steal),
/// converting screen coordinates to window client coordinates with `ScreenToClient`.
fn post_background_click_screen(hwnd: HWND, screen_x: i32, screen_y: i32) -> Option<(i32, i32)> {
    let mut pt = POINT {
        x: screen_x,
        y: screen_y,
    };
    unsafe {
        if ScreenToClient(hwnd, &mut pt) == 0 || pt.x < 0 || pt.y < 0 {
            return None;
        }
        let lparam = (((pt.y as u16) as usize) << 16) | ((pt.x as u16) as usize);
        let r1 = PostMessageW(hwnd, WM_LBUTTONDOWN, 1, lparam as LPARAM);
        std::thread::sleep(Duration::from_millis(20));
        let r2 = PostMessageW(hwnd, WM_LBUTTONUP, 0, lparam as LPARAM);
        if r1 != 0 && r2 != 0 {
            Some((pt.x, pt.y))
        } else {
            None
        }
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

fn send_mouse_input_with_restore(
    x: i32,
    y: i32,
    right: bool,
    double: bool,
) -> Result<(), OsDriverError> {
    unsafe {
        let mut orig = POINT { x: 0, y: 0 };
        let had_orig = GetCursorPos(&mut orig) != 0;

        if SetCursorPos(x, y) == 0 {
            return Err(OsDriverError::CommandFailed(format!(
                "SetCursorPos({x}, {y}) failed (possible UIPI elevation mismatch)"
            )));
        }
        std::thread::sleep(Duration::from_millis(20));

        let (down_flag, up_flag) = if right {
            (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
        } else {
            (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
        };

        let clicks = if double { 2 } else { 1 };
        let mut sent_ok = true;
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
            let sent = SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
            if sent != inputs.len() as u32 {
                sent_ok = false;
            }
            std::thread::sleep(Duration::from_millis(35));
        }

        if had_orig {
            let _ = SetCursorPos(orig.x, orig.y);
        }

        if sent_ok {
            Ok(())
        } else {
            Err(OsDriverError::CommandFailed(
                "SendInput mouse click was blocked or only partially delivered (check UIPI)".into(),
            ))
        }
    }
}

fn send_scroll_input(x: i32, y: i32, delta: i32) -> Result<(), OsDriverError> {
    unsafe {
        let mut orig = POINT { x: 0, y: 0 };
        let had_orig = GetCursorPos(&mut orig) != 0;

        if SetCursorPos(x, y) == 0 {
            return Err(OsDriverError::CommandFailed(format!(
                "SetCursorPos({x}, {y}) failed"
            )));
        }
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
        let sent = SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
        if had_orig {
            let _ = SetCursorPos(orig.x, orig.y);
        }
        if sent == 1 {
            Ok(())
        } else {
            Err(OsDriverError::CommandFailed(
                "SendInput scroll was blocked".into(),
            ))
        }
    }
}

fn send_unicode_text_input(text: &str) -> Result<(), OsDriverError> {
    unsafe {
        for unit in text.encode_utf16() {
            let inputs = [
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
            ];
            let sent = SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
            if sent != inputs.len() as u32 {
                return Err(OsDriverError::CommandFailed(
                    "SendInput unicode text was blocked".into(),
                ));
            }
        }
    }
    Ok(())
}

fn windows_virtual_key(token: &str) -> Option<u16> {
    match token {
        "return" | "enter" => Some(VK_RETURN),
        "tab" => Some(VK_TAB),
        "space" => Some(VK_SPACE),
        "backspace" => Some(VK_BACK),
        "delete" => Some(VK_DELETE),
        "escape" | "esc" => Some(VK_ESCAPE),
        "left" | "arrowleft" => Some(VK_LEFT),
        "right" | "arrowright" => Some(VK_RIGHT),
        "up" | "arrowup" => Some(VK_UP),
        "down" | "arrowdown" => Some(VK_DOWN),
        "home" => Some(VK_HOME),
        "end" => Some(VK_END),
        "pageup" => Some(VK_PRIOR),
        "pagedown" => Some(VK_NEXT),
        "f1" => Some(VK_F1),
        "f2" => Some(VK_F2),
        "f3" => Some(VK_F3),
        "f4" => Some(VK_F4),
        "f5" => Some(VK_F5),
        "f6" => Some(VK_F6),
        "f7" => Some(VK_F7),
        "f8" => Some(VK_F8),
        "f9" => Some(VK_F9),
        "f10" => Some(VK_F10),
        "f11" => Some(VK_F11),
        "f12" => Some(VK_F12),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0].to_ascii_uppercase();
            if b.is_ascii_alphanumeric() {
                Some(u16::from(b))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn send_key_input(key: &str) -> Result<(), OsDriverError> {
    let parts: Vec<String> = key
        .split('+')
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(OsDriverError::CommandFailed("key must not be empty".into()));
    }

    let mut modifiers: Vec<u16> = Vec::new();
    let mut main_vk: Option<u16> = None;

    for (idx, part) in parts.iter().enumerate() {
        let is_last = idx + 1 == parts.len();
        if !is_last {
            match part.as_str() {
                "ctrl" | "control" => modifiers.push(VK_CONTROL),
                "shift" => modifiers.push(VK_SHIFT),
                "alt" | "option" => modifiers.push(VK_MENU),
                "win" | "cmd" | "meta" | "super" => modifiers.push(VK_LWIN),
                _ => {
                    return Err(OsDriverError::CommandFailed(format!(
                        "unsupported modifier `{part}` in key `{key}`"
                    )));
                }
            }
        } else {
            main_vk = windows_virtual_key(part);
        }
    }

    let Some(vk) = main_vk else {
        return Err(OsDriverError::CommandFailed(format!(
            "unsupported key `{key}`"
        )));
    };

    let make_key_input = |code: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let mut inputs: Vec<INPUT> = Vec::with_capacity(modifiers.len() * 2 + 2);
    for &m in &modifiers {
        inputs.push(make_key_input(m, false));
    }
    inputs.push(make_key_input(vk, false));
    inputs.push(make_key_input(vk, true));
    for &m in modifiers.iter().rev() {
        inputs.push(make_key_input(m, true));
    }

    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        return Err(OsDriverError::CommandFailed(format!(
            "SendInput for key `{key}` was blocked"
        )));
    }
    Ok(())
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
    next_id: &'a AtomicUsize,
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
        let seq = ctx.next_id.fetch_add(1, Ordering::Relaxed);
        let id = format!("uia-{seq}");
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
    Err(OsDriverError::CommandFailed(format!(
        "no top-level window matching `{needle}` found via UIAutomation"
    )))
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

/// Runs a blocking Windows UIAutomation closure on a fresh OS thread so COM STA
/// initialization never collides with Tokio's reused blocking pool (`RPC_E_CHANGED_MODE`).
async fn run_on_sta_thread<F, T>(f: F) -> Result<T, OsDriverError>
where
    F: FnOnce() -> Result<T, OsDriverError> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("cue-uia-sta".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| OsDriverError::CommandFailed(format!("failed to spawn UIA thread: {e}")))?;
    rx.await
        .map_err(|e| OsDriverError::CommandFailed(format!("UIA thread channel error: {e}")))?
}

#[derive(Default)]
pub struct WindowsDriver {
    cached_elements: Arc<Mutex<HashMap<String, CachedUiaElement>>>,
    next_id: Arc<AtomicUsize>,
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
        let app_trimmed = app.trim();
        if app_trimmed.is_empty() {
            return Err(OsDriverError::CommandFailed(
                "app executable must not be empty".into(),
            ));
        }
        if let Some(port) = cdp_port {
            if port == 0 {
                return Err(OsDriverError::CommandFailed(
                    "cdp_port must be in 1..=65535".into(),
                ));
            }
        }
        let base_lower = std::path::Path::new(app_trimmed)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(app_trimmed)
            .to_ascii_lowercase();
        let forbidden_shell = matches!(
            base_lower.as_str(),
            "cmd"
                | "cmd.exe"
                | "powershell"
                | "powershell.exe"
                | "pwsh"
                | "pwsh.exe"
                | "wscript"
                | "wscript.exe"
                | "cscript"
                | "cscript.exe"
                | "mshta"
                | "mshta.exe"
        ) || base_lower.ends_with(".bat")
            || base_lower.ends_with(".cmd");
        if forbidden_shell {
            return Err(OsDriverError::CommandFailed(format!(
                "refusing to launch shell/script interpreter `{app_trimmed}` via window_control; use exec_command instead"
            )));
        }
        for arg in extra_args {
            let low = arg.to_ascii_lowercase();
            if low.contains("--gpu-launcher")
                || low.contains("--utility-cmd-prefix")
                || low.contains("--renderer-cmd-prefix")
            {
                return Err(OsDriverError::CommandFailed(format!(
                    "disallowed launcher argument `{arg}`"
                )));
            }
        }

        let mut args: Vec<String> = Vec::new();
        if let Some(port) = cdp_port {
            args.push(format!("--remote-debugging-port={port}"));
        }
        args.extend(extra_args.iter().cloned());

        let child = Command::new(app_trimmed)
            .args(&args)
            .spawn()
            .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?;

        Ok(LaunchResult {
            app: app_trimmed.to_string(),
            pid: child.id(),
            cdp_port,
            command_used: format!("{app_trimmed} {}", args.join(" ")),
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

        let target_owned = target_app
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if target_app.is_some() && target_owned.is_none() {
            return Err(OsDriverError::CommandFailed(
                "target_app must not be empty when provided".into(),
            ));
        }
        let query_owned = query.map(ToString::to_string);
        let depth_limit = max_depth.clamp(1, 30);
        let cache_arc = self.cached_elements.clone();
        let next_id_arc = self.next_id.clone();

        let root_node = run_on_sta_thread(move || {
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
                    next_id: &next_id_arc,
                    nodes: Vec::new(),
                    cache: Vec::new(),
                };
                walk_uia_tree(&walker, &scope, 0, &mut ctx);
                (ctx.nodes, ctx.cache)
            };

            if let Ok(mut guard) = cache_arc.lock() {
                let app_key = target_owned.as_deref().map(|s| s.to_ascii_lowercase());
                guard.retain(|_, v| {
                    v.target_app.as_deref().map(|s| s.to_ascii_lowercase()) != app_key
                });
                if guard.len() + cache.len() > 1500 {
                    let remove_keys: Vec<String> = guard
                        .keys()
                        .take((guard.len() + cache.len()).saturating_sub(1200))
                        .cloned()
                        .collect();
                    for k in remove_keys {
                        guard.remove(&k);
                    }
                }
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
        .await?;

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
        let (virt_x, virt_y, screen_w, screen_h) = virtual_screen_bounds();

        run_on_sta_thread(move || {
            if matches!(req_clone.action, GuiActionKind::KeyPress) {
                let key = req_clone
                    .key
                    .as_deref()
                    .ok_or_else(|| OsDriverError::CommandFailed("missing `key`".into()))?;
                send_key_input(key)?;
                return Ok(GuiActionResult {
                    executed: true,
                    layer_used: "L3-Windows-SendInput".into(),
                    detail: format!("Pressed key `{key}` via SendInput"),
                });
            }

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
                            if let Some(el) = find_live_uia_element(&walker, &scope, 0, 24, search)
                            {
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
                                                        layer_used: "L2-Windows-UIValuePattern"
                                                            .into(),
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
                                            txt.chars().count(),
                                            info.title
                                        ),
                                    });
                                }
                            }
                        } else if matches!(req_clone.action, GuiActionKind::Click) {
                            if let Some(el_b) = cached.as_ref().and_then(|c| c.bounds.as_ref()) {
                                let sx = el_b.x + el_b.width / 2;
                                let sy = el_b.y + el_b.height / 2;
                                if let Some((cx, cy)) = post_background_click_screen(hwnd, sx, sy) {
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

            // Layer 3: TypeText via SendInput Unicode fallback
            if matches!(req_clone.action, GuiActionKind::TypeText) {
                let txt = req_clone
                    .text
                    .as_deref()
                    .ok_or_else(|| OsDriverError::CommandFailed("missing `text`".into()))?;
                send_unicode_text_input(txt)?;
                return Ok(GuiActionResult {
                    executed: true,
                    layer_used: "L3-Windows-SendInput".into(),
                    detail: format!(
                        "Typed {} chars via SendInput KEYEVENTF_UNICODE",
                        txt.chars().count()
                    ),
                });
            }

            // Layer 3: SendInput cursor-restoring mouse/scroll fallback
            let xy = if let Some(b) = cached.as_ref().and_then(|c| c.bounds.as_ref()) {
                Some((b.x + b.width / 2, b.y + b.height / 2))
            } else if let Some(pt) = req_clone.point {
                let (px, py) = pt.to_screen_pixels(screen_w, screen_h);
                Some((virt_x + px, virt_y + py))
            } else {
                None
            };

            if let Some((cx, cy)) = xy {
                match req_clone.action {
                    GuiActionKind::Click => send_mouse_input_with_restore(cx, cy, false, false)?,
                    GuiActionKind::DoubleClick => {
                        send_mouse_input_with_restore(cx, cy, false, true)?
                    }
                    GuiActionKind::RightClick => {
                        send_mouse_input_with_restore(cx, cy, true, false)?
                    }
                    GuiActionKind::Scroll => {
                        let dy = req_clone.delta_y.unwrap_or(-700).clamp(-5000, 5000);
                        send_scroll_input(cx, cy, dy)?;
                    }
                    GuiActionKind::TypeText | GuiActionKind::KeyPress => {}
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
