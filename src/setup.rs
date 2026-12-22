//! Installing, uninstalling, and the two system hooks: starting at sign-in and replacing the Windows
//! Task Manager. Everything here is reversible and undone by uninstalling.
use crate::sys::actions::*;
use crate::sys::startup::Key;
use crate::ui::window;
use crate::util::*;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const NAME: &str = "Bouncer";
const EXE: &str = "bouncer.exe";
const IFEO: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe";
const UNINSTALL: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\BouncerTaskManager";
/// Scheduled tasks are how Windows starts a program elevated without asking each time.
const TASK_TRAY: &str = "Start in tray";
const TASK_OPEN: &str = "Open";

/// Program Files, read from the machine-wide registry rather than an environment variable a user
/// could redefine.
fn install_dir() -> PathBuf {
    let base = Key::open(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion", KEY_READ | KEY_WOW64_64KEY)
        .and_then(|k| k.text("ProgramFilesDir"))
        .filter(|p| !p.is_empty())
        .unwrap_or("C:\\Program Files".into());
    PathBuf::from(base).join(NAME)
}

fn installed_exe() -> PathBuf {
    install_dir().join(EXE)
}

/// True when this very process is the installed copy.
pub fn is_installed() -> bool {
    std::env::current_exe().is_ok_and(|e| e.to_string_lossy().eq_ignore_ascii_case(&installed_exe().to_string_lossy()))
}

fn task_file(name: &str) -> PathBuf {
    PathBuf::from(system_dir()).join("Tasks").join(NAME).join(name)
}

// ---------------------------------------------------------------- switches

pub fn replaced() -> bool {
    Key::open(HKEY_LOCAL_MACHINE, IFEO, KEY_READ | KEY_WOW64_64KEY).and_then(|k| k.text("Debugger")).is_some_and(|d| is_ours(&d))
}

fn is_ours(debugger: &str) -> bool {
    file_name(split_command(debugger).0).eq_ignore_ascii_case(EXE)
}

pub fn set_replaced(on: bool) -> Result<(), String> {
    let k = Key::create(HKEY_LOCAL_MACHINE, IFEO)?;
    let current = k.text("Debugger").filter(|d| !d.is_empty());
    if on {
        // Another tool, such as Process Explorer, may already be the replacement. Remember it.
        if let Some(d) = current.filter(|d| !is_ours(d)) {
            Key::create(HKEY_LOCAL_MACHINE, UNINSTALL)?.set_text("PreviousTaskManager", &d)?;
        }
        return k.set_text("Debugger", &format!("\"{}\"", installed_exe().display()));
    }
    if current.is_some_and(|d| is_ours(&d)) {
        let before = Key::open(HKEY_LOCAL_MACHINE, UNINSTALL, KEY_READ | KEY_WOW64_64KEY).and_then(|k| k.text("PreviousTaskManager"));
        match before.filter(|b| Path::new(split_command(b).0).is_file()) {
            Some(b) => k.set_text("Debugger", &b)?,
            None => k.delete_value("Debugger"),
        }
        drop(k);
        unsafe {
            // Leave nothing behind. An empty key has no effect, and Windows refuses if it has subkeys.
            let empty = Key::open(HKEY_LOCAL_MACHINE, IFEO, KEY_READ | KEY_WOW64_64KEY).is_some_and(|k| k.values().is_empty());
            if empty {
                RegDeleteKeyW(HKEY_LOCAL_MACHINE, w(IFEO).as_ptr());
            }
        }
    }
    Ok(())
}

pub fn autostart() -> bool {
    let Ok(b) = std::fs::read(task_file(TASK_TRAY)) else { return false };
    let s: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let xml = String::from_utf16_lossy(&s);
    let settings = xml.split("<Settings>").nth(1).unwrap_or("");
    !settings.split("</Settings>").next().unwrap_or("").contains("<Enabled>false</Enabled>")
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    run_hidden("schtasks.exe", &format!("/change /tn \"{NAME}\\{TASK_TRAY}\" {}", if on { "/enable" } else { "/disable" }))
}

/// Asks Task Scheduler for an elevated copy. This is what makes opening it prompt-free.
pub fn open_elevated() -> bool {
    run_hidden("schtasks.exe", &format!("/run /tn \"{NAME}\\{TASK_OPEN}\"")).is_ok()
}

// ---------------------------------------------------------------- tasks

/// SID of whoever owns the desktop, which may differ from the admin who approved the install.
fn desktop_user() -> Option<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        let shell = Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
        let mut t = null_mut();
        if OpenProcessToken(shell.as_ref().map_or(GetCurrentProcess(), |s| s.0), TOKEN_QUERY, &mut t) == 0 {
            return None;
        }
        let t = Handle(t);
        let mut b = [0u64; 16];
        let mut n = 0;
        if GetTokenInformation(t.0, TokenUser, b.as_mut_ptr().cast(), 128, &mut n) == 0 {
            return None;
        }
        let mut s = null_mut();
        if ConvertSidToStringSidW((*(b.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s) == 0 {
            return None;
        }
        let out = from_wptr(s);
        LocalFree(s.cast());
        Some(out)
    }
}

fn task_xml(exe: &str, args: &str, user: &str, at_logon: bool) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let trigger = if at_logon { format!("<LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger>") } else { String::new() };
    let args = if args.is_empty() { String::new() } else { format!("<Arguments>{}</Arguments>", esc(args)) };
    // Security: only admins may change the task; its user may read and run it.
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>{NAME}</Author>
    <Description>Starts {NAME} with admin rights and no prompt.</Description>
    <SecurityDescriptor>D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;{user})</SecurityDescriptor>
  </RegistrationInfo>
  <Triggers>{trigger}</Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command>{args}</Exec></Actions>
</Task>"#,
        esc(exe)
    )
}

fn create_task(dir: &Path, name: &str, xml: &str) -> Result<(), String> {
    // Written inside Program Files, where nobody but an admin could swap it before it's read.
    let f = dir.join("task.xml");
    let mut b = vec![0xFF, 0xFE];
    b.extend(xml.encode_utf16().flat_map(|c| c.to_le_bytes()));
    std::fs::write(&f, b).map_err(|e| e.to_string())?;
    let r = run_hidden("schtasks.exe", &format!("/create /f /tn \"{NAME}\\{name}\" /xml \"{}\"", f.display()));
    let _ = std::fs::remove_file(&f);
    r.map_err(|e| format!("creating the \"{name}\" task: {e}"))
}

// ---------------------------------------------------------------- shortcut

/// Writes a .lnk through the shell's COM object, called by hand to avoid a whole COM library.
fn create_shortcut(link: &Path, exe: &Path) -> Result<(), String> {
    use std::ffi::c_void;
    use windows_sys::core::GUID;
    use windows_sys::Win32::System::Com::*;
    const SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
    const ISHELL_LINK_W: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
    const IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_C000_000000000046);
    type This = *mut *const [usize; 24];
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let mut link_obj: This = null_mut();
        let hr = CoCreateInstance(&SHELL_LINK, null_mut(), CLSCTX_INPROC_SERVER, &ISHELL_LINK_W, (&mut link_obj as *mut This).cast());
        if hr < 0 {
            return Err(format!("shortcut: 0x{hr:08x}"));
        }
        // Slots follow IShellLinkW: 2 Release, 7 SetDescription, 9 SetWorkingDirectory, 20 SetPath.
        let vt = |o: This, i: usize| (**o)[i];
        let set: unsafe extern "system" fn(This, *const u16) -> i32 = std::mem::transmute(vt(link_obj, 20));
        let mut hr = set(link_obj, w(&exe.to_string_lossy()).as_ptr());
        let desc: unsafe extern "system" fn(This, *const u16) -> i32 = std::mem::transmute(vt(link_obj, 7));
        desc(link_obj, w("Processes, performance and an emergency exit").as_ptr());
        let query: unsafe extern "system" fn(This, *const GUID, *mut *mut c_void) -> i32 = std::mem::transmute(vt(link_obj, 0));
        let mut file: This = null_mut();
        if hr >= 0 {
            hr = query(link_obj, &IPERSIST_FILE, (&mut file as *mut This).cast());
        }
        if hr >= 0 {
            // IPersistFile slot 6 is Save.
            let save: unsafe extern "system" fn(This, *const u16, i32) -> i32 = std::mem::transmute(vt(file, 6));
            hr = save(file, w(&link.to_string_lossy()).as_ptr(), 1);
            let rel: unsafe extern "system" fn(This) -> u32 = std::mem::transmute(vt(file, 2));
            rel(file);
        }
        let rel: unsafe extern "system" fn(This) -> u32 = std::mem::transmute(vt(link_obj, 2));
        rel(link_obj);
        if hr < 0 {
            return Err(format!("shortcut: 0x{hr:08x}"));
        }
    }
    Ok(())
}

fn shortcut_path() -> PathBuf {
    let base = Key::open(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Shell Folders", KEY_READ | KEY_WOW64_64KEY)
        .and_then(|k| k.text("Common Programs"))
        .filter(|p| !p.is_empty())
        .unwrap_or("C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs".into());
    PathBuf::from(base).join(format!("{NAME}.lnk"))
}

// ---------------------------------------------------------------- install and uninstall

/// Asks a running copy to exit, and ends it if it doesn't. Only touches our own window class.
fn stop_running() {
    unsafe {
        let h = window::any_existing();
        if h.is_null() {
            return;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        PostMessageW(h, window::WM_LEAVE, 0, 0);
        for _ in 0..50 {
            if IsWindow(h) == 0 {
                // The window goes first, the process a moment later.
                std::thread::sleep(std::time::Duration::from_millis(200));
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if let Some(p) = live().into_iter().find(|p| p.key.pid == pid) {
            let _ = kill(p.key);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
}

pub fn message(text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(null_mut(), w(text).as_ptr(), w(NAME).as_ptr(), flags | MB_SETFOREGROUND) }
}

pub fn install(quiet: bool) -> i32 {
    match try_install() {
        Ok(()) => {
            if !quiet {
                open_elevated();
            }
            0
        }
        Err(e) => {
            if !quiet {
                message(&format!("Installing didn't finish: {e}"), MB_OK | MB_ICONERROR);
            }
            eprintln!("{e}");
            1
        }
    }
}

fn try_install() -> Result<(), String> {
    let dir = install_dir();
    let exe = installed_exe();
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let first_time = !exe.exists();
    stop_running();
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    if !is_installed() {
        // A running exe can't be overwritten but can be renamed.
        let old = dir.join("bouncer.old");
        let _ = std::fs::remove_file(&old);
        if exe.exists() {
            let _ = std::fs::rename(&exe, &old);
        }
        std::fs::copy(&me, &exe).map_err(|e| format!("copying to {}: {e}", dir.display()))?;
        let _ = std::fs::remove_file(&old);
    }
    let path = exe.to_string_lossy().to_string();
    let user = desktop_user().ok_or("couldn't tell who is signed in")?;
    let auto = first_time || autostart();
    create_task(&dir, TASK_OPEN, &task_xml(&path, "", &user, false))?;
    create_task(&dir, TASK_TRAY, &task_xml(&path, "--tray", &user, true))?;
    if !auto {
        set_autostart(false)?;
    }
    create_shortcut(&shortcut_path(), &exe)?;
    let k = Key::create(HKEY_LOCAL_MACHINE, UNINSTALL)?;
    k.set_text("DisplayName", NAME)?;
    k.set_text("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    k.set_text("Publisher", "Bouncer contributors")?;
    k.set_text("DisplayIcon", &path)?;
    k.set_text("InstallLocation", &dir.to_string_lossy())?;
    k.set_text("UninstallString", &format!("\"{path}\" --uninstall"))?;
    k.set_text("QuietUninstallString", &format!("\"{path}\" --uninstall --quiet"))?;
    k.set_dword("EstimatedSize", std::fs::metadata(&exe).map_or(0, |m| (m.len() / 1024) as u32))?;
    k.set_dword("NoModify", 1)?;
    k.set_dword("NoRepair", 1)?;
    // An update leaves the switch the way the user set it.
    if first_time {
        set_replaced(true)?;
    }
    Ok(())
}

pub fn uninstall(quiet: bool) -> i32 {
    if !quiet && message("Remove Bouncer?\n\nCtrl+Shift+Esc will open the Windows Task Manager again.", MB_YESNO | MB_ICONQUESTION) != IDYES {
        return 1;
    }
    // Give Ctrl+Shift+Esc back first. If anything later fails, that must already be done.
    let hook = set_replaced(false);
    stop_running();
    for t in [TASK_OPEN, TASK_TRAY] {
        let _ = run_hidden("schtasks.exe", &format!("/delete /f /tn \"{NAME}\\{t}\""));
    }
    let _ = std::fs::remove_dir(PathBuf::from(system_dir()).join("Tasks").join(NAME));
    let _ = std::fs::remove_file(shortcut_path());
    unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, w(UNINSTALL).as_ptr()) };
    crate::sys::etw::stop_session();
    crate::settings::Settings::erase();
    remove_files();
    if let Err(e) = hook {
        if !quiet {
            message(&format!("Removed, but Ctrl+Shift+Esc couldn't be given back: {e}"), MB_OK | MB_ICONWARNING);
        }
        return 1;
    }
    if !quiet {
        message("Bouncer has been removed.", MB_OK | MB_ICONINFORMATION);
    }
    0
}

/// Deletes the install folder. This process may be running from it, and Windows won't delete a
/// running exe, so it is moved out of the way and removed at the next restart.
fn remove_files() {
    use windows_sys::Win32::Storage::FileSystem::*;
    let (dir, exe) = (install_dir(), installed_exe());
    let _ = std::fs::remove_file(dir.join("bouncer.old"));
    if std::fs::remove_file(&exe).is_err() && exe.exists() {
        let away = PathBuf::from(windows_dir()).join("Temp").join(format!("bouncer-{}.old", std::process::id()));
        unsafe {
            if MoveFileExW(w(&exe.to_string_lossy()).as_ptr(), w(&away.to_string_lossy()).as_ptr(), 0) != 0 {
                MoveFileExW(w(&away.to_string_lossy()).as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT);
            }
        }
    }
    // Only ever removes an empty folder.
    let _ = std::fs::remove_dir(&dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_its_own_hook() {
        assert!(is_ours("\"C:\\Program Files\\Bouncer\\bouncer.exe\""));
        assert!(!is_ours("\"C:\\Tools\\PROCEXP64.EXE\""));
        assert!(!is_ours(""));
    }

    #[test]
    fn task_definitions_escape_paths() {
        let x = task_xml("C:\\A & B\\bouncer.exe", "--tray", "S-1-5-21-1", true);
        assert!(x.contains("C:\\A &amp; B\\bouncer.exe") && x.contains("<LogonTrigger>") && x.contains("<Arguments>--tray</Arguments>"));
        assert!(!task_xml("x", "", "S-1", false).contains("<LogonTrigger>"));
    }
}
