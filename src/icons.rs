//! Loads window icons on a short-lived thread. Asking another app or the shell
//! for an icon can be slow, so the overlay never waits for it.

use windows::core::{Interface, Owned, HSTRING, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::HPALETTE;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::tasks;

/// lParam: a leaked `Box<Icon>` that the receiver must reclaim.
pub const WM_ICON: u32 = WM_APP + 20;

/// Square, premultiplied BGRA.
pub struct Icon {
    pub hwnd: isize,
    pub size: u32,
    pub pixels: Vec<u8>,
}

pub fn load(windows: Vec<isize>, size: u32, ui: HWND) {
    let ui = ui.0 as isize;
    std::thread::spawn(move || unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return;
        }
        if let Ok(wic) = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) {
            for hwnd in windows {
                let Some(pixels) = find(&wic, HWND(hwnd as _), size) else { continue };
                let icon = Box::into_raw(Box::new(Icon { hwnd, size, pixels }));
                if PostMessageW(Some(HWND(ui as _)), WM_ICON, WPARAM(0), LPARAM(icon as isize)).is_err() {
                    drop(Box::from_raw(icon));
                }
            }
        }
        CoUninitialize();
    });
}

unsafe fn find(wic: &IWICImagingFactory, hwnd: HWND, size: u32) -> Option<Vec<u8>> {
    // Store apps share one host process, so their icon comes from the app ID.
    if tasks::class_name(hwnd) == "ApplicationFrameWindow" {
        let id = app_id(hwnd)?;
        return shell_icon(wic, &format!("shell:AppsFolder\\{id}"), size);
    }
    let own = window_icon(hwnd).and_then(|icon| wic.CreateBitmapFromHICON(icon).ok());
    let mut width = 0;
    if let Some(bitmap) = &own {
        let _ = bitmap.GetSize(&mut width, &mut 0);
    }
    // Windows rarely provide a large icon. The app's Start Menu entry or
    // program file does. A window with an app ID may be a web app, whose
    // program file is the browser, so that one is not used then.
    let sharp = match (width < size, app_id(hwnd)) {
        (false, _) => None,
        (true, Some(id)) => shell_icon(wic, &format!("shell:AppsFolder\\{id}"), size),
        (true, None) => tasks::exe_path(hwnd).and_then(|exe| shell_icon(wic, &exe, size)),
    };
    sharp
        .or_else(|| to_pixels(wic, &own?, size))
        .or_else(|| shell_icon(wic, &tasks::exe_path(hwnd)?, size))
}

/// The icon belongs to the other window, so it must not be destroyed.
unsafe fn window_icon(hwnd: HWND) -> Option<HICON> {
    let ask = |kind: u32| {
        let mut result = 0usize;
        SendMessageTimeoutW(
            hwnd, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, 50, Some(&mut result),
        );
        result
    };
    [
        ask(ICON_BIG),
        GetClassLongPtrW(hwnd, GCLP_HICON),
        ask(ICON_SMALL2),
        GetClassLongPtrW(hwnd, GCLP_HICONSM),
    ]
    .into_iter()
    .find(|&h| h != 0)
    .map(|h| HICON(h as _))
}

unsafe fn app_id(hwnd: HWND) -> Option<String> {
    let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
    let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
    let text: PWSTR = PropVariantToStringAlloc(&value).ok()?;
    let id = text.to_string().ok();
    CoTaskMemFree(Some(text.0 as _));
    id.filter(|s| !s.is_empty())
}

unsafe fn shell_icon(wic: &IWICImagingFactory, name: &str, size: u32) -> Option<Vec<u8>> {
    let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(name), None).ok()?;
    let side = size as i32;
    let bitmap = Owned::new(item.GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?);
    let bitmap = wic.CreateBitmapFromHBITMAP(*bitmap, HPALETTE::default(), WICBitmapUseAlpha).ok()?;
    to_pixels(wic, &bitmap, size)
}

unsafe fn to_pixels(wic: &IWICImagingFactory, bitmap: &IWICBitmap, size: u32) -> Option<Vec<u8>> {
    // Premultiply before scaling, or transparent edges pick up a dark fringe.
    let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &bitmap.cast::<IWICBitmapSource>().ok()?).ok()?;
    let scaler = wic.CreateBitmapScaler().ok()?;
    scaler.Initialize(&source, size, size, WICBitmapInterpolationModeFant).ok()?;
    let mut pixels = vec![0; (size * size * 4) as usize];
    scaler.CopyPixels(std::ptr::null(), size * 4, &mut pixels).ok()?;
    Some(pixels)
}
