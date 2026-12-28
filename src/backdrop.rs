//! The blurred, rounded background and its shadow, in its own window right behind the panel.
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
use windows::UI::Composition::{
    CompositionColorBrush, CompositionDropShadowSourcePolicy, Compositor, ContainerVisual, DropShadow, SpriteVisual,
    Visual,
};
use windows_numerics::{Vector2, Vector3};

use crate::layout::{Metrics, Rect};

pub struct Backdrop {
    hwnd: HWND,
    compositor: Compositor,
    /// The blur and its tint.
    panel: ContainerVisual,
    /// Same shape as the panel and hidden behind it. Only its shadow shows.
    caster: SpriteVisual,
    shadow: DropShadow,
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
                // Layered and transparent lets clicks on the shadow through.
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                class, None, WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None,
            )?;
            let on = BOOL(1);
            DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, size_of::<BOOL>() as u32)?;

            let root = compositor.CreateContainerVisual()?;
            root.SetRelativeSizeAdjustment(FILL)?;

            let shadow = compositor.CreateDropShadow()?;
            shadow.SetColor(BLACK)?;
            shadow.SetOpacity(0.45)?;
            // Follow the rounded shape, not the bounds of the layer.
            shadow.SetSourcePolicy(CompositionDropShadowSourcePolicy::InheritFromVisualContent)?;
            let caster = compositor.CreateSpriteVisual()?;
            caster.SetBrush(&compositor.CreateColorBrushWithColor(BLACK)?)?;
            let shadowed = compositor.CreateLayerVisual()?;
            shadowed.SetRelativeSizeAdjustment(FILL)?;
            shadowed.SetShadow(&shadow)?;
            shadowed.Children()?.InsertAtTop(&caster)?;
            root.Children()?.InsertAtTop(&shadowed)?;

            let panel = compositor.CreateContainerVisual()?;
            root.Children()?.InsertAtTop(&panel)?;
            let blur = compositor.CreateHostBackdropBrush()?;
            let tint = compositor.CreateColorBrushWithColor(Color::default())?;
            let layer = |visual: &SpriteVisual| {
                visual.SetRelativeSizeAdjustment(FILL)?;
                panel.Children()?.InsertAtTop(visual)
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
            Ok(Self { hwnd, compositor, panel, caster, shadow, tint, _target: target, _queue: queue })
        }
    }

    pub fn set_tint(&self, tint: Color) {
        let _ = self.tint.SetColor(tint);
    }

    /// Shows the backdrop right behind `panel`, which covers `at`.
    pub fn place(&self, panel: HWND, at: Rect, metrics: &Metrics) {
        // Room around the panel for the shadow.
        let margin = (64.0 * metrics.scale).round();
        let _ = self.shape(margin, Vector2 { x: at.w, y: at.h }, metrics);
        let (x, y) = ((at.x - margin) as i32, (at.y - margin) as i32);
        let (w, h) = ((at.w + 2.0 * margin) as i32, (at.h + 2.0 * margin) as i32);
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(panel), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    fn shape(&self, margin: f32, size: Vector2, metrics: &Metrics) -> Result<()> {
        let (scale, radius) = (metrics.scale, metrics.panel_radius());
        let r = Vector2 { x: radius, y: radius };
        let clip = self.compositor.CreateRectangleClipWithSidesAndRadius(0.0, 0.0, size.x, size.y, r, r, r, r)?;
        for visual in [self.panel.cast::<Visual>()?, self.caster.cast()?] {
            visual.SetOffset(Vector3 { x: margin, y: margin, z: 0.0 })?;
            visual.SetSize(size)?;
            visual.SetClip(&clip)?;
        }
        self.shadow.SetBlurRadius(40.0 * scale)?;
        self.shadow.SetOffset(Vector3 { x: 0.0, y: 12.0 * scale, z: 0.0 })
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

const BLACK: Color = Color { A: 255, R: 0, G: 0, B: 0 };
const FILL: Vector2 = Vector2 { x: 1.0, y: 1.0 };

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
