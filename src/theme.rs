//! Colours that follow the user's Windows light/dark mode.

use windows::core::{w, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::UI::Color;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub background: D2D1_COLOR_F,
    /// Laid over the blurred backdrop.
    pub tint: Color,
    pub edge: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub text_dim: D2D1_COLOR_F,
    /// Plain white in dark mode, like the YASB bar.
    pub title: D2D1_COLOR_F,
    pub hover: D2D1_COLOR_F,
    pub selection: D2D1_COLOR_F,
}

impl Theme {
    pub fn current() -> Self {
        let mut light = 0u32.to_ne_bytes();
        read(
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            &mut light,
        );
        let dark = u32::from_ne_bytes(light) == 0;

        let ink = if dark { 255 } else { 0 };
        let base = if dark { 32 } else { 243 };
        Self {
            dark,
            background: rgb(base, base, base, 1.0),
            tint: Color { A: 110, R: base, G: base, B: base },
            edge: rgb(ink, ink, ink, 0.18),
            text: rgb(ink, ink, ink, 0.92),
            text_dim: rgb(ink, ink, ink, 0.6),
            title: rgb(ink, ink, ink, 1.0),
            hover: rgb(ink, ink, ink, if dark { 0.08 } else { 0.05 }),
            selection: rgb(ink, ink, ink, if dark { 0.2 } else { 0.14 }),
        }
    }
}

const fn rgb(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
}

fn read(key: PCWSTR, name: PCWSTR, out: &mut [u8; 4]) -> bool {
    let mut len = out.len() as u32;
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(out.as_mut_ptr() as _), Some(&mut len))
    };
    status.is_ok() && len as usize == out.len()
}
