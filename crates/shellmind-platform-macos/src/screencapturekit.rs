//! macOS 14+ `ScreenCaptureKit` primary capture (`SCScreenshotManager`) with synchronous
//! completion handling, falling back to `CGDisplay::screenshot` for older systems or when
//! ScreenCaptureKit is unavailable. 100% RAM output (RGBA8), zero temp files.

#![allow(unsafe_code)]

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGDataProvider, CGDirectDisplayID, CGImage, CGWindowID};
use objc2_foundation::{NSArray, NSError, NSProcessInfo};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};
use shellmind_core::{Result, VisionError};

/// Minimum macOS major version for `SCScreenshotManager`.
const SCK_MIN_MAJOR_VERSION: isize = 14;
/// Maximum time to wait for a ScreenCaptureKit completion handler before timing out.
const SCK_TIMEOUT: Duration = Duration::from_secs(10);
/// Hard cap on decoded capture RGBA buffer size (256 MiB).
const MAX_CAPTURE_RGBA_BYTES: usize = 256 * 1024 * 1024;

unsafe extern "C" {
    fn CFRetain(cf: *const std::ffi::c_void) -> *const std::ffi::c_void;
}

/// Returns true when the running OS exposes ScreenCaptureKit screenshot APIs (macOS 14+).
pub fn sck_available() -> bool {
    NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        >= SCK_MIN_MAJOR_VERSION
}

/// Retains a `+0` (borrowed) CoreGraphics completion-handler pointer into an owned `CFRetained`.
fn take_cg_image(image: *mut CGImage) -> Option<CFRetained<CGImage>> {
    std::ptr::NonNull::new(image).map(|ptr| unsafe {
        // Completion-handler arguments follow Apple's +0 convention: retain before taking ownership.
        let _ = CFRetain(ptr.as_ptr().cast());
        CFRetained::from_raw(ptr)
    })
}

/// Converts an SCK `CGImage` into an RGBA8 buffer using the image's own data provider.
/// CoreGraphics pixel data is BGRA8 -> swizzled to RGBA8 exactly like the CGDisplay path.
pub(crate) fn cgimage_to_rgba(image: &CGImage) -> Result<(u32, u32, Vec<u8>)> {
    let width = u32::try_from(CGImage::width(Some(image)))
        .map_err(|_| VisionError::Internal("SCK image width overflow".into()))?;
    let height = u32::try_from(CGImage::height(Some(image)))
        .map_err(|_| VisionError::Internal("SCK image height overflow".into()))?;
    if width == 0 || height == 0 {
        return Err(VisionError::Internal(
            "ScreenCaptureKit returned a 0x0 image".into(),
        ));
    }
    let Some(provider) = CGImage::data_provider(Some(image)) else {
        return Err(VisionError::Internal(
            "SCK CGImage has no data provider".into(),
        ));
    };
    let Some(data) = CGDataProvider::data(Some(&provider)) else {
        return Err(VisionError::Internal(
            "SCK CGImage data provider produced no bytes".into(),
        ));
    };
    let bpr = CGImage::bytes_per_row(Some(image));
    let raw = data.byte_ptr();
    let total = usize::try_from(data.length()).unwrap_or(0);
    let row_bytes_len = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| VisionError::PayloadTooLarge("SCK row byte width overflow".into()))?;
    let expected_len = row_bytes_len
        .checked_mul(height as usize)
        .ok_or_else(|| VisionError::PayloadTooLarge("SCK RGBA buffer size overflow".into()))?;
    if expected_len > MAX_CAPTURE_RGBA_BYTES {
        return Err(VisionError::PayloadTooLarge(format!(
            "SCK RGBA buffer {expected_len} bytes exceeds {MAX_CAPTURE_RGBA_BYTES} byte cap"
        )));
    }

    let mut rgba = Vec::with_capacity(expected_len);
    for row in 0..(height as usize) {
        let start = row
            .checked_mul(bpr)
            .ok_or_else(|| VisionError::Internal("SCK stride offset overflow".into()))?;
        let end = start
            .checked_add(row_bytes_len)
            .ok_or_else(|| VisionError::Internal("SCK row end overflow".into()))?;
        if end > total {
            return Err(VisionError::Internal(format!(
                "SCK CGImage buffer truncated at row {row}: need {end} bytes, have {total}"
            )));
        }
        // SAFETY: `raw..raw+total` is a valid CFData byte region; each row slice is inside it.
        let row_bytes = unsafe { std::slice::from_raw_parts(raw.add(start), end - start) };
        for px in row_bytes.as_chunks::<4>().0 {
            rgba.push(px[2]); // R
            rgba.push(px[1]); // G
            rgba.push(px[0]); // B
            rgba.push(255); // A
        }
    }
    if rgba.len() != expected_len {
        return Err(VisionError::Internal(format!(
            "SCK RGBA buffer length mismatch: got {}, expected {expected_len}",
            rgba.len()
        )));
    }
    Ok((width, height, rgba))
}

/// Fetches `SCShareableContent` (desktop windows excluded) synchronously.
fn shareable_content() -> Result<Retained<SCShareableContent>> {
    type ContentResult = std::result::Result<Retained<SCShareableContent>, String>;
    let (tx, rx) = mpsc::sync_channel::<ContentResult>(1);
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            if content.is_null() {
                let detail = if error.is_null() {
                    "unknown ScreenCaptureKit shareable-content error".to_string()
                } else {
                    // SAFETY: the completion handler passes a valid NSError for this call.
                    format!("{}", unsafe { &*error })
                };
                let _ = tx.send(Err(detail));
            } else {
                // SAFETY: completion-handler arguments are +0 (borrowed); retain before sending across threads.
                let retained =
                    unsafe { Retained::retain(content) }.expect("non-null content pointer");
                let _ = tx.send(Ok(retained));
            }
        },
    );
    objc2::rc::autoreleasepool(|_| {
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false,
                true,
                &block,
            );
        }
        match rx.recv_timeout(SCK_TIMEOUT) {
            Ok(Ok(content)) => Ok(content),
            Ok(Err(e)) => Err(VisionError::PermissionDeniedScreenRecording {
                message: format!("ScreenCaptureKit shareable-content enumeration failed: {e}"),
                hint: Some(
                    "Grant Screen & System Audio Recording permission to this binary.".into(),
                ),
            }),
            Err(RecvTimeoutError::Timeout) => Err(VisionError::Timeout(
                "ScreenCaptureKit shareable-content timed out after 10s".into(),
            )),
            Err(RecvTimeoutError::Disconnected) => Err(VisionError::Internal(
                "ScreenCaptureKit shareable-content channel closed".into(),
            )),
        }
    })
}

/// Captures one window via `SCContentFilter::initWithDesktopIndependentWindow`.
pub fn capture_window_image(window_id: CGWindowID, scale: f64) -> Result<CFRetained<CGImage>> {
    let content = shareable_content()?;
    let windows: Vec<Retained<SCWindow>> = unsafe { content.windows() }.to_vec();
    let target = windows
        .into_iter()
        .find(|w| unsafe { w.windowID() } == window_id)
        .ok_or_else(|| VisionError::WindowNotFound(format!("cg-window-{window_id}")))?;

    // `SCWindow::frame` is in points; multiply by the backing scale for physical pixels.
    let frame = unsafe { target.frame() };
    let width = ((frame.size.width.max(1.0) * scale.max(1.0)).round() as usize).clamp(1, 8192);
    let height = ((frame.size.height.max(1.0) * scale.max(1.0)).round() as usize).clamp(1, 8192);

    let filter = unsafe {
        SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &target)
    };
    capture_with_filter(&filter, width, height)
}

/// Captures one display via `SCContentFilter::initWithDisplay_excludingWindows`.
pub fn capture_display_image(
    display_id: CGDirectDisplayID,
    width: usize,
    height: usize,
) -> Result<CFRetained<CGImage>> {
    let content = shareable_content()?;
    let displays = unsafe { content.displays() }.to_vec();
    let display = displays
        .into_iter()
        .find(|d| unsafe { d.displayID() } == display_id)
        .ok_or_else(|| VisionError::NotFound(format!("sck-display-{display_id}")))?;
    let empty_windows: Retained<NSArray<SCWindow>> = NSArray::from_slice(&[]);
    let filter = unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &display,
            &empty_windows,
        )
    };
    capture_with_filter(&filter, width.clamp(1, 8192), height.clamp(1, 8192))
}

fn capture_with_filter(
    filter: &SCContentFilter,
    width: usize,
    height: usize,
) -> Result<CFRetained<CGImage>> {
    let config = unsafe { SCStreamConfiguration::new() };
    unsafe {
        config.setWidth(width);
        config.setHeight(height);
    }
    let (tx, rx) = mpsc::sync_channel::<std::result::Result<CFRetained<CGImage>, String>>(1);
    let block = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        if image.is_null() {
            let detail = if error.is_null() {
                "unknown ScreenCaptureKit error".to_string()
            } else {
                // SAFETY: the completion handler passes a valid NSError for this call.
                format!("{}", unsafe { &*error })
            };
            let _ = tx.send(Err(detail));
        } else {
            let image = take_cg_image(image).expect("non-null CGImage pointer");
            let _ = tx.send(Ok(image));
        }
    });
    objc2::rc::autoreleasepool(|_| {
        unsafe {
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                filter,
                &config,
                Some(&block),
            );
        }
        match rx.recv_timeout(SCK_TIMEOUT) {
            Ok(Ok(image)) => Ok(image),
            Ok(Err(e)) => Err(VisionError::PermissionDeniedScreenRecording {
                message: format!("ScreenCaptureKit capture failed: {e}"),
                hint: Some("Grant Screen & System Audio Recording permission, then retry.".into()),
            }),
            Err(RecvTimeoutError::Timeout) => Err(VisionError::Timeout(
                "ScreenCaptureKit capture timed out after 10s".into(),
            )),
            Err(RecvTimeoutError::Disconnected) => Err(VisionError::Internal(
                "ScreenCaptureKit completion channel closed before the capture finished".into(),
            )),
        }
    })
}
