//! Which processes own real windows, and which of those have stopped responding.
use crate::util::*;
use std::collections::HashMap;
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone)]
pub struct WinInfo {
    pub title: String,
    pub hung: bool,
}

/// One entry per process with a visible top-level window. Never blocks on a hung window: titles come
/// from the kernel's cached copy.
pub fn scan() -> HashMap<u32, WinInfo> {
    let mut map: HashMap<u32, WinInfo> = HashMap::new();
    unsafe { EnumWindows(Some(top), &mut map as *mut _ as LPARAM) };
    map
}

unsafe extern "system" fn top(h: HWND, l: LPARAM) -> BOOL {
    let map = &mut *(l as *mut HashMap<u32, WinInfo>);
    if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() || GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0 {
        return 1;
    }
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4);
    let mut b = [0u16; 256];
    let n = GetWindowTextW(h, b.as_mut_ptr(), 256);
    if cloaked != 0 || n == 0 {
        return 1;
    }
    let title = from_w(&b);
    if title == "Program Manager" {
        return 1;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    let mut c = [0u16; 64];
    GetClassNameW(h, c.as_mut_ptr(), 64);
    if from_w(&c) == "ApplicationFrameWindow" {
        // Store apps live inside a frame owned by another process. Credit the app itself.
        let mut find = (pid, 0u32);
        EnumChildWindows(h, Some(child), &mut find as *mut _ as LPARAM);
        if find.1 != 0 {
            pid = find.1;
        }
    }
    let hung = IsHungAppWindow(h) != 0;
    map.entry(pid).and_modify(|w| w.hung |= hung).or_insert(WinInfo { title, hung });
    1
}

unsafe extern "system" fn child(h: HWND, l: LPARAM) -> BOOL {
    let f = &mut *(l as *mut (u32, u32));
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    if pid != f.0 {
        f.1 = pid;
        return 0;
    }
    1
}
