//! Global input hooks. They run on their own high-priority thread and only
//! post messages to the UI thread, so typing never waits for our drawing.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU8, Ordering::SeqCst};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// wParam: 1 to start from the end of the list. lParam: 1 to stay open.
pub const WM_OPEN: u32 = WM_APP;
/// wParam: virtual key. lParam: `KEY_SHIFT` and `KEY_REPEAT` flags.
pub const WM_KEY: u32 = WM_APP + 1;
pub const KEY_SHIFT: isize = 1;
/// The key is being held down, rather than pressed again.
pub const KEY_REPEAT: isize = 2;
pub const WM_COMMIT: u32 = WM_APP + 2;
pub const WM_CANCEL: u32 = WM_APP + 3;

const WM_REINSTALL: u32 = WM_APP + 10;
const WM_WATCH_MOUSE: u32 = WM_APP + 11;

const CLOSED: u8 = 0;
/// Open until Alt is released.
const HELD: u8 = 1;
/// Open until the user picks or cancels (Ctrl+Alt+Tab).
const STICKY: u8 = 2;

/// Marks our own injected input.
const TAG: usize = 0x5754_4142;
/// An unassigned virtual key, so pressing it does nothing in any app.
const VK_NOTHING: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

static STATE: AtomicU8 = AtomicU8::new(CLOSED);
static UI: AtomicIsize = AtomicIsize::new(0);
static THREAD: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Keys whose press we swallowed; their release must be swallowed too.
    static SWALLOWED: RefCell<[bool; 256]> = const { RefCell::new([false; 256]) };
}

pub fn start(ui: HWND) {
    UI.store(ui.0 as isize, SeqCst);
    std::thread::spawn(|| unsafe { run() });
}

/// Windows can silently drop a hook across sleep or lock, so callers
/// reinstall it when the session comes back.
pub fn reinstall() {
    notify(WM_REINSTALL, 0);
}

/// Tells the hook that the overlay closed for a reason it did not see.
pub fn set_closed() {
    STATE.store(CLOSED, SeqCst);
}

/// Watches for clicks outside the overlay, only while it is on screen.
pub fn watch_mouse(on: bool) {
    notify(WM_WATCH_MOUSE, on as usize);
}

pub fn is_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// Presses a key that does nothing. This stops a lone Alt from opening the
/// focused app's menu, and gives us the right to change the foreground window.
pub fn press_nothing() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VK_NOTHING, dwFlags: flags, dwExtraInfo: TAG, ..Default::default() },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

fn notify(msg: u32, wparam: usize) {
    unsafe {
        let _ = PostThreadMessageW(THREAD.load(SeqCst), msg, WPARAM(wparam), LPARAM(0));
    }
}

fn post(msg: u32, wparam: usize, lparam: isize) {
    unsafe {
        let _ = PostMessageW(Some(ui()), msg, WPARAM(wparam), LPARAM(lparam));
    }
}

fn ui() -> HWND {
    HWND(UI.load(SeqCst) as _)
}

unsafe fn run() {
    THREAD.store(GetCurrentThreadId(), SeqCst);
    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);

    let install = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0);
    let mut keyboard = install().ok();
    if keyboard.is_none() {
        // Without the hook we can do nothing useful.
        post(WM_CLOSE, 0, 0);
        return;
    }
    let mut mouse: Option<HHOOK> = None;

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        match msg.message {
            WM_REINSTALL => {
                if let Some(old) = keyboard.take() {
                    let _ = UnhookWindowsHookEx(old);
                }
                keyboard = install().ok();
                SWALLOWED.with_borrow_mut(|s| s.fill(false));
            }
            WM_WATCH_MOUSE => {
                if let Some(old) = mouse.take() {
                    let _ = UnhookWindowsHookEx(old);
                }
                if msg.wParam.0 == 1 {
                    mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), None, 0).ok();
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && handle(&*(lparam.0 as *const KBDLLHOOKSTRUCT)) {
        return LRESULT(1);
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let pressed = matches!(wparam.0 as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN);
    if code == HC_ACTION as i32 && pressed && STATE.load(SeqCst) != CLOSED {
        let POINT { x, y } = (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
        let mut r = RECT::default();
        let _ = GetWindowRect(ui(), &mut r);
        if x < r.left || x >= r.right || y < r.top || y >= r.bottom {
            finish(WM_CANCEL);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn finish(msg: u32) {
    STATE.store(CLOSED, SeqCst);
    post(msg, 0, 0);
}

/// Returns true to hide the key from everything else.
fn handle(key: &KBDLLHOOKSTRUCT) -> bool {
    if key.dwExtraInfo == TAG {
        return false;
    }
    let vk = VIRTUAL_KEY(key.vkCode as u16);
    let slot = (key.vkCode & 0xFF) as usize;
    let state = STATE.load(SeqCst);

    if key.flags.contains(LLKHF_UP) {
        if state == HELD && is_alt(vk) {
            finish(WM_COMMIT);
        }
        return SWALLOWED.with_borrow_mut(|s| std::mem::take(&mut s[slot]));
    }

    // A press with no release since the last one we swallowed is a repeat.
    let repeat = SWALLOWED.with_borrow(|s| s[slot]);
    let swallow = if state == CLOSED { try_open(vk) } else { on_open_key(vk, state, repeat) };
    SWALLOWED.with_borrow_mut(|s| s[slot] = swallow);
    swallow
}

fn try_open(vk: VIRTUAL_KEY) -> bool {
    // Not LLKHF_ALTDOWN: Windows leaves it unset while Ctrl is also down.
    if vk != VK_TAB || !is_down(VK_MENU) || is_down(VK_LWIN) || is_down(VK_RWIN) {
        return false;
    }
    let sticky = is_down(VK_CONTROL);
    STATE.store(if sticky { STICKY } else { HELD }, SeqCst);
    press_nothing();
    post(WM_OPEN, is_down(VK_SHIFT) as usize, sticky as isize);
    true
}

fn on_open_key(vk: VIRTUAL_KEY, state: u8, repeat: bool) -> bool {
    if is_alt(vk) {
        if state == STICKY {
            press_nothing();
        }
        return false;
    }
    if is_passthrough(vk) {
        return false;
    }
    // Alt was released where we could not see it, such as on the lock screen.
    if state == HELD && !is_down(VK_MENU) {
        finish(WM_CANCEL);
        return false;
    }
    match vk {
        VK_ESCAPE => finish(WM_CANCEL),
        VK_RETURN => finish(WM_COMMIT),
        _ => {
            let shift = if is_down(VK_SHIFT) { KEY_SHIFT } else { 0 };
            let repeat = if repeat { KEY_REPEAT } else { 0 };
            post(WM_KEY, vk.0 as usize, shift | repeat);
        }
    }
    true
}

fn is_alt(vk: VIRTUAL_KEY) -> bool {
    matches!(vk, VK_MENU | VK_LMENU | VK_RMENU)
}

/// Modifiers, media keys and Print Screen keep working while we are open, and
/// so does the dummy key, which AutoHotkey sends for the same reason we do.
fn is_passthrough(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL
            | VK_LWIN | VK_RWIN | VK_CAPITAL | VK_SNAPSHOT | VK_NOTHING
    ) || (VK_BROWSER_BACK.0..=VK_LAUNCH_APP2.0).contains(&vk.0)
}
