//! The notification-area icon and its menu.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = WM_APP + 30;

#[derive(Clone, Copy, PartialEq)]
pub enum Command {
    ToggleAutostart = 1,
    Elevate = 2,
    Quit = 3,
}

pub fn add(hwnd: HWND) {
    let mut data = data(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    for (to, from) in data.szTip.iter_mut().zip("win-tab".encode_utf16()) {
        *to = from;
    }
    unsafe {
        // winresource gives the program icon resource ID 1.
        let module = GetModuleHandleW(None).unwrap_or_default();
        data.hIcon = LoadIconW(Some(module.into()), PCWSTR(1 as _)).unwrap_or_default();
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

pub fn remove(hwnd: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
    }
}

/// Shows the menu and waits for a choice.
pub fn menu(hwnd: HWND, autostart: bool, elevated: bool) -> Option<Command> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let check = if autostart { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, check, Command::ToggleAutostart as usize, w!("Start at login"));
        if elevated {
            let _ = AppendMenuW(menu, MF_GRAYED, 0, w!("Running as administrator"));
        } else {
            let _ = AppendMenuW(menu, MF_STRING, Command::Elevate as usize, w!("Restart as administrator"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, Command::Quit as usize, w!("Quit"));

        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // The menu only closes on an outside click if we are in the foreground.
        let _ = SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        [Command::ToggleAutostart, Command::Elevate, Command::Quit].into_iter().find(|&c| c as i32 == choice.0)
    }
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}
