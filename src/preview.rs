//! Live previews of other windows. DWM draws them, so they cost us nothing.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

use crate::layout::Rect;

/// Released on drop.
pub struct Preview {
    id: isize,
    pub aspect: f32,
}

impl Preview {
    /// A preview of `source` that DWM draws on top of `target`.
    pub fn new(target: HWND, source: HWND) -> Option<Self> {
        unsafe {
            // DWM only has a bright placeholder for these. Our icon is nicer.
            if IsIconic(source).as_bool() {
                return None;
            }
            let mut preview = Self { id: DwmRegisterThumbnail(target, source).ok()?, aspect: 1.0 };
            let size = DwmQueryThumbnailSourceSize(preview.id).ok()?;
            if size.cx <= 0 || size.cy <= 0 {
                return None;
            }
            preview.aspect = size.cx as f32 / size.cy as f32;
            Some(preview)
        }
    }

    /// Shows the preview at `r`, which must be in whole pixels.
    pub fn place(&self, r: Rect) {
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY,
            rcDestination: RECT {
                left: r.x as i32,
                top: r.y as i32,
                right: (r.x + r.w) as i32,
                bottom: (r.y + r.h) as i32,
            },
            opacity: 255,
            fVisible: true.into(),
            ..Default::default()
        };
        unsafe {
            let _ = DwmUpdateThumbnailProperties(self.id, &properties);
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.id);
        }
    }
}
