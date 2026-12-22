//! Things done *to* processes. Every action re-checks identity by creation time, so a reused PID is
//! never touched by mistake.
use super::nt::RtlNtStatusToDosError;
use super::nt::*;
use super::procs::ProcKey;
use crate::util::*;
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Threading::*;

/// Opens a process only if it is still the one that was clicked.
pub fn open(key: ProcKey, access: u32) -> Result<Handle, String> {
    let h = Handle::new(unsafe { OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid) }).ok_or_else(|| match unsafe { GetLastError() } {
        ERROR_INVALID_PARAMETER => "it has already exited".to_string(),
        ERROR_ACCESS_DENIED if is_elevated() => "Windows protects this process, even from admins".into(),
        ERROR_ACCESS_DENIED => "access denied. Restart as admin to do this".into(),
        e => win_err(e),
    })?;
    if created(&h) != Some(key.created) && key.pid != 4 {
        return Err("it has already exited".into());
    }
    Ok(h)
}

fn created(h: &Handle) -> Option<i64> {
    unsafe {
        let mut t: [FILETIME; 4] = zeroed();
        let [c, e, k, u] = &mut t;
        (GetProcessTimes(h.0, c, e, k, u) != 0).then(|| ((t[0].dwHighDateTime as i64) << 32) | t[0].dwLowDateTime as i64)
    }
}

pub fn is_elevated() -> bool {
    use std::sync::OnceLock;
    static E: OnceLock<bool> = OnceLock::new();
    *E.get_or_init(|| token_elevated(unsafe { GetCurrentProcess() }).unwrap_or(false))
}

fn token_elevated(process: HANDLE) -> Option<bool> {
    unsafe {
        let mut t = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut t) == 0 {
            return None;
        }
        let t = Handle(t);
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut n = 0;
        (GetTokenInformation(t.0, TokenElevation, (&mut e as *mut TOKEN_ELEVATION).cast(), 4, &mut n) != 0).then_some(e.TokenIsElevated != 0)
    }
}

/// Outcome of ending one or more processes.
#[derive(Default, Debug)]
pub struct KillReport {
    pub ended: usize,
    pub failed: Vec<(u32, String)>,
}

pub fn kill(key: ProcKey) -> Result<(), String> {
    if key.pid == std::process::id() {
        return Err("that's this app. Use Exit in the tray menu".into());
    }
    let h = open(key, PROCESS_TERMINATE)?;
    if unsafe { TerminateProcess(h.0, 1) } == 0 {
        return match unsafe { GetLastError() } {
            // Already on its way out.
            ERROR_ACCESS_DENIED if unsafe { WaitForSingleObject(h.0, 0) } == WAIT_OBJECT_0 => Ok(()),
            e => Err(win_err(e)),
        };
    }
    Ok(())
}

/// Minimal view of the live process table.
pub struct Live {
    pub key: ProcKey,
    pub ppid: u32,
}

pub fn live() -> Vec<Live> {
    let mut buf = vec![];
    let mut out = vec![];
    let Ok(used) = query_system(SystemProcessInformation, &mut buf) else { return out };
    let raw = Bytes::new(&buf, used);
    let mut off = 0;
    // SAFETY: the record is plain integers and pointers.
    while let Some(p) = unsafe { raw.at::<SYSTEM_PROCESS_INFORMATION>(off) } {
        if p.UniqueProcessId != 0 {
            out.push(Live { key: ProcKey { pid: p.UniqueProcessId as u32, created: p.CreateTime }, ppid: p.InheritedFromUniqueProcessId as u32 });
        }
        if p.NextEntryOffset == 0 {
            break;
        }
        off += p.NextEntryOffset as usize;
    }
    out
}

/// Finds everything below `known`, parents before children. `known` maps PID to creation time and is
/// extended with what is found. A child must be younger than its parent, which rules out reused PIDs.
pub fn descendants(table: &[Live], known: &mut HashMap<u32, i64>) -> Vec<ProcKey> {
    let mut found = vec![];
    loop {
        let before = found.len();
        for p in table {
            if !known.contains_key(&p.key.pid) && known.get(&p.ppid).is_some_and(|c| *c <= p.key.created) {
                known.insert(p.key.pid, p.key.created);
                found.push(p.key);
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

/// Ends the given processes and everything they started. Parents go first so they can't restart
/// children, then the table is read again to catch anything spawned in the meantime.
pub fn kill_tree(roots: &[ProcKey]) -> KillReport {
    let me = std::process::id();
    let mut report = KillReport::default();
    let mut known: HashMap<u32, i64> = roots.iter().map(|k| (k.pid, k.created)).collect();
    let mut batch: Vec<ProcKey> = roots.to_vec();
    for pass in 0..6 {
        let table = live();
        batch.extend(descendants(&table, &mut known));
        if batch.is_empty() && pass > 0 {
            break;
        }
        for k in batch.drain(..) {
            if k.pid == me {
                continue;
            }
            if k.pid <= 4 || is_critical(k) {
                report.failed.push((k.pid, "Windows needs it to keep running".into()));
                continue;
            }
            match kill(k) {
                Ok(()) => report.ended += 1,
                Err(e) if e.contains("already exited") => {}
                Err(e) => report.failed.push((k.pid, e)),
            }
        }
    }
    report
}

/// True when Windows would bugcheck if this process ended.
pub fn is_critical(key: ProcKey) -> bool {
    if key.pid <= 4 {
        return true;
    }
    let Ok(h) = open(key, 0) else { return false };
    let mut v = 0u32;
    unsafe { NtQueryInformationProcess(h.0, ProcessBreakOnTermination, (&mut v as *mut u32).cast(), 4, null_mut()) };
    v != 0
}

fn nt(st: NTSTATUS) -> Result<(), String> {
    if st >= 0 {
        Ok(())
    } else {
        Err(win_err(unsafe { RtlNtStatusToDosError(st) }))
    }
}

/// Suspending these would freeze the desktop or this app itself.
fn guard_suspend(key: ProcKey, name: &str) -> Result<(), String> {
    if key.pid == std::process::id() || is_critical(key) || ["dwm.exe", "winlogon.exe", "lsass.exe"].iter().any(|n| n.eq_ignore_ascii_case(name)) {
        return Err("suspending it would freeze Windows".into());
    }
    Ok(())
}

/// Processes this app has suspended. Windows counts suspensions, and on a busy PC a low priority
/// process can take many seconds to be reported as suspended. Without this list, suspending it
/// again in the meantime would mean that resuming it once leaves it frozen.
static PAUSED: Mutex<Vec<ProcKey>> = Mutex::new(Vec::new());

fn paused() -> std::sync::MutexGuard<'static, Vec<ProcKey>> {
    PAUSED.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn is_paused(key: ProcKey) -> bool {
    paused().contains(&key)
}

pub fn suspend(key: ProcKey, name: &str) -> Result<(), String> {
    guard_suspend(key, name)?;
    let h = open(key, PROCESS_SUSPEND_RESUME)?;
    let mut list = paused();
    if !list.contains(&key) {
        nt(unsafe { NtSuspendProcess(h.0) })?;
        list.push(key);
    }
    Ok(())
}

pub fn resume(key: ProcKey) -> Result<(), String> {
    nt(unsafe { NtResumeProcess(open(key, PROCESS_SUSPEND_RESUME)?.0) })?;
    paused().retain(|k| *k != key);
    Ok(())
}

pub fn set_priority(key: ProcKey, class: u32) -> Result<(), String> {
    let h = open(key, PROCESS_SET_INFORMATION)?;
    if unsafe { SetPriorityClass(h.0, class) } == 0 {
        return Err(last_err());
    }
    Ok(())
}

pub fn set_eco(key: ProcKey, on: bool) -> Result<(), String> {
    let h = open(key, PROCESS_SET_INFORMATION)?;
    let s = PROCESS_POWER_THROTTLING_STATE { Version: 1, ControlMask: on as u32, StateMask: on as u32 };
    unsafe {
        if SetProcessInformation(h.0, ProcessPowerThrottling, (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(), size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32) == 0 {
            return Err(last_err());
        }
        SetPriorityClass(h.0, if on { IDLE_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS });
    }
    super::gpu::PROBE_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// (process mask, system mask) for the process's group of up to 64 processors.
pub fn affinity(key: ProcKey) -> Result<(usize, usize), String> {
    let h = open(key, PROCESS_QUERY_INFORMATION)?;
    let (mut p, mut s) = (0, 0);
    if unsafe { GetProcessAffinityMask(h.0, &mut p, &mut s) } == 0 {
        return Err(last_err());
    }
    Ok((p, s))
}

pub fn set_affinity(key: ProcKey, mask: usize) -> Result<(), String> {
    let h = open(key, PROCESS_SET_INFORMATION | PROCESS_QUERY_INFORMATION)?;
    if unsafe { SetProcessAffinityMask(h.0, mask) } == 0 {
        return Err(last_err());
    }
    Ok(())
}

/// Asks an app to close by itself, as if its X was clicked.
pub fn close_windows(pid: u32) -> usize {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let s = &mut *(l as *mut (u32, usize));
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == s.0 && IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() {
            PostMessageW(h, WM_CLOSE, 0, 0);
            s.1 += 1;
        }
        1
    }
    let mut s = (pid, 0usize);
    unsafe { EnumWindows(Some(each), &mut s as *mut _ as LPARAM) };
    s.1
}

/// Writes a full memory dump next to the user's temp files and returns its path.
pub fn dump(key: ProcKey, name: &str) -> Result<String, String> {
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Diagnostics::Debug::*;
    let h = open(key, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE)?;
    let stem = name.trim_end_matches(".exe");
    let path = std::env::temp_dir().join(format!("{stem}-{}-{}.dmp", key.pid, now_filetime() / 10_000_000));
    let path = path.to_string_lossy().to_string();
    let f = Handle::new(unsafe { CreateFileW(w(&path).as_ptr(), GENERIC_WRITE, 0, null(), CREATE_NEW, FILE_ATTRIBUTE_NORMAL, null_mut()) }).ok_or_else(last_err)?;
    let kind = MiniDumpWithFullMemory | MiniDumpWithHandleData | MiniDumpWithUnloadedModules | MiniDumpWithFullMemoryInfo | MiniDumpWithThreadInfo;
    if unsafe { MiniDumpWriteDump(h.0, key.pid, f.0, kind, null(), null(), null()) } == 0 {
        let e = last_err();
        drop(f);
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// Runs a system tool without a console window and waits for it.
pub fn run_hidden(exe: &str, args: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(format!("{}\\{exe}", system_dir())).raw_arg(args).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let e = String::from_utf8_lossy(&out.stderr).trim().replace("ERROR: ", "");
        Err(if e.is_empty() { format!("{exe} failed") } else { e })
    }
}

/// A non-elevated token for the signed-in user: the shell's, or another desktop process's when the
/// shell is down.
fn user_token() -> Option<Handle> {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let mut mine = 0;
        ProcessIdToSessionId(GetCurrentProcessId(), &mut mine);
        let mut shell = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut shell);
        let mut pids = vec![];
        if shell != 0 {
            pids.push(shell);
        }
        for p in live() {
            let mut s = 0;
            if ProcessIdToSessionId(p.key.pid, &mut s) != 0 && s == mine {
                if let Some(n) = image_path_nt(p.key.pid) {
                    if ["sihost.exe", "taskhostw.exe", "ctfmon.exe"].iter().any(|x| file_name(&n).eq_ignore_ascii_case(x)) {
                        pids.push(p.key.pid);
                    }
                }
            }
        }
        for pid in pids {
            let Some(h) = Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)) else { continue };
            if token_elevated(h.0) != Some(false) {
                continue;
            }
            let mut t = null_mut();
            if OpenProcessToken(h.0, TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY, &mut t) == 0 {
                continue;
            }
            let t = Handle(t);
            let mut d = null_mut();
            let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
            if DuplicateTokenEx(t.0, access, null(), SecurityImpersonation, TokenPrimary, &mut d) != 0 {
                return Some(Handle(d));
            }
        }
        None
    }
}

/// Starts a program as the ordinary signed-in user, even though this process is elevated.
pub fn run_as_user(command_line: &str) -> Result<(), String> {
    unsafe {
        let mut cmd = w(command_line);
        let mut si: STARTUPINFOW = zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = zeroed();
        let ok = if is_elevated() {
            let t = user_token().ok_or("couldn't find your desktop session")?;
            CreateProcessWithTokenW(t.0, LOGON_WITH_PROFILE, null(), cmd.as_mut_ptr(), 0, null(), null(), &si, &mut pi)
        } else {
            CreateProcessW(null(), cmd.as_mut_ptr(), null(), null(), 0, 0, null(), null(), &si, &mut pi)
        };
        if ok == 0 {
            return Err(last_err());
        }
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
        Ok(())
    }
}

/// Opens anything the shell understands (program, document, folder, URL) as the ordinary user.
/// A second copy of this exe makes the call, so nothing opened this way inherits admin rights.
pub fn shell_open(target: &str) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    run_as_user(&format!("\"{}\" --shell-open {}", me.display(), target))
}

/// ShellExecute in the current security context.
pub fn shell_execute(file: &str, args: &str, verb: Option<&str>) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::*;
    let verb = verb.map(w);
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let r = unsafe { ShellExecuteW(null_mut(), verb.as_ref().map_or(null(), |v| v.as_ptr()), w(file).as_ptr(), w(args).as_ptr(), w(&home).as_ptr(), 1) } as isize;
    if r > 32 {
        Ok(())
    } else {
        Err(match r {
            2 | 3 => "Windows can't find it".into(),
            5 => "it was cancelled or blocked".into(),
            _ => win_err(r as u32),
        })
    }
}

pub fn reveal(path: &str) -> Result<(), String> {
    let win = windows_dir();
    run_as_user(&format!("\"{win}\\explorer.exe\" /select,\"{path}\""))
}

/// Ends every Explorer shell in this session and starts a fresh one as the ordinary user.
pub fn restart_explorer(keys: &[ProcKey]) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetShellWindow;
    for k in keys {
        kill(*k)?;
    }
    // Windows usually restarts the shell itself. Step in only if it doesn't.
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !unsafe { GetShellWindow() }.is_null() {
            return Ok(());
        }
    }
    run_as_user(&format!("\"{}\\explorer.exe\"", windows_dir()))
}

/// Starts the real Windows Task Manager. When this app has replaced it, a normal launch would come
/// straight back here, so start it as a debuggee (which skips the redirect) and detach at once.
pub fn windows_task_manager() -> Result<(), String> {
    use windows_sys::Win32::System::Diagnostics::Debug::*;
    unsafe {
        let mut cmd = w(&format!("\"{}\\Taskmgr.exe\"", system_dir()));
        let mut si: STARTUPINFOW = zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = zeroed();
        if CreateProcessW(null(), cmd.as_mut_ptr(), null(), null(), 0, DEBUG_ONLY_THIS_PROCESS, null(), null(), &si, &mut pi) == 0 {
            return Err(last_err());
        }
        DebugSetProcessKillOnExit(0);
        DebugActiveProcessStop(pi.dwProcessId);
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Waits until `f` gives `want`. How long things take depends on how busy the PC is.
    fn settle<T: PartialEq + std::fmt::Debug>(mut f: impl FnMut() -> T, want: T, what: &str) {
        let start = std::time::Instant::now();
        loop {
            let got = f();
            if got == want {
                return;
            }
            assert!(start.elapsed().as_secs() < 30, "never happened: {what}, still {got:?}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn l(pid: u32, ppid: u32, created: i64) -> Live {
        Live { key: ProcKey { pid, created }, ppid }
    }

    #[test]
    fn descendants_follow_real_parents_only() {
        let t = [l(10, 1, 100), l(11, 10, 110), l(12, 11, 120), l(13, 10, 50), l(20, 2, 130)];
        let mut known = HashMap::from([(10, 100)]);
        let mut pids: Vec<u32> = descendants(&t, &mut known).iter().map(|k| k.pid).collect();
        pids.sort();
        // 13 claims parent 10 but is older than it, so its real parent was an earlier process 10.
        assert_eq!(pids, [11, 12]);
    }

    #[test]
    fn descendants_survive_a_dead_parent() {
        // 10 is gone from the table but was just ended, so its orphan still counts.
        let mut known = HashMap::from([(10, 100)]);
        assert_eq!(descendants(&[l(11, 10, 110)], &mut known).len(), 1);
    }

    #[test]
    fn ends_a_whole_tree_and_nothing_else() {
        use std::process::*;
        let bystander = Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        // cmd -> cmd -> ping
        let mut root = Command::new("cmd").args(["/c", "cmd /c ping -n 30 127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        let key = live().into_iter().find(|p| p.key.pid == root.id()).unwrap().key;
        let below = || descendants(&live(), &mut HashMap::from([(key.pid, key.created)]));
        settle(|| below().len() >= 2, true, "cmd and ping started");
        let below = below();
        let r = kill_tree(&[key]);
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert!(r.ended >= 3);
        root.wait().unwrap();
        // Ending is quick, but on a busy PC a process can take a moment to leave the list.
        settle(|| live().iter().any(|p| below.contains(&p.key)), false, "the whole tree is gone");
        let now = live();
        let other = now.iter().find(|p| p.key.pid == bystander.id()).map(|p| p.key);
        assert!(other.is_some(), "an unrelated process was ended");
        kill(other.unwrap()).unwrap();
    }

    #[test]
    fn changes_a_process_and_back() {
        use crate::sys::{procs::State, Collector};
        let mut c = std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let key = live().into_iter().find(|p| p.key.pid == c.id()).unwrap().key;
        let mut col = Collector::new();
        let mut look = || {
            let s = col.sample(0, None, &mut vec![]);
            let p = s.find(key).expect("the test process is listed");
            (p.state == State::Suspended, p.eco)
        };
        settle(&mut look, (false, false), "started");

        // Suspending twice must still take only one resume.
        suspend(key, "PING.EXE").unwrap();
        assert!(is_paused(key));
        suspend(key, "PING.EXE").unwrap();
        settle(&mut look, (true, false), "suspended");
        resume(key).unwrap();
        assert!(!is_paused(key));
        settle(&mut look, (false, false), "resumed");

        set_eco(key, true).unwrap();
        settle(&mut look, (false, true), "in efficiency mode");
        set_eco(key, false).unwrap();
        settle(&mut look, (false, false), "back to normal");

        set_priority(key, BELOW_NORMAL_PRIORITY_CLASS).unwrap();
        let h = open(key, PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
        assert_eq!(unsafe { GetPriorityClass(h.0) }, BELOW_NORMAL_PRIORITY_CLASS);
        set_affinity(key, 0b11).unwrap();
        assert_eq!(affinity(key).unwrap().0, 0b11);
        c.kill().unwrap();
    }

    #[test]
    fn refuses_a_reused_pid() {
        let mut c = std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let wrong = ProcKey { pid: c.id(), created: 12345 };
        assert!(kill(wrong).is_err());
        assert!(c.try_wait().unwrap().is_none(), "process with the wrong creation time was ended");
        c.kill().unwrap();
    }

    #[test]
    fn never_ends_itself_or_the_kernel() {
        let me = live().into_iter().find(|p| p.key.pid == std::process::id()).unwrap().key;
        assert!(kill(me).is_err());
        assert!(is_critical(ProcKey { pid: 4, created: 0 }));
    }
}
