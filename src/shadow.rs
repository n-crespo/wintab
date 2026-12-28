//! The panel's drop shadow, in a click-through window of its own. We draw it
//! ourselves: the compositor's shadow shows up misplaced while opening.

use windows::core::{w, Result};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::layout::{Metrics, Rect};
use crate::render::Surface;

const OPACITY: f32 = 0.45;

pub struct Shadow {
    hwnd: HWND,
}

impl Shadow {
    pub fn new() -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = w!("wintab-shadow");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class, None, WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None,
            )?;
            Ok(Self { hwnd })
        }
    }

    /// Shows the shadow of a panel at `panel`, right behind the window `above`.
    pub fn place(&self, above: HWND, panel: Rect, m: &Metrics) -> Result<()> {
        let (blur, drop) = (40.0 * m.scale, 12.0 * m.scale);
        let margin = (blur + drop).ceil();
        let (w, h) = ((panel.w + 2.0 * margin) as i32, (panel.h + 2.0 * margin) as i32);
        let mut surface = Surface::new(w, h)?;
        let shape = Rect { x: margin, y: margin, w: panel.w, h: panel.h };
        paint(surface.pixels(), w as usize, shape, m.panel_radius(), blur, drop);

        let at = POINT { x: (panel.x - margin) as i32, y: (panel.y - margin) as i32 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd, None, Some(&at), Some(&SIZE { cx: w, cy: h }), Some(surface.dc()), Some(&POINT::default()),
                COLORREF(0), Some(&blend), ULW_ALPHA,
            )?;
            SetWindowPos(self.hwnd, Some(above), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

/// Fills `pixels` with black that fades out over `blur` pixels around `shape`
/// moved down by `drop`. Leaves a hole for the panel, whose blur would pick
/// the shadow up.
fn paint(pixels: &mut [u32], width: usize, shape: Rect, radius: f32, blur: f32, drop: f32) {
    for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
            // One extra pixel of shadow under the panel's smooth edge.
            let outside = (distance(shape, radius, x, y) + 1.5).clamp(0.0, 1.0);
            if outside > 0.0 {
                let t = (0.5 - distance(shape, radius, x, y - drop) / (2.0 * blur)).clamp(0.0, 1.0);
                let alpha = OPACITY * outside * t * t * (3.0 - 2.0 * t);
                *pixel = ((alpha * 255.0).round() as u32) << 24;
            }
        }
    }
}

/// Distance from a point to the edge of a rounded rect, negative inside.
fn distance(r: Rect, radius: f32, x: f32, y: f32) -> f32 {
    let dx = (x - r.x - r.w / 2.0).abs() - r.w / 2.0 + radius;
    let dy = (y - r.y - r.h / 2.0).abs() - r.h / 2.0 + radius;
    let corner = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    corner + dx.max(dy).min(0.0) - radius
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_fades_out_and_leaves_a_hole() {
        let (w, h) = (300, 260);
        let mut pixels = vec![0; w * h];
        let shape = Rect { x: 60.0, y: 60.0, w: 180.0, h: 140.0 };
        paint(&mut pixels, w, shape, 32.0, 40.0, 12.0);
        let alpha = |x: usize, y: usize| pixels[y * w + x] >> 24;
        assert_eq!(alpha(150, 130), 0, "hole");
        assert_eq!((alpha(0, 0), alpha(299, 259), alpha(150, 0), alpha(150, 259)), (0, 0, 0, 0), "edges");
        assert!(alpha(150, 205) > alpha(150, 55), "falls downward");
        assert!(alpha(62, 198) > 0 && alpha(62, 198) < alpha(150, 202), "follows the round corner");
    }
}
