//! The switcher itself: what is open, what is selected, and where it is shown.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{Result, BOOL};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::config::WINDOW_PREVIEWS;
use crate::icons::{self, Icon};
use crate::glazewm;
use crate::layout::{Layout, Metrics, Rect};
use crate::preview::Preview;
use crate::render::{CardView, Renderer, Scene};
use crate::shadow::Shadow;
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
    /// Missing before Windows 11. We then paint a solid background.
    backdrop: Option<Backdrop>,
    shadow: Option<Shadow>,
    /// The order GlazeWM last gave us. Empty without it.
    order: Vec<isize>,
    session: Option<Session>,
}

/// Everything that exists only while the switcher is open.
struct Session {
    tasks: Vec<Task>,
    /// By window. The others only show their icon.
    previews: HashMap<isize, Preview>,
    /// Index into `tasks`.
    selected: usize,
    sticky: bool,
    view: Option<View>,
}

/// Exists once the overlay is on screen.
struct View {
    work: RECT,
    metrics: Metrics,
    theme: Theme,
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
        let _ = set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DONOTROUND);
        let _ = set_attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &BOOL(1));
        Ok(Self { hwnd, tasks: Tasks::default(), renderer: Renderer::new()?, backdrop: Backdrop::new().ok(), shadow: Shadow::new().ok(), order: Vec::new(), session: None })
    }

    pub fn on_foreground(&mut self, hwnd: HWND) {
        self.tasks.touch(hwnd);
    }

    pub fn open(&mut self, reverse: bool, sticky: bool) {
        self.close();
        let foreground = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) };
        let mut tasks = self.tasks.list();
        let current = tasks.iter().find(|t| t.hwnd == foreground).map(|t| t.hwnd);
        // The most recent window other than the current one.
        let previous = tasks.iter().map(|t| t.hwnd).find(|&h| Some(h) != current);
        sort(&mut tasks, &self.order);
        // The answer updates the order, normally before the panel shows.
        glazewm::request_order(self.hwnd);

        let position = |hwnd: Option<HWND>| tasks.iter().position(|t| Some(t.hwnd) == hwnd);
        let selected = match position(current).unwrap_or(0) {
            i if reverse => (i + tasks.len().max(1) - 1) % tasks.len().max(1),
            i => position(previous).unwrap_or(i),
        };
        self.session = Some(Session { tasks, previews: HashMap::new(), selected, sticky, view: None });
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
                if let Some(backdrop) = &self.backdrop {
                    backdrop.hide();
                }
                if let Some(shadow) = &self.shadow {
                    shadow.hide();
                }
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
        let count = session.tasks.len();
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
        let position = session.tasks.iter().position(|t| t.hwnd.0 as isize == icon.hwnd);
        if let Some(i) = position {
            self.redraw_cards(&[i]);
        }
    }

    pub fn on_order(&mut self, order: Vec<isize>) {
        self.order = order;
        let Some(session) = &mut self.session else { return };
        let before: Vec<HWND> = session.tasks.iter().map(|t| t.hwnd).collect();
        let selected = session.selected_window();
        sort(&mut session.tasks, &self.order);
        if session.tasks.iter().map(|t| t.hwnd).eq(before) {
            return;
        }
        session.selected = session.tasks.iter().position(|t| Some(t.hwnd) == selected).unwrap_or(0);
        self.arrange();
        self.redraw();
    }

    pub fn repaint(&self) {
        if let Some(view) = self.session.as_ref().and_then(|s| s.view.as_ref()) {
            let all = Rect { x: 0.0, y: 0.0, w: view.layout.width, h: view.layout.height };
            self.renderer.present(self.hwnd, all);
        }
    }

    fn select(&mut self, index: usize) {
        let Some(session) = &mut self.session else { return };
        if index == session.selected || index >= session.tasks.len() {
            return;
        }
        session.selected = index;
        // The title can be wider than its card, so redraw everything.
        self.redraw();
    }

    fn close_window(&self, index: usize) {
        // The card goes away in `tick`, once the app has really closed: it may
        // ask to save first, or refuse.
        if let Some(task) = self.session.as_ref().and_then(|s| s.tasks.get(index)) {
            tasks::close(task.hwnd);
        }
    }

    fn tick(&mut self) {
        let Some(session) = &mut self.session else { return };
        // We can miss Alt being released, for example if the PC gets locked.
        if !session.sticky && !hook::is_down(VK_MENU) {
            hook::set_closed();
            return self.close();
        }
        if session.tasks.iter().all(|t| tasks::is_open(t.hwnd)) {
            return;
        }
        let selected = session.selected_window();
        session.tasks.retain(|t| tasks::is_open(t.hwnd));
        session.previews.retain(|&h, _| tasks::is_open(HWND(h as _)));
        // Keep the same window selected, or else the one that took its place.
        session.selected = (session.tasks.iter())
            .position(|t| Some(t.hwnd) == selected)
            .unwrap_or(session.selected.min(session.tasks.len().saturating_sub(1)));
        self.arrange();
        self.redraw();
    }

    fn show(&mut self) {
        let hwnd = self.hwnd;
        let Some(session) = &mut self.session else { return };
        if WINDOW_PREVIEWS {
            // On the backdrop, so that the panel can draw on top of them.
            let target = self.backdrop.as_ref().map_or(hwnd, Backdrop::hwnd);
            let preview = |t: &Task| Some((t.hwnd.0 as isize, Preview::new(target, t.hwnd)?));
            session.previews = session.tasks.iter().filter_map(preview).collect();
        }

        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut cursor) = (96, POINT::default());
        unsafe {
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let _ = GetMonitorInfoW(monitor, &mut info);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut 0);
            let _ = GetCursorPos(&mut cursor);
        }
        let metrics = Metrics::new(dpi as f32 / 96.0, WINDOW_PREVIEWS);
        let theme = Theme::current();
        let _ = set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL(theme.dark as i32));
        if let Some(backdrop) = &self.backdrop {
            backdrop.set_tint(theme.tint);
        }
        let layout = Layout::default();
        session.view = Some(View { work: info.rcWork, metrics, theme, layout, mouse: None, cursor });

        let icon_size = metrics.icon as u32;
        let open: Vec<isize> = session.tasks.iter().map(|t| t.hwnd.0 as isize).collect();
        self.renderer.retain_icons(|h| open.contains(&h));
        let missing: Vec<isize> = open.into_iter().filter(|&h| !self.renderer.has_icon(h, icon_size)).collect();
        if !missing.is_empty() {
            icons::load(missing, icon_size, hwnd);
        }

        // Stay invisible until the first frame is drawn, so that the panel,
        // its background and its shadow all appear at once.
        self.cloak(true);
        self.arrange();
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        self.redraw();
        self.cloak(false);
        hook::watch_mouse(true);
    }

    fn cloak(&self, on: bool) {
        let backdrop = self.backdrop.as_ref().map(Backdrop::hwnd);
        let shadow = self.shadow.as_ref().map(Shadow::hwnd);
        for hwnd in [shadow, backdrop, Some(self.hwnd)].into_iter().flatten() {
            let _ = set_attribute(hwnd, DWMWA_CLOAK, &BOOL(on as i32));
        }
    }

    /// Fits the panel to its cards.
    fn arrange(&mut self) {
        let Some(session) = &mut self.session else { return };
        let Some(view) = &mut session.view else { return };
        let RECT { left, top, right, bottom } = view.work;
        let (work_w, work_h) = ((right - left) as f32, (bottom - top) as f32);
        // Icons are square. A minimised window gets the shape of most windows.
        let other = if WINDOW_PREVIEWS { 1.6 } else { 1.0 };
        let aspect = |t: &Task| session.previews.get(&(t.hwnd.0 as isize)).map_or(other, |p| p.aspect);
        let aspects: Vec<f32> = session.tasks.iter().map(aspect).collect();
        view.layout = Layout::new(&aspects, work_w * 0.92, work_h * 0.88, &view.metrics);
        let (w, h) = (view.layout.width as i32, view.layout.height as i32);
        let (x, y) = (left + (right - left - w) / 2, top + (bottom - top - h) / 2);
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_NOREDRAW);
        }
        for (task, &card) in session.tasks.iter().zip(&view.layout.cards) {
            if let Some(preview) = session.previews.get(&(task.hwnd.0 as isize)) {
                preview.place(view.metrics.content_area(card).fit(preview.aspect));
            }
        }
        let at = Rect { x: x as f32, y: y as f32, w: w as f32, h: h as f32 };
        let mut lowest = self.hwnd;
        if let Some(backdrop) = &self.backdrop {
            backdrop.place(self.hwnd, at, &view.metrics);
            lowest = backdrop.hwnd();
        }
        if let Some(shadow) = &self.shadow {
            let _ = shadow.place(lowest, at, &view.metrics);
        }
        let _ = self.renderer.resize(w, h);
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
        let cards = session.tasks.iter().map(|t| {
            let hwnd = t.hwnd.0 as isize;
            CardView { hwnd, title: &t.title, preview: session.previews.get(&hwnd).map(|p| p.aspect) }
        });
        let scene = Scene {
            layout: &view.layout,
            metrics: &view.metrics,
            theme: &view.theme,
            opaque: self.backdrop.is_none(),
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
        self.tasks.get(self.selected).map(|t| t.hwnd)
    }
}

/// Windows that are not in `order` go last and stay most recent first.
fn sort(tasks: &mut [Task], order: &[isize]) {
    tasks.sort_by_key(|t| order.iter().position(|&h| h == t.hwnd.0 as isize).unwrap_or(usize::MAX));
}

fn set_attribute<T>(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: &T) -> Result<()> {
    unsafe { DwmSetWindowAttribute(hwnd, attribute, value as *const T as *const c_void, size_of::<T>() as u32) }
}
