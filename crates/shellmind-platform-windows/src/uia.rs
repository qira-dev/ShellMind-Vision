#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use shellmind_core::{
    A11yNode, A11yState, ElementFingerprint, IdSpace, LogicalRect, NativeHandle, RefRegistry,
    Result, VisionError,
};
use shellmind_platform::{A11yAction, A11yWalkOptions, A11yWalkResult};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RPC_E_CHANGED_MODE, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationTreeWalker,
    IUIAutomationValuePattern, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapsePatternId, UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId,
    UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_NamePropertyId, UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId,
    UIA_ValuePatternId, UIA_ValueValuePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    OBJID_CLIENT, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETOBJECT,
};
use windows::core::BSTR;

use crate::mapping::{format_uia_root_handle, map_uia_control_type, parse_hwnd_id, parse_uia_path};

/// Triggers Chromium/Electron/WebView2 accessibility activation on `hwnd` via `WM_GETOBJECT`
/// with a strict 200ms abort-if-hung timeout so hung windows never stall the walker.
fn trigger_electron_uia_activation(hwnd: HWND) {
    unsafe {
        let _ = SendMessageTimeoutW(
            hwnd,
            WM_GETOBJECT,
            WPARAM(0),
            LPARAM(OBJID_CLIENT.0 as isize),
            SMTO_ABORTIFHUNG,
            200,
            None,
        );
    }
}

/// Builds a batched COM [`IUIAutomationCacheRequest`] fetching all node properties in a single
/// cross-process COM roundtrip per visited element.
unsafe fn build_cache_request(uia: &IUIAutomation) -> Result<IUIAutomationCacheRequest> {
    unsafe {
        let req = uia
            .CreateCacheRequest()
            .map_err(|e| VisionError::Internal(format!("UIA CreateCacheRequest failed: {e}")))?;
        let _ = req.AddProperty(UIA_NamePropertyId);
        let _ = req.AddProperty(UIA_ControlTypePropertyId);
        let _ = req.AddProperty(UIA_IsPasswordPropertyId);
        let _ = req.AddProperty(UIA_ProcessIdPropertyId);
        let _ = req.AddProperty(UIA_IsEnabledPropertyId);
        let _ = req.AddProperty(UIA_HasKeyboardFocusPropertyId);
        let _ = req.AddProperty(UIA_IsOffscreenPropertyId);
        let _ = req.AddProperty(UIA_BoundingRectanglePropertyId);
        let _ = req.AddPattern(UIA_ValuePatternId);
        let _ = req.AddProperty(UIA_ValueValuePropertyId);
        Ok(req)
    }
}

/// RAII COM MTA guard ensuring every UIA operation runs inside an MTA apartment and always
/// balances `CoInitializeEx` with `CoUninitialize` on drop (rejecting `RPC_E_CHANGED_MODE`).
struct ComMtaGuard {
    needs_uninit: bool,
}

impl ComMtaGuard {
    fn enter() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Err(VisionError::Internal(
                "UIA thread already initialized in incompatible STA apartment (RPC_E_CHANGED_MODE)"
                    .into(),
            ));
        }
        if hr.is_err() {
            return Err(VisionError::Internal(format!(
                "CoInitializeEx(COINIT_MULTITHREADED) failed: {hr:?}"
            )));
        }
        Ok(Self { needs_uninit: true })
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.needs_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Bounded COM MTA UIA tree walker using batched `IUIAutomationCacheRequest` and automatic
/// Chromium/Electron `WM_GETOBJECT` activation (runs on a dedicated MTA OS thread).
pub fn walk_uia_tree(window_id: Option<&str>, options: &A11yWalkOptions) -> Result<A11yWalkResult> {
    let _com = ComMtaGuard::enter()?;
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| {
                VisionError::Internal(format!("CoCreateInstance(CUIAutomation) failed: {e}"))
            })?;

        let cache_req = build_cache_request(&uia)?;

        let (root_el, root_handle_id) = if let Some(wid) = window_id
            && let Some(raw_hwnd) = parse_hwnd_id(wid)
        {
            let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
            trigger_electron_uia_activation(hwnd);
            let el = uia
                .ElementFromHandleBuildCache(hwnd, &cache_req)
                .map_err(|e| {
                    VisionError::WindowNotFound(format!(
                        "UIA ElementFromHandleBuildCache failed: {e}"
                    ))
                })?;
            (el, format_uia_root_handle(Some(raw_hwnd)))
        } else {
            let el = uia.GetRootElementBuildCache(&cache_req).map_err(|e| {
                VisionError::Internal(format!("UIA GetRootElementBuildCache failed: {e}"))
            })?;
            (el, format_uia_root_handle(None))
        };

        let walker = uia
            .ControlViewWalker()
            .map_err(|e| VisionError::Internal(format!("UIA ControlViewWalker failed: {e}")))?;

        let mut state = WalkState {
            node_count: 0,
            truncated: false,
            timed_out: false,
            max_depth: options.max_depth.min(64),
            max_nodes: options.max_nodes.min(100_000),
            deadline: Instant::now()
                + Duration::from_millis(options.deadline_ms.clamp(200, 30_000)),
        };

        let root = walk_element(
            &walker,
            &cache_req,
            &root_el,
            &root_handle_id,
            0,
            &mut state,
        );
        Ok(A11yWalkResult {
            root,
            node_count: state.node_count,
            truncated: state.truncated,
            timed_out: state.timed_out,
        })
    }
}

/// Silent background COM UIA pattern invoker (`Invoke`, `Value`, `Toggle`, `SelectionItem`,
/// `ExpandCollapse`, `SetFocus`) with HWND-aware root resolution and stale-node `(name, role, pid)` verification.
pub fn invoke_uia_node(
    handle: &NativeHandle,
    fingerprint: &ElementFingerprint,
    action: A11yAction,
) -> Result<()> {
    let _com = ComMtaGuard::enter()?;
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| VisionError::Internal(format!("UIA init failed: {e}")))?;
        let walker = uia
            .ControlViewWalker()
            .map_err(|e| VisionError::Internal(format!("UIA walker failed: {e}")))?;

        let path = parse_uia_path(&handle.handle_id).ok_or_else(|| {
            VisionError::InvalidInput(format!("invalid UIA handle_id '{}'", handle.handle_id))
        })?;

        let mut current = if let Some(raw_hwnd) = path.hwnd {
            let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
            trigger_electron_uia_activation(hwnd);
            uia.ElementFromHandle(hwnd).map_err(|_| {
                VisionError::StaleElementRef(format!(
                    "target window handle '{}' no longer exists",
                    handle.handle_id
                ))
            })?
        } else {
            uia.GetRootElement()
                .map_err(|e| VisionError::Internal(format!("UIA root failed: {e}")))?
        };

        for child_idx in path.indices {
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
        let ctrl_type = current.CurrentControlType().map_or(0, |c| c.0);
        let is_pw = current.CurrentIsPassword().is_ok_and(BOOL::as_bool);
        let live_role = map_uia_control_type(ctrl_type, is_pw);
        let live_pid = current
            .CurrentProcessId()
            .ok()
            .and_then(|p| u32::try_from(p).ok());
        RefRegistry::verify_fingerprint_with_pid(fingerprint, &live_name, live_role, live_pid)?;

        match action {
            A11yAction::Press => {
                if let Ok(pat) =
                    current.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                {
                    pat.Invoke()
                        .map_err(|e| VisionError::Internal(format!("UIA Invoke failed: {e}")))?;
                } else if let Ok(pat) =
                    current.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                {
                    pat.Toggle()
                        .map_err(|e| VisionError::Internal(format!("UIA Toggle failed: {e}")))?;
                } else if let Ok(pat) = current
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                        UIA_SelectionItemPatternId,
                    )
                {
                    pat.Select()
                        .map_err(|e| VisionError::Internal(format!("UIA Select failed: {e}")))?;
                } else {
                    return Err(VisionError::UnsupportedCapability(
                        "UIA element exposes neither InvokePattern, TogglePattern, nor SelectionItemPattern".into(),
                    ));
                }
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
    cache_req: &IUIAutomationCacheRequest,
    el: &IUIAutomationElement,
    handle_id: &str,
    depth: usize,
    state: &mut WalkState,
) -> A11yNode {
    unsafe {
        state.node_count += 1;

        let name = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
        let ctrl_type = el.CachedControlType().map_or(0, |c| c.0);
        let is_pw = el.CachedIsPassword().is_ok_and(BOOL::as_bool);
        let role = map_uia_control_type(ctrl_type, is_pw);
        let pid = el.CachedProcessId().unwrap_or(0).max(0) as u32;
        let enabled = el.CachedIsEnabled().map_or(true, BOOL::as_bool);
        let focused = el.CachedHasKeyboardFocus().is_ok_and(BOOL::as_bool);
        let offscreen = el.CachedIsOffscreen().is_ok_and(BOOL::as_bool);

        let bounds = el.CachedBoundingRectangle().ok().and_then(|r| {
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

        let value = if is_pw {
            None
        } else {
            el.GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
                .and_then(|vp| vp.CachedValue().ok())
                .map(|b| b.to_string())
        };

        let mut children = Vec::new();
        if depth < state.max_depth && state.node_count < state.max_nodes {
            if Instant::now() >= state.deadline {
                state.timed_out = true;
            } else if let Ok(mut child) = walker.GetFirstChildElementBuildCache(el, cache_req) {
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
                    children.push(walk_element(
                        walker,
                        cache_req,
                        &child,
                        &child_id,
                        depth + 1,
                        state,
                    ));
                    idx += 1;
                    match walker.GetNextSiblingElementBuildCache(&child, cache_req) {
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
}
