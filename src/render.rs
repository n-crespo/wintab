//! Draws the overlay with software Direct2D into a memory bitmap. Avoiding a
//! GPU device keeps the graphics driver, and its memory, out of our process.
//! The live previews are composited by DWM, not drawn here.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{w, Result};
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
    pub has_preview: bool,
}

pub struct Scene<'a> {
    pub layout: &'a Layout,
    pub metrics: &'a Metrics,
    pub theme: &'a Theme,
    /// Draw our own background because the system provides no backdrop.
    pub opaque: bool,
    pub cards: Vec<CardView<'a>>,
    pub selected: usize,
    pub close_hot: bool,
    pub query: &'a str,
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
    footer: IDWriteTextFormat,
}

struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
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
            // Over acrylic, a light tint keeps text readable on any wallpaper.
            let alpha = if scene.opaque { 1.0 } else { 0.4 };
            self.target.Clear(Some(&D2D1_COLOR_F { a: alpha, ..scene.theme.background }));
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

    unsafe fn paint(&self, scene: &Scene, fonts: &Fonts, area: Rect) {
        let (layout, m) = (scene.layout, scene.metrics);
        for (i, (card, &bounds)) in scene.cards.iter().zip(&layout.cards).enumerate() {
            let overlaps = bounds.x < area.x + area.w
                && area.x < bounds.x + bounds.w
                && bounds.y < area.y + area.h
                && area.y < bounds.y + bounds.h;
            if overlaps {
                self.paint_card(scene, fonts, card, bounds, i == scene.selected);
            }
        }

        let footer = Rect {
            x: m.pad,
            y: layout.height - m.pad / 2.0 - m.footer,
            w: layout.width - 2.0 * m.pad,
            h: m.footer,
        };
        if scene.query.is_empty() {
            let hint = "Type to search   ·   Del to close   ·   Esc to cancel";
            self.text(hint, &fonts.footer, footer, scene.theme.text_dim);
        } else {
            let w = (260.0 * m.scale).min(footer.w);
            let pill = Rect { x: footer.x + (footer.w - w) / 2.0, w, ..footer };
            self.fill(pill, pill.h / 2.0, scene.theme.selected);
            self.text(scene.query, &fonts.footer, pill, scene.theme.text);
        }
        if scene.cards.is_empty() {
            let message = if scene.query.is_empty() { "No open windows" } else { "No matching windows" };
            let body = Rect { x: m.pad, y: m.pad, w: footer.w, h: footer.y - m.pad };
            self.text(message, &fonts.footer, body, scene.theme.text_dim);
        }
    }

    unsafe fn paint_card(&self, scene: &Scene, fonts: &Fonts, card: &CardView, bounds: Rect, selected: bool) {
        let (m, theme) = (scene.metrics, scene.theme);
        let s = m.scale;
        if selected {
            self.fill(bounds, 8.0 * s, theme.selected);
            // Inset by half the stroke so the ring stays inside the card.
            let ring = Rect { x: bounds.x + s, y: bounds.y + s, w: bounds.w - 2.0 * s, h: bounds.h - 2.0 * s };
            self.brush.SetColor(&theme.accent);
            self.target.DrawRoundedRectangle(&rounded(ring, 7.0 * s), &self.brush, 2.0 * s, None);
        }

        let size = 18.0 * s;
        let icon = Rect { x: bounds.x + m.inner, y: bounds.y + (m.header - size) / 2.0, w: size, h: size };
        self.icon(card.hwnd, icon);

        let close = m.close_button(bounds);
        let left = icon.x + icon.w + 8.0 * s;
        let right = if selected { close.x - 4.0 * s } else { bounds.x + bounds.w - m.inner };
        let title = Rect { x: left, y: bounds.y, w: (right - left).max(0.0), h: m.header };
        self.text(card.title, &fonts.title, title, theme.text);

        if selected {
            if scene.close_hot {
                self.fill(close, 4.0 * s, D2D1_COLOR_F { r: 0.77, g: 0.17, b: 0.11, a: 1.0 });
            }
            let white = D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
            self.brush.SetColor(if scene.close_hot { &white } else { &theme.text_dim });
            let (cx, cy, arm) = (close.x + close.w / 2.0, close.y + close.h / 2.0, 4.5 * s);
            for dir in [1.0, -1.0] {
                let from = windows_numerics::Vector2 { x: cx - arm, y: cy - arm * dir };
                let to = windows_numerics::Vector2 { x: cx + arm, y: cy + arm * dir };
                self.target.DrawLine(from, to, &self.brush, 1.2 * s, None);
            }
        }

        if !card.has_preview {
            let well = m.thumb_area(bounds);
            self.fill(well, 4.0 * s, theme.well);
            let size = (40.0 * s).min(well.h);
            let (x, y) = (well.x + (well.w - size) / 2.0, well.y + (well.h - size) / 2.0);
            self.icon(card.hwnd, Rect { x, y, w: size, h: size });
        }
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

    fn load_fonts(&mut self, scale: f32) -> Result<()> {
        if self.fonts.as_ref().is_some_and(|f| f.scale == scale) {
            return Ok(());
        }
        let format = |size: f32, align| unsafe {
            let format = self.dwrite.CreateTextFormat(
                w!("Segoe UI Variable Text"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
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
        self.fonts = Some(Fonts {
            scale,
            title: format(12.5, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            footer: format(12.0, DWRITE_TEXT_ALIGNMENT_CENTER)?,
        });
        Ok(())
    }
}

impl Surface {
    fn new(width: i32, height: i32) -> Result<Self> {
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
            Ok(Self { dc, bitmap, previous, width, height })
        }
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

const PIXEL_FORMAT: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }
}

fn rounded(r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: rect(r), radiusX: radius, radiusY: radius }
}
