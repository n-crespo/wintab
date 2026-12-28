//! Draws the overlay with software Direct2D into a memory bitmap. Avoiding a
//! GPU device keeps the graphics driver, and its memory, out of our process.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{w, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;

use crate::icons::Icon;
use crate::layout::{Layout, Metrics, Rect};
use crate::theme::Theme;

pub struct CardView<'a> {
    pub hwnd: isize,
    pub title: &'a str,
    /// Aspect ratio of the live preview behind the panel, if there is one.
    pub preview: Option<f32>,
}

pub struct Scene<'a> {
    pub layout: &'a Layout,
    pub metrics: &'a Metrics,
    pub theme: &'a Theme,
    /// Draw our own background because the system provides no backdrop.
    pub opaque: bool,
    pub cards: Vec<CardView<'a>>,
    pub selected: usize,
    pub hovered: Option<usize>,
    pub close_hot: bool,
}

pub struct Renderer {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    dwrite: IDWriteFactory,
    fonts: Option<Fonts>,
    surface: Option<Surface>,
    icons: HashMap<isize, (u32, ID2D1Bitmap)>,
}

struct Fonts {
    scale: f32,
    title: IDWriteTextFormat,
    message: IDWriteTextFormat,
    icons: IDWriteTextFormat,
}

pub struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: PIXEL_FORMAT,
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            })?;
            // ClearType needs an opaque background, which we do not have.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let dwrite = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Self { target, brush, dwrite, fonts: None, surface: None, icons: HashMap::new() })
        }
    }

    pub fn resize(&mut self, width: i32, height: i32) -> Result<()> {
        if self.surface.as_ref().is_some_and(|s| (s.width, s.height) == (width, height)) {
            return Ok(());
        }
        self.surface = None;
        self.surface = Some(Surface::new(width, height)?);
        Ok(())
    }

    /// Frees the bitmap, by far our largest allocation, while hidden.
    pub fn release_surface(&mut self) {
        self.surface = None;
    }

    pub fn has_icon(&self, hwnd: isize, size: u32) -> bool {
        self.icons.get(&hwnd).is_some_and(|(s, _)| *s == size)
    }

    pub fn retain_icons(&mut self, keep: impl Fn(isize) -> bool) {
        self.icons.retain(|&hwnd, _| keep(hwnd));
    }

    pub fn add_icon(&mut self, icon: &Icon) -> Result<()> {
        let bitmap = unsafe {
            self.target.CreateBitmap(
                D2D_SIZE_U { width: icon.size, height: icon.size },
                Some(icon.pixels.as_ptr() as *const c_void),
                icon.size * 4,
                &D2D1_BITMAP_PROPERTIES { pixelFormat: PIXEL_FORMAT, dpiX: 96.0, dpiY: 96.0 },
            )?
        };
        self.icons.insert(icon.hwnd, (icon.size, bitmap));
        Ok(())
    }

    /// Redraws `area`, or everything, then copies it to the window.
    pub fn draw(&mut self, hwnd: HWND, scene: &Scene, area: Option<Rect>) -> Result<()> {
        self.load_fonts(scene.metrics.scale)?;
        let (Some(surface), Some(fonts)) = (&self.surface, &self.fonts) else { return Ok(()) };
        let full = Rect { x: 0.0, y: 0.0, w: surface.width as f32, h: surface.height as f32 };
        let area = area.map_or(full, Rect::to_pixels);
        unsafe {
            let bounds = RECT { left: 0, top: 0, right: surface.width, bottom: surface.height };
            self.target.BindDC(surface.dc, &bounds)?;
            self.target.BeginDraw();
            self.target.PushAxisAlignedClip(&rect(area), D2D1_ANTIALIAS_MODE_ALIASED);
            // Transparent pixels show the backdrop window behind them.
            self.target.Clear(Some(&D2D1_COLOR_F::default()));
            self.paint_panel(scene, full);
            self.paint(scene, fonts, area);
            self.target.PopAxisAlignedClip();
            self.target.EndDraw(None, None)?;
        }
        self.present(hwnd, area);
        Ok(())
    }

    /// Copies already drawn pixels to the window.
    pub fn present(&self, hwnd: HWND, area: Rect) {
        let Some(surface) = &self.surface else { return };
        unsafe {
            let dc = GetDC(Some(hwnd));
            let (x, y, w, h) = (area.x as i32, area.y as i32, area.w as i32, area.h as i32);
            let _ = BitBlt(dc, x, y, w, h, Some(surface.dc), x, y, SRCCOPY);
            ReleaseDC(Some(hwnd), dc);
        }
    }

    unsafe fn paint_panel(&self, scene: &Scene, full: Rect) {
        let radius = scene.metrics.panel_radius();
        if scene.opaque {
            self.fill(full, radius, scene.theme.background);
        }
        // A hairline edge, inset by half its width to stay inside the panel.
        let edge = Rect { x: 0.5, y: 0.5, w: full.w - 1.0, h: full.h - 1.0 };
        self.brush.SetColor(&scene.theme.edge);
        self.target.DrawRoundedRectangle(&rounded(edge, radius - 0.5), &self.brush, 1.0, None);
    }

    unsafe fn paint(&self, scene: &Scene, fonts: &Fonts, area: Rect) {
        let layout = scene.layout;
        for (i, (card, &bounds)) in scene.cards.iter().zip(&layout.cards).enumerate() {
            let overlaps = bounds.x < area.x + area.w
                && area.x < bounds.x + bounds.w
                && bounds.y < area.y + area.h
                && area.y < bounds.y + bounds.h;
            if overlaps {
                self.paint_card(scene, fonts, card, bounds, i == scene.selected, scene.hovered == Some(i));
            }
        }

        if let (Some(card), Some(&bounds)) = (scene.cards.get(scene.selected), layout.cards.get(scene.selected)) {
            self.paint_title(scene, fonts, card.title, bounds);
        }
        if scene.cards.is_empty() {
            let panel = Rect { x: 0.0, y: 0.0, w: layout.width, h: layout.height };
            self.text("No open windows", &fonts.message, panel, scene.theme.text_dim);
        }
    }

    unsafe fn paint_card(&self, scene: &Scene, fonts: &Fonts, card: &CardView, bounds: Rect, selected: bool, hovered: bool) {
        let (m, theme) = (scene.metrics, scene.theme);
        if selected || hovered {
            self.fill(bounds, m.card_radius(), if selected { theme.selection } else { theme.hover });
        }
        match card.preview {
            // Leave a hole for it to show through.
            Some(aspect) => {
                let hole = m.content_area(bounds).fit(aspect);
                self.target.PushAxisAlignedClip(&rect(hole), D2D1_ANTIALIAS_MODE_ALIASED);
                self.target.Clear(Some(&D2D1_COLOR_F::default()));
                self.target.PopAxisAlignedClip();
                self.icon(card.hwnd, m.badge(bounds));
            }
            None => self.icon(card.hwnd, m.icon_area(bounds)),
        }

        if hovered {
            let close = m.close_button(bounds);
            // The button overlaps the icon or preview, so it always has a background.
            let red = D2D1_COLOR_F { r: 0.77, g: 0.17, b: 0.11, a: 1.0 };
            self.fill(close, close.w / 2.0, if scene.close_hot { red } else { theme.background });
            let white = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
            let color = if scene.close_hot { white } else { theme.text };
            self.text(CLOSE_GLYPH, &fonts.icons, close, color);
        }
    }

    /// Centres the title under its card, but keeps it inside the panel.
    unsafe fn paint_title(&self, scene: &Scene, fonts: &Fonts, title: &str, card: Rect) {
        let m = scene.metrics;
        let limit = scene.layout.width - 2.0 * m.pad;
        let text: Vec<u16> = title.encode_utf16().collect();
        let mut size = DWRITE_TEXT_METRICS::default();
        let Ok(layout) = self.dwrite.CreateTextLayout(&text, &fonts.title, limit, m.title) else { return };
        if layout.GetMetrics(&mut size).is_err() {
            return;
        }
        let w = (size.width.ceil() + 2.0).min(limit);
        let x = (card.x + (card.w - w) / 2.0).clamp(m.pad, m.pad + limit - w);
        self.text(title, &fonts.title, Rect { x, y: card.y + card.h, w, h: m.title }, scene.theme.title);
    }

    unsafe fn icon(&self, hwnd: isize, at: Rect) {
        if let Some((_, bitmap)) = self.icons.get(&hwnd) {
            self.target.DrawBitmap(bitmap, Some(&rect(at)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        }
    }

    unsafe fn fill(&self, r: Rect, radius: f32, color: D2D1_COLOR_F) {
        self.brush.SetColor(&color);
        self.target.FillRoundedRectangle(&rounded(r, radius), &self.brush);
    }

    unsafe fn text(&self, text: &str, format: &IDWriteTextFormat, r: Rect, color: D2D1_COLOR_F) {
        let text: Vec<u16> = text.encode_utf16().collect();
        let options = D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
        self.brush.SetColor(&color);
        self.target.DrawText(&text, format, &rect(r), &self.brush, options, DWRITE_MEASURING_MODE_NATURAL);
    }

    fn has_font(&self, family: PCWSTR) -> bool {
        let (mut fonts, mut index, mut exists) = (None, 0, BOOL(0));
        unsafe {
            let _ = self.dwrite.GetSystemFontCollection(&mut fonts, false);
            if let Some(fonts) = fonts {
                let _ = fonts.FindFamilyName(family, &mut index, &mut exists);
            }
        }
        exists.as_bool()
    }

    fn load_fonts(&mut self, scale: f32) -> Result<()> {
        if self.fonts.as_ref().is_some_and(|f| f.scale == scale) {
            return Ok(());
        }
        let format = |family, weight, size: f32, align| unsafe {
            let format = self.dwrite.CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size * scale,
                w!(""),
            )?;
            format.SetTextAlignment(align)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let ellipsis = self.dwrite.CreateEllipsisTrimmingSign(&format)?;
            let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
            format.SetTrimming(&trimming, &ellipsis)?;
            Result::Ok(format)
        };
        // Windows 10 has the same glyphs under an older name.
        let icon_family = match self.has_font(w!("Segoe Fluent Icons")) {
            true => w!("Segoe Fluent Icons"),
            false => w!("Segoe MDL2 Assets"),
        };
        // The same text as the YASB bar. Aptos comes with Office, not Windows.
        let title_family = match self.has_font(w!("Aptos")) {
            true => w!("Aptos"),
            false => w!("Segoe UI Variable Small"),
        };
        let (normal, bold, centre) =
            (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER);
        self.fonts = Some(Fonts {
            scale,
            title: format(title_family, bold, 12.0, centre)?,
            message: format(w!("Segoe UI Variable Text"), normal, 14.0, centre)?,
            icons: format(icon_family, normal, 10.0, centre)?,
        });
        Ok(())
    }
}

impl Surface {
    /// Starts out fully transparent.
    pub fn new(width: i32, height: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // Negative means the first row is the top one.
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let previous = SelectObject(dc, bitmap.into());
            Ok(Self { dc, bitmap, bits: bits.cast(), previous, width, height })
        }
    }

    pub fn dc(&self) -> HDC {
        self.dc
    }

    /// Premultiplied BGRA, row by row.
    pub fn pixels(&mut self) -> &mut [u32] {
        // The bitmap lives as long as `self`, and 32-bit rows have no padding.
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.width * self.height) as usize) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// "ChromeClose", the cross used on Windows title bars.
const CLOSE_GLYPH: &str = "\u{E8BB}";

const PIXEL_FORMAT: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }
}

fn rounded(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect(r), radiusX: radius, radiusY: radius }
}
