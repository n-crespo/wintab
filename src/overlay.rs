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
const SHOW_DELAY_MS: u32 = 120;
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
    /// Index into `cards`.
    selected: usize,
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
    /// Where the mouse is, once it has moved over the panel.
    mouse: Option<(f32, f32)>,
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
        self.session = Some(Session { cards, selected, sticky, view: None });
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

    pub fn on_key(&mut self, vk: VIRTUAL_KEY, shift: bool, repeat: bool) {
        let Some(session) = &self.session else { return };
        let count = session.cards.len();
        let current = session.selected;
        let step = |forward: bool| match count {
            0 => 0,
            n if forward => (current + 1) % n,
            n => (current + n - 1) % n,
        };
        let rows = session.view.as_ref().map(|v| &v.layout);
        let above = rows.map_or(current, |l| l.vertical(current, false));
        let below = rows.map_or(current, |l| l.vertical(current, true));
        let (target, forward) = match vk {
            VK_TAB => (step(!shift), !shift),
            VK_RIGHT => (step(true), true),
            VK_LEFT => (step(false), false),
            VK_DOWN => (below, true),
            VK_UP => (above, false),
            VK_HOME => (0, false),
            VK_END => (count.saturating_sub(1), true),
            VK_DELETE => return self.close_window(current),
            _ => return,
        };
        // Holding a key stops at the end. Pressing it again wraps around.
        let wrapped = if forward { target < current } else { target > current };
        if !(repeat && wrapped) {
            self.select(target);
        }
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) {
        let mut cursor = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let Some(view) = self.session.as_mut().and_then(|s| s.view.as_mut()) else { return };
        if view.cursor == cursor {
            return;
        }
        view.cursor = cursor;
        if view.mouse.is_none() {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                ..Default::default()
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
        }
        self.set_mouse(Some((x, y)));
    }

    pub fn on_mouse_leave(&mut self) {
        self.set_mouse(None);
    }

    fn set_mouse(&mut self, mouse: Option<(f32, f32)>) {
        let Some(view) = self.session.as_mut().and_then(|s| s.view.as_mut()) else { return };
        let old = view.hover();
        view.mouse = mouse;
        let new = view.hover();
        if old == new {
            return;
        }
        let mut changed: Vec<usize> = old.0.into_iter().chain(new.0).collect();
        changed.dedup();
        self.redraw_cards(&changed);
    }

    pub fn on_click(&mut self, x: f32, y: f32, middle: bool) {
        let Some(session) = &mut self.session else { return };
        let Some(view) = &session.view else { return };
        let Some(i) = view.hit(x, y) else { return };
        if middle || view.on_close_button(i, x, y) {
            self.close_window(i);
        } else {
            session.selected = i;
            hook::set_closed();
            self.commit();
        }
    }

    pub fn on_icon(&mut self, icon: Icon) {
        let _ = self.renderer.add_icon(&icon);
        let Some(session) = &self.session else { return };
        let position = session.cards.iter().position(|c| c.task.hwnd.0 as isize == icon.hwnd);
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

    fn select(&mut self, index: usize) {
        let Some(session) = &mut self.session else { return };
        if index == session.selected || index >= session.cards.len() {
            return;
        }
        let old = std::mem::replace(&mut session.selected, index);
        self.redraw_cards(&[old, index]);
    }

    fn close_window(&self, index: usize) {
        // The card goes away in `tick`, once the app has really closed: it may
        // ask to save first, or refuse.
        if let Some(card) = self.session.as_ref().and_then(|s| s.cards.get(index)) {
            tasks::close(card.task.hwnd);
        }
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
        // Keep the same window selected, or else the one that took its place.
        session.selected = (session.cards.iter())
            .position(|c| Some(c.task.hwnd) == selected)
            .unwrap_or(session.selected.min(session.cards.len().saturating_sub(1)));
        self.arrange();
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
        session.view = Some(View { work: info.rcWork, metrics, theme, opaque, layout, mouse: None, cursor });

        let icon_size = (32.0 * metrics.scale) as u32;
        let open: Vec<isize> = session.cards.iter().map(|c| c.task.hwnd.0 as isize).collect();
        self.renderer.retain_icons(|h| open.contains(&h));
        let missing: Vec<isize> = open.into_iter().filter(|&h| !self.renderer.has_icon(h, icon_size)).collect();
        if !missing.is_empty() {
            icons::load(missing, icon_size, hwnd);
        }

        self.arrange();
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

    /// Fits the panel to its cards and positions the previews.
    fn arrange(&mut self) {
        let Some(session) = &mut self.session else { return };
        let Some(view) = &mut session.view else { return };
        let RECT { left, top, right, bottom } = view.work;
        let (work_w, work_h) = ((right - left) as f32, (bottom - top) as f32);
        let aspects: Vec<f32> = session.cards.iter().map(Card::aspect).collect();
        view.layout = Layout::new(&aspects, work_w * 0.92, work_h * 0.88, &view.metrics);
        let (w, h) = (view.layout.width as i32, view.layout.height as i32);
        let (x, y) = (left + (right - left - w) / 2, top + (bottom - top - h) / 2);
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_NOREDRAW);
        }
        let _ = self.renderer.resize(w, h);

        for (card, &bounds) in session.cards.iter().zip(&view.layout.cards) {
            if let Some(preview) = &card.preview {
                preview.place(view.metrics.thumb_area(bounds).fit(preview.aspect));
            }
        }
    }

    fn redraw(&mut self) {
        self.draw(None);
    }

    fn redraw_cards(&mut self, cards: &[usize]) {
        let Some(view) = self.session.as_ref().and_then(|s| s.view.as_ref()) else { return };
        let areas: Vec<Rect> = cards.iter().filter_map(|&i| view.layout.cards.get(i).copied()).collect();
        for area in areas {
            self.draw(Some(area));
        }
    }

    fn draw(&mut self, area: Option<Rect>) {
        let Some(session) = &self.session else { return };
        let Some(view) = &session.view else { return };
        let (hovered, close_hot) = view.hover();
        let cards = session.cards.iter().map(|card| CardView {
            hwnd: card.task.hwnd.0 as isize,
            title: &card.task.title,
            has_preview: card.preview.is_some(),
        });
        let scene = Scene {
            layout: &view.layout,
            metrics: &view.metrics,
            theme: &view.theme,
            opaque: view.opaque,
            cards: cards.collect(),
            selected: session.selected,
            hovered,
            close_hot,
        };
        let _ = self.renderer.draw(self.hwnd, &scene, area);
    }
}

impl View {
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.layout.cards.iter().position(|c| c.contains(x, y))
    }

    fn on_close_button(&self, card: usize, x: f32, y: f32) -> bool {
        self.metrics.close_button(self.layout.cards[card]).contains(x, y)
    }

    /// The card under the mouse, and whether it is on that card's close button.
    fn hover(&self) -> (Option<usize>, bool) {
        let Some((x, y)) = self.mouse else { return (None, false) };
        let card = self.hit(x, y);
        (card, card.is_some_and(|i| self.on_close_button(i, x, y)))
    }
}

impl Session {
    fn selected_window(&self) -> Option<HWND> {
        self.cards.get(self.selected).map(|c| c.task.hwnd)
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

    fn place(&self, r: Rect) {
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY,
            rcDestination: RECT {
                left: r.x.round() as i32,
                top: r.y.round() as i32,
                right: (r.x + r.w).round() as i32,
                bottom: (r.y + r.h).round() as i32,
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

fn set_attribute<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) -> Result<()> {
    unsafe { DwmSetWindowAttribute(hwnd, attribute, value as *const T as *const c_void, size_of::<T>() as u32) }
}
