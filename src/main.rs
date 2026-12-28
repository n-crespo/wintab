#![windows_subsystem = "windows"]

mod autostart;
mod backdrop;
mod config;
mod glazewm;
mod hook;
mod icons;
mod layout;
mod overlay;
mod preview;
mod render;
mod shadow;
mod tasks;
mod theme;
mod tray;

use std::cell::{OnceCell, RefCell};

use windows::core::{w, Owned, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::System::Threading::{CreateMutexW, OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_TAB};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

use overlay::Overlay;

const CLASS: PCWSTR = w!("wintab");

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
    /// Sent by Explorer when it restarts and has forgotten our tray icon.
    static TASKBAR_CREATED: OnceCell<u32> = const { OnceCell::new() };
}

fn main() -> Result<()> {
    let flag = |name| std::env::args().any(|a| a == name);
    unsafe {
        if flag("--quit") {
            return quit();
        }
        if flag("--no-autostart") {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            return autostart::set(false);
        }

        // Only one instance may run. After "Restart as administrator", wait
        // for the old one to leave. An error means an elevated one is running.
        let Ok(mutex) = CreateMutexW(None, false, w!("wintab-instance")) else { return Ok(()) };
        let wait = if flag("--wait") { 5000 } else { 0 };
        if WaitForSingleObject(mutex, wait) == WAIT_TIMEOUT {
            return Ok(());
        }
        run()
    }
}

/// Stops the running copy and waits for it to exit, so that its file can be
/// replaced. Fails if that copy is elevated and we are not.
unsafe fn quit() -> Result<()> {
    let Ok(running) = FindWindowW(CLASS, None) else { return Ok(()) };
    let mut id = 0;
    GetWindowThreadProcessId(running, Some(&mut id));
    let process = Owned::new(OpenProcess(PROCESS_SYNCHRONIZE, false, id)?);
    PostMessageW(Some(running), WM_CLOSE, WPARAM(0), LPARAM(0))?;
    match WaitForSingleObject(*process, 5000) {
        WAIT_OBJECT_0 => Ok(()),
        _ => Err(ERROR_TIMEOUT.into()),
    }
}

unsafe fn run() -> Result<()> {
    // Multithreaded, so that COM calls never dispatch window messages while
    // the overlay is borrowed.
    CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    let instance = GetModuleHandleW(None)?.into();
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        lpszClassName: CLASS,
        ..Default::default()
    });
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        CLASS,
        w!("wintab"),
        WS_POPUP,
        0, 0, 0, 0,
        None, None, Some(instance), None,
    )?;

    let overlay = Overlay::new(hwnd)?;
    OVERLAY.with(|o| *o.borrow_mut() = Some(overlay));
    let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
    TASKBAR_CREATED.with(|t| t.set(taskbar_created)).ok();
    // Explorer is not elevated, so let its message through if we are.
    let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
    let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
    SetWinEventHook(
        EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND,
        None, Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT,
    );
    tray::add(hwnd);
    hook::start(hwnd);

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        DispatchMessageW(&msg);
    }
    // Release previews and COM objects before the thread goes away.
    OVERLAY.with(|o| o.borrow_mut().take());
    Ok(())
}

/// Runs `f` unless we are already inside the overlay, which happens when one
/// of its own calls sends a message straight back to our window.
fn with_overlay(f: impl FnOnce(&mut Overlay)) {
    OVERLAY.with(|o| {
        if let Ok(mut guard) = o.try_borrow_mut() {
            if let Some(overlay) = guard.as_mut() {
                f(overlay);
            }
        }
    });
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    if !hwnd.is_invalid() {
        with_overlay(|o| o.on_foreground(hwnd));
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let (x, y) = (lparam.0 as i16 as f32, (lparam.0 >> 16) as i16 as f32);
    match msg {
        hook::WM_OPEN => with_overlay(|o| o.open(wparam.0 == 1, lparam.0 == 1)),
        hook::WM_KEY => with_overlay(|o| {
            let has = |flag| lparam.0 & flag != 0;
            o.on_key(VIRTUAL_KEY(wparam.0 as u16), has(hook::KEY_SHIFT), has(hook::KEY_REPEAT));
        }),
        hook::WM_COMMIT => with_overlay(|o| o.commit()),
        hook::WM_CANCEL => with_overlay(|o| o.close()),
        icons::WM_ICON => {
            let icon = Box::from_raw(lparam.0 as *mut icons::Icon);
            with_overlay(|o| o.on_icon(*icon));
        }
        glazewm::WM_ORDER => {
            let order = Box::from_raw(lparam.0 as *mut Vec<isize>);
            with_overlay(|o| o.on_order(*order));
        }
        WM_TIMER => with_overlay(|o| o.on_timer(wparam.0)),
        WM_MOUSEMOVE => with_overlay(|o| o.on_mouse_move(x, y)),
        WM_MOUSELEAVE => with_overlay(|o| o.on_mouse_leave()),
        WM_LBUTTONUP => with_overlay(|o| o.on_click(x, y, false)),
        WM_MBUTTONUP => with_overlay(|o| o.on_click(x, y, true)),
        WM_MOUSEWHEEL => {
            let up = (wparam.0 >> 16) as i16 > 0;
            with_overlay(|o| o.on_key(VK_TAB, up, false));
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            with_overlay(|o| o.repaint());
            let _ = ValidateRect(Some(hwnd), None);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_WTSSESSION_CHANGE | WM_POWERBROADCAST => {
            let back = match msg {
                WM_POWERBROADCAST => wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC,
                _ => wparam.0 as u32 == WTS_SESSION_UNLOCK,
            };
            if back {
                hook::reinstall();
            }
            return LRESULT(1);
        }
        tray::WM_TRAY => {
            if matches!(lparam.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) {
                on_tray(hwnd);
            }
        }
        WM_DESTROY => {
            tray::remove(hwnd);
            PostQuitMessage(0);
        }
        _ if TASKBAR_CREATED.with(|t| t.get() == Some(&msg)) => tray::add(hwnd),
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

unsafe fn on_tray(hwnd: HWND) {
    let enabled = autostart::is_enabled();
    match tray::menu(hwnd, enabled, autostart::is_elevated()) {
        Some(tray::Command::ToggleAutostart) => {
            if let Err(error) = autostart::set(!enabled) {
                let text = HSTRING::from(format!("Could not change the startup setting.\n\n{}", error.message()));
                MessageBoxW(Some(hwnd), &text, w!("wintab"), MB_ICONWARNING);
            }
        }
        Some(tray::Command::Elevate) => {
            let Ok(exe) = std::env::current_exe() else { return };
            let started = ShellExecuteW(None, w!("runas"), &HSTRING::from(exe.as_path()), w!("--wait"), None, SW_SHOWNORMAL);
            // Values up to 32 are errors, including a declined UAC prompt.
            if started.0 as usize > 32 {
                let _ = DestroyWindow(hwnd);
            }
        }
        Some(tray::Command::Quit) => {
            let _ = DestroyWindow(hwnd);
        }
        None => {}
    }
}
