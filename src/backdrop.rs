//! The blurred, rounded background, in its own window right behind the panel.
//! The simpler DWM backdrops only come with 8 pixel corners. DWM does all the
//! drawing here too, so this needs no GPU device in our process.

use windows::core::{w, Interface, Result, BOOL};
use windows::System::DispatcherQueueController;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionColorBrush, Compositor, ContainerVisual, SpriteVisual};
use windows_numerics::Vector2;

use crate::layout::{Metrics, Rect};

pub struct Backdrop {
    hwnd: HWND,
    compositor: Compositor,
    root: ContainerVisual,
    tint: CompositionColorBrush,
    _target: DesktopWindowTarget,
    _queue: DispatcherQueueController,
}

impl Backdrop {
    pub fn new() -> Result<Self> {
        unsafe {
            // The compositor sends its changes from this thread's message loop.
            let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })?;
            let compositor = Compositor::new()?;

            let instance = GetModuleHandleW(None)?.into();
            let class = w!("wintab-backdrop");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class, None, WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None,
            )?;
            let on = BOOL(1);
            DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, size_of::<BOOL>() as u32)?;

            let root = compositor.CreateContainerVisual()?;
            root.SetRelativeSizeAdjustment(FILL)?;
            let blur = compositor.CreateHostBackdropBrush()?;
            let tint = compositor.CreateColorBrushWithColor(Color::default())?;
            let layer = |visual: &SpriteVisual| {
                visual.SetRelativeSizeAdjustment(FILL)?;
                root.Children()?.InsertAtTop(visual)
            };
            let visual = compositor.CreateSpriteVisual()?;
            visual.SetBrush(&blur)?;
            layer(&visual)?;
            let visual = compositor.CreateSpriteVisual()?;
            visual.SetBrush(&tint)?;
            layer(&visual)?;

            let interop: ICompositorDesktopInterop = compositor.cast()?;
            let target = interop.CreateDesktopWindowTarget(hwnd, false)?;
            target.SetRoot(&root)?;
            Ok(Self { hwnd, compositor, root, tint, _target: target, _queue: queue })
        }
    }

    pub fn set_tint(&self, tint: Color) {
        let _ = self.tint.SetColor(tint);
    }

    /// Shows the backdrop right behind `panel`, which covers `at`.
    pub fn place(&self, panel: HWND, at: Rect, metrics: &Metrics) {
        let radius = metrics.panel_radius();
        let r = Vector2 { x: radius, y: radius };
        if let Ok(clip) = self.compositor.CreateRectangleClipWithSidesAndRadius(0.0, 0.0, at.w, at.h, r, r, r, r) {
            let _ = self.root.SetClip(&clip);
        }
        let (x, y, w, h) = (at.x as i32, at.y as i32, at.w as i32, at.h as i32);
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(panel), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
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

const FILL: Vector2 = Vector2 { x: 1.0, y: 1.0 };

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
