//! The switcher itself: what is open, what is selected, and where it is shown.

use std::ffi::c_void;

use windows::core::{Result, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::icons::{self, Icon};
use crate::layout::{Layout, Metrics, Rect};
use crate::render::{CardView, Renderer, Scene};
use crate::tasks::{self, Task, Tasks};
use crate::theme::Theme;
use crate::hook;

/// A quick Alt+Tab switches before this delay ends, so nothing flashes.
const SHOW_DELAY_MS: u32 = 70;
const TICK_MS: u32 = 150;
const TIMER_SHOW: usize = 1;
const TIMER_TICK: usize = 2;

pub struct Overlay {
    hwnd: HWND,
    tasks: Tasks,
    renderer: Renderer,
    session: Option<Session>,
}

/// Everything that exists only while the switcher is open.
struct Session {
    cards: Vec<Card>,
    /// Indices into `cards` that match the query, in display order.
    shown: Vec<usize>,
    /// Index into `shown`.
    selected: usize,
    query: String,
    sticky: bool,
    view: Option<View>,
}

struct Card {
    task: Task,
    preview: Option<Preview>,
}

/// A live DWM preview of another window, released on drop.
struct Preview {
    id: isize,
    aspect: f32,
}

/// Exists once the overlay is on screen.
struct View {
    work: RECT,
    metrics: Metrics,
    theme: Theme,
    opaque: bool,
    layout: Layout,
    close_hot: bool,
    /// Last cursor position, to ignore the fake move sent when we appear.
    cursor: POINT,
}

impl Overlay {
    pub fn new(hwnd: HWND) -> Result<Self> {
        let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins)? };
        let _ = set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
        let _ = set_attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &BOOL(1));
        Ok(Self { hwnd, tasks: Tasks::default(), renderer: Renderer::new()?, session: None })
    }

    pub fn on_foreground(&mut self, hwnd: HWND) {
        self.tasks.touch(hwnd);
    }

    pub fn open(&mut self, reverse: bool, sticky: bool) {
        self.close();
        let foreground = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) };
        let cards: Vec<Card> = self.tasks.list().into_iter().map(|task| Card { task, preview: None }).collect();
        let on_first = cards.first().is_some_and(|c| c.task.hwnd == foreground);
        let selected = match cards.len() {
            0 | 1 => 0,
            n if reverse => n - 1,
            // From the desktop, the most recent window is the one to go to.
            _ => on_first as usize,
        };
        let shown = (0..cards.len()).collect();
        self.session = Some(Session { cards, shown, selected, query: String::new(), sticky, view: None });
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_SHOW, SHOW_DELAY_MS, None);
            SetTimer(Some(self.hwnd), TIMER_TICK, TICK_MS, None);
        }
    }

    pub fn commit(&mut self) {
        let target = self.session.as_ref().and_then(Session::selected_window);
        self.close();
        if let Some(hwnd) = target {
            tasks::activate(hwnd);
        }
    }

    pub fn close(&mut self) {
        let Some(session) = self.session.take() else { return };
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_SHOW);
            let _ = KillTimer(Some(self.hwnd), TIMER_TICK);
            if session.view.is_some() {
                hook::watch_mouse(false);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.renderer.release_surface();
    }

    pub fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_SHOW => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_SHOW);
                }
                self.show();
            }
            TIMER_TICK => self.tick(),
            _ => {}
        }
    }

    pub fn on_key(&mut self, vk: VIRTUAL_KEY, shift: bool) {
        let Some(session) = &mut self.session else { return };
        let count = session.shown.len();
        let current = session.selected;
        let step = |forward: bool| match count {
            0 => 0,
            n if forward => (current + 1) % n,
            n => (current + n - 1) % n,
        };
        let rows = session.view.as_ref().map(|v| &v.layout);
        let above = rows.map_or(current, |l| l.vertical(current, false));
        let below = rows.map_or(current, |l| l.vertical(current, true));
        match vk {
            VK_TAB => self.select(step(!shift)),
            VK_RIGHT => self.select(step(true)),
            VK_LEFT => self.select(step(false)),
            VK_DOWN => self.select(below),
            VK_UP => self.select(above),
            VK_HOME => self.select(0),
            VK_END => self.select(count.saturating_sub(1)),
            VK_DELETE => self.close_selected(),
            VK_BACK => {
                if session.query.pop().is_some() {
                    self.filter();
                }
            }
            _ => {
                let Some(c) = typed_char(vk, shift) else { return };
                if session.query.is_empty() && c == ' ' {
                    return;
                }
                session.query.push(c);
                self.filter();
            }
        }
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) {
        let mut cursor = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let hit = self.hit(x, y);
        let Some(view) = self.session.as_mut().and_then(|s| s.view.as_mut()) else { return };
        if view.cursor == cursor {
            return;
        }
        view.cursor = cursor;
        let hot = hit.is_some_and(|i| view.metrics.close_button(view.layout.cards[i]).contains(x, y));
        let changed = std::mem::replace(&mut view.close_hot, hot) != hot;
        match (hit, &self.session) {
            (Some(i), Some(s)) if i != s.selected => self.select(i),
            (Some(i), _) if changed => self.redraw_cards(&[i]),
            (None, Some(s)) if changed => self.redraw_cards(&[s.selected]),
            _ => {}
        }
    }

    pub fn on_click(&mut self, x: f32, y: f32, middle: bool) {
        let Some(i) = self.hit(x, y) else { return };
        self.select(i);
        let on_close = self.session.as_ref().and_then(|s| s.view.as_ref()).is_some_and(|v| {
            v.metrics.close_button(v.layout.cards[i]).contains(x, y)
        });
        if middle || on_close {
            self.close_selected();
        } else {
            hook::set_closed();
            self.commit();
        }
    }

    pub fn on_icon(&mut self, icon: Icon) {
        let _ = self.renderer.add_icon(&icon);
        let Some(session) = &self.session else { return };
        let position = session.shown.iter().position(|&i| session.cards[i].task.hwnd.0 as isize == icon.hwnd);
        if let Some(i) = position {
            self.redraw_cards(&[i]);
        }
    }

    pub fn repaint(&self) {
        if let Some(view) = self.session.as_ref().and_then(|s| s.view.as_ref()) {
            let all = Rect { x: 0.0, y: 0.0, w: view.layout.width, h: view.layout.height };
            self.renderer.present(self.hwnd, all);
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let view = self.session.as_ref()?.view.as_ref()?;
        view.layout.cards.iter().position(|c| c.contains(x, y))
    }

    fn select(&mut self, index: usize) {
        let Some(session) = &mut self.session else { return };
        if index == session.selected || index >= session.shown.len() {
            return;
        }
        let old = std::mem::replace(&mut session.selected, index);
        self.redraw_cards(&[old, index]);
    }

    fn close_selected(&mut self) {
        // The card goes away in `tick`, once the app has really closed: it may
        // ask to save first, or refuse.
        if let Some(hwnd) = self.session.as_ref().and_then(Session::selected_window) {
            tasks::close(hwnd);
        }
    }

    fn filter(&mut self) {
        let Some(session) = &mut self.session else { return };
        session.shown = session.matching();
        session.selected = 0;
        self.arrange(false);
        self.redraw();
    }

    fn tick(&mut self) {
        let Some(session) = &mut self.session else { return };
        // We can miss Alt being released, for example if the PC gets locked.
        if !session.sticky && !hook::is_down(VK_MENU) {
            hook::set_closed();
            return self.close();
        }
        if session.cards.iter().all(|c| tasks::is_open(c.task.hwnd)) {
            return;
        }
        let selected = session.selected_window();
        session.cards.retain(|c| tasks::is_open(c.task.hwnd));
        session.shown = session.matching();
        // Keep the same window selected, or else the one that took its place.
        session.selected = (session.shown.iter())
            .position(|&i| Some(session.cards[i].task.hwnd) == selected)
            .unwrap_or(session.selected.min(session.shown.len().saturating_sub(1)));
        self.arrange(true);
        self.redraw();
    }

    fn show(&mut self) {
        let hwnd = self.hwnd;
        let Some(session) = &mut self.session else { return };
        for card in &mut session.cards {
            card.preview = Preview::new(hwnd, card.task.hwnd);
        }

        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut cursor) = (96, POINT::default());
        unsafe {
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let _ = GetMonitorInfoW(monitor, &mut info);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut 0);
            let _ = GetCursorPos(&mut cursor);
        }
        let metrics = Metrics::new(dpi as f32 / 96.0);
        let theme = Theme::current();
        let _ = set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL(theme.dark as i32));
        // Needs Windows 11 22H2. Without it we paint a solid background.
        let opaque = set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_TRANSIENTWINDOW).is_err();
        let layout = Layout::default();
        session.view = Some(View { work: info.rcWork, metrics, theme, opaque, layout, close_hot: false, cursor });

        let icon_size = (32.0 * metrics.scale) as u32;
        let open: Vec<isize> = session.cards.iter().map(|c| c.task.hwnd.0 as isize).collect();
        self.renderer.retain_icons(|h| open.contains(&h));
        let missing: Vec<isize> = open.into_iter().filter(|&h| !self.renderer.has_icon(h, icon_size)).collect();
        if !missing.is_empty() {
            icons::load(missing, icon_size, hwnd);
        }

        self.arrange(true);
        unsafe {
            // Stay invisible until the first frame is drawn. We never take
            // focus, so also claim to be active or DWM drops the acrylic.
            let _ = set_attribute(hwnd, DWMWA_CLOAK, &BOOL(1));
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), LPARAM(-1));
            self.redraw();
            let _ = set_attribute(hwnd, DWMWA_CLOAK, &BOOL(0));
        }
        hook::watch_mouse(true);
    }

    /// Positions cards and previews. `resize` also refits the panel.
    fn arrange(&mut self, resize: bool) {
        let Some(session) = &mut self.session else { return };
        let Some(view) = &mut session.view else { return };
        let aspects: Vec<f32> = session.shown.iter().map(|&i| session.cards[i].aspect()).collect();
        if resize {
            let RECT { left, top, right, bottom } = view.work;
            let (work_w, work_h) = ((right - left) as f32, (bottom - top) as f32);
            // Size the panel for every window, even while a filter hides some.
            let all: Vec<f32> = session.cards.iter().map(Card::aspect).collect();
            view.layout = Layout::new(&all, work_w * 0.92, work_h * 0.88, &view.metrics);
            let (w, h) = (view.layout.width as i32, view.layout.height as i32);
            let (x, y) = (left + (right - left - w) / 2, top + (bottom - top - h) / 2);
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_NOREDRAW);
            }
            let _ = self.renderer.resize(w, h);
        }
        view.layout.place(&aspects, &view.metrics);

        for (i, card) in session.cards.iter().enumerate() {
            let Some(preview) = &card.preview else { continue };
            let slot = session.shown.iter().position(|&s| s == i);
            preview.place(slot.map(|s| view.metrics.thumb_area(view.layout.cards[s]).fit(preview.aspect)));
        }
    }

    fn redraw(&mut self) {
        self.draw(None);
    }

    fn redraw_cards(&mut self, shown: &[usize]) {
        let Some(view) = self.session.as_ref().and_then(|s| s.view.as_ref()) else { return };
        let areas: Vec<Rect> = shown.iter().filter_map(|&i| view.layout.cards.get(i).copied()).collect();
        for area in areas {
            self.draw(Some(area));
        }
    }

    fn draw(&mut self, area: Option<Rect>) {
        let Some(session) = &self.session else { return };
        let Some(view) = &session.view else { return };
        let card = |&i: &usize| {
            let card = &session.cards[i];
            CardView {
                hwnd: card.task.hwnd.0 as isize,
                title: &card.task.title,
                has_preview: card.preview.is_some(),
            }
        };
        let scene = Scene {
            layout: &view.layout,
            metrics: &view.metrics,
            theme: &view.theme,
            opaque: view.opaque,
            cards: session.shown.iter().map(card).collect(),
            selected: session.selected,
            close_hot: view.close_hot,
            query: &session.query,
        };
        let _ = self.renderer.draw(self.hwnd, &scene, area);
    }
}

impl Session {
    fn selected_window(&self) -> Option<HWND> {
        self.shown.get(self.selected).map(|&i| self.cards[i].task.hwnd)
    }

    fn matching(&self) -> Vec<usize> {
        (0..self.cards.len()).filter(|&i| self.cards[i].task.matches(&self.query)).collect()
    }
}

impl Card {
    fn aspect(&self) -> f32 {
        self.preview.as_ref().map_or(1.6, |p| p.aspect)
    }
}

impl Preview {
    fn new(overlay: HWND, source: HWND) -> Option<Self> {
        unsafe {
            // DWM only has a bright placeholder for these. Our icon tile is nicer.
            if IsIconic(source).as_bool() {
                return None;
            }
            let mut preview = Self { id: DwmRegisterThumbnail(overlay, source).ok()?, aspect: 1.6 };
            let size = DwmQueryThumbnailSourceSize(preview.id).ok()?;
            if size.cx <= 0 || size.cy <= 0 {
                return None;
            }
            preview.aspect = size.cx as f32 / size.cy as f32;
            Some(preview)
        }
    }

    /// Moves the preview, or hides it when `at` is None.
    fn place(&self, at: Option<Rect>) {
        let r = at.unwrap_or_default();
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY,
            rcDestination: RECT {
                left: r.x.round() as i32,
                top: r.y.round() as i32,
                right: (r.x + r.w).round() as i32,
                bottom: (r.y + r.h).round() as i32,
            },
            opacity: 255,
            fVisible: at.is_some().into(),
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

fn set_attribute<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) -> Result<()> {
    unsafe { DwmSetWindowAttribute(hwnd, attribute, value as *const T as *const c_void, size_of::<T>() as u32) }
}

/// The character a key types in the focused app's keyboard layout, ignoring
/// the Alt that is being held.
fn typed_char(vk: VIRTUAL_KEY, shift: bool) -> Option<char> {
    let mut keys = [0u8; 256];
    if shift {
        keys[VK_SHIFT.0 as usize] = 0x80;
    }
    let mut buf = [0u16; 4];
    let written = unsafe {
        let layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None));
        let scan = MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC);
        // Flag 4 leaves the user's pending dead key alone.
        ToUnicodeEx(vk.0 as u32, scan, &keys, &mut buf, 4, Some(layout))
    };
    let typed = buf.get(..usize::try_from(written).ok()?)?;
    char::decode_utf16(typed.iter().copied()).next()?.ok().filter(|c| !c.is_control())
}
