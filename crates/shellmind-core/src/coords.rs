use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Result, VisionError};

/// OS Desktop / Input Space point (may be negative on secondary monitors left/above primary).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LogicalPoint {
    pub x: f64,
    pub y: f64,
}

/// Raw capture framebuffer pixel point (origin `(0, 0)` at top-left of captured frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct PhysicalPoint {
    pub x: i32,
    pub y: i32,
}

/// Point relative to a target window's top-left corner in logical units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WindowPoint {
    pub x: f64,
    pub y: f64,
}

/// Normalized point `[0.0 ..= 1.0]` within capture bounds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NormalizedPoint {
    pub x: f64,
    pub y: f64,
}

/// Axis-aligned rectangle in OS Logical desktop coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Axis-aligned rectangle in Physical framebuffer pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Axis-aligned rectangle relative to a window's top-left corner in logical units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WindowRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn validate(self) -> Result<Self> {
        if !self.x.is_finite() || !self.y.is_finite() {
            return Err(VisionError::InvalidCoordinates(
                "logical point contains non-finite value".into(),
            ));
        }
        Ok(self)
    }
}

impl PhysicalPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

impl WindowPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

impl NormalizedPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

impl LogicalRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    pub fn area(self) -> f64 {
        if self.width <= 0.0 || self.height <= 0.0 {
            0.0
        } else {
            self.width * self.height
        }
    }

    pub fn center(self) -> LogicalPoint {
        LogicalPoint::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn contains_point(self, pt: LogicalPoint) -> bool {
        pt.x >= self.x && pt.x <= self.right() && pt.y >= self.y && pt.y <= self.bottom()
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = self.right().min(other.right());
        let y2 = self.bottom().min(other.bottom());
        if x2 > x1 && y2 > y1 {
            Some(Self::new(x1, y1, x2 - x1, y2 - y1))
        } else {
            None
        }
    }

    /// Intersection over Union `[0.0 ..= 1.0]`.
    pub fn iou(self, other: Self) -> f64 {
        let Some(inter) = self.intersection(other) else {
            return 0.0;
        };
        let inter_area = inter.area();
        let union_area = self.area() + other.area() - inter_area;
        if union_area <= 0.0 {
            0.0
        } else {
            inter_area / union_area
        }
    }

    /// Clamps this rectangle to stay within `bounds`.
    pub fn clamp_to(self, bounds: Self) -> Self {
        let x1 = self.x.clamp(bounds.x, bounds.right());
        let y1 = self.y.clamp(bounds.y, bounds.bottom());
        let x2 = self.right().clamp(bounds.x, bounds.right());
        let y2 = self.bottom().clamp(bounds.y, bounds.bottom());
        Self::new(x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0))
    }

    pub fn validate(self) -> Result<Self> {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
        {
            return Err(VisionError::InvalidCoordinates(
                "logical rect contains non-finite value".into(),
            ));
        }
        if self.width < 0.0 || self.height < 0.0 {
            return Err(VisionError::InvalidCoordinates(
                "logical rect width and height must be non-negative".into(),
            ));
        }
        Ok(self)
    }
}

impl PhysicalRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn center(self) -> PhysicalPoint {
        PhysicalPoint::new(
            self.x + (self.width / 2) as i32,
            self.y + (self.height / 2) as i32,
        )
    }
}

impl WindowRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Physical monitor topology entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub primary: bool,
    /// Monitor bounds in OS logical coordinates (may have negative `x`/`y`).
    pub logical_bounds: LogicalRect,
    /// Physical framebuffer resolution in pixels.
    pub physical_width: u32,
    pub physical_height: u32,
    /// DPI / Retina scale factor (e.g., `1.0`, `1.25`, `1.5`, `2.0`).
    pub dpi_scale: f64,
}

/// Bidirectional coordinate transform attached to every captured frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CaptureTransform {
    /// Top-left of the captured region in OS logical desktop coordinates (may be negative).
    pub origin_logical: LogicalPoint,
    /// Physical framebuffer pixels per logical unit along X (`image_width / logical_width`).
    pub scale_x: f64,
    /// Physical framebuffer pixels per logical unit along Y (`image_height / logical_height`).
    pub scale_y: f64,
    /// Nominal OS monitor DPI scale factor.
    pub monitor_dpi_scale: f64,
    /// Captured image width in physical pixels.
    pub image_width: u32,
    /// Captured image height in physical pixels.
    pub image_height: u32,
}

impl CaptureTransform {
    /// Builds a validated `CaptureTransform` from a logical capture region and physical pixel dimensions.
    pub fn from_region(
        logical_region: LogicalRect,
        image_width: u32,
        image_height: u32,
        monitor_dpi_scale: f64,
    ) -> Result<Self> {
        logical_region.validate()?;
        if logical_region.width <= 0.0 || logical_region.height <= 0.0 {
            return Err(VisionError::InvalidCoordinates(
                "capture logical region must have positive width and height".into(),
            ));
        }
        if image_width == 0 || image_height == 0 {
            return Err(VisionError::InvalidCoordinates(
                "capture image dimensions must be positive".into(),
            ));
        }
        if !monitor_dpi_scale.is_finite() || monitor_dpi_scale <= 0.0 {
            return Err(VisionError::InvalidCoordinates(
                "monitor_dpi_scale must be positive and finite".into(),
            ));
        }
        Ok(Self {
            origin_logical: LogicalPoint::new(logical_region.x, logical_region.y),
            scale_x: f64::from(image_width) / logical_region.width,
            scale_y: f64::from(image_height) / logical_region.height,
            monitor_dpi_scale,
            image_width,
            image_height,
        })
    }

    pub fn identity(width: u32, height: u32) -> Self {
        Self {
            origin_logical: LogicalPoint::new(0.0, 0.0),
            scale_x: 1.0,
            scale_y: 1.0,
            monitor_dpi_scale: 1.0,
            image_width: width,
            image_height: height,
        }
    }

    /// Logical desktop rectangle covered by this capture.
    pub fn logical_bounds(&self) -> LogicalRect {
        LogicalRect::new(
            self.origin_logical.x,
            self.origin_logical.y,
            f64::from(self.image_width) / self.scale_x,
            f64::from(self.image_height) / self.scale_y,
        )
    }

    pub fn physical_to_logical_point(&self, pt: PhysicalPoint) -> LogicalPoint {
        LogicalPoint::new(
            self.origin_logical.x + f64::from(pt.x) / self.scale_x,
            self.origin_logical.y + f64::from(pt.y) / self.scale_y,
        )
    }

    pub fn logical_to_physical_point(&self, pt: LogicalPoint) -> PhysicalPoint {
        PhysicalPoint::new(
            ((pt.x - self.origin_logical.x) * self.scale_x).round() as i32,
            ((pt.y - self.origin_logical.y) * self.scale_y).round() as i32,
        )
    }

    pub fn physical_to_logical_rect(&self, rect: PhysicalRect) -> LogicalRect {
        LogicalRect::new(
            self.origin_logical.x + f64::from(rect.x) / self.scale_x,
            self.origin_logical.y + f64::from(rect.y) / self.scale_y,
            f64::from(rect.width) / self.scale_x,
            f64::from(rect.height) / self.scale_y,
        )
    }

    pub fn logical_to_physical_rect(&self, rect: LogicalRect) -> PhysicalRect {
        let x = ((rect.x - self.origin_logical.x) * self.scale_x).round() as i32;
        let y = ((rect.y - self.origin_logical.y) * self.scale_y).round() as i32;
        let w = (rect.width * self.scale_x).round().max(0.0) as u32;
        let h = (rect.height * self.scale_y).round().max(0.0) as u32;
        PhysicalRect::new(x, y, w, h)
    }

    pub fn logical_to_window_rect(&self, rect: LogicalRect) -> WindowRect {
        WindowRect::new(
            rect.x - self.origin_logical.x,
            rect.y - self.origin_logical.y,
            rect.width,
            rect.height,
        )
    }

    pub fn window_to_logical_rect(&self, rect: WindowRect) -> LogicalRect {
        LogicalRect::new(
            self.origin_logical.x + rect.x,
            self.origin_logical.y + rect.y,
            rect.width,
            rect.height,
        )
    }

    pub fn physical_to_normalized(&self, pt: PhysicalPoint) -> NormalizedPoint {
        NormalizedPoint::new(
            (f64::from(pt.x) / f64::from(self.image_width)).clamp(0.0, 1.0),
            (f64::from(pt.y) / f64::from(self.image_height)).clamp(0.0, 1.0),
        )
    }

    /// Canonical cache key representation of this transform.
    pub fn cache_fingerprint(&self) -> String {
        format!(
            "{:.2},{:.2}:{:.4}x{:.4}:{}x{}",
            self.origin_logical.x,
            self.origin_logical.y,
            self.scale_x,
            self.scale_y,
            self.image_width,
            self.image_height
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_origin_fractional_hidpi_roundtrip() {
        // Left secondary monitor at (-1920, -100) with 150% DPI scaling:
        // logical 1920x1080 -> physical 2880x1620
        let region = LogicalRect::new(-1920.0, -100.0, 1920.0, 1080.0);
        let transform = CaptureTransform::from_region(region, 2880, 1620, 1.5).unwrap();

        assert!((transform.scale_x - 1.5).abs() < 1e-9);
        assert!((transform.scale_y - 1.5).abs() < 1e-9);

        let phys = PhysicalRect::new(150, 300, 120, 60);
        let logical = transform.physical_to_logical_rect(phys);
        assert!((logical.x - (-1820.0)).abs() < 1e-6);
        assert!((logical.y - 100.0).abs() < 1e-6);
        assert!((logical.width - 80.0).abs() < 1e-6);
        assert!((logical.height - 40.0).abs() < 1e-6);

        let back = transform.logical_to_physical_rect(logical);
        assert_eq!(back, phys);

        let win = transform.logical_to_window_rect(logical);
        assert!((win.x - 100.0).abs() < 1e-6);
        assert!((win.y - 200.0).abs() < 1e-6);
        assert_eq!(transform.window_to_logical_rect(win), logical);
    }

    #[test]
    fn retina_2x_and_125_scaling_roundtrip() {
        for scale in [1.0_f64, 1.25, 1.5, 1.75, 2.0] {
            let logical_w = 1200.0_f64;
            let logical_h = 800.0_f64;
            let phys_w = (logical_w * scale).round() as u32;
            let phys_h = (logical_h * scale).round() as u32;
            let region = LogicalRect::new(-400.0, 50.0, logical_w, logical_h);
            let tf = CaptureTransform::from_region(region, phys_w, phys_h, scale).unwrap();

            let pt = PhysicalPoint::new((phys_w / 2) as i32, (phys_h / 2) as i32);
            let logical = tf.physical_to_logical_point(pt);
            let roundtrip = tf.logical_to_physical_point(logical);
            assert!((roundtrip.x - pt.x).abs() <= 1);
            assert!((roundtrip.y - pt.y).abs() <= 1);
        }
    }

    #[test]
    fn rect_iou_and_containment() {
        let a = LogicalRect::new(0.0, 0.0, 100.0, 100.0);
        let b = LogicalRect::new(50.0, 0.0, 100.0, 100.0);
        // intersection = 50*100 = 5000, union = 10000+10000-5000 = 15000 -> 1/3
        assert!((a.iou(b) - (1.0 / 3.0)).abs() < 1e-9);
        assert!(a.contains_point(LogicalPoint::new(50.0, 50.0)));
        assert!(!a.contains_point(LogicalPoint::new(150.0, 50.0)));
    }
}
