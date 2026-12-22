//! Bouncer, a task manager for Windows.
//!
//! One exe plays every part: the app, the tiny launcher that Ctrl+Shift+Esc starts, the installer
//! and the uninstaller.
#![windows_subsystem = "windows"]
#![allow(clippy::too_many_arguments, clippy::missing_safety_doc)]
mod dump;
mod settings;
mod setup;
mod sys;
mod ui;
mod util;

use ui::window::{self, *};
use util::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x.eq_ignore_ascii_case(a));
    match args.first().map(|s| s.as_str()) {
        Some("--dump") => return dump::run(&args[1..]),
        Some("--shell-open") => return shell_open(),
        Some("--install") => std::process::exit(elevated_step("--install", has("--quiet"), setup::install)),
        Some("--uninstall") => std::process::exit(elevated_step("--uninstall", has("--quiet"), setup::uninstall)),
        _ => {}
    }

    // Windows' own shortcuts to its startup page arrive here as "taskmgr.exe /7 /startup".
    let summon = if has("--emergency") {
        SUMMON_EMERGENCY
    } else if has("/startup") {
        SUMMON_STARTUP
    } else {
        SUMMON
    };
    let hidden = has("--tray");
    let takeover = has("--takeover");
    if !takeover && wake_running(summon, hidden) {
        return;
    }
    let elevated = sys::actions::is_elevated();
    let installed = setup::is_installed();
    if installed && !elevated && !hidden && setup::open_elevated() {
        // The elevated copy may take a moment to appear; pass the request on when it does.
        for _ in 0..60 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if wake_running(if summon == SUMMON { usize::MAX } else { summon }, false) {
                return;
            }
        }
    }
    // Two launches at once: the second waits here, then finds the first one's window.
    let _lock = unsafe { CreateMutexW(std::ptr::null(), 0, w("Local\\BouncerTaskManager").as_ptr()) };
    let already = unsafe { GetLastError() };
    if already == ERROR_ALREADY_EXISTS || already == ERROR_ACCESS_DENIED {
        for _ in 0..60 {
            if takeover {
                // Wait for the copy being replaced to leave.
                if window::existing().is_null() {
                    break;
                }
            } else if wake_running(summon, hidden) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if elevated {
        // In case an earlier copy was ended before it could clean up.
        sys::etw::stop_session();
    }
    let welcomed = settings::Settings::load().welcomed;
    window::run(Start { hidden, summon, elevated, installed, welcome: !installed && !welcomed && !hidden });
}

/// Hands over to the copy that is already running. `usize::MAX` only brings it to the front.
fn wake_running(summon: usize, hidden: bool) -> bool {
    let h = window::existing();
    if h.is_null() {
        return false;
    }
    if !hidden {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            AllowSetForegroundWindow(pid);
            if summon != usize::MAX {
                PostMessageW(h, window::summon_message(), summon, 0);
            }
        }
    }
    true
}

fn elevated_step(arg: &str, quiet: bool, f: fn(bool) -> i32) -> i32 {
    if sys::actions::is_elevated() {
        return f(quiet);
    }
    let me = std::env::current_exe().unwrap_or_default();
    let args = if quiet { format!("{arg} --quiet") } else { arg.to_string() };
    match sys::actions::shell_execute(&me.to_string_lossy(), &args, Some("runas")) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// `--shell-open <anything>`: runs as the ordinary user, on behalf of the elevated app.
fn shell_open() {
    use windows_sys::Win32::System::Environment::GetCommandLineW;
    // Use the raw command line, because quoting in the target must survive untouched.
    let raw = unsafe { from_wptr(GetCommandLineW()) };
    let Some(target) = raw.split_once("--shell-open ").map(|x| x.1.trim().to_string()) else { return };
    let r = if let Some(p) = target.strip_prefix("--properties ") {
        return properties(p.trim_matches('"'));
    } else if std::path::Path::new(target.trim_matches('"')).exists() {
        sys::actions::shell_execute(target.trim_matches('"'), "", None)
    } else {
        let (file, args) = split_command(&target);
        sys::actions::shell_execute(file, args, None)
    };
    if let Err(e) = r {
        setup::message(&format!("Couldn't open {target}\n\n{e}"), MB_OK | MB_ICONWARNING);
    }
}

/// Shows a file's Properties window and stays alive until it closes.
fn properties(path: &str) {
    use windows_sys::Win32::System::Com::*;
    use windows_sys::Win32::UI::Shell::*;
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let (file, verb) = (w(path), w("properties"));
        let mut s: SHELLEXECUTEINFOW = std::mem::zeroed();
        s.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        s.fMask = SEE_MASK_INVOKEIDLIST;
        s.lpFile = file.as_ptr();
        s.lpVerb = verb.as_ptr();
        s.nShow = SW_SHOW;
        if ShellExecuteExW(&mut s) == 0 {
            return;
        }
        // The sheet lives on this process's threads. Leave once its window is gone.
        let mut m: MSG = std::mem::zeroed();
        let mut quiet = 0;
        while quiet < 10 {
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            quiet = if own_window() { 0 } else { quiet + 1 };
            std::thread::sleep(std::time::Duration::from_millis(if quiet == 0 { 30 } else { 200 }));
        }
    }
}

fn own_window() -> bool {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows_sys::core::BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == GetCurrentProcessId() && IsWindowVisible(h) != 0 {
            *(l as *mut bool) = true;
            return 0;
        }
        1
    }
    let mut found = false;
    unsafe { EnumWindows(Some(each), &mut found as *mut bool as LPARAM) };
    found
}
