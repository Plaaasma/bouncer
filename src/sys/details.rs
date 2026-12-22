//! The deep view of one process: what it loaded, what it has open, and how it was started.
use super::actions::open;
use super::nt::*;
use super::nt::{RtlNtStatusToDosError, PROCESS_BASIC_INFORMATION, STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};
use super::procs::*;
use super::startup::version_info;
use crate::util::*;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::mpsc;
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::ProcessStatus::*;
use windows_sys::Win32::System::Threading::*;

#[derive(Clone, Default)]
pub struct Overview {
    pub cmd: String,
    pub cwd: String,
    pub affinity: Option<(usize, usize)>,
    pub integrity: &'static str,
    pub peak_ws: u64,
    pub page_faults: u32,
    pub io_read: u64,
    pub io_write: u64,
    pub gdi: u32,
    pub user: u32,
}

#[derive(Clone)]
pub struct Module {
    pub name: String,
    pub path: String,
    pub base: usize,
    pub size: u32,
    pub company: String,
}

#[derive(Clone)]
pub struct HandleRow {
    pub value: usize,
    pub kind: String,
    pub name: String,
    pub access: u32,
}

fn read<T: Copy>(h: HANDLE, addr: usize) -> Option<T> {
    unsafe {
        let mut v = std::mem::MaybeUninit::<T>::uninit();
        let mut n = 0;
        let sz = std::mem::size_of::<T>();
        (ReadProcessMemory(h, addr as _, v.as_mut_ptr().cast(), sz, &mut n) != 0 && n == sz).then(|| v.assume_init())
    }
}

fn read_text(h: HANDLE, addr: usize, bytes: usize) -> Option<Vec<u16>> {
    let mut b = vec![0u16; bytes.min(1 << 20) / 2];
    let mut n = 0;
    (unsafe { ReadProcessMemory(h, addr as _, b.as_mut_ptr().cast(), b.len() * 2, &mut n) } != 0).then_some(b)
}

/// Working directory and environment block out of the target's process parameters.
fn parameters(h: HANDLE) -> Option<(String, Vec<u16>)> {
    unsafe {
        let mut peb32 = 0usize;
        NtQueryInformationProcess(h, ProcessWow64Information, (&mut peb32 as *mut usize).cast(), 8, null_mut());
        if peb32 != 0 {
            // 32-bit process on 64-bit Windows: use its own, live copy.
            let pp = read::<u32>(h, peb32 + 0x10)? as usize;
            let dir = read::<[u32; 2]>(h, pp + 0x24)?;
            let env = read::<u32>(h, pp + 0x48)? as usize;
            let len = read::<u32>(h, pp + 0x290)? as usize;
            let cwd = read_text(h, dir[1] as usize, (dir[0] & 0xFFFF) as usize)?;
            return Some((String::from_utf16_lossy(&cwd), read_text(h, env, len).unwrap_or_default()));
        }
        let mut b = PROCESS_BASIC_INFORMATION::default();
        if NtQueryInformationProcess(h, ProcessBasicInformation, (&mut b as *mut PROCESS_BASIC_INFORMATION).cast(), 0x30, null_mut()) < 0 {
            return None;
        }
        let pp = read::<usize>(h, b.PebBaseAddress + 0x20)?;
        let dir = read::<[usize; 2]>(h, pp + 0x38)?;
        let env = read::<usize>(h, pp + 0x80)?;
        let len = read::<usize>(h, pp + 0x3F0)?;
        let cwd = read_text(h, dir[1], dir[0] & 0xFFFF)?;
        Some((String::from_utf16_lossy(&cwd), read_text(h, env, len).unwrap_or_default()))
    }
}

pub fn overview(key: ProcKey) -> Result<Overview, String> {
    use windows_sys::Win32::Security::*;
    let h = open(key, 0)?;
    let mut o = Overview { cmd: command_line(h.0, 32767).unwrap_or_default(), ..Default::default() };
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        if GetProcessMemoryInfo(h.0, &mut m, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32) != 0 {
            o.peak_ws = m.PeakWorkingSetSize as u64;
            o.page_faults = m.PageFaultCount;
        }
        let mut io: IO_COUNTERS = std::mem::zeroed();
        if GetProcessIoCounters(h.0, &mut io) != 0 {
            o.io_read = io.ReadTransferCount;
            o.io_write = io.WriteTransferCount;
        }
        let mut t = null_mut();
        if OpenProcessToken(h.0, TOKEN_QUERY, &mut t) != 0 {
            let t = Handle(t);
            let mut b = [0u64; 16];
            let mut n = 0;
            if GetTokenInformation(t.0, TokenIntegrityLevel, b.as_mut_ptr().cast(), 128, &mut n) != 0 {
                let sid = (*(b.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
                let c = *GetSidSubAuthorityCount(sid);
                o.integrity = match *GetSidSubAuthority(sid, c.saturating_sub(1) as u32) {
                    0..=0xFFF => "Untrusted",
                    0x1000..=0x1FFF => "Low (sandboxed)",
                    0x2000..=0x2FFF => "Medium (normal)",
                    0x3000..=0x3FFF => "High (admin)",
                    _ => "System",
                };
            }
        }
    }
    if let Ok(h) = open(key, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) {
        if let Some((cwd, _)) = parameters(h.0) {
            o.cwd = cwd;
        }
        o.gdi = unsafe { GetGuiResources(h.0, GR_GDIOBJECTS) };
        o.user = unsafe { GetGuiResources(h.0, GR_USEROBJECTS) };
    }
    o.affinity = super::actions::affinity(key).ok();
    Ok(o)
}

/// Sorted NAME=value pairs.
pub fn environment(key: ProcKey) -> Result<Vec<(String, String)>, String> {
    let h = open(key, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
    let (_, block) = parameters(h.0).ok_or("couldn't read its memory")?;
    let mut v = parse_env(&block);
    v.sort_by_key(|x| x.0.to_lowercase());
    Ok(v)
}

fn parse_env(block: &[u16]) -> Vec<(String, String)> {
    block
        .split(|c| *c == 0)
        .take_while(|s| !s.is_empty())
        .filter_map(|s| {
            let s = String::from_utf16_lossy(s);
            // Entries such as "=C:=C:\dir" are cmd's per-drive directories, not variables.
            s.split_once('=').filter(|(k, _)| !k.is_empty()).map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect()
}

pub fn modules(key: ProcKey) -> Result<Vec<Module>, String> {
    let h = open(key, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
    let mut mods = vec![null_mut(); 1024];
    let mut need = 0;
    unsafe {
        loop {
            if EnumProcessModulesEx(h.0, mods.as_mut_ptr(), (mods.len() * 8) as u32, &mut need, LIST_MODULES_ALL) == 0 {
                return Err(last_err());
            }
            if need as usize <= mods.len() * 8 {
                break;
            }
            mods.resize(need as usize / 8 + 64, null_mut());
        }
        mods.truncate(need as usize / 8);
        Ok(mods
            .iter()
            .map(|m| {
                let mut b = [0u16; 1024];
                let n = GetModuleFileNameExW(h.0, *m, b.as_mut_ptr(), 1024);
                let path = String::from_utf16_lossy(&b[..n as usize]);
                let mut i: MODULEINFO = std::mem::zeroed();
                GetModuleInformation(h.0, *m, &mut i, std::mem::size_of::<MODULEINFO>() as u32);
                let company = version_info(&path).1;
                Module { name: file_name(&path).to_string(), base: *m as usize, size: i.SizeOfImage, company, path }
            })
            .collect())
    }
}

/// "ntdll.dll+0x1234" for an address, when a module covers it.
pub fn symbolize(mods: &[Module], addr: usize) -> String {
    match mods.iter().find(|m| addr >= m.base && addr < m.base + m.size as usize) {
        Some(m) => format!("{}+0x{:x}", m.name, addr - m.base),
        None => format!("0x{addr:x}"),
    }
}

pub fn handles(key: ProcKey) -> Result<Vec<HandleRow>, String> {
    let h = open(key, PROCESS_QUERY_INFORMATION | PROCESS_DUP_HANDLE)?;
    let mut buf = vec![0u64; 16 * 1024];
    let n = loop {
        let mut r = 0;
        let st = unsafe { NtQueryInformationProcess(h.0, ProcessHandleInformation, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut r) };
        if st == STATUS_INFO_LENGTH_MISMATCH || st == STATUS_BUFFER_TOO_SMALL {
            buf.resize((r as usize / 8).max(buf.len()) * 2, 0);
            continue;
        }
        if st < 0 {
            return Err(win_err(unsafe { RtlNtStatusToDosError(st) }));
        }
        break buf[0] as usize;
    };
    let rows = unsafe { std::slice::from_raw_parts(buf.as_ptr().add(2) as *const PROCESS_HANDLE_TABLE_ENTRY_INFO, n) };
    let map = DeviceMap::load();
    let mut types: HashMap<u32, String> = HashMap::new();
    let mut namer = Namer::new();
    let mut out = Vec::with_capacity(n);
    for r in rows {
        let mut dup = null_mut();
        if unsafe { DuplicateHandle(h.0, r.HandleValue as HANDLE, GetCurrentProcess(), &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
            out.push(HandleRow { value: r.HandleValue, kind: types.get(&r.ObjectTypeIndex).cloned().unwrap_or_default(), name: String::new(), access: r.GrantedAccess });
            continue;
        }
        let dup = Handle(dup);
        let kind = types.entry(r.ObjectTypeIndex).or_insert_with(|| object_type(dup.0)).clone();
        let name = match kind.as_str() {
            "File" => match unsafe { GetFileType(dup.0) } {
                FILE_TYPE_DISK => namer.name(dup).map(|n| map.to_dos(&n)).unwrap_or_default(),
                FILE_TYPE_PIPE => "(pipe or socket)".into(),
                FILE_TYPE_CHAR => "(console or device)".into(),
                _ => namer.name(dup).unwrap_or_default(),
            },
            "Process" => {
                let pid = unsafe { GetProcessId(dup.0) };
                let n = image_path_nt(pid).map(|p| file_name(&p).to_string()).unwrap_or_default();
                format!("{n} ({pid})")
            }
            "Thread" => unsafe { format!("thread {} of process {}", GetThreadId(dup.0), GetProcessIdOfThread(dup.0)) },
            _ => namer.name(dup).map(|n| map.to_dos(&n)).unwrap_or_default(),
        };
        out.push(HandleRow { value: r.HandleValue, kind, name, access: r.GrantedAccess });
    }
    Ok(out)
}

fn object_type(h: HANDLE) -> String {
    let mut b = [0u64; 256];
    let mut r = 0;
    if unsafe { NtQueryObject(h, ObjectTypeInformation, b.as_mut_ptr().cast(), 2048, &mut r) } < 0 {
        return String::new();
    }
    unsafe { (*(b.as_ptr() as *const UNICODE_STRING)).to_string() }
}

/// Looks names up on a helper thread, because a few handles never answer. A stuck helper is
/// abandoned and replaced.
struct Namer {
    tx: mpsc::Sender<Handle>,
    rx: mpsc::Receiver<Option<String>>,
    lost: u32,
}
impl Namer {
    fn new() -> Self {
        let (tx, jobs) = mpsc::channel::<Handle>();
        let (done, rx) = mpsc::channel();
        let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
            let mut b = [0u64; 1024];
            while let Ok(h) = jobs.recv() {
                if done.send(super::locks::object_name(h.0, &mut b)).is_err() {
                    break;
                }
            }
        });
        Namer { tx, rx, lost: 0 }
    }
    fn name(&mut self, h: Handle) -> Option<String> {
        if self.lost > 16 || self.tx.send(h).is_err() {
            return None;
        }
        match self.rx.recv_timeout(Duration::from_millis(150)) {
            Ok(n) => n,
            Err(_) => {
                let lost = self.lost + 1;
                *self = Namer::new();
                self.lost = lost;
                None
            }
        }
    }
}

/// Closes a handle inside another process. The program isn't told, so it may misbehave.
pub fn close_handle(key: ProcKey, value: usize) -> Result<(), String> {
    let h = open(key, PROCESS_DUP_HANDLE)?;
    let mut dup = null_mut();
    if unsafe { DuplicateHandle(h.0, value as HANDLE, GetCurrentProcess(), &mut dup, 0, 0, DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS) } == 0 {
        return Err(last_err());
    }
    unsafe { CloseHandle(dup) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_environment_blocks() {
        let b: Vec<u16> = "=C:=C:\\x\0A=1\0PATH=a;b=c\0\0junk".encode_utf16().collect();
        assert_eq!(parse_env(&b), [("A".to_string(), "1".to_string()), ("PATH".into(), "a;b=c".into())]);
    }

    #[test]
    fn inspects_a_real_process() {
        use std::process::*;
        let dir = std::env::temp_dir();
        let mut c = Command::new("ping").args(["-n", "30", "127.0.0.1"]).env("BOUNCER_PROBE", "hello").current_dir(&dir).stdout(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let key = super::super::actions::live().into_iter().find(|p| p.key.pid == c.id()).unwrap().key;
        let (o, e, m, h) = (overview(key), environment(key), modules(key), handles(key));
        c.kill().unwrap();
        let o = o.unwrap();
        assert!(o.cmd.contains("-n 30"), "{}", o.cmd);
        assert_eq!(o.cwd.trim_end_matches('\\').to_lowercase(), dir.to_string_lossy().trim_end_matches('\\').to_lowercase());
        assert!(e.unwrap().contains(&("BOUNCER_PROBE".into(), "hello".into())));
        let m = m.unwrap();
        assert!(m.iter().any(|x| x.name.eq_ignore_ascii_case("ntdll.dll")));
        assert!(symbolize(&m, m[0].base + 16).ends_with("+0x10"));
        assert!(h.unwrap().iter().any(|x| x.kind == "File"));
    }
}
