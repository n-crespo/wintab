//! Colours that follow the user's Windows light/dark mode and accent colour.

use windows::core::{w, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub background: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub text_dim: D2D1_COLOR_F,
    pub selected: D2D1_COLOR_F,
    pub well: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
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

        // The colour picked in Settings > Personalization > Colors, as RGBA.
        let mut accent = [0u8; 4];
        let accent = match read(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"), &mut accent) {
            true => rgb(accent[0], accent[1], accent[2], 1.0),
            false => rgb(0, 120, 212, 1.0),
        };

        let ink = if dark { 255 } else { 0 };
        let base = if dark { 32 } else { 243 };
        Self {
            dark,
            background: rgb(base, base, base, 1.0),
            text: rgb(ink, ink, ink, 0.92),
            text_dim: rgb(ink, ink, ink, 0.6),
            selected: rgb(ink, ink, ink, if dark { 0.12 } else { 0.08 }),
            well: rgb(ink, ink, ink, 0.05),
            accent,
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
