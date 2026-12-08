#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr;
use std::time::{Duration, Instant};

use accessibility_sys::{
    AXIsProcessTrusted, AXUIElementCopyAttributeValue, AXUIElementCreateApplication,
    AXUIElementPerformAction, AXUIElementRef, AXUIElementSetAttributeValue, kAXErrorSuccess,
};
use core_foundation::array::CFArray;
use core_foundation::base::{CFRelease, CFRetain, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::CFString;
use core_graphics::display::{CGPoint, CGSize};
use shellmind_core::{
    A11yNode, A11yRole, A11yState, ElementFingerprint, IdSpace, LogicalPoint, LogicalRect,
    NativeHandle, RefRegistry, Result, VisionError, WindowInfo,
};
use shellmind_platform::{A11yAction, A11yWalkOptions, A11yWalkResult};

use crate::mapping::{map_ax_role, parse_ax_path};
use crate::quartz::list_windows;

const K_AX_VALUE_TYPE_CG_POINT: u32 = 1;
const K_AX_VALUE_TYPE_CG_SIZE: u32 = 2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXValueCreate(the_type: u32, value_ptr: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, the_type: u32, value_ptr: *mut c_void) -> u8;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout_in_seconds: f32) -> i32;
}

pub fn is_accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub(crate) fn require_accessibility_permission() -> Result<()> {
    if !is_accessibility_trusted() {
        return Err(VisionError::PermissionDeniedAccessibility {
            message: "macOS Accessibility (TCC) permission not granted".into(),
            hint: Some(
                "Enable this terminal/binary in System Settings -> Privacy & Security -> Accessibility.".into(),
            ),
        });
    }
    Ok(())
}

/// Automatically enables `AXManualAccessibility = true` and `AXEnhancedUserInterface = true`
/// on Chromium/Electron/Browser apps so VS Code, Chrome, Slack, etc. expose live AX trees on macOS.
unsafe fn enable_electron_accessibility(app_el: AXUIElementRef) {
    let manual = CFString::new("AXManualAccessibility");
    let enhanced = CFString::new("AXEnhancedUserInterface");
    let true_val = CFBoolean::true_value();
    unsafe {
        let _ = AXUIElementSetAttributeValue(
            app_el,
            manual.as_concrete_TypeRef(),
            true_val.as_CFTypeRef(),
        );
        let _ = AXUIElementSetAttributeValue(
            app_el,
            enhanced.as_concrete_TypeRef(),
            true_val.as_CFTypeRef(),
        );
    }
}

/// Activates and raises a macOS window via `AXFrontmost` + `AXMain` + `AXRaise`.
pub fn activate_window(window_id: &str) -> Result<()> {
    require_accessibility_permission()?;
    let win = find_cg_window(window_id)?;
    unsafe {
        let app_el = AXUIElementCreateApplication(win.pid as i32);
        enable_electron_accessibility(app_el);
        let Some((win_el, _idx)) = find_matching_ax_window(app_el, &win) else {
            CFRelease(app_el.cast());
            return Err(VisionError::WindowNotFound(format!(
                "no AXWindow matched '{window_id}'"
            )));
        };

        // Unminimize first if the window is currently minimized.
        if copy_bool_attr(win_el, "AXMinimized") == Some(true) {
            let min_attr = CFString::new("AXMinimized");
            let false_val = CFBoolean::false_value();
            let _ = AXUIElementSetAttributeValue(
                win_el,
                min_attr.as_concrete_TypeRef(),
                false_val.as_CFTypeRef(),
            );
        }

        let front_attr = CFString::new("AXFrontmost");
        let true_val = CFBoolean::true_value();
        let _ = AXUIElementSetAttributeValue(
            app_el,
            front_attr.as_concrete_TypeRef(),
            true_val.as_CFTypeRef(),
        );

        let main_attr = CFString::new("AXMain");
        let _ = AXUIElementSetAttributeValue(
            win_el,
            main_attr.as_concrete_TypeRef(),
            true_val.as_CFTypeRef(),
        );

        let raise_act = CFString::new("AXRaise");
        let res = AXUIElementPerformAction(win_el, raise_act.as_concrete_TypeRef());

        CFRelease(win_el.cast());
        CFRelease(app_el.cast());

        if res != kAXErrorSuccess {
            return Err(VisionError::Internal(format!(
                "AXRaise failed for '{window_id}' with AXError({res})"
            )));
        }
        Ok(())
    }
}

/// Moves a macOS window by setting its `AXPosition` attribute (`AXValueType::CGPoint`).
pub fn move_window(window_id: &str, x: f64, y: f64) -> Result<()> {
    LogicalPoint::new(x, y).validate()?;
    require_accessibility_permission()?;
    let win = find_cg_window(window_id)?;
    unsafe {
        let app_el = AXUIElementCreateApplication(win.pid as i32);
        enable_electron_accessibility(app_el);
        let Some((win_el, _idx)) = find_matching_ax_window(app_el, &win) else {
            CFRelease(app_el.cast());
            return Err(VisionError::WindowNotFound(format!(
                "no AXWindow matched '{window_id}'"
            )));
        };

        let pt = CGPoint::new(x, y);
        let ax_val = AXValueCreate(K_AX_VALUE_TYPE_CG_POINT, (&raw const pt).cast());
        if ax_val.is_null() {
            CFRelease(win_el.cast());
            CFRelease(app_el.cast());
            return Err(VisionError::Internal(
                "AXValueCreate(CGPoint) returned null".into(),
            ));
        }

        let pos_attr = CFString::new("AXPosition");
        let res = AXUIElementSetAttributeValue(win_el, pos_attr.as_concrete_TypeRef(), ax_val);
        CFRelease(ax_val);
        CFRelease(win_el.cast());
        CFRelease(app_el.cast());

        if res != kAXErrorSuccess {
            return Err(VisionError::Internal(format!(
                "AXPosition set failed for '{window_id}' with AXError({res})"
            )));
        }
        Ok(())
    }
}

/// Resizes a macOS window by setting its `AXSize` attribute (`AXValueType::CGSize`).
pub fn resize_window(window_id: &str, width: f64, height: f64) -> Result<()> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(VisionError::InvalidCoordinates(
            "width and height must be positive finite numbers".into(),
        ));
    }
    require_accessibility_permission()?;
    let win = find_cg_window(window_id)?;
    unsafe {
        let app_el = AXUIElementCreateApplication(win.pid as i32);
        enable_electron_accessibility(app_el);
        let Some((win_el, _idx)) = find_matching_ax_window(app_el, &win) else {
            CFRelease(app_el.cast());
            return Err(VisionError::WindowNotFound(format!(
                "no AXWindow matched '{window_id}'"
            )));
        };

        let sz = CGSize::new(width, height);
        let ax_val = AXValueCreate(K_AX_VALUE_TYPE_CG_SIZE, (&raw const sz).cast());
        if ax_val.is_null() {
            CFRelease(win_el.cast());
            CFRelease(app_el.cast());
            return Err(VisionError::Internal(
                "AXValueCreate(CGSize) returned null".into(),
            ));
        }

        let size_attr = CFString::new("AXSize");
        let res = AXUIElementSetAttributeValue(win_el, size_attr.as_concrete_TypeRef(), ax_val);
        CFRelease(ax_val);
        CFRelease(win_el.cast());
        CFRelease(app_el.cast());

        if res != kAXErrorSuccess {
            return Err(VisionError::Internal(format!(
                "AXSize set failed for '{window_id}' with AXError({res})"
            )));
        }
        Ok(())
    }
}

/// Closes a macOS window by pressing its `AXCloseButton` via `AXPress`.
pub fn close_window(window_id: &str) -> Result<()> {
    require_accessibility_permission()?;
    let win = find_cg_window(window_id)?;
    unsafe {
        let app_el = AXUIElementCreateApplication(win.pid as i32);
        enable_electron_accessibility(app_el);
        let Some((win_el, _idx)) = find_matching_ax_window(app_el, &win) else {
            CFRelease(app_el.cast());
            return Err(VisionError::WindowNotFound(format!(
                "no AXWindow matched '{window_id}'"
            )));
        };

        let Some(close_btn) = copy_element_attr(win_el, "AXCloseButton") else {
            CFRelease(win_el.cast());
            CFRelease(app_el.cast());
            return Err(VisionError::UnsupportedCapability(format!(
                "window '{window_id}' does not expose AXCloseButton"
            )));
        };

        let press_act = CFString::new("AXPress");
        let res = AXUIElementPerformAction(close_btn, press_act.as_concrete_TypeRef());
        CFRelease(close_btn.cast());
        CFRelease(win_el.cast());
        CFRelease(app_el.cast());

        if res != kAXErrorSuccess {
            return Err(VisionError::Internal(format!(
                "AXCloseButton press failed for '{window_id}' with AXError({res})"
            )));
        }
        Ok(())
    }
}

pub fn walk_ax_tree(window_id: Option<&str>, options: &A11yWalkOptions) -> Result<A11yWalkResult> {
    require_accessibility_permission()?;

    let wins = list_windows()?;
    let target_win = if let Some(wid) = window_id {
        wins.into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| VisionError::WindowNotFound(wid.to_string()))?
    } else {
        wins.into_iter()
            .next()
            .ok_or_else(|| VisionError::WindowNotFound("no active macOS window".into()))?
    };

    unsafe {
        let app_el = AXUIElementCreateApplication(target_win.pid as i32);
        let msg_timeout_s = (options.per_call_timeout_ms.clamp(100, 5000) as f32) / 1000.0;
        let _ = AXUIElementSetMessagingTimeout(app_el, msg_timeout_s);
        enable_electron_accessibility(app_el);

        let mut state = WalkState {
            node_count: 0,
            truncated: false,
            timed_out: false,
            max_depth: options.max_depth.min(64),
            max_nodes: options.max_nodes.min(100_000),
            deadline: Instant::now()
                + Duration::from_millis(options.deadline_ms.clamp(200, 30_000)),
        };

        // When a specific window was targeted and matched in AXWindows, root the walk at that
        // window so we don't waste node budget walking sibling windows or menu bars.
        let root = if let Some((win_el, win_idx)) = find_matching_ax_window(app_el, &target_win) {
            let root_id = format!("ax://{}/win/{win_idx}", target_win.pid);
            let node = walk_element(win_el, target_win.pid, &root_id, 0, &mut state);
            CFRelease(win_el.cast());
            node
        } else {
            let root_id = format!("ax://{}", target_win.pid);
            walk_element(app_el, target_win.pid, &root_id, 0, &mut state)
        };
        CFRelease(app_el.cast());

        Ok(A11yWalkResult {
            root,
            node_count: state.node_count,
            truncated: state.truncated,
            timed_out: state.timed_out,
        })
    }
}

pub fn invoke_ax_node(
    handle: &NativeHandle,
    fingerprint: &ElementFingerprint,
    action: A11yAction,
) -> Result<()> {
    require_accessibility_permission()?;

    let path = parse_ax_path(&handle.handle_id).ok_or_else(|| {
        VisionError::InvalidInput(format!("invalid AX handle_id '{}'", handle.handle_id))
    })?;

    unsafe {
        let app_el = AXUIElementCreateApplication(path.pid as i32);
        let _ = AXUIElementSetMessagingTimeout(app_el, 2.0);
        enable_electron_accessibility(app_el);

        let mut current = if let Some(win_idx) = path.window_index {
            let windows = copy_element_array_attr(app_el, "AXWindows");
            CFRelease(app_el.cast());
            let Some(&chosen) = windows.get(win_idx) else {
                for w in windows {
                    CFRelease(w.cast());
                }
                return Err(VisionError::StaleElementRef(handle.handle_id.clone()));
            };
            for (i, w) in windows.into_iter().enumerate() {
                if i != win_idx {
                    CFRelease(w.cast());
                }
            }
            chosen
        } else {
            app_el
        };

        for child_idx in path.child_indices {
            let children = copy_element_array_attr(current, "AXChildren");
            CFRelease(current.cast());
            let Some(&next) = children.get(child_idx) else {
                for c in children {
                    CFRelease(c.cast());
                }
                return Err(VisionError::StaleElementRef(handle.handle_id.clone()));
            };
            for (i, c) in children.into_iter().enumerate() {
                if i != child_idx {
                    CFRelease(c.cast());
                }
            }
            current = next;
        }

        let live_role_str = copy_string_attr(current, "AXRole").unwrap_or_default();
        let live_subrole = copy_string_attr(current, "AXSubrole");
        let live_role = map_ax_role(&live_role_str, live_subrole.as_deref());
        let live_name = copy_string_attr(current, "AXTitle")
            .or_else(|| copy_string_attr(current, "AXDescription"))
            .unwrap_or_default();

        if let Err(err) = RefRegistry::verify_fingerprint_with_pid(
            fingerprint,
            &live_name,
            live_role,
            Some(path.pid),
        ) {
            CFRelease(current.cast());
            return Err(err);
        }

        let res = match action {
            A11yAction::Press | A11yAction::Toggle | A11yAction::Select => {
                let act = CFString::new("AXPress");
                AXUIElementPerformAction(current, act.as_concrete_TypeRef())
            }
            A11yAction::Focus | A11yAction::ScrollIntoView => {
                let attr = CFString::new("AXFocused");
                let tv = CFBoolean::true_value();
                AXUIElementSetAttributeValue(current, attr.as_concrete_TypeRef(), tv.as_CFTypeRef())
            }
            A11yAction::SetValue(val) => {
                let attr = CFString::new("AXValue");
                let cfv = CFString::new(&val);
                AXUIElementSetAttributeValue(
                    current,
                    attr.as_concrete_TypeRef(),
                    cfv.as_CFTypeRef(),
                )
            }
            A11yAction::Expand => {
                let attr = CFString::new("AXExpanded");
                let tv = CFBoolean::true_value();
                let set_res = AXUIElementSetAttributeValue(
                    current,
                    attr.as_concrete_TypeRef(),
                    tv.as_CFTypeRef(),
                );
                if set_res == kAXErrorSuccess {
                    set_res
                } else {
                    let act = CFString::new("AXShowMenu");
                    AXUIElementPerformAction(current, act.as_concrete_TypeRef())
                }
            }
            A11yAction::Collapse => {
                let attr = CFString::new("AXExpanded");
                let fv = CFBoolean::false_value();
                AXUIElementSetAttributeValue(current, attr.as_concrete_TypeRef(), fv.as_CFTypeRef())
            }
        };

        CFRelease(current.cast());
        if res != kAXErrorSuccess {
            return Err(VisionError::Internal(format!(
                "AXUIElement action failed with AXError({res})"
            )));
        }
        Ok(())
    }
}

fn find_cg_window(window_id: &str) -> Result<WindowInfo> {
    list_windows()?
        .into_iter()
        .find(|w| w.window_id == window_id)
        .ok_or_else(|| VisionError::WindowNotFound(window_id.to_string()))
}

/// Finds the best matching `AXWindow` inside `app_el`'s `AXWindows` array using public AX
/// attributes (`AXTitle`, `AXPosition`, `AXSize`). Returns a retained `AXUIElementRef` + its index.
unsafe fn find_matching_ax_window(
    app_el: AXUIElementRef,
    target: &WindowInfo,
) -> Option<(AXUIElementRef, usize)> {
    unsafe {
        let windows = copy_element_array_attr(app_el, "AXWindows");
        if windows.is_empty() {
            return None;
        }

        let mut best_idx: Option<usize> = None;
        let mut best_score = i64::MIN;

        for (idx, &win_el) in windows.iter().enumerate() {
            let mut score = 0_i64;
            if let Some(title) = copy_string_attr(win_el, "AXTitle")
                && !target.title.is_empty()
                && title == target.title
            {
                score += 1000;
            }
            if let Some(bounds) = copy_bounds(win_el) {
                let delta = (bounds.x - target.bounds.x).abs()
                    + (bounds.y - target.bounds.y).abs()
                    + (bounds.width - target.bounds.width).abs()
                    + (bounds.height - target.bounds.height).abs();
                if delta <= 8.0 {
                    score += 500;
                } else {
                    score -= delta.min(10_000.0) as i64;
                }
            }
            if score > best_score {
                best_score = score;
                best_idx = Some(idx);
            }
        }

        let Some(chosen_idx) = best_idx.filter(|_| best_score > 0) else {
            for w in windows {
                CFRelease(w.cast());
            }
            return None;
        };
        let chosen = windows[chosen_idx];
        for (i, w) in windows.into_iter().enumerate() {
            if i != chosen_idx {
                CFRelease(w.cast());
            }
        }
        Some((chosen, chosen_idx))
    }
}

struct WalkState {
    node_count: usize,
    truncated: bool,
    timed_out: bool,
    max_depth: usize,
    max_nodes: usize,
    deadline: Instant,
}

unsafe fn walk_element(
    el: AXUIElementRef,
    pid: u32,
    handle_id: &str,
    depth: usize,
    state: &mut WalkState,
) -> A11yNode {
    unsafe {
        state.node_count += 1;

        let role_str = copy_string_attr(el, "AXRole").unwrap_or_default();
        let subrole = copy_string_attr(el, "AXSubrole");
        let role = map_ax_role(&role_str, subrole.as_deref());
        let title = copy_string_attr(el, "AXTitle");
        let description = copy_string_attr(el, "AXDescription");
        let name = title.or_else(|| description.clone()).unwrap_or_default();
        let is_pw = role == A11yRole::PasswordInput;
        let value = if is_pw {
            None
        } else {
            copy_string_attr(el, "AXValue")
        };
        let bounds = copy_bounds(el);
        let enabled = copy_bool_attr(el, "AXEnabled").unwrap_or(true);
        let focused = copy_bool_attr(el, "AXFocused").unwrap_or(false);
        let selected = copy_bool_attr(el, "AXSelected");
        let expanded = copy_bool_attr(el, "AXExpanded");
        let visible = bounds.is_none_or(|b| b.width > 0.0 && b.height > 0.0);

        let mut children_nodes = Vec::new();
        if depth < state.max_depth && state.node_count < state.max_nodes {
            if Instant::now() >= state.deadline {
                state.timed_out = true;
            } else {
                let children = copy_element_array_attr(el, "AXChildren");
                for (idx, child) in children.into_iter().enumerate() {
                    if Instant::now() >= state.deadline {
                        state.timed_out = true;
                        CFRelease(child.cast());
                        continue;
                    }
                    if state.node_count >= state.max_nodes {
                        state.truncated = true;
                        CFRelease(child.cast());
                        continue;
                    }
                    let child_id = format!("{handle_id}/{idx}");
                    children_nodes.push(walk_element(child, pid, &child_id, depth + 1, state));
                    CFRelease(child.cast());
                }
            }
        } else {
            state.truncated = true;
        }

        A11yNode {
            uid: handle_id.to_string(),
            role,
            name,
            value,
            description,
            states: A11yState {
                enabled,
                visible,
                focused,
                checked: None,
                expanded,
                selected,
                editable: role == A11yRole::TextInput || is_pw,
                password: is_pw,
            },
            bounds,
            native_handle: Some(NativeHandle {
                id_space: IdSpace::Ax,
                handle_id: handle_id.to_string(),
                pid,
                supported_actions: vec!["press".into(), "focus".into(), "set_value".into()],
            }),
            children: children_nodes,
        }
    }
}

unsafe fn copy_string_attr(el: AXUIElementRef, attr_name: &str) -> Option<String> {
    let attr = CFString::new(attr_name);
    let mut out: CFTypeRef = ptr::null();
    unsafe {
        let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &raw mut out);
        if err != kAXErrorSuccess || out.is_null() {
            return None;
        }
        let cf = CFType::wrap_under_create_rule(out);
        cf.downcast::<CFString>().map(|s| s.to_string())
    }
}

unsafe fn copy_bool_attr(el: AXUIElementRef, attr_name: &str) -> Option<bool> {
    let attr = CFString::new(attr_name);
    let mut out: CFTypeRef = ptr::null();
    unsafe {
        let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &raw mut out);
        if err != kAXErrorSuccess || out.is_null() {
            return None;
        }
        let cf = CFType::wrap_under_create_rule(out);
        cf.downcast::<CFBoolean>()
            .map(|b| b == CFBoolean::true_value())
    }
}

unsafe fn copy_bounds(el: AXUIElementRef) -> Option<LogicalRect> {
    unsafe {
        let pos = copy_point_attr(el, "AXPosition")?;
        let size = copy_size_attr(el, "AXSize")?;
        if !pos.x.is_finite()
            || !pos.y.is_finite()
            || !size.width.is_finite()
            || !size.height.is_finite()
            || size.width <= 0.0
            || size.height <= 0.0
        {
            return None;
        }
        Some(LogicalRect::new(pos.x, pos.y, size.width, size.height))
    }
}

unsafe fn copy_point_attr(el: AXUIElementRef, attr_name: &str) -> Option<CGPoint> {
    let attr = CFString::new(attr_name);
    let mut out: CFTypeRef = ptr::null();
    unsafe {
        let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &raw mut out);
        if err != kAXErrorSuccess || out.is_null() {
            return None;
        }
        let mut pt = CGPoint::new(0.0, 0.0);
        let ok = AXValueGetValue(out, K_AX_VALUE_TYPE_CG_POINT, (&raw mut pt).cast()) != 0;
        CFRelease(out);
        ok.then_some(pt)
    }
}

unsafe fn copy_size_attr(el: AXUIElementRef, attr_name: &str) -> Option<CGSize> {
    let attr = CFString::new(attr_name);
    let mut out: CFTypeRef = ptr::null();
    unsafe {
        let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &raw mut out);
        if err != kAXErrorSuccess || out.is_null() {
            return None;
        }
        let mut sz = CGSize::new(0.0, 0.0);
        let ok = AXValueGetValue(out, K_AX_VALUE_TYPE_CG_SIZE, (&raw mut sz).cast()) != 0;
        CFRelease(out);
        ok.then_some(sz)
    }
}

unsafe fn copy_element_attr(el: AXUIElementRef, attr_name: &str) -> Option<AXUIElementRef> {
    let attr = CFString::new(attr_name);
    let mut out: CFTypeRef = ptr::null();
    unsafe {
        let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &raw mut out);
        if err != kAXErrorSuccess || out.is_null() {
            return None;
        }
        Some(out as AXUIElementRef)
    }
}

unsafe fn copy_element_array_attr(el: AXUIElementRef, attr_name: &str) -> Vec<AXUIElementRef> {
    let attr = CFString::new(attr_name);
    let mut out: CFTypeRef = ptr::null();
    unsafe {
        let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &raw mut out);
        if err != kAXErrorSuccess || out.is_null() {
            return Vec::new();
        }
        let arr: CFArray<CFType> = CFArray::wrap_under_create_rule(out.cast());
        let mut res = Vec::with_capacity(arr.len() as usize);
        for item in arr.iter() {
            let r = item.as_CFTypeRef();
            CFRetain(r);
            res.push(r as AXUIElementRef);
        }
        res
    }
}
