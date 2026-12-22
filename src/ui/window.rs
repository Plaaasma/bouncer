//! The Win32 side: window, tray icon, text boxes, menus and the message loop.
//!
//! Windows can call the window procedure again from inside many API calls. The app state therefore
//! lives in a RefCell and is only borrowed for pure state changes; anything that might re-enter is
//! queued as an [`Effect`] and runs after the borrow ends.
use super::gfx::Rc;
use super::*;
use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering::Relaxed};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const CLASS: &str = "BouncerTaskManager";
const TITLE: &str = "Bouncer";
pub const WM_SAMPLE: u32 = WM_APP + 1;
pub const WM_DONE: u32 = WM_APP + 2;
pub const WM_IMAGES: u32 = WM_APP + 3;
const WM_TRAY: u32 = WM_APP + 4;
/// Undocumented companion of WM_DROPFILES that must be let through for drag and drop to work.
const WM_COPYGLOBALDATA: u32 = 0x49;
/// Asks the running copy to exit. Only accepted from processes with equal or higher rights, because
/// it is never opened up in the message filter.
pub const WM_LEAVE: u32 = WM_APP + 5;
const TIMER_TOAST: usize = 1;

// WM_SUMMON's wParam.
pub const SUMMON: usize = 0;
pub const SUMMON_EMERGENCY: usize = 1;
pub const SUMMON_STARTUP: usize = 2;

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static ICON_PX: AtomicI32 = AtomicI32::new(16);
static CTRL_SEEN: AtomicBool = AtomicBool::new(false);
static HOTKEY: AtomicBool = AtomicBool::new(false);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static EDITS: RefCell<Edits> = const { RefCell::new(Edits { h: [null_mut(); 3], font: null_mut(), brush: null_mut(), color: 0, placed: [None; 3] }) };
}

struct Edits {
    h: [HWND; 3],
    font: HFONT,
    brush: HBRUSH,
    color: u32,
    placed: [Option<Rc>; 3],
}

fn main_hwnd() -> HWND {
    HWND_MAIN.load(Relaxed) as HWND
}

pub fn post(msg: u32) {
    unsafe { PostMessageW(main_hwnd(), msg, 0, 0) };
}
pub fn repaint() {
    unsafe { InvalidateRect(main_hwnd(), null(), 0) };
}
pub fn repaint_rc(r: Rc) {
    let r = RECT { left: r.x, top: r.y, right: r.r(), bottom: r.b() };
    unsafe { InvalidateRect(main_hwnd(), &r, 0) };
}
pub fn toast_timer() {
    unsafe { SetTimer(main_hwnd(), TIMER_TOAST, 4600, None) };
}
pub fn ctrl_down() -> bool {
    unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}
fn shift_down() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}
/// False when another program already owns Ctrl+Alt+Esc.
pub fn has_hotkey() -> bool {
    HOTKEY.load(Relaxed)
}
pub fn icon_size() -> i32 {
    ICON_PX.load(Relaxed)
}

/// Registered so other copies can wake this one, even from a lower privilege level.
pub fn summon_message() -> u32 {
    use std::sync::OnceLock;
    static M: OnceLock<u32> = OnceLock::new();
    *M.get_or_init(|| unsafe { RegisterWindowMessageW(w("BouncerTaskManager.Summon").as_ptr()) })
}
fn taskbar_message() -> u32 {
    use std::sync::OnceLock;
    static M: OnceLock<u32> = OnceLock::new();
    *M.get_or_init(|| unsafe { RegisterWindowMessageW(w("TaskbarCreated").as_ptr()) })
}

/// The already running copy, if any, given a check on its image path.
///
/// Anyone can make a window with our class name. Believing it would let malware keep this app from
/// opening, so the program behind the window is checked too.
fn find(ours: impl Fn(&str) -> bool) -> HWND {
    let class = w(CLASS);
    let mut h = null_mut();
    loop {
        h = unsafe { FindWindowExW(null_mut(), h, class.as_ptr(), null()) };
        if h.is_null() {
            return h;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        if crate::sys::nt::image_path_nt(pid).is_some_and(|p| ours(&p)) {
            return h;
        }
    }
}

/// A running copy of this same file.
pub fn existing() -> HWND {
    let me = crate::sys::nt::image_path_nt(unsafe { GetCurrentProcessId() }).unwrap_or_default();
    find(|p| p.eq_ignore_ascii_case(&me))
}

/// A running copy from anywhere, such as the download folder.
pub fn any_existing() -> HWND {
    let me = crate::sys::nt::image_path_nt(unsafe { GetCurrentProcessId() }).unwrap_or_default();
    // A download may have been renamed, so its own path counts as well as the usual name.
    find(|p| p.eq_ignore_ascii_case(&me) || crate::util::file_name(p).eq_ignore_ascii_case("bouncer.exe"))
}

/// Runs `f` on the app, then whatever effects it queued. Does nothing if the app is already in use
/// further up the stack.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let (r, effects) = APP.with(|a| {
        let mut a = a.try_borrow_mut().ok()?;
        let app = a.as_mut()?;
        let r = f(app);
        Some((r, std::mem::take(&mut app.effects)))
    })?;
    for e in effects {
        effect(e);
    }
    Some(r)
}

pub struct Start {
    pub hidden: bool,
    pub summon: usize,
    pub elevated: bool,
    pub installed: bool,
    pub welcome: bool,
}

pub fn run(start: Start) {
    unsafe {
        dark_menus();
        let inst = GetModuleHandleW(null());
        let class = w(CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hIcon: LoadIconW(inst, 1 as _),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            hIconSm: LoadImageW(inst, 1 as _, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), 0) as _,
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let h = CreateWindowExW(0, class.as_ptr(), w(TITLE).as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT, 1180, 760, null_mut(), null_mut(), inst, null());
        if h.is_null() {
            return;
        }
        HWND_MAIN.store(h as isize, Relaxed);
        let dpi = GetDpiForWindow(h) as i32;
        ICON_PX.store((16 * dpi + 48) / 96, Relaxed);
        // Lower-privileged processes may only wake us, tell us the taskbar restarted, or drop a file.
        for m in [summon_message(), taskbar_message(), WM_DROPFILES, WM_COPYGLOBALDATA] {
            ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, null_mut());
        }
        DragAcceptFiles(h, 1);
        // Ctrl+Shift+Esc makes Windows start a process, which can take seconds on a struggling PC or
        // fail outright. This one reaches the waiting copy directly.
        HOTKEY.store(RegisterHotKey(h, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_ESCAPE as u32) != 0, Relaxed);
        make_edits(h, dpi);

        let mut app = App::new(dpi, start.elevated, start.installed);
        let (rc, maximized, top) = (app.set.win, app.set.maximized, app.set.topmost);
        app.theme();
        if start.welcome {
            app.welcome();
        }
        let tray = start.installed || app.set.tray;
        APP.with(|a| *a.borrow_mut() = Some(app));
        with(|_| ());
        place(h, rc, dpi);
        if top {
            SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        if tray {
            tray_icon(true);
        }
        reserve_memory();
        if !start.hidden {
            show(if maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
            if start.summon != SUMMON {
                summon(start.summon);
            }
        }

        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if (m.message == WM_KEYDOWN || m.message == WM_SYSKEYDOWN) && intercept(&m) {
                continue;
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

/// Keys the app wants before a text box sees them. True when handled.
unsafe fn intercept(m: &MSG) -> bool {
    let from = EDITS.with(|e| e.borrow().h.iter().position(|h| *h == m.hwnd)).map(|i| [Edit::Search, Edit::Path, Edit::Run][i]);
    let vk = m.wParam as u16;
    if m.message == WM_SYSKEYDOWN {
        return false;
    }
    let (ctrl, shift) = (ctrl_down(), shift_down());
    if from.is_some() {
        // Leave ordinary editing keys alone.
        let ours =
            matches!(vk, VK_ESCAPE | VK_RETURN | VK_DOWN | VK_TAB | VK_F5 | VK_F8 | VK_PAUSE) || (ctrl && (matches!(vk, VK_F | VK_N) || (b'1' as u16..=b'7' as u16).contains(&vk)));
        if !ours {
            return false;
        }
    }
    with(|a| a.key(vk, ctrl, shift, from)).unwrap_or(false)
}

unsafe fn make_edits(parent: HWND, dpi: i32) {
    let font = CreateFontW(-((12 * dpi + 48) / 96), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, w("Segoe UI").as_ptr());
    EDITS.with(|e| {
        let mut e = e.borrow_mut();
        for i in 0..3 {
            if e.h[i].is_null() {
                e.h[i] = CreateWindowExW(0, w("EDIT").as_ptr(), null(), WS_CHILD | ES_AUTOHSCROLL as u32, 0, 0, 10, 10, parent, (100 + i) as _, GetModuleHandleW(null()), null());
                SendMessageW(e.h[i], EM_LIMITTEXT, 2000, 0);
            }
            SendMessageW(e.h[i], WM_SETFONT, font as usize, 1);
        }
        SendMessageW(e.h[0], EM_SETCUEBANNER, 1, w("Search").as_ptr() as isize);
        SendMessageW(e.h[1], EM_SETCUEBANNER, 1, w("C:\\path\\to\\a file or folder").as_ptr() as isize);
        SendMessageW(e.h[2], EM_SETCUEBANNER, 1, w("Program, folder, document or web address").as_ptr() as isize);
        if !e.font.is_null() {
            DeleteObject(e.font as _);
        }
        e.font = font;
        e.placed = [None; 3];
    });
}

fn edit(e: Edit) -> HWND {
    EDITS.with(|x| x.borrow().h[e as usize])
}

/// Moves the text boxes to where the last paint left room for them.
unsafe fn place_edits(want: [Option<Rc>; 3]) {
    let moves: Vec<(HWND, Option<Rc>)> = EDITS.with(|e| {
        let mut e = e.borrow_mut();
        let v = (0..3).filter(|i| e.placed[*i] != want[*i]).map(|i| (e.h[i], want[i])).collect();
        e.placed = want;
        v
    });
    for (h, r) in moves {
        match r {
            Some(r) => {
                SetWindowPos(h, null_mut(), r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            None => {
                if GetFocus() == h {
                    SetFocus(main_hwnd());
                }
                ShowWindow(h, SW_HIDE);
            }
        }
    }
}

/// Restores the saved rectangle if it is still on a screen, otherwise centres a default one.
unsafe fn place(h: HWND, rc: [i32; 4], dpi: i32) {
    let [x, y, wd, ht] = rc;
    let probe = RECT { left: x + 40, top: y, right: x + wd - 40, bottom: y + 40 };
    if wd > 300 && ht > 200 && wd < 20000 && ht < 20000 && !MonitorFromRect(&probe, MONITOR_DEFAULTTONULL).is_null() {
        SetWindowPos(h, null_mut(), x, y, wd, ht, SWP_NOZORDER | SWP_NOACTIVATE);
        return;
    }
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTOPRIMARY), &mut mi);
    let m = mi.rcWork;
    let (wd, ht) = ((1180 * dpi / 96).min(m.right - m.left), (760 * dpi / 96).min(m.bottom - m.top));
    SetWindowPos(h, null_mut(), m.left + (m.right - m.left - wd) / 2, m.top + (m.bottom - m.top - ht) / 2, wd, ht, SWP_NOZORDER | SWP_NOACTIVATE);
}

/// Pins a few megabytes in RAM, so opening never waits for the page file on a PC that has run out of
/// memory, which is exactly when it is needed.
unsafe fn reserve_memory() {
    const HARD_MIN_SOFT_MAX: u32 = 0x1 | 0x8;
    SetProcessWorkingSetSizeEx(GetCurrentProcess(), 6 << 20, 64 << 20, HARD_MIN_SOFT_MAX);
}

unsafe fn show(cmd: i32) {
    let h = main_hwnd();
    // High priority, like the Windows one, so it gets its turn when something hogs the CPU.
    SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
    if IsWindowVisible(h) == 0 {
        let max = with(|a| a.set.maximized).unwrap_or(false);
        // Draw the first frame while nobody can see the window, or it would flash white.
        cloak(true);
        ShowWindow(h, if max && cmd == SW_SHOW { SW_SHOWMAXIMIZED } else { cmd });
        with(|a| a.shown(true));
        UpdateWindow(h);
        cloak(false);
    } else if IsIconic(h) != 0 {
        ShowWindow(h, SW_RESTORE);
    }
    with(|a| a.shown(true));
    let front = GetForegroundWindow();
    if front != h && SetForegroundWindow(h) == 0 {
        // Windows blocks focus stealing. A harmless key press marks this process as the one the
        // user is interacting with, which is true: they just asked for it.
        keybd_event(VK_MENU as u8, 0, KEYEVENTF_EXTENDEDKEY, 0);
        keybd_event(VK_MENU as u8, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, 0);
        SetForegroundWindow(h);
    }
    BringWindowToTop(h);
    SetFocus(h);
}

unsafe fn cloak(on: bool) {
    let v = on as i32;
    DwmSetWindowAttribute(main_hwnd(), DWMWA_CLOAK as u32, (&v as *const i32).cast(), 4);
}

fn remember_place() {
    unsafe {
        let mut p: WINDOWPLACEMENT = std::mem::zeroed();
        p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(main_hwnd(), &mut p) != 0 {
            let r = p.rcNormalPosition;
            let max = p.showCmd == SW_SHOWMAXIMIZED as u32 || IsZoomed(main_hwnd()) != 0;
            with(|a| {
                a.set.win = [r.left, r.top, r.right - r.left, r.bottom - r.top];
                a.set.maximized = max;
            });
        }
    }
}

unsafe fn hide() {
    if with(|a| a.leave_emergency_for_hide()).unwrap_or(false) {
        emergency_window(false);
    }
    remember_place();
    ShowWindow(main_hwnd(), SW_HIDE);
    with(|a| a.shown(false));
    SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
}

unsafe fn summon(what: usize) {
    let page = (what == SUMMON_STARTUP).then_some(Page::Startup);
    let was = IsWindowVisible(main_hwnd()) != 0 && IsIconic(main_hwnd()) == 0;
    if was {
        with(|a| a.summoned(page, what == SUMMON_EMERGENCY));
    }
    show(SW_SHOW);
    if !was {
        with(|a| {
            if what == SUMMON_EMERGENCY || page.is_some() {
                a.summoned(page, what == SUMMON_EMERGENCY)
            }
        });
    }
}

unsafe fn quit() {
    remember_place();
    with(|a| a.save());
    tray_icon(false);
    ShowWindow(main_hwnd(), SW_HIDE);
    // Before the window goes: a copy waiting to take over starts its own session once it's gone.
    crate::sys::etw::shutdown();
    DestroyWindow(main_hwnd());
}

fn effect(e: Effect) {
    unsafe {
        match e {
            Effect::Menu(items, at) => menu(items, at),
            Effect::SetText(which, s) => {
                let h = edit(which);
                SetWindowTextW(h, w(&s).as_ptr());
                SendMessageW(h, EM_SETSEL, s.len(), s.len() as isize);
                with(|a| a.text_changed(which, s));
            }
            Effect::Focus(which) => {
                let h = which.map_or(main_hwnd(), edit);
                if let Some(Edit::Run) = which {
                    // The dialog hasn't been painted yet, so its box isn't on screen.
                    UpdateWindow(main_hwnd());
                }
                if GetFocus() != h {
                    SetFocus(h);
                }
            }
            Effect::Clipboard(s) => set_clipboard(&s),
            Effect::Topmost(on) => {
                SetWindowPos(main_hwnd(), if on { HWND_TOPMOST } else { HWND_NOTOPMOST }, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            Effect::Emergency(on) => emergency_window(on),
            Effect::Frame => frame_colors(),
            Effect::Hide => {
                PostMessageW(main_hwnd(), WM_CLOSE, 0, 0);
            }
            Effect::Quit => quit(),
        }
    }
}

/// Emergency view floats above everything, including most fullscreen apps.
unsafe fn emergency_window(on: bool) {
    let top = on || with(|a| a.set.topmost).unwrap_or(false);
    SetWindowPos(main_hwnd(), if top { HWND_TOPMOST } else { HWND_NOTOPMOST }, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    repaint();
}

unsafe fn frame_colors() {
    let Some(t) = APP.with(|a| a.try_borrow().ok().and_then(|a| a.as_ref().map(|a| a.ui.th))) else { return };
    let h = main_hwnd();
    let swap = |c: u32| (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF);
    let dark = t.dark as i32;
    DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const i32).cast(), 4);
    let cap = swap(t.panel);
    DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR as u32, (&cap as *const u32).cast(), 4);
    let edge = swap(t.line);
    DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR as u32, (&edge as *const u32).cast(), 4);
    EDITS.with(|e| {
        let mut e = e.borrow_mut();
        if !e.brush.is_null() {
            DeleteObject(e.brush as _);
        }
        e.brush = CreateSolidBrush(swap(t.raised));
        e.color = swap(t.raised);
        for h in e.h {
            InvalidateRect(h, null(), 1);
        }
    });
    repaint();
}

/// Dark context menus. Undocumented, but the same call Explorer and Notepad use; harmless if absent.
unsafe fn dark_menus() {
    let lib = LoadLibraryExW(w("uxtheme.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
    if lib.is_null() {
        return;
    }
    if let Some(f) = GetProcAddress(lib, 135 as _) {
        // SetPreferredAppMode(AllowDark): follows the Windows theme.
        let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        f(1);
    }
}

unsafe fn menu(items: Vec<Item>, at: Option<(i32, i32)>) {
    let mut acts: Vec<Act> = vec![];
    unsafe fn build(items: &[Item], acts: &mut Vec<Act>) -> HMENU {
        let m = CreatePopupMenu();
        for i in items {
            let label = w(&i.label.replace('&', "&&"));
            let state = if i.on { MF_ENABLED } else { MF_GRAYED } | if i.check { MF_CHECKED } else { 0 };
            if !i.sub.is_empty() {
                AppendMenuW(m, MF_POPUP | state, build(&i.sub, acts) as usize, label.as_ptr());
            } else if let Some(a) = i.act {
                acts.push(a);
                AppendMenuW(m, MF_STRING | state, acts.len(), label.as_ptr());
            } else {
                AppendMenuW(m, MF_SEPARATOR, 0, null());
            }
        }
        m
    }
    let m = build(&items, &mut acts);
    let h = main_hwnd();
    let mut p = POINT { x: 0, y: 0 };
    match at {
        Some((x, y)) => {
            p = POINT { x, y };
            ClientToScreen(h, &mut p);
        }
        None => {
            GetCursorPos(&mut p);
            // Without this a tray menu stays open when you click elsewhere.
            SetForegroundWindow(h);
        }
    }
    let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, null());
    DestroyMenu(m);
    if id > 0 {
        with(|a| a.act(acts[id as usize - 1]));
    }
}

unsafe fn tray_icon(add: bool) {
    let mut n: NOTIFYICONDATAW = std::mem::zeroed();
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = main_hwnd();
    n.uID = 1;
    if !add {
        Shell_NotifyIconW(NIM_DELETE, &n);
        return;
    }
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = LoadImageW(GetModuleHandleW(null()), 1 as _, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_SHARED) as _;
    let tip = w(TITLE);
    n.szTip[..tip.len()].copy_from_slice(&tip);
    // Fails while the taskbar is still starting; TaskbarCreated brings us back here when it's up.
    Shell_NotifyIconW(NIM_ADD, &n);
}

fn set_clipboard(s: &str) {
    unsafe {
        if OpenClipboard(main_hwnd()) == 0 {
            return;
        }
        EmptyClipboard();
        let u = w(s);
        let g = GlobalAlloc(GMEM_MOVEABLE, u.len() * 2);
        if !g.is_null() {
            let p = GlobalLock(g) as *mut u16;
            std::ptr::copy_nonoverlapping(u.as_ptr(), p, u.len());
            GlobalUnlock(g);
            if SetClipboardData(13, g).is_null() {
                GlobalFree(g);
            }
        }
        CloseClipboard();
    }
}

/// Text on the clipboard, or the path of a file copied in Explorer.
pub fn clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(main_hwnd()) == 0 {
            return None;
        }
        let drop = GetClipboardData(15);
        let text = GetClipboardData(13);
        let s = if !drop.is_null() {
            first_dropped(drop as _)
        } else if !text.is_null() {
            let p = GlobalLock(text) as *const u16;
            let n = GlobalSize(text) / 2;
            let s = (!p.is_null()).then(|| from_w(std::slice::from_raw_parts(p, n)));
            GlobalUnlock(text);
            s.map(|s| s.lines().next().unwrap_or("").to_string())
        } else {
            None
        };
        CloseClipboard();
        s
    }
}

unsafe fn first_dropped(d: HDROP) -> Option<String> {
    let mut b = [0u16; 1024];
    (DragQueryFileW(d, 0, b.as_mut_ptr(), 1024) > 0).then(|| from_w(&b))
}

fn point(l: LPARAM) -> (i32, i32) {
    ((l & 0xFFFF) as i16 as i32, (l >> 16 & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SAMPLE => {
            with(|a| a.sample_ready());
        }
        WM_DONE => {
            with(|a| a.finish_background());
        }
        WM_IMAGES => {
            with(|a| a.images_ready());
        }
        WM_LEAVE => quit(),
        WM_HOTKEY => summon(SUMMON_EMERGENCY),
        WM_TRAY => match lp as u32 & 0xFFFF {
            WM_LBUTTONUP => {
                show(SW_SHOW);
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                let items = vec![
                    Item::new("Open", Act::Page(Page::Procs)),
                    Item::new("Emergency view", Act::Emergency),
                    Item::new("Open Windows Task Manager", Act::WindowsTaskManager),
                    Item::sep(),
                    Item::new("Exit", Act::Exit),
                ];
                tray_menu(items);
            }
            _ => {}
        },
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            let r = ps.rcPaint;
            let r = Rc::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
            let want = with(|a| {
                let mut c: RECT = std::mem::zeroed();
                GetClientRect(h, &mut c);
                if a.ui.g.w != c.right || a.ui.g.h != c.bottom || !a.visible {
                    a.ui.g.resize(c.right, c.bottom);
                }
                a.paint(r);
                a.ui.g.present(dc, r);
                a.boxes
            });
            EndPaint(h, &ps);
            if let Some(b) = want {
                place_edits(b);
            }
        }
        WM_ERASEBKGND => return 1,
        WM_SIZE => {
            if wp as u32 == SIZE_MINIMIZED {
                // Nobody can see it, so stop measuring.
                with(|a| a.shown(false));
            } else if IsWindowVisible(h) != 0 {
                let (cw, ch) = ((lp & 0xFFFF) as i32, (lp >> 16 & 0xFFFF) as i32);
                with(|a| {
                    a.ui.g.resize(cw, ch);
                    a.shown(true);
                });
                InvalidateRect(h, null(), 0);
            }
        }
        WM_GETMINMAXINFO => {
            let d = GetDpiForWindow(h).max(96) as i32;
            let m = &mut *(lp as *mut MINMAXINFO);
            m.ptMinTrackSize = POINT { x: 820 * d / 96, y: 500 * d / 96 };
        }
        WM_DPICHANGED => {
            let d = (wp & 0xFFFF) as i32;
            ICON_PX.store((16 * d + 48) / 96, Relaxed);
            with(|a| a.ui.g.set_dpi(d));
            make_edits(h, d);
            let r = &*(lp as *const RECT);
            SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            InvalidateRect(h, null(), 0);
        }
        WM_SETTINGCHANGE => {
            if lp != 0 && from_wptr(lp as *const u16) == "ImmersiveColorSet" {
                with(|a| a.theme());
            }
        }
        WM_ACTIVATE => {
            let on = wp & 0xFFFF != 0;
            with(|a| {
                a.ui.focused = on;
                if !on {
                    a.thaw();
                }
            });
            InvalidateRect(h, null(), 0);
            if on {
                // Default handling would pull focus away from a text box.
                return 0;
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            with(|a| a.mouse_move(x, y));
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut t);
        }
        WM_MOUSELEAVE => {
            with(|a| a.mouse_leave());
        }
        WM_SETCURSOR if lp as u32 & 0xFFFF == HTCLIENT && wp as HWND == h => {
            let id = match with(|a| a.cursor()) {
                Some(1) => IDC_SIZEWE,
                Some(2) => IDC_SIZENS,
                _ => IDC_ARROW,
            };
            SetCursor(LoadCursorW(null_mut(), id));
            return 1;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = point(lp);
            SetCapture(h);
            with(|a| a.mouse_down(x, y, wp & 8 != 0, wp & 4 != 0, msg == WM_LBUTTONDBLCLK));
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lp);
            ReleaseCapture();
            with(|a| a.mouse_up(x, y));
        }
        WM_RBUTTONUP => {
            let (x, y) = point(lp);
            with(|a| a.right_click(x, y));
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let (x, y) = point(lp);
            let mut p = POINT { x, y };
            ScreenToClient(h, &mut p);
            let d = (wp >> 16 & 0xFFFF) as i16 as i32;
            let side = msg == WM_MOUSEHWHEEL;
            with(|a| a.wheel(p.x, p.y, if side { -d } else { d }, side || wp & 4 != 0));
        }
        WM_KEYDOWN if wp as u16 == VK_CONTROL => CTRL_SEEN.store(true, Relaxed),
        WM_KEYUP if wp as u16 == VK_CONTROL => {
            if CTRL_SEEN.swap(false, Relaxed) {
                with(|a| a.thaw());
            }
        }
        WM_CHAR => {
            if let Some(c) = char::from_u32(wp as u32) {
                if !ctrl_down() {
                    with(|a| a.typed(c));
                }
            }
        }
        WM_COMMAND if (wp >> 16 & 0xFFFF) as u32 == EN_CHANGE => {
            let which = match wp & 0xFFFF {
                100 => Edit::Search,
                101 => Edit::Path,
                _ => Edit::Run,
            };
            let mut b = [0u16; 2048];
            let n = GetWindowTextW(lp as HWND, b.as_mut_ptr(), 2048);
            let s = String::from_utf16_lossy(&b[..n as usize]);
            with(|a| a.text_changed(which, s));
        }
        WM_CTLCOLOREDIT => {
            let t = APP.with(|a| a.try_borrow().ok().and_then(|a| a.as_ref().map(|a| a.ui.th)));
            let (brush, bg) = EDITS.with(|e| {
                let e = e.borrow();
                (e.brush, e.color)
            });
            if let Some(t) = t {
                SetTextColor(wp as HDC, (t.text & 0xFF) << 16 | (t.text & 0xFF00) | (t.text >> 16 & 0xFF));
                SetBkColor(wp as HDC, bg);
                return brush as LRESULT;
            }
        }
        WM_TIMER if wp == TIMER_TOAST => {
            KillTimer(h, TIMER_TOAST);
            with(|a| a.toast_expired());
        }
        WM_DROPFILES => {
            let p = first_dropped(wp as HDROP);
            DragFinish(wp as HDROP);
            if let Some(p) = p {
                with(|a| a.dropped(p));
            }
        }
        WM_CLOSE => {
            if with(|a| a.set.tray || a.installed).unwrap_or(false) {
                hide();
            } else {
                quit();
            }
        }
        WM_ENDSESSION if wp != 0 => {
            remember_place();
            with(|a| a.save());
            crate::sys::etw::shutdown();
        }
        WM_DESTROY => PostQuitMessage(0),
        _ if msg == summon_message() => summon(wp),
        _ if msg == taskbar_message() => {
            if with(|a| a.set.tray || a.installed).unwrap_or(true) {
                tray_icon(true);
            }
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}

unsafe fn tray_menu(items: Vec<Item>) {
    let m = CreatePopupMenu();
    for (i, it) in items.iter().enumerate() {
        match it.act {
            Some(_) => AppendMenuW(m, MF_STRING, i + 1, w(&it.label).as_ptr()),
            None => AppendMenuW(m, MF_SEPARATOR, 0, null()),
        };
    }
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    SetForegroundWindow(main_hwnd());
    let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, main_hwnd(), null());
    DestroyMenu(m);
    match (id > 0).then(|| items[id as usize - 1].act).flatten() {
        Some(Act::Emergency) => summon(SUMMON_EMERGENCY),
        Some(Act::Page(_)) => show(SW_SHOW),
        Some(a) => {
            with(|x| x.act(a));
        }
        None => {}
    }
}

impl App {
    /// Emergency view doesn't survive hiding. True if it was on.
    fn leave_emergency_for_hide(&mut self) -> bool {
        self.emergency.take().is_some()
    }
}
