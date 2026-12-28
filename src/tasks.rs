//! Finds the windows a user would expect in Alt+Tab, and switches to them.

use std::ffi::c_void;

use windows::core::{Owned, BOOL, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWM_CLOAKED_APP,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::hook;

pub struct Task {
    pub hwnd: HWND,
    pub title: String,
    /// Lowercase title and program name, for filtering.
    haystack: String,
}

impl Task {
    pub fn matches(&self, query: &str) -> bool {
        query.to_lowercase().split_whitespace().all(|term| self.haystack.contains(term))
    }
}

/// Lists windows, most recently used first.
pub struct Tasks {
    desktops: Option<IVirtualDesktopManager>,
    recent: Vec<isize>,
}

impl Tasks {
    pub fn new() -> Self {
        let desktops = unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) };
        Self { desktops: desktops.ok(), recent: Vec::new() }
    }

    /// Records that `hwnd` came to the foreground. Z-order alone is a poor
    /// guide: topmost windows and tiling window managers both distort it.
    pub fn touch(&mut self, hwnd: HWND) {
        let owner = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
        for h in [owner.0 as isize, hwnd.0 as isize] {
            self.recent.retain(|&r| r != h);
            self.recent.insert(0, h);
        }
        // Forget closed windows now and then, so the list cannot grow forever.
        if self.recent.len() > 256 {
            self.recent.retain(|&h| unsafe { IsWindow(Some(HWND(h as _))).as_bool() });
        }
    }

    pub fn list(&mut self) -> Vec<Task> {
        self.touch(unsafe { GetForegroundWindow() });
        let mut all: Vec<HWND> = Vec::with_capacity(256);
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
        }
        let mut found: Vec<HWND> = all.into_iter().filter(|&h| self.is_task(h)).collect();
        // Stable sort: windows never focused since we started keep their Z-order.
        found.sort_by_key(|h| {
            self.recent.iter().position(|&r| r == h.0 as isize).unwrap_or(usize::MAX)
        });
        found.into_iter().map(describe).collect()
    }

    fn is_task(&self, hwnd: HWND) -> bool {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
                return false;
            }
            let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
            if ex.contains(WS_EX_TOOLWINDOW) {
                return false;
            }
            if !ex.contains(WS_EX_APPWINDOW) {
                let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| IsWindowVisible(o).as_bool());
                if owned || ex.contains(WS_EX_NOACTIVATE) {
                    return false;
                }
            }
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            if r.right <= r.left || r.bottom <= r.top {
                return false;
            }
            let class = class_name(hwnd);
            if class == "Progman" || class == "Windows.UI.Core.CoreWindow" {
                return false;
            }
            let cloaked = cloak_state(hwnd);
            if cloaked & DWM_CLOAKED_APP != 0 {
                return false;
            }
            // The shell cloaks windows on other virtual desktops, but tiling
            // window managers cloak the same way to hide their workspaces.
            // Those windows are still on the current desktop, so keep them.
            // An empty UWP frame is cloaked too, and is not a real window.
            cloaked == 0
                || (self.on_current_desktop(hwnd)
                    && (class != "ApplicationFrameWindow" || has_core_window(hwnd)))
        }
    }

    fn on_current_desktop(&self, hwnd: HWND) -> bool {
        let Some(desktops) = &self.desktops else { return false };
        unsafe { desktops.IsWindowOnCurrentVirtualDesktop(hwnd).is_ok_and(|b| b.as_bool()) }
    }
}

pub fn is_open(hwnd: HWND) -> bool {
    unsafe { IsWindow(Some(hwnd)).as_bool() && IsWindowVisible(hwnd).as_bool() }
}

pub fn activate(hwnd: HWND) {
    unsafe {
        // If a dialog is blocking the window, go to the dialog.
        let popup = GetLastActivePopup(hwnd);
        let target = if IsWindowVisible(popup).as_bool() { popup } else { hwnd };

        hook::press_nothing();
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        if !SetForegroundWindow(target).as_bool() {
            SwitchToThisWindow(target, true);
        }
    }
}

pub fn close(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
    }
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len as usize])
}

/// Full path of the program that owns the window.
pub fn exe_path(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(*process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn describe(hwnd: HWND) -> Task {
    // This reads a cached copy, so a hung window cannot block us.
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let title = String::from_utf16_lossy(&buf[..len as usize]);
    let exe = exe_path(hwnd).unwrap_or_default();
    let program = exe.rsplit('\\').next().unwrap_or_default().trim_end_matches(".exe");
    let haystack = format!("{title} {program}").to_lowercase();
    Task { hwnd, title, haystack }
}

fn cloak_state(hwnd: HWND) -> u32 {
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, 4);
    }
    cloaked
}

fn has_core_window(hwnd: HWND) -> bool {
    unsafe { FindWindowExW(Some(hwnd), None, windows::core::w!("Windows.UI.Core.CoreWindow"), None).is_ok() }
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    (*(lparam.0 as *mut Vec<HWND>)).push(hwnd);
    true.into()
}
