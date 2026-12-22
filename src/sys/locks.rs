//! "What's using this file?" A single file or folder is one cheap kernel query. For everything
//! inside a folder, every open file handle on the machine is checked.
//!
//! Asking the name of some handles can block forever (a file object busy with synchronous I/O), so
//! the scan runs on worker threads under a watchdog that abandons a stuck one and carries on.
use super::nt::*;
use super::nt::{RtlNtStatusToDosError, STATUS_BUFFER_OVERFLOW, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};
use super::procs::image_path;
use crate::util::*;
use std::collections::{BTreeMap, BTreeSet};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::ProcessStatus::*;
use windows_sys::Win32::System::Threading::*;

#[derive(Clone, Debug, PartialEq)]
pub struct LockHit {
    pub pid: u32,
    /// Which files, for a folder search.
    pub files: Vec<String>,
}

#[derive(Clone, Default, Debug)]
pub struct LockResult {
    pub folder: bool,
    pub hits: Vec<LockHit>,
    /// Handles whose owner wouldn't let us look.
    pub skipped: usize,
    pub error: Option<String>,
}

/// Accepts what people paste: quotes, surrounding spaces, forward slashes, a trailing slash.
pub fn clean_path(s: &str) -> String {
    let s = s.trim().trim_matches('"').trim().replace('/', "\\");
    if s.len() > 3 {
        s.trim_end_matches('\\').to_string()
    } else {
        s
    }
}

pub fn find(input: &str) -> LockResult {
    let path = clean_path(input);
    let mut r = LockResult::default();
    if path.is_empty() {
        r.error = Some("Enter a file or folder path".into());
        return r;
    }
    // Follow links to what they point at. A broken link can still be asked about itself.
    let Ok(meta) = std::fs::metadata(&path).or_else(|_| std::fs::symlink_metadata(&path)) else {
        r.error = Some(format!("Can't find {path}"));
        return r;
    };
    r.folder = meta.is_dir();
    let mut hits: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
    match direct(&path) {
        Ok(pids) => {
            for p in pids {
                hits.entry(p).or_default().insert(path.clone());
            }
        }
        Err(e) if !r.folder => {
            r.error = Some(e);
            return r;
        }
        Err(_) => {}
    }
    if r.folder {
        let (found, skipped) = scan(&path);
        r.skipped = skipped;
        for (pid, file) in found {
            hits.entry(pid).or_default().insert(file);
        }
    }
    let me = std::process::id();
    r.hits = hits
        .into_iter()
        // The kernel itself holds references to nearly every loaded image; that isn't a lock.
        .filter(|(pid, _)| *pid != me && *pid != 4)
        .map(|(pid, files)| LockHit { pid, files: files.into_iter().collect() })
        .collect();
    r
}

/// Processes with this exact file open or mapped.
fn direct(path: &str) -> Result<Vec<u32>, String> {
    let open = |flags| Handle::new(unsafe { CreateFileW(w(path).as_ptr(), FILE_READ_ATTRIBUTES, 7, null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | flags, null_mut()) });
    let h = open(0).or_else(|| open(FILE_FLAG_OPEN_REPARSE_POINT)).ok_or_else(last_err)?;
    let mut buf = vec![0usize; 4096];
    for _ in 0..4 {
        let mut io = [0usize; 2];
        let st = unsafe { NtQueryInformationFile(h.0, &mut io, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, FileProcessIdsUsingFileInformation) };
        if st == STATUS_INFO_LENGTH_MISMATCH || st == STATUS_BUFFER_OVERFLOW {
            buf.resize(buf.len() * 4, 0);
            continue;
        }
        if st < 0 {
            return Err(win_err(unsafe { RtlNtStatusToDosError(st) }));
        }
        let n = (buf[0] as u32 as usize).min(buf.len() - 1);
        return Ok(buf[1..1 + n].iter().map(|p| *p as u32).collect());
    }
    Err("too many processes are using it".into())
}

struct Work {
    /// (pid, handles) for every process with file handles.
    procs: Vec<(u32, Vec<usize>)>,
    next: AtomicUsize,
    /// The folder in lower case, as typed and where it really is.
    folders: Vec<String>,
    map: DeviceMap,
    hits: Mutex<Vec<(u32, String)>>,
    skipped: AtomicUsize,
}

/// One worker's visible progress, for the watchdog.
#[derive(Default)]
struct Slot {
    /// Counts up with every handle looked at.
    beat: AtomicUsize,
    proc: AtomicUsize,
    at: AtomicUsize,
    done: AtomicBool,
}

fn scan(folder: &str) -> (Vec<(u32, String)>, usize) {
    // A handle of our own tells us which type index means "File" on this Windows build.
    let probe = Handle::new(unsafe { CreateFileW(w(folder).as_ptr(), FILE_READ_ATTRIBUTES, 7, null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, null_mut()) });
    let mut buf = vec![0u64; 4 << 20];
    if query_system(SystemExtendedHandleInformation, &mut buf).is_err() {
        return (vec![], 0);
    }
    let n = buf[0] as usize;
    let rows = unsafe { std::slice::from_raw_parts(buf.as_ptr().add(2) as *const SYSTEM_HANDLE_TABLE_ENTRY_INFO_EX, n) };
    let me = std::process::id() as usize;
    let file_type = probe.as_ref().and_then(|p| rows.iter().find(|r| r.UniqueProcessId == me && r.HandleValue == p.0 as usize)).map(|r| r.ObjectTypeIndex);
    let mut by_pid: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for r in rows {
        if Some(r.ObjectTypeIndex) == file_type && r.UniqueProcessId != me && r.UniqueProcessId != 4 {
            by_pid.entry(r.UniqueProcessId as u32).or_default().push(r.HandleValue);
        }
    }
    drop(buf);
    let map = DeviceMap::load();
    // Open files go by their real names, which a junction, a short name like RUNNER~1 or a
    // substituted drive hides.
    let mut folders = vec![folder.to_string()];
    folders.extend(probe.as_ref().and_then(|p| real_path(p.0)).map(|p| map.to_dos(&p)));
    for f in &mut folders {
        *f = f.trim_end_matches('\\').to_lowercase();
    }
    folders.dedup();
    folders.retain(|f| !f.is_empty());
    drop(probe);
    let work = Arc::new(Work { procs: by_pid.into_iter().collect(), next: AtomicUsize::new(0), folders, map, hits: Mutex::new(vec![]), skipped: AtomicUsize::new(0) });

    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 6);
    let mut slots: Vec<Arc<Slot>> = (0..threads).map(|_| spawn(&work, None)).collect();
    let mut last: Vec<usize> = vec![usize::MAX; threads];
    let mut stalls = vec![0u32; threads];
    let mut abandoned = 0;
    loop {
        std::thread::sleep(Duration::from_millis(25));
        let mut running = false;
        for i in 0..slots.len() {
            if slots[i].done.load(Acquire) {
                continue;
            }
            running = true;
            let beat = slots[i].beat.load(Relaxed);
            stalls[i] = if beat == last[i] { stalls[i] + 1 } else { 0 };
            last[i] = beat;
            // A quarter second on one handle means it is never coming back.
            if stalls[i] >= 10 {
                let resume = (slots[i].proc.load(Relaxed), slots[i].at.load(Relaxed) + 1);
                work.skipped.fetch_add(1, Relaxed);
                abandoned += 1;
                if abandoned > 64 {
                    slots[i].done.store(true, Release);
                    continue;
                }
                slots[i] = spawn(&work, Some(resume));
                stalls[i] = 0;
                last[i] = usize::MAX;
            }
        }
        if !running {
            break;
        }
    }
    let hits = work.hits.lock().map(|h| h.clone()).unwrap_or_default();
    (hits, work.skipped.load(Relaxed))
}

fn spawn(work: &Arc<Work>, resume: Option<(usize, usize)>) -> Arc<Slot> {
    let slot = Arc::new(Slot::default());
    let (wk, s) = (work.clone(), slot.clone());
    let r = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        if let Some((p, at)) = resume {
            examine(&wk, &s, p, at);
        }
        loop {
            let p = wk.next.fetch_add(1, Relaxed);
            if p >= wk.procs.len() {
                break;
            }
            examine(&wk, &s, p, 0);
        }
        s.done.store(true, Release);
    });
    if r.is_err() {
        slot.done.store(true, Release);
    }
    slot
}

fn inside(work: &Work, path: &str) -> bool {
    let l = path.to_lowercase();
    work.folders.iter().any(|f| l.strip_prefix(f.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\')))
}

/// Where an open file or folder really is, in the kernel's form: `\Device\HarddiskVolume3\...`.
fn real_path(h: HANDLE) -> Option<String> {
    let mut b = vec![0u16; 1024];
    loop {
        let n = unsafe { GetFinalPathNameByHandleW(h, b.as_mut_ptr(), b.len() as u32, FILE_NAME_NORMALIZED | VOLUME_NAME_NT) } as usize;
        if n == 0 {
            return None;
        }
        if n < b.len() {
            return Some(String::from_utf16_lossy(&b[..n]));
        }
        b.resize(n + 1, 0);
    }
}

fn examine(work: &Work, slot: &Slot, index: usize, from: usize) {
    let (pid, handles) = &work.procs[index];
    slot.proc.store(index, Relaxed);
    slot.at.store(from, Relaxed);
    slot.beat.fetch_add(1, Relaxed);
    let Some(p) = Handle::new(unsafe { OpenProcess(PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION, 0, *pid) }) else {
        work.skipped.fetch_add(handles.len(), Relaxed);
        return;
    };
    let mut found = vec![];
    if from == 0 {
        if let Some(path) = image_path(p.0).filter(|x| inside(work, x)) {
            found.push(path);
        }
        found.extend(modules_inside(work, *pid));
    }
    if !found.is_empty() {
        work.hits.lock().unwrap().extend(found.drain(..).map(|f| (*pid, f)));
    }
    let mut name = [0u64; 520];
    for (i, h) in handles.iter().enumerate().skip(from) {
        slot.at.store(i, Relaxed);
        slot.beat.fetch_add(1, Relaxed);
        let mut dup = null_mut();
        if unsafe { DuplicateHandle(p.0, *h as HANDLE, GetCurrentProcess(), &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
            continue;
        }
        let dup = Handle(dup);
        // Pipes and consoles are what usually hang, and they can't be inside a folder anyway.
        if unsafe { GetFileType(dup.0) } != FILE_TYPE_DISK {
            continue;
        }
        if let Some(n) = object_name(dup.0, &mut name) {
            let dos = work.map.to_dos(&n);
            if inside(work, &dos) {
                work.hits.lock().unwrap().push((*pid, dos));
            }
        }
    }
}

/// DLLs loaded from the folder. They lock files without holding a handle.
fn modules_inside(work: &Work, pid: u32) -> Vec<String> {
    let Some(p) = Handle::new(unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) }) else { return vec![] };
    let mut mods = [null_mut(); 1024];
    let mut need = 0;
    unsafe {
        if EnumProcessModulesEx(p.0, mods.as_mut_ptr(), std::mem::size_of_val(&mods) as u32, &mut need, LIST_MODULES_ALL) == 0 {
            return vec![];
        }
        let n = (need as usize / 8).min(mods.len());
        mods[..n]
            .iter()
            .filter_map(|m| {
                let mut b = [0u16; 520];
                let l = GetModuleFileNameExW(p.0, *m, b.as_mut_ptr(), 520);
                let s = String::from_utf16_lossy(&b[..l as usize]);
                inside(work, &s).then_some(s)
            })
            .collect()
    }
}

/// Name of a kernel object. Can block; see the module notes.
pub fn object_name(h: HANDLE, buf: &mut [u64]) -> Option<String> {
    let mut r = 0;
    let st = unsafe { NtQueryObject(h, ObjectNameInformation, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut r) };
    if st < 0 {
        return None;
    }
    let s = unsafe { (*(buf.as_ptr() as *const UNICODE_STRING)).to_string() };
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::*;

    #[test]
    fn cleans_pasted_paths() {
        assert_eq!(clean_path(" \"C:/a b/c/\" "), "C:\\a b\\c");
        assert_eq!(clean_path("C:\\"), "C:\\");
        assert_eq!(clean_path(""), "");
    }

    #[test]
    fn reports_missing_paths() {
        assert!(find("C:\\definitely\\not\\here.txt").error.is_some());
        assert!(find("  ").error.is_some());
    }

    #[test]
    fn finds_file_and_folder_locks() {
        let dir = std::env::temp_dir().join(format!("bouncer-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("held open.txt");
        std::fs::write(&file, "x").unwrap();
        // A separate process holding the file open with no sharing.
        let script = format!("$f=[IO.File]::Open('{}','Open','Read','None'); [Console]::Out.WriteLine('ready'); [Console]::In.ReadLine() | Out-Null; $f.Close()", file.display());
        let mut c = Command::new("powershell").args(["-NoProfile", "-Command", &script]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(c.stdout.as_mut().unwrap()), &mut line).unwrap();
        assert_eq!(line.trim(), "ready");

        let by_file = find(&file.to_string_lossy());
        let by_folder = find(&dir.to_string_lossy());
        // A link to the file. Windows only lets admins make these.
        let flink = dir.with_extension("txt");
        let by_flink = std::os::windows::fs::symlink_file(&file, &flink).ok().map(|_| find(&flink.to_string_lossy()));
        // The same folder by other names: through a junction, and its short 8.3 form.
        let link = dir.with_extension("link");
        let made = Command::new("cmd").args(["/c", "mklink", "/J"]).args([&link, &dir]).stdout(Stdio::null()).status().unwrap();
        assert!(made.success());
        let by_link = find(&link.to_string_lossy());
        let mut b = [0u16; 520];
        let n = unsafe { GetShortPathNameW(w(&dir.to_string_lossy()).as_ptr(), b.as_mut_ptr(), 520) } as usize;
        let by_short = find(&String::from_utf16_lossy(&b[..n]));
        drop(c.stdin.take());
        c.wait().unwrap();
        // Removes the junction only, not what it points at.
        std::fs::remove_dir(&link).unwrap();
        let _ = std::fs::remove_file(&flink);
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(by_file.hits.iter().any(|h| h.pid == c.id()), "{by_file:?}");
        if let Some(f) = by_flink {
            assert!(f.hits.iter().any(|h| h.pid == c.id()), "file link: {f:?}");
        }
        for (how, found) in [("folder", by_folder), ("junction", by_link), ("short name", by_short)] {
            let hit = found.hits.iter().find(|h| h.pid == c.id()).unwrap_or_else(|| panic!("{how} search missed it"));
            assert!(hit.files.iter().any(|f| f.ends_with("held open.txt")), "{how}: {hit:?}");
        }
    }
}
