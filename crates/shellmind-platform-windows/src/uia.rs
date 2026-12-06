#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use shellmind_core::{
    A11yNode, A11yState, ElementFingerprint, IdSpace, LogicalRect, NativeHandle, RefRegistry,
    Result, VisionError,
};
use shellmind_platform::{A11yAction, A11yWalkOptions, A11yWalkResult};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, UIA_ExpandCollapsePatternId,
    UIA_InvokePatternId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::core::BSTR;

use crate::mapping::{map_uia_control_type, parse_hwnd_id};

/// Bounded COM MTA UIA tree walker (runs inside a dedicated `spawn_blocking` MTA thread).
pub fn walk_uia_tree(window_id: Option<&str>, options: &A11yWalkOptions) -> Result<A11yWalkResult> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| {
                VisionError::Internal(format!("CoCreateInstance(CUIAutomation) failed: {e}"))
            })?;

        let root_el = if let Some(wid) = window_id
            && let Some(raw_hwnd) = parse_hwnd_id(wid)
        {
            uia.ElementFromHandle(HWND(raw_hwnd as *mut core::ffi::c_void))
                .map_err(|e| {
                    VisionError::WindowNotFound(format!("UIA ElementFromHandle failed: {e}"))
                })?
        } else {
            uia.GetRootElement()
                .map_err(|e| VisionError::Internal(format!("UIA GetRootElement failed: {e}")))?
        };

        let walker = uia
            .ControlViewWalker()
            .map_err(|e| VisionError::Internal(format!("UIA ControlViewWalker failed: {e}")))?;

        let mut state = WalkState {
            node_count: 0,
            truncated: false,
            timed_out: false,
            max_depth: options.max_depth,
            max_nodes: options.max_nodes,
            deadline: Instant::now() + Duration::from_millis(options.deadline_ms.max(200)),
        };

        let root = walk_element(&walker, &root_el, "uia://0", 0, &mut state);
        Ok(A11yWalkResult {
            root,
            node_count: state.node_count,
            truncated: state.truncated,
            timed_out: state.timed_out,
        })
    }
}

/// Silent background COM UIA pattern invoker (`Invoke`, `Value`, `Toggle`, `SelectionItem`,
/// `ExpandCollapse`, `SetFocus`) with stale-node fingerprint verification.
pub fn invoke_uia_node(
    handle: &NativeHandle,
    fingerprint: &ElementFingerprint,
    action: A11yAction,
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| VisionError::Internal(format!("UIA init failed: {e}")))?;
        let walker = uia
            .ControlViewWalker()
            .map_err(|e| VisionError::Internal(format!("UIA walker failed: {e}")))?;

        let path_indices = parse_uia_path(&handle.handle_id).ok_or_else(|| {
            VisionError::InvalidInput(format!("invalid UIA handle_id '{}'", handle.handle_id))
        })?;

        let mut current = uia
            .GetRootElement()
            .map_err(|e| VisionError::Internal(format!("UIA root failed: {e}")))?;

        for &child_idx in path_indices.iter().skip(1) {
            let mut child = walker
                .GetFirstChildElement(&current)
                .map_err(|_| VisionError::StaleElementRef(handle.handle_id.clone()))?;
            for _ in 0..child_idx {
                child = walker
                    .GetNextSiblingElement(&child)
                    .map_err(|_| VisionError::StaleElementRef(handle.handle_id.clone()))?;
            }
            current = child;
        }

        let live_name = current
            .CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let ctrl_type = current.CurrentControlType().map(|c| c.0).unwrap_or(0);
        let is_pw = current
            .CurrentIsPassword()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        let live_role = map_uia_control_type(ctrl_type, is_pw);
        RefRegistry::verify_fingerprint(fingerprint, &live_name, live_role)?;

        match action {
            A11yAction::Press => {
                let pat: IUIAutomationInvokePattern = current
                    .GetCurrentPatternAs(UIA_InvokePatternId)
                    .map_err(|e| {
                        VisionError::UnsupportedCapability(format!("no InvokePattern: {e}"))
                    })?;
                pat.Invoke()
                    .map_err(|e| VisionError::Internal(format!("UIA Invoke failed: {e}")))?;
            }
            A11yAction::SetValue(val) => {
                let pat: IUIAutomationValuePattern = current
                    .GetCurrentPatternAs(UIA_ValuePatternId)
                    .map_err(|e| {
                        VisionError::UnsupportedCapability(format!("no ValuePattern: {e}"))
                    })?;
                pat.SetValue(&BSTR::from(val))
                    .map_err(|e| VisionError::Internal(format!("UIA SetValue failed: {e}")))?;
            }
            A11yAction::Toggle => {
                let pat: IUIAutomationTogglePattern = current
                    .GetCurrentPatternAs(UIA_TogglePatternId)
                    .map_err(|e| {
                        VisionError::UnsupportedCapability(format!("no TogglePattern: {e}"))
                    })?;
                pat.Toggle()
                    .map_err(|e| VisionError::Internal(format!("UIA Toggle failed: {e}")))?;
            }
            A11yAction::Select => {
                let pat: IUIAutomationSelectionItemPattern = current
                    .GetCurrentPatternAs(UIA_SelectionItemPatternId)
                    .map_err(|e| {
                        VisionError::UnsupportedCapability(format!("no SelectionItemPattern: {e}"))
                    })?;
                pat.Select()
                    .map_err(|e| VisionError::Internal(format!("UIA Select failed: {e}")))?;
            }
            A11yAction::Expand => {
                let pat: IUIAutomationExpandCollapsePattern = current
                    .GetCurrentPatternAs(UIA_ExpandCollapsePatternId)
                    .map_err(|e| {
                        VisionError::UnsupportedCapability(format!("no ExpandCollapsePattern: {e}"))
                    })?;
                pat.Expand()
                    .map_err(|e| VisionError::Internal(format!("UIA Expand failed: {e}")))?;
            }
            A11yAction::Collapse => {
                let pat: IUIAutomationExpandCollapsePattern = current
                    .GetCurrentPatternAs(UIA_ExpandCollapsePatternId)
                    .map_err(|e| {
                        VisionError::UnsupportedCapability(format!("no ExpandCollapsePattern: {e}"))
                    })?;
                pat.Collapse()
                    .map_err(|e| VisionError::Internal(format!("UIA Collapse failed: {e}")))?;
            }
            A11yAction::Focus | A11yAction::ScrollIntoView => {
                current
                    .SetFocus()
                    .map_err(|e| VisionError::Internal(format!("UIA SetFocus failed: {e}")))?;
            }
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
    walker: &IUIAutomationTreeWalker,
    el: &IUIAutomationElement,
    handle_id: &str,
    depth: usize,
    state: &mut WalkState,
) -> A11yNode {
    state.node_count += 1;

    let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
    let ctrl_type = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
    let is_pw = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
    let role = map_uia_control_type(ctrl_type, is_pw);
    let pid = el.CurrentProcessId().unwrap_or(0).max(0) as u32;
    let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
    let focused = el
        .CurrentHasKeyboardFocus()
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let offscreen = el
        .CurrentIsOffscreen()
        .map(|b| b.as_bool())
        .unwrap_or(false);

    let bounds = el.CurrentBoundingRectangle().ok().and_then(|r| {
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        (w > 0 && h > 0).then(|| {
            LogicalRect::new(
                f64::from(r.left),
                f64::from(r.top),
                f64::from(w),
                f64::from(h),
            )
        })
    });

    let value = el
        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        .ok()
        .and_then(|vp| vp.CurrentValue().ok())
        .map(|b| b.to_string());

    let mut children = Vec::new();
    if depth < state.max_depth && state.node_count < state.max_nodes {
        if Instant::now() >= state.deadline {
            state.timed_out = true;
        } else if let Ok(mut child) = walker.GetFirstChildElement(el) {
            let mut idx = 0_usize;
            loop {
                if Instant::now() >= state.deadline {
                    state.timed_out = true;
                    break;
                }
                if state.node_count >= state.max_nodes {
                    state.truncated = true;
                    break;
                }
                let child_id = format!("{handle_id}/{idx}");
                children.push(walk_element(walker, &child, &child_id, depth + 1, state));
                idx += 1;
                match walker.GetNextSiblingElement(&child) {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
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
            enabled,
            focused,
            visible: !offscreen,
            checked: None,
            expanded: None,
            selected: None,
            editable: role == shellmind_core::A11yRole::TextInput || is_pw,
            password: is_pw,
        },
        bounds,
        native_handle: Some(NativeHandle {
            id_space: IdSpace::Uia,
            handle_id: handle_id.to_string(),
            pid,
            supported_actions: vec!["press".into(), "focus".into(), "set_value".into()],
        }),
        children,
    }
}

fn parse_uia_path(raw: &str) -> Option<Vec<usize>> {
    let rest = raw.strip_prefix("uia://")?;
    rest.split('/')
        .map(|seg| seg.parse::<usize>().ok())
        .collect()
}
