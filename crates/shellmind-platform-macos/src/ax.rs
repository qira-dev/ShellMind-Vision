#![allow(unsafe_code)]

use std::ptr;
use std::time::{Duration, Instant};

use accessibility_sys::{
    AXIsProcessTrusted, AXUIElementCopyAttributeValue, AXUIElementCreateApplication,
    AXUIElementPerformAction, AXUIElementRef, AXUIElementSetAttributeValue, kAXErrorSuccess,
};
use core_foundation::array::CFArray;
use core_foundation::base::{CFRelease, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::CFString;
use shellmind_core::{
    A11yNode, A11yRole, A11yState, ElementFingerprint, IdSpace, NativeHandle, RefRegistry, Result,
    VisionError,
};
use shellmind_platform::{A11yAction, A11yWalkOptions, A11yWalkResult};

use crate::mapping::map_ax_role;
use crate::quartz::list_windows;

pub fn is_accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Automatically enables `AXManualAccessibility = true` and `AXEnhancedUserInterface = true`
/// on Chromium/Electron/Browser apps so VS Code, Chrome, Slack, etc. expose live AX trees on macOS.
unsafe fn enable_electron_accessibility(app_el: AXUIElementRef) {
    let manual = CFString::new("AXManualAccessibility");
    let enhanced = CFString::new("AXEnhancedUserInterface");
    let true_val = CFBoolean::true_value();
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

pub fn walk_ax_tree(window_id: Option<&str>, options: &A11yWalkOptions) -> Result<A11yWalkResult> {
    if !is_accessibility_trusted() {
        return Err(VisionError::PermissionDeniedAccessibility {
            message: "macOS Accessibility (TCC) permission not granted".into(),
            hint: Some(
                "Enable this terminal/binary in System Settings -> Privacy & Security -> Accessibility.".into(),
            ),
        });
    }

    let wins = list_windows()?;
    let target_pid = if let Some(wid) = window_id {
        wins.into_iter()
            .find(|w| w.window_id == wid)
            .map(|w| w.pid)
            .ok_or_else(|| VisionError::WindowNotFound(wid.to_string()))?
    } else {
        wins.first()
            .map(|w| w.pid)
            .ok_or_else(|| VisionError::WindowNotFound("no active macOS window".into()))?
    };

    unsafe {
        let app_el = AXUIElementCreateApplication(target_pid as i32);
        enable_electron_accessibility(app_el);

        let mut state = WalkState {
            node_count: 0,
            truncated: false,
            timed_out: false,
            max_depth: options.max_depth,
            max_nodes: options.max_nodes,
            deadline: Instant::now() + Duration::from_millis(options.deadline_ms.max(200)),
        };

        let root_id = format!("ax://{target_pid}");
        let root = walk_element(app_el, target_pid, &root_id, 0, &mut state);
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
    if !is_accessibility_trusted() {
        return Err(VisionError::PermissionDeniedAccessibility {
            message: "macOS Accessibility (TCC) permission not granted".into(),
            hint: Some("Enable Accessibility in System Settings -> Privacy & Security.".into()),
        });
    }

    let (pid, indices) = parse_ax_path(&handle.handle_id).ok_or_else(|| {
        VisionError::InvalidInput(format!("invalid AX handle_id '{}'", handle.handle_id))
    })?;

    unsafe {
        let mut current = AXUIElementCreateApplication(pid as i32);
        enable_electron_accessibility(current);

        for child_idx in indices {
            let children = copy_children(current);
            CFRelease(current.cast());
            let Some(&next) = children.get(child_idx) else {
                for c in children {
                    CFRelease(c.cast());
                }
                return Err(VisionError::StaleElementRef(handle.handle_id.clone()));
            };
            // Retain chosen child, release others.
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

        if let Err(err) = RefRegistry::verify_fingerprint(fingerprint, &live_name, live_role) {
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
            A11yAction::Expand | A11yAction::Collapse => {
                let act = CFString::new("AXShowMenu");
                AXUIElementPerformAction(current, act.as_concrete_TypeRef())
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
    state.node_count += 1;

    let role_str = copy_string_attr(el, "AXRole").unwrap_or_default();
    let subrole = copy_string_attr(el, "AXSubrole");
    let role = map_ax_role(&role_str, subrole.as_deref());
    let name = copy_string_attr(el, "AXTitle")
        .or_else(|| copy_string_attr(el, "AXDescription"))
        .unwrap_or_default();
    let value = copy_string_attr(el, "AXValue");
    let is_pw = role == A11yRole::PasswordInput;

    let mut children_nodes = Vec::new();
    if depth < state.max_depth && state.node_count < state.max_nodes {
        if Instant::now() >= state.deadline {
            state.timed_out = true;
        } else {
            let children = copy_children(el);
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
        description: None,
        states: A11yState {
            enabled: true,
            visible: true,
            focused: false,
            checked: None,
            expanded: None,
            selected: None,
            editable: role == A11yRole::TextInput || is_pw,
            password: is_pw,
        },
        bounds: None,
        native_handle: Some(NativeHandle {
            id_space: IdSpace::Ax,
            handle_id: handle_id.to_string(),
            pid,
            supported_actions: vec!["press".into(), "focus".into(), "set_value".into()],
        }),
        children: children_nodes,
    }
}

unsafe fn copy_string_attr(el: AXUIElementRef, attr_name: &str) -> Option<String> {
    let attr = CFString::new(attr_name);
    let mut out: CFTypeRef = ptr::null();
    let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &mut out);
    if err != kAXErrorSuccess || out.is_null() {
        return None;
    }
    let cf = CFType::wrap_under_create_rule(out);
    cf.downcast::<CFString>().map(|s| s.to_string())
}

unsafe fn copy_children(el: AXUIElementRef) -> Vec<AXUIElementRef> {
    let attr = CFString::new("AXChildren");
    let mut out: CFTypeRef = ptr::null();
    let err = AXUIElementCopyAttributeValue(el, attr.as_concrete_TypeRef(), &mut out);
    if err != kAXErrorSuccess || out.is_null() {
        return Vec::new();
    }
    let arr: CFArray<CFType> = CFArray::wrap_under_create_rule(out.cast());
    let mut res = Vec::with_capacity(arr.len() as usize);
    for item in arr.iter() {
        // Retain each element so caller owns its lifetime uniformly.
        let r = item.as_CFTypeRef();
        core_foundation::base::CFRetain(r);
        res.push(r as AXUIElementRef);
    }
    res
}

fn parse_ax_path(raw: &str) -> Option<(u32, Vec<usize>)> {
    let rest = raw.strip_prefix("ax://")?;
    let mut parts = rest.split('/');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let indices: Option<Vec<usize>> = parts.map(|p| p.parse::<usize>().ok()).collect();
    Some((pid, indices?))
}
