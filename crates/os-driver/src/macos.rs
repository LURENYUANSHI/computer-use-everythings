use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;

use crate::types::*;
use crate::OsDriver;

// ============================================================================
// Native macOS CoreFoundation / ApplicationServices (AX) / CoreGraphics FFI
// ============================================================================

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFBooleanRef = *const c_void;
type AXUIElementRef = *const c_void;
type AXValueRef = *const c_void;
type CGEventRef = *mut c_void;
type CGEventSourceRef = *const c_void;

type CFIndex = isize;
type AXError = i32;
type CGDirectDisplayID = u32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: i32 = 3;
const K_CF_NUMBER_FLOAT64_TYPE: i32 = 6;
const K_AX_VALUE_CGPOINT_TYPE: u32 = 1;
const K_AX_VALUE_CGSIZE_TYPE: u32 = 2;
const K_AX_ERROR_SUCCESS: AXError = 0;

const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFBooleanRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: CFIndex,
        key_call_backs: *const c_void,
        value_call_backs: *const c_void,
    ) -> CFDictionaryRef;
    fn CFStringCreateWithCString(
        alloc: CFTypeRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: u32,
    ) -> bool;
    fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetValue(number: CFNumberRef, the_type: i32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
    fn AXValueGetValue(value: AXValueRef, the_type: u32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    fn CGDisplayPixelsHigh(display: CGDirectDisplayID) -> usize;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
    ) -> CGEventRef;
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: CGEventRef);
}

/// RAII wrapper for owned CoreFoundation references.
struct CfOwned(CFTypeRef);

impl CfOwned {
    unsafe fn from_create(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_str(s: &str) -> CfOwned {
    let c = CString::new(s).unwrap_or_else(|_| CString::new("").unwrap());
    unsafe {
        CfOwned::from_create(CFStringCreateWithCString(
            ptr::null(),
            c.as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        ))
        .expect("CFStringCreateWithCString returned null")
    }
}

unsafe fn cf_to_string(ptr: CFTypeRef) -> Option<String> {
    if ptr.is_null() || CFGetTypeID(ptr) != CFStringGetTypeID() {
        return None;
    }
    let len = CFStringGetLength(ptr);
    let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
    let mut buf = vec![0u8; max_size as usize];
    if CFStringGetCString(
        ptr,
        buf.as_mut_ptr() as *mut c_char,
        max_size,
        K_CF_STRING_ENCODING_UTF8,
    ) {
        CStr::from_ptr(buf.as_ptr() as *const c_char)
            .to_str()
            .ok()
            .map(ToString::to_string)
    } else {
        None
    }
}

unsafe fn cf_dict_string(dict: CFDictionaryRef, key: &str) -> Option<String> {
    let k = cf_str(key);
    let v = CFDictionaryGetValue(dict, k.as_ptr());
    cf_to_string(v)
}

unsafe fn cf_dict_i32(dict: CFDictionaryRef, key: &str) -> Option<i32> {
    let k = cf_str(key);
    let v = CFDictionaryGetValue(dict, k.as_ptr());
    if v.is_null() {
        return None;
    }
    let mut out: i32 = 0;
    if CFNumberGetValue(
        v,
        K_CF_NUMBER_SINT32_TYPE,
        &mut out as *mut _ as *mut c_void,
    ) {
        Some(out)
    } else {
        None
    }
}

unsafe fn cf_dict_f64(dict: CFDictionaryRef, key: &str) -> Option<f64> {
    let k = cf_str(key);
    let v = CFDictionaryGetValue(dict, k.as_ptr());
    if v.is_null() {
        return None;
    }
    let mut out: f64 = 0.0;
    if CFNumberGetValue(
        v,
        K_CF_NUMBER_FLOAT64_TYPE,
        &mut out as *mut _ as *mut c_void,
    ) {
        Some(out)
    } else {
        None
    }
}

unsafe fn ax_copy_attr(el: AXUIElementRef, attr: &str) -> Option<CfOwned> {
    let key = cf_str(attr);
    let mut val: CFTypeRef = ptr::null();
    let err = AXUIElementCopyAttributeValue(el, key.as_ptr(), &mut val);
    if err == K_AX_ERROR_SUCCESS {
        CfOwned::from_create(val)
    } else {
        None
    }
}

unsafe fn ax_attr_string(el: AXUIElementRef, attr: &str) -> Option<String> {
    let v = ax_copy_attr(el, attr)?;
    cf_to_string(v.as_ptr())
}

unsafe fn ax_bounds(el: AXUIElementRef) -> Option<Rect> {
    let pos_val = ax_copy_attr(el, "AXPosition")?;
    let sz_val = ax_copy_attr(el, "AXSize")?;
    let mut pt = CGPoint::default();
    let mut sz = CGSize::default();
    let ok1 = AXValueGetValue(
        pos_val.as_ptr(),
        K_AX_VALUE_CGPOINT_TYPE,
        &mut pt as *mut _ as *mut c_void,
    );
    let ok2 = AXValueGetValue(
        sz_val.as_ptr(),
        K_AX_VALUE_CGSIZE_TYPE,
        &mut sz as *mut _ as *mut c_void,
    );
    if ok1 && ok2 {
        Some(Rect {
            x: pt.x.round() as i32,
            y: pt.y.round() as i32,
            width: sz.width.round() as i32,
            height: sz.height.round() as i32,
        })
    } else {
        None
    }
}

unsafe fn ax_children_attr(
    el: AXUIElementRef,
    attr: &str,
    max_items: isize,
) -> Option<Vec<CfOwned>> {
    let arr = ax_copy_attr(el, attr)?;
    if CFGetTypeID(arr.as_ptr()) != CFArrayGetTypeID() {
        return None;
    }
    let count = CFArrayGetCount(arr.as_ptr());
    if count <= 0 {
        return None;
    }
    let take = count.min(max_items);
    let mut out = Vec::with_capacity(take as usize);
    for i in 0..take {
        let item = CFArrayGetValueAtIndex(arr.as_ptr(), i);
        if !item.is_null() {
            CFRetain(item);
            out.push(CfOwned(item));
        }
    }
    Some(out)
}

unsafe fn ax_children(el: AXUIElementRef) -> Vec<CfOwned> {
    // On massive AppKit tables/outlines (e.g. Apple Mail's 4,476-row inbox or Finder lists),
    // prefer AXVisibleRows / AXVisibleChildren so macOS doesn't serialize thousands of offscreen rows.
    if let Some(role) = ax_attr_string(el, "AXRole") {
        if matches!(role.as_str(), "AXTable" | "AXOutline" | "AXList") {
            if let Some(rows) = ax_children_attr(el, "AXVisibleRows", 80) {
                return rows;
            }
            if let Some(vis) = ax_children_attr(el, "AXVisibleChildren", 80) {
                return vis;
            }
        }
    }
    ax_children_attr(el, "AXChildren", 80).unwrap_or_default()
}

unsafe fn ax_label(el: AXUIElementRef) -> String {
    for attr in ["AXTitle", "AXDescription", "AXValue", "AXHelp"] {
        if let Some(s) = ax_attr_string(el, attr) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                // Keep long text (e.g. tweets/messages) by truncating cleanly instead of dropping it
                if trimmed.chars().count() > 500 {
                    let truncated: String = trimmed.chars().take(500).collect();
                    return format!("{truncated}…");
                }
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn main_display_size() -> (u32, u32) {
    unsafe {
        let id = CGMainDisplayID();
        let w = CGDisplayPixelsWide(id) as u32;
        let h = CGDisplayPixelsHigh(id) as u32;
        if w > 0 && h > 0 {
            (w, h)
        } else {
            (1440, 900)
        }
    }
}

fn list_windows_native() -> Vec<WindowInfo> {
    unsafe {
        let arr_ptr = CGWindowListCopyWindowInfo(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            0,
        );
        let Some(arr) = CfOwned::from_create(arr_ptr) else {
            return vec![];
        };
        let count = CFArrayGetCount(arr.as_ptr());
        let mut out = Vec::new();
        for i in 0..count {
            let dict = CFArrayGetValueAtIndex(arr.as_ptr(), i);
            if dict.is_null() {
                continue;
            }
            let layer = cf_dict_i32(dict, "kCGWindowLayer").unwrap_or(0);
            if layer != 0 {
                continue;
            }
            let owner = cf_dict_string(dict, "kCGWindowOwnerName").unwrap_or_default();
            if owner.is_empty() {
                continue;
            }
            let pid = cf_dict_i32(dict, "kCGWindowOwnerPID").map(|p| p as u32);
            let win_num = cf_dict_i32(dict, "kCGWindowNumber").unwrap_or(i as i32);
            let title = cf_dict_string(dict, "kCGWindowName")
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| owner.clone());

            let bounds_key = cf_str("kCGWindowBounds");
            let bounds_dict = CFDictionaryGetValue(dict, bounds_key.as_ptr());
            let bounds = if !bounds_dict.is_null() {
                Some(Rect {
                    x: cf_dict_f64(bounds_dict, "X").unwrap_or(0.0).round() as i32,
                    y: cf_dict_f64(bounds_dict, "Y").unwrap_or(0.0).round() as i32,
                    width: cf_dict_f64(bounds_dict, "Width").unwrap_or(0.0).round() as i32,
                    height: cf_dict_f64(bounds_dict, "Height").unwrap_or(0.0).round() as i32,
                })
            } else {
                None
            };

            out.push(WindowInfo {
                id: format!("{}:{win_num}", pid.unwrap_or(0)),
                title,
                app_name: owner,
                pid,
                bounds,
                is_focused: out.is_empty(),
            });
        }
        out
    }
}

fn find_app_pid(target_app: Option<&str>) -> Option<(i32, String)> {
    let windows = list_windows_native();
    if let Some(needle) = target_app {
        let q = needle.to_lowercase();
        if let Some(w) = windows
            .iter()
            .find(|w| w.app_name.to_lowercase().contains(&q) || w.title.to_lowercase().contains(&q))
        {
            if let Some(pid) = w.pid {
                return Some((pid as i32, w.app_name.clone()));
            }
        }
        // Fallback: check running processes via `pgrep -fi` (for minimized/background windows)
        if let Ok(out) = std::process::Command::new("pgrep")
            .args(["-i", needle])
            .output()
        {
            if let Some(first_line) = String::from_utf8_lossy(&out.stdout).lines().next() {
                if let Ok(pid) = first_line.trim().parse::<i32>() {
                    return Some((pid, needle.to_string()));
                }
            }
        }
        None
    } else {
        windows
            .into_iter()
            .find_map(|w| w.pid.map(|p| (p as i32, w.app_name)))
    }
}

#[derive(Debug, Clone)]
struct CachedAxElement {
    pid: i32,
    name: String,
    bounds: Option<Rect>,
}

fn role_priority(role: &str) -> u8 {
    match role {
        "AXButton" | "AXLink" | "AXTextField" | "AXTextArea" | "AXComboBox" | "AXCheckBox"
        | "AXRadioButton" | "AXPopUpButton" | "AXMenuItem" => 3,
        "AXHeading" | "AXCell" | "AXRow" => 2,
        "AXStaticText" | "AXImage" => 1,
        _ => 0,
    }
}

struct WalkCtx<'a> {
    pid: i32,
    query: Option<&'a str>,
    max_depth: usize,
    max_nodes: usize,
    visit_budget: usize,
    next_id: &'a AtomicUsize,
    nodes: Vec<UiNode>,
    cache: Vec<(String, CachedAxElement)>,
    seen_pos: HashMap<(String, i32, i32), usize>,
}

unsafe fn find_first_web_area(
    el: AXUIElementRef,
    depth: usize,
    budget: &mut usize,
) -> Option<CfOwned> {
    if depth > 8 || *budget == 0 {
        return None;
    }
    *budget -= 1;

    let role = ax_attr_string(el, "AXRole").unwrap_or_default();
    if role == "AXWebArea" {
        CFRetain(el);
        return Some(CfOwned(el));
    }
    // Never descend into giant tables/lists/toolbars when probing for an AXWebArea
    if matches!(
        role.as_str(),
        "AXTable" | "AXOutline" | "AXList" | "AXToolbar" | "AXMenuBar" | "AXTabGroup"
    ) {
        return None;
    }
    for child in ax_children(el).into_iter().take(16) {
        if *budget == 0 {
            break;
        }
        if let Some(found) = find_first_web_area(child.as_ptr(), depth + 1, budget) {
            return Some(found);
        }
    }
    None
}

unsafe fn walk_ax_elements(el: AXUIElementRef, depth: usize, ctx: &mut WalkCtx<'_>) {
    if ctx.nodes.len() >= ctx.max_nodes || depth > ctx.max_depth || ctx.visit_budget == 0 {
        return;
    }
    ctx.visit_budget -= 1;

    let role = ax_attr_string(el, "AXRole").unwrap_or_else(|| "AXUnknown".into());
    let label = ax_label(el);
    let bounds = ax_bounds(el);

    let matches_query = match ctx.query {
        Some(q) if !q.is_empty() => label.to_lowercase().contains(&q.to_lowercase()),
        _ => !label.is_empty(),
    };

    let has_valid_bounds = bounds
        .as_ref()
        .map(|b| b.width > 1 && b.height > 1)
        .unwrap_or(true);

    if matches_query && has_valid_bounds && !label.is_empty() {
        // Skip redundant AXStaticText that is already a substring of the immediately preceding node
        let redundant_subtext = role == "AXStaticText"
            && ctx
                .nodes
                .last()
                .is_some_and(|prev| prev.name.contains(&label));

        if !redundant_subtext {
            // Deduplicate overlapping nodes with identical text (e.g. AXHeading + AXLink + AXStaticText)
            // while keeping the highest-interactivity role (AXLink / AXButton > AXHeading > AXStaticText).
            let (bx, by) = bounds
                .as_ref()
                .map(|b| (b.x / 16, b.y / 16))
                .unwrap_or((0, 0));
            let dedup_key = (label.clone(), bx, by);

            if let Some(&existing_idx) = ctx.seen_pos.get(&dedup_key) {
                if role_priority(&role) > role_priority(&ctx.nodes[existing_idx].role) {
                    ctx.nodes[existing_idx].role = role;
                    if bounds.is_some() {
                        ctx.nodes[existing_idx].bounds = bounds.clone();
                        ctx.cache[existing_idx].1.bounds = bounds;
                    }
                }
            } else {
                let seq = ctx.next_id.fetch_add(1, Ordering::Relaxed);
                let id = format!("ax-{seq}");
                let idx = ctx.nodes.len();
                ctx.seen_pos.insert(dedup_key, idx);
                ctx.cache.push((
                    id.clone(),
                    CachedAxElement {
                        pid: ctx.pid,
                        name: label.clone(),
                        bounds: bounds.clone(),
                    },
                ));
                ctx.nodes.push(UiNode {
                    element_id: id,
                    role,
                    name: label,
                    value: None,
                    bounds,
                    children: vec![],
                });
            }
        }
    }

    for child in ax_children(el).into_iter().take(80) {
        if ctx.nodes.len() >= ctx.max_nodes || ctx.visit_budget == 0 {
            break;
        }
        walk_ax_elements(child.as_ptr(), depth + 1, ctx);
    }
}

/// Locates a live `AXUIElement` inside `pid`'s windows matching `text_match` or cached `(role, name, bounds)`.
unsafe fn find_live_ax_element(
    el: AXUIElementRef,
    depth: usize,
    max_depth: usize,
    target_name: &str,
    target_bounds: Option<&Rect>,
    exact: bool,
) -> Option<CfOwned> {
    if depth > max_depth {
        return None;
    }

    let label = ax_label(el);
    let name_ok = if exact {
        label.eq_ignore_ascii_case(target_name) || label == target_name
    } else {
        label.to_lowercase().contains(&target_name.to_lowercase())
    };

    if name_ok && !label.is_empty() {
        let bounds_ok = match target_bounds {
            Some(tb) => ax_bounds(el)
                .map(|b| (b.x - tb.x).abs() <= 6 && (b.y - tb.y).abs() <= 6)
                .unwrap_or(false),
            None => true,
        };
        if bounds_ok {
            CFRetain(el);
            return Some(CfOwned(el));
        }
    }

    for child in ax_children(el) {
        if let Some(found) = find_live_ax_element(
            child.as_ptr(),
            depth + 1,
            max_depth,
            target_name,
            target_bounds,
            exact,
        ) {
            return Some(found);
        }
    }
    None
}

unsafe fn perform_ax_action_with_parent_fallback(el: AXUIElementRef, action_name: &str) -> bool {
    let action_cf = cf_str(action_name);

    // For AXPress on non-interactive text/headings (e.g. AXHeading wrapping an AXLink in Chrome),
    // prefer an interactive child or ancestor (AXLink / AXButton) so web navigation fires reliably.
    if action_name == "AXPress" {
        let role = ax_attr_string(el, "AXRole").unwrap_or_default();
        if matches!(role.as_str(), "AXHeading" | "AXStaticText" | "AXImage") {
            // 1. Check direct child AXLink / AXButton
            for child in ax_children(el) {
                let cr = ax_attr_string(child.as_ptr(), "AXRole").unwrap_or_default();
                if matches!(cr.as_str(), "AXLink" | "AXButton")
                    && AXUIElementPerformAction(child.as_ptr(), action_cf.as_ptr())
                        == K_AX_ERROR_SUCCESS
                {
                    return true;
                }
            }
            // 2. Check ancestor AXLink / AXButton up to 3 hops
            let mut anc = ax_copy_attr(el, "AXParent");
            for _ in 0..3 {
                let Some(ref cur) = anc else { break };
                let ar = ax_attr_string(cur.as_ptr(), "AXRole").unwrap_or_default();
                if matches!(ar.as_str(), "AXLink" | "AXButton")
                    && AXUIElementPerformAction(cur.as_ptr(), action_cf.as_ptr())
                        == K_AX_ERROR_SUCCESS
                {
                    return true;
                }
                anc = ax_copy_attr(cur.as_ptr(), "AXParent");
            }
        }
    }

    if AXUIElementPerformAction(el, action_cf.as_ptr()) == K_AX_ERROR_SUCCESS {
        return true;
    }
    // Many Electron AXStaticText nodes delegate clicks to their parent AXGroup/AXLink/AXRow
    let mut current: Option<CfOwned> = ax_copy_attr(el, "AXParent");
    for _ in 0..3 {
        let Some(ref cur) = current else {
            break;
        };
        if AXUIElementPerformAction(cur.as_ptr(), action_cf.as_ptr()) == K_AX_ERROR_SUCCESS {
            return true;
        }
        current = ax_copy_attr(cur.as_ptr(), "AXParent");
    }
    false
}

fn post_mouse_click(x: f64, y: f64, right: bool, double: bool) {
    unsafe {
        // Save current cursor position so we restore it right after the L3 fallback click
        let orig_ev = CGEventCreate(ptr::null());
        let orig_pt = if !orig_ev.is_null() {
            let p = CGEventGetLocation(orig_ev);
            CFRelease(orig_ev as CFTypeRef);
            Some(p)
        } else {
            None
        };

        let pt = CGPoint { x, y };
        let (down_type, up_type, btn) = if right {
            (
                K_CG_EVENT_RIGHT_MOUSE_DOWN,
                K_CG_EVENT_RIGHT_MOUSE_UP,
                K_CG_MOUSE_BUTTON_RIGHT,
            )
        } else {
            (
                K_CG_EVENT_LEFT_MOUSE_DOWN,
                K_CG_EVENT_LEFT_MOUSE_UP,
                K_CG_MOUSE_BUTTON_LEFT,
            )
        };

        // Move to target
        let mv = CGEventCreateMouseEvent(ptr::null(), K_CG_EVENT_MOUSE_MOVED, pt, btn);
        if !mv.is_null() {
            CGEventPost(K_CG_HID_EVENT_TAP, mv);
            CFRelease(mv as CFTypeRef);
        }
        std::thread::sleep(Duration::from_millis(30));

        let clicks = if double { 2 } else { 1 };
        for click_state in 1..=clicks {
            let down = CGEventCreateMouseEvent(ptr::null(), down_type, pt, btn);
            let up = CGEventCreateMouseEvent(ptr::null(), up_type, pt, btn);
            if !down.is_null() {
                CGEventSetIntegerValueField(down, K_CG_MOUSE_EVENT_CLICK_STATE, click_state);
                CGEventPost(K_CG_HID_EVENT_TAP, down);
                CFRelease(down as CFTypeRef);
            }
            std::thread::sleep(Duration::from_millis(25));
            if !up.is_null() {
                CGEventSetIntegerValueField(up, K_CG_MOUSE_EVENT_CLICK_STATE, click_state);
                CGEventPost(K_CG_HID_EVENT_TAP, up);
                CFRelease(up as CFTypeRef);
            }
            if click_state < clicks {
                std::thread::sleep(Duration::from_millis(40));
            }
        }

        // Restore original cursor position
        if let Some(op) = orig_pt {
            std::thread::sleep(Duration::from_millis(30));
            let restore = CGEventCreateMouseEvent(
                ptr::null(),
                K_CG_EVENT_MOUSE_MOVED,
                op,
                K_CG_MOUSE_BUTTON_LEFT,
            );
            if !restore.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, restore);
                CFRelease(restore as CFTypeRef);
            }
        }
    }
}

fn post_unicode_text(text: &str) {
    unsafe {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        for ch in utf16 {
            let down = CGEventCreateKeyboardEvent(ptr::null(), 0, true);
            let up = CGEventCreateKeyboardEvent(ptr::null(), 0, false);
            if !down.is_null() {
                CGEventKeyboardSetUnicodeString(down, 1, &ch);
                CGEventPost(K_CG_HID_EVENT_TAP, down);
                CFRelease(down as CFTypeRef);
            }
            if !up.is_null() {
                CGEventKeyboardSetUnicodeString(up, 1, &ch);
                CGEventPost(K_CG_HID_EVENT_TAP, up);
                CFRelease(up as CFTypeRef);
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

fn post_key_code(key: &str) -> bool {
    let code: Option<u16> = match key.to_lowercase().as_str() {
        "return" | "enter" => Some(36),
        "tab" => Some(48),
        "space" => Some(49),
        "delete" | "backspace" => Some(51),
        "escape" | "esc" => Some(53),
        "left" | "arrowleft" => Some(123),
        "right" | "arrowright" => Some(124),
        "down" | "arrowdown" => Some(125),
        "up" | "arrowup" => Some(126),
        _ => None,
    };
    let Some(vk) = code else {
        return false;
    };
    unsafe {
        let down = CGEventCreateKeyboardEvent(ptr::null(), vk, true);
        let up = CGEventCreateKeyboardEvent(ptr::null(), vk, false);
        if !down.is_null() {
            CGEventPost(K_CG_HID_EVENT_TAP, down);
            CFRelease(down as CFTypeRef);
        }
        std::thread::sleep(Duration::from_millis(20));
        if !up.is_null() {
            CGEventPost(K_CG_HID_EVENT_TAP, up);
            CFRelease(up as CFTypeRef);
        }
    }
    true
}

fn post_scroll(x: f64, y: f64, delta_y: i32) {
    unsafe {
        let orig_ev = CGEventCreate(ptr::null());
        let orig_pt = if !orig_ev.is_null() {
            let p = CGEventGetLocation(orig_ev);
            CFRelease(orig_ev as CFTypeRef);
            Some(p)
        } else {
            None
        };

        let pt = CGPoint { x, y };
        let mv = CGEventCreateMouseEvent(
            ptr::null(),
            K_CG_EVENT_MOUSE_MOVED,
            pt,
            K_CG_MOUSE_BUTTON_LEFT,
        );
        if !mv.is_null() {
            CGEventPost(K_CG_HID_EVENT_TAP, mv);
            CFRelease(mv as CFTypeRef);
        }
        std::thread::sleep(Duration::from_millis(15));
        let ev =
            CGEventCreateScrollWheelEvent(ptr::null(), K_CG_SCROLL_EVENT_UNIT_PIXEL, 1, delta_y);
        if !ev.is_null() {
            CGEventPost(K_CG_HID_EVENT_TAP, ev);
            CFRelease(ev as CFTypeRef);
        }

        if let Some(op) = orig_pt {
            std::thread::sleep(Duration::from_millis(15));
            let restore = CGEventCreateMouseEvent(
                ptr::null(),
                K_CG_EVENT_MOUSE_MOVED,
                op,
                K_CG_MOUSE_BUTTON_LEFT,
            );
            if !restore.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, restore);
                CFRelease(restore as CFTypeRef);
            }
        }
    }
}

// ============================================================================
// MacOsDriver Implementation
// ============================================================================

#[derive(Default)]
pub struct MacOsDriver {
    cached_elements: Arc<Mutex<HashMap<String, CachedAxElement>>>,
    next_id: Arc<AtomicUsize>,
}

impl MacOsDriver {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl OsDriver for MacOsDriver {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    async fn list_windows(&self) -> Result<Vec<WindowInfo>, OsDriverError> {
        Ok(list_windows_native())
    }

    async fn launch_app(
        &self,
        app: &str,
        cdp_port: Option<u16>,
        extra_args: &[String],
    ) -> Result<LaunchResult, OsDriverError> {
        let mut cmd = Command::new("open");
        cmd.args(["-g", "-a", app]);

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
            format!("open -g -a \"{app}\"")
        } else {
            format!("open -g -a \"{app}\" --args {}", forwarded_args.join(" "))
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
            pid: find_app_pid(Some(app)).map(|(p, _)| p as u32),
            cdp_port,
            command_used: cmd_desc,
        })
    }

    async fn focus_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        let output = Command::new("open")
            .args(["-a", app_or_title])
            .output()
            .await
            .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?;

        if !output.status.success() {
            return Err(OsDriverError::CommandFailed(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        Ok(format!("Activated `{app_or_title}`"))
    }

    async fn close_window(&self, app_or_title: &str) -> Result<String, OsDriverError> {
        let Some((pid, name)) = find_app_pid(Some(app_or_title)) else {
            return Err(OsDriverError::CommandFailed(format!(
                "application `{app_or_title}` not found"
            )));
        };
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output()
            .await;
        Ok(format!("Sent SIGTERM to `{name}` (pid={pid})"))
    }

    async fn observe_screen(
        &self,
        mode: ObserveMode,
        target_app: Option<&str>,
        query: Option<&str>,
        max_depth: usize,
    ) -> Result<ScreenObservation, OsDriverError> {
        let (screen_width, screen_height) = main_display_size();

        if mode == ObserveMode::Vision {
            return Ok(ScreenObservation {
                mode,
                target_app: target_app.map(ToString::to_string),
                tree: None,
                screen_width,
                screen_height,
                note: "Use `tree` (native macOS AXUIElement) for low-token, zero-focus L2 control; pair with your Leader Agent's native vision if needed.".into(),
            });
        }

        let Some((pid, resolved_name)) = find_app_pid(target_app) else {
            return Err(OsDriverError::CommandFailed(format!(
                "target application `{}` not running or has no visible window",
                target_app.unwrap_or("frontmost")
            )));
        };

        let depth_limit = max_depth.clamp(1, 35);
        let query_owned = query.map(ToString::to_string);
        let cache_arc = self.cached_elements.clone();
        let next_id_arc = self.next_id.clone();

        let root_node = tokio::task::spawn_blocking(move || unsafe {
            let ax_app =
                CfOwned::from_create(AXUIElementCreateApplication(pid)).ok_or_else(|| {
                    OsDriverError::CommandFailed("AXUIElementCreateApplication failed".into())
                })?;

            // Enable Chromium/Electron accessibility tree natively (zero focus steal!)
            let manual_ax = cf_str("AXManualAccessibility");
            let _ =
                AXUIElementSetAttributeValue(ax_app.as_ptr(), manual_ax.as_ptr(), kCFBooleanTrue);

            let wins_arr = ax_copy_attr(ax_app.as_ptr(), "AXWindows");
            let mut ctx = WalkCtx {
                pid,
                query: query_owned.as_deref(),
                max_depth: depth_limit,
                max_nodes: 90,
                visit_budget: 750,
                next_id: &next_id_arc,
                nodes: Vec::new(),
                cache: Vec::new(),
                seen_pos: HashMap::new(),
            };

            if let Some(arr) = wins_arr {
                if CFGetTypeID(arr.as_ptr()) == CFArrayGetTypeID() {
                    let count = CFArrayGetCount(arr.as_ptr());
                    let has_query = query_owned.as_deref().is_some_and(|q| !q.is_empty());
                    for i in 0..count {
                        let win = CFArrayGetValueAtIndex(arr.as_ptr(), i);
                        if !win.is_null() {
                            // Without a query filter, probe quickly (max 80 visits) for an AXWebArea
                            // so Chrome/Electron page content appears before tabs/bookmarks.
                            if !has_query {
                                let mut probe_budget = 80usize;
                                if let Some(web_area) =
                                    find_first_web_area(win, 0, &mut probe_budget)
                                {
                                    walk_ax_elements(web_area.as_ptr(), 0, &mut ctx);
                                    if ctx.nodes.len() >= 15 {
                                        continue;
                                    }
                                }
                            }
                            walk_ax_elements(win, 0, &mut ctx);
                        }
                    }
                }
            }

            if let Ok(mut guard) = cache_arc.lock() {
                // Only refresh cached elements belonging to THIS pid so parallel observe_screen
                // calls on other apps never wipe each other's element IDs!
                guard.retain(|_, v| v.pid != pid);
                if guard.len() > 1500 {
                    guard.clear();
                }
                for (id, item) in ctx.cache {
                    guard.insert(id, item);
                }
            }

            Ok::<UiNode, OsDriverError>(UiNode {
                element_id: format!("ax-app-{pid}"),
                role: "AXApplication".into(),
                name: resolved_name,
                value: None,
                bounds: None,
                children: ctx.nodes,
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
            note: "Observed silently via native macOS ApplicationServices AXUIElement (zero focus steal, Electron AXManualAccessibility enabled).".into(),
        })
    }

    async fn gui_action(&self, req: &GuiActionRequest) -> Result<GuiActionResult, OsDriverError> {
        let req_clone = req.clone();
        let cache_arc = self.cached_elements.clone();
        let (screen_w, screen_h) = main_display_size();

        tokio::task::spawn_blocking(move || {
            match req_clone.action {
                GuiActionKind::TypeText => {
                    let text = req_clone
                        .text
                        .as_deref()
                        .ok_or_else(|| OsDriverError::CommandFailed("missing `text`".into()))?;
                    post_unicode_text(text);
                    return Ok(GuiActionResult {
                        executed: true,
                        layer_used: "L3-macOS-CGEvent".into(),
                        detail: format!(
                            "Typed {} chars via CGEventKeyboardSetUnicodeString",
                            text.len()
                        ),
                    });
                }
                GuiActionKind::KeyPress => {
                    let key = req_clone
                        .key
                        .as_deref()
                        .ok_or_else(|| OsDriverError::CommandFailed("missing `key`".into()))?;
                    if !post_key_code(key) {
                        return Err(OsDriverError::CommandFailed(format!(
                            "unsupported key `{key}`"
                        )));
                    }
                    return Ok(GuiActionResult {
                        executed: true,
                        layer_used: "L3-macOS-CGEvent".into(),
                        detail: format!("Pressed key `{key}` via CGEvent"),
                    });
                }
                _ => {}
            }

            // Resolve cached element or live AX element
            let cached = req_clone
                .element_id
                .as_deref()
                .and_then(|eid| cache_arc.lock().ok().and_then(|map| map.get(eid).cloned()));

            let pid_opt = cached
                .as_ref()
                .map(|c| c.pid)
                .or_else(|| find_app_pid(req_clone.target_app.as_deref()).map(|(p, _)| p));

            let live_ax: Option<(CfOwned, Option<Rect>, String)> = unsafe {
                if let Some(pid) = pid_opt {
                    let search_name = req_clone
                        .text_match
                        .as_deref()
                        .or_else(|| cached.as_ref().map(|c| c.name.as_str()));
                    if let Some(needle) = search_name {
                        let ax_app = CfOwned::from_create(AXUIElementCreateApplication(pid));
                        if let Some(app_el) = ax_app {
                            let manual = cf_str("AXManualAccessibility");
                            let _ = AXUIElementSetAttributeValue(
                                app_el.as_ptr(),
                                manual.as_ptr(),
                                kCFBooleanTrue,
                            );
                            let mut found = None;
                            if let Some(wins) = ax_copy_attr(app_el.as_ptr(), "AXWindows") {
                                if CFGetTypeID(wins.as_ptr()) == CFArrayGetTypeID() {
                                    let count = CFArrayGetCount(wins.as_ptr());
                                    for i in 0..count {
                                        let w = CFArrayGetValueAtIndex(wins.as_ptr(), i);
                                        if !w.is_null() {
                                            if let Some(el) = find_live_ax_element(
                                                w,
                                                0,
                                                30,
                                                needle,
                                                cached.as_ref().and_then(|c| c.bounds.as_ref()),
                                                cached.is_some(),
                                            ) {
                                                let b = ax_bounds(el.as_ptr());
                                                let lbl = ax_label(el.as_ptr());
                                                found = Some((el, b, lbl));
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            found
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            // Layer 2: Try silent background AXPress / AXShowMenu first (unless force_mouse=true)!
            let force_mouse = req_clone.force_mouse.unwrap_or(false);
            if let Some((ref el, ref live_bounds, ref lbl)) = live_ax {
                if !force_mouse {
                    match req_clone.action {
                        GuiActionKind::Click
                            if unsafe {
                                perform_ax_action_with_parent_fallback(el.as_ptr(), "AXPress")
                            } =>
                        {
                            return Ok(GuiActionResult {
                                executed: true,
                                layer_used: "L2-macOS-AXPress".into(),
                                detail: format!(
                                    "Invoked background AXPress on `{lbl}` (zero mouse/focus hijack)"
                                ),
                            });
                        }
                        GuiActionKind::RightClick
                            if unsafe {
                                perform_ax_action_with_parent_fallback(el.as_ptr(), "AXShowMenu")
                            } =>
                        {
                            return Ok(GuiActionResult {
                                executed: true,
                                layer_used: "L2-macOS-AXShowMenu".into(),
                                detail: format!("Invoked background AXShowMenu on `{lbl}`"),
                            });
                        }
                        _ => {}
                    }
                }

                // Fallback to L3 CGEvent at live element's exact center
                if let Some(b) = live_bounds {
                    let cx = (b.x as f64) + (b.width as f64) / 2.0;
                    let cy = (b.y as f64) + (b.height as f64) / 2.0;
                    match req_clone.action {
                        GuiActionKind::Click => post_mouse_click(cx, cy, false, false),
                        GuiActionKind::DoubleClick => post_mouse_click(cx, cy, false, true),
                        GuiActionKind::RightClick => post_mouse_click(cx, cy, true, false),
                        GuiActionKind::Scroll => {
                            let dy = req_clone.delta_y.unwrap_or(-700);
                            post_scroll(cx, cy, dy);
                        }
                        _ => {}
                    }
                    return Ok(GuiActionResult {
                        executed: true,
                        layer_used: "L3-macOS-CGEvent".into(),
                        detail: format!(
                            "Dispatched {:?} on `{lbl}` at ({:.0}, {:.0}) and restored cursor",
                            req_clone.action, cx, cy
                        ),
                    });
                }
            }

            // Fallback to cached bounds or normalized `0..=1000` coordinates
            let target_xy = if let Some(b) = cached.as_ref().and_then(|c| c.bounds.as_ref()) {
                Some((
                    (b.x as f64) + (b.width as f64) / 2.0,
                    (b.y as f64) + (b.height as f64) / 2.0,
                ))
            } else if let Some(pt) = req_clone.point {
                let (px, py) = pt.to_screen_pixels(screen_w, screen_h);
                Some((px as f64, py as f64))
            } else {
                None
            };

            if let Some((cx, cy)) = target_xy {
                match req_clone.action {
                    GuiActionKind::Click => post_mouse_click(cx, cy, false, false),
                    GuiActionKind::DoubleClick => post_mouse_click(cx, cy, false, true),
                    GuiActionKind::RightClick => post_mouse_click(cx, cy, true, false),
                    GuiActionKind::Scroll => post_scroll(cx, cy, -240),
                    _ => {}
                }
                Ok(GuiActionResult {
                    executed: true,
                    layer_used: "L3-macOS-CGEvent".into(),
                    detail: format!(
                        "Dispatched {:?} at ({:.0}, {:.0}) and restored cursor",
                        req_clone.action, cx, cy
                    ),
                })
            } else {
                Err(OsDriverError::CommandFailed(format!(
                    "could not resolve element_id={:?}, text_match={:?}, or coordinates",
                    req_clone.element_id, req_clone.text_match
                )))
            }
        })
        .await
        .map_err(|e| OsDriverError::CommandFailed(e.to_string()))?
    }

    async fn check_permissions(&self) -> Result<PermissionStatus, OsDriverError> {
        let accessibility_granted = unsafe { AXIsProcessTrusted() };
        let screen_recording_granted = unsafe { CGPreflightScreenCaptureAccess() };
        Ok(build_macos_permission_status(
            accessibility_granted,
            screen_recording_granted,
            false,
        ))
    }

    async fn request_permissions(
        &self,
        open_settings: bool,
    ) -> Result<PermissionStatus, OsDriverError> {
        let mut accessibility_granted = unsafe { AXIsProcessTrusted() };
        let mut screen_recording_granted = unsafe { CGPreflightScreenCaptureAccess() };
        let mut prompted = false;

        if !accessibility_granted {
            prompted = true;
            accessibility_granted = unsafe {
                let keys = [kAXTrustedCheckOptionPrompt as CFTypeRef];
                let values = [kCFBooleanTrue as CFTypeRef];
                let dict = CFDictionaryCreate(
                    ptr::null(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    1,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                );
                let trusted = AXIsProcessTrustedWithOptions(dict);
                if !dict.is_null() {
                    CFRelease(dict);
                }
                trusted
            };
        }

        if !screen_recording_granted {
            prompted = true;
            screen_recording_granted = unsafe { CGRequestScreenCaptureAccess() };
        }

        if open_settings {
            if !accessibility_granted {
                let _ = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
                    .output()
                    .await;
            } else if !screen_recording_granted {
                let _ = Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
                    .output()
                    .await;
            }
        }

        Ok(build_macos_permission_status(
            accessibility_granted,
            screen_recording_granted,
            prompted,
        ))
    }
}

fn build_macos_permission_status(
    accessibility_granted: bool,
    screen_recording_granted: bool,
    prompted: bool,
) -> PermissionStatus {
    let mut notes = Vec::new();
    if accessibility_granted {
        notes.push("macOS Accessibility (AXUIElement / AXPress) is GRANTED.".into());
    } else {
        notes.push(
            "MISSING Accessibility permission: grant access in System Settings -> Privacy & Security -> Accessibility before running L2/L3 GUI actions."
                .into(),
        );
    }
    if screen_recording_granted {
        notes.push("macOS Screen Recording is GRANTED.".into());
    } else {
        notes.push(
            "MISSING Screen Recording permission: grant access in System Settings -> Privacy & Security -> Screen Recording for full window titles & L3 Vision."
                .into(),
        );
    }
    notes.push("L1 CDP orchestration works independently without OS permissions.".into());

    PermissionStatus {
        platform: "macos".into(),
        accessibility_granted,
        screen_recording_granted,
        all_granted: accessibility_granted && screen_recording_granted,
        prompted,
        notes,
    }
}
