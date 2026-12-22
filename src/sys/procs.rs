//! Process enumeration. One system call returns every process and thread; per-process handles are
//! opened only once, when a process is first seen, to read the facts that never change.
use super::nt::*;
use super::nt::{STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};
use crate::util::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Threading::*;

/// Identity of a process. PIDs get reused, so every action checks the creation time as well.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ProcKey {
    pub pid: u32,
    pub created: i64,
}
impl ProcKey {
    /// Row key for lists. The top bit is reserved for group rows.
    pub fn row(&self) -> u64 {
        ((self.created as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (self.pid as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93)) & !(1 << 63)
    }
}

/// Facts about an executable, shared by every process running it.
pub struct Image {
    pub path: String,
    /// (description, company), filled in by the background worker.
    pub version: OnceLock<(String, String)>,
    /// HICON, 0 while unknown, -1 when there is none.
    pub icon: AtomicIsize,
}
impl Image {
    pub fn description(&self) -> &str {
        self.version.get().map(|v| v.0.as_str()).unwrap_or("")
    }
    pub fn company(&self) -> &str {
        self.version.get().map(|v| v.1.as_str()).unwrap_or("")
    }
    pub fn hicon(&self) -> isize {
        self.icon.load(Ordering::Relaxed).max(0)
    }
}

/// Facts fixed for the lifetime of a process.
pub struct ProcInfo {
    pub key: ProcKey,
    pub ppid: u32,
    pub name: Box<str>,
    pub image: Arc<Image>,
    /// Command line, cut to a sane length. The details pane reads the full one on demand.
    pub cmd: Box<str>,
    pub user: Arc<str>,
    pub session: u32,
    pub elevated: bool,
    pub wow64: bool,
    /// Windows bugchecks if this process dies.
    pub critical: bool,
}
impl ProcInfo {
    /// Command line without the program itself.
    pub fn args(&self) -> &str {
        split_command(&self.cmd).1
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum State {
    #[default]
    Running,
    Suspended,
    NotResponding,
}

#[derive(Clone)]
pub struct Proc {
    pub info: Arc<ProcInfo>,
    /// Share of the whole machine, 0..100.
    pub cpu: f32,
    pub cpu_time: i64,
    /// Private working set, the number Task Manager calls "Memory".
    pub mem: u64,
    pub ws: u64,
    pub commit: u64,
    /// Bytes per second.
    pub disk: f32,
    pub net: f32,
    pub gpu: f32,
    pub gpu_mem: u64,
    pub threads: u32,
    pub handles: u32,
    pub priority: i32,
    pub state: State,
    pub window: bool,
    pub eco: bool,
}

#[derive(Clone)]
pub struct ThreadRow {
    pub tid: u32,
    pub cpu: f32,
    pub cpu_time: i64,
    pub start: usize,
    pub priority: i32,
    pub state: u32,
    pub wait: u32,
    pub switches: u32,
}

struct Prev {
    info: Arc<ProcInfo>,
    cycles: u64,
    io: u64,
    seen: u32,
}

pub struct ProcSampler {
    buf: Vec<u64>,
    prev: HashMap<u32, Prev>,
    images: HashMap<u64, Arc<Image>>,
    users: HashMap<Vec<u8>, Arc<str>>,
    empty: Arc<str>,
    tick: u32,
    last_time: i64,
    threads_prev: HashMap<u32, u64>,
    idle_cycles: u64,
    threads_of: ProcKey,
    devmap: DeviceMap,
    /// Whether the richer admin-only query works.
    full: bool,
}

/// What the parser reports for each new image, so the worker can load icon and version data.
pub type NewImages = Vec<Arc<Image>>;

impl ProcSampler {
    pub fn new() -> Self {
        ProcSampler {
            buf: Vec::new(),
            prev: HashMap::new(),
            images: HashMap::new(),
            users: HashMap::new(),
            empty: "".into(),
            tick: 0,
            last_time: 0,
            threads_prev: HashMap::new(),
            idle_cycles: 0,
            threads_of: ProcKey::default(),
            devmap: DeviceMap::load(),
            full: true,
        }
    }

    /// True when per-process disk figures come from real disk counters rather than all file I/O.
    pub fn has_disk_counters(&self) -> bool {
        self.full
    }

    /// Frees the large query buffer while the window is hidden.
    pub fn release(&mut self) {
        self.buf = Vec::new();
    }

    /// Takes one sample. `dt` is seconds since the previous one, or None when rates can't be computed.
    /// `busy` is the machine-wide CPU use to divide up, 0..100.
    ///
    /// CPU shares come from cycle counts. Per-process CPU *times* are only brought up to date now and
    /// then, so on a busy machine they can miss a third of what long-running threads really use.
    pub fn sample(&mut self, dt: Option<f64>, busy: f32, cpus: u32, focus: Option<ProcKey>, new_images: &mut NewImages) -> (Vec<Proc>, Option<(ProcKey, Vec<ThreadRow>)>) {
        self.tick = self.tick.wrapping_add(1);
        let mut buf = std::mem::take(&mut self.buf);
        let mut used = if self.full { query_system(SystemFullProcessInformation, &mut buf).ok() } else { None };
        if used.is_none() {
            self.full = false;
            used = query_system(SystemProcessInformation, &mut buf).ok();
        }
        let Some(used) = used else {
            self.buf = buf;
            return (vec![], None);
        };
        let raw = Bytes::new(&buf, used);
        let now = now_filetime();
        let mut out = Vec::with_capacity(self.prev.len() + 16);
        let mut focus_threads = None;
        let mut off = 0usize;
        let (mut total, mut idle) = (0u64, 0u64);
        let mut focus_at = None;
        let stride = if self.full { std::mem::size_of::<SYSTEM_EXTENDED_THREAD_INFORMATION>() } else { std::mem::size_of::<SYSTEM_THREAD_INFORMATION>() };
        // SAFETY: here and below, the records are plain integers and pointers.
        while let Some(p) = unsafe { raw.at::<SYSTEM_PROCESS_INFORMATION>(off) } {
            let threads = off + std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>();
            let pid = p.UniqueProcessId as u32;
            if pid == 0 {
                idle = p.CycleTime.saturating_sub(self.idle_cycles);
                self.idle_cycles = p.CycleTime;
            } else {
                let ext_at = threads + stride * p.NumberOfThreads as usize;
                let ext = if self.full { unsafe { raw.at::<SYSTEM_PROCESS_INFORMATION_EXTENSION>(ext_at) } } else { None };
                let key = ProcKey { pid, created: p.CreateTime };
                let cpu_time = p.KernelTime + p.UserTime;
                let io = match &ext {
                    Some(e) => e.BytesRead + e.BytesWritten,
                    None => p.ReadTransferCount + p.WriteTransferCount,
                };
                let known = self.prev.get(&pid).filter(|q| q.info.key == key).map(|q| (q.info.clone(), q.cycles, q.io));
                let (info, cycles, disk) = match known {
                    Some((info, c0, io0)) => {
                        let disk = dt.map_or(0.0, |d| io.saturating_sub(io0) as f64 / d);
                        (info, p.CycleTime.saturating_sub(c0), disk as f32)
                    }
                    None => {
                        // Started since the last sample, so everything it used belongs to this interval.
                        let fresh = p.CreateTime >= self.last_time;
                        let disk = dt.filter(|_| fresh).map_or(0.0, |d| io as f64 / d);
                        let sid = ext.filter(|e| e.UserSidOffset != 0).and_then(|e| raw.sid(ext_at + e.UserSidOffset as usize));
                        (self.describe(&p, key, sid, new_images), if fresh { p.CycleTime } else { 0 }, disk as f32)
                    }
                };
                total += cycles;
                self.prev.insert(pid, Prev { info: info.clone(), cycles: p.CycleTime, io, seen: self.tick });

                let n = p.NumberOfThreads as usize;
                // Suspended means every thread is parked with wait reason "Suspended". Most processes
                // fail this on their first thread, so it costs almost nothing.
                let suspended = n > 0
                    && (0..n).all(|i| {
                        let t = unsafe { raw.at::<SYSTEM_THREAD_INFORMATION>(threads + i * stride) };
                        t.is_some_and(|t| t.ThreadState == 5 && t.WaitReason == 5)
                    });
                if focus == Some(key) {
                    focus_at = Some((key, threads, n));
                }
                out.push(Proc {
                    info,
                    // Raw cycles for now, turned into a percentage once the total is known.
                    cpu: cycles as f32,
                    cpu_time,
                    mem: p.WorkingSetPrivateSize.max(0) as u64,
                    ws: p.WorkingSetSize as u64,
                    commit: p.PrivatePageCount as u64,
                    disk,
                    net: 0.0,
                    gpu: 0.0,
                    gpu_mem: 0,
                    threads: p.NumberOfThreads,
                    handles: p.HandleCount,
                    priority: p.BasePriority,
                    state: if suspended { State::Suspended } else { State::Running },
                    window: false,
                    eco: false,
                });
            }
            if p.NextEntryOffset == 0 {
                break;
            }
            off += p.NextEntryOffset as usize;
        }
        let scale = if dt.is_some() && total > 0 { busy / total as f32 } else { 0.0 };
        for p in &mut out {
            p.cpu = (p.cpu * scale).min(100.0);
        }
        if let Some((key, at, n)) = focus_at {
            // What one core got through during the interval.
            let core = if dt.is_some() { (total + idle) as f64 / cpus as f64 } else { 0.0 };
            focus_threads = Some((key, self.threads(raw, at, n, stride, key, core)));
        }
        self.buf = buf;
        self.last_time = now;
        let tick = self.tick;
        self.prev.retain(|_, q| q.seen == tick);
        // Forget images nobody runs any more, now and then, so a build farm can't grow this forever.
        // Icons are destroyed with the last reference (see Drop below).
        if tick % 64 == 0 {
            self.images.retain(|_, i| Arc::strong_count(i) > 1);
        }
        (out, focus_threads)
    }

    fn threads(&mut self, raw: Bytes, at: usize, n: usize, stride: usize, key: ProcKey, core: f64) -> Vec<ThreadRow> {
        if self.threads_of != key {
            self.threads_prev.clear();
            self.threads_of = key;
        }
        let mut next = HashMap::with_capacity(n);
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let off = at + i * stride;
            let Some(t) = (unsafe { raw.at::<SYSTEM_THREAD_INFORMATION>(off) }) else { break };
            let tid = t.UniqueThread as u32;
            let time = t.KernelTime + t.UserTime;
            let mut cycles = 0;
            if let Some(h) = Handle::new(unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid) }) {
                unsafe { windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime(h.0, &mut cycles) };
            }
            // Per-thread CPU is a share of one core, which is what matters for a spinning thread.
            let cpu = match self.threads_prev.get(&tid) {
                Some(p) if core > 0.0 => (cycles.saturating_sub(*p) as f64 / core * 100.0).min(100.0) as f32,
                _ => 0.0,
            };
            next.insert(tid, cycles);
            let win32 = if self.full { unsafe { raw.at::<SYSTEM_EXTENDED_THREAD_INFORMATION>(off) }.map_or(0, |x| x.Win32StartAddress) } else { 0 };
            rows.push(ThreadRow {
                tid,
                cpu,
                cpu_time: time,
                start: if win32 != 0 { win32 } else { t.StartAddress },
                priority: t.Priority,
                state: t.ThreadState,
                wait: t.WaitReason,
                switches: t.ContextSwitches,
            });
        }
        self.threads_prev = next;
        rows
    }

    fn describe(&mut self, p: &SYSTEM_PROCESS_INFORMATION, key: ProcKey, sid: Option<[u32; 17]>, new_images: &mut NewImages) -> Arc<ProcInfo> {
        // The admin-only query reports the whole NT path here, the ordinary one just the file name.
        let image = unsafe { p.ImageName.to_string() };
        let name = if key.pid == 4 { "System" } else { file_name(&image) }.to_string();
        let h = Handle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid) });
        let mut path = if image.contains('\\') { self.devmap.to_dos(&image) } else { String::new() };
        let mut cmd = String::new();
        let mut elevated = false;
        let mut wow64 = false;
        let mut critical = false;
        let mut user = None;
        if let Some(mut s) = sid {
            user = Some(self.user_name(s.as_mut_ptr() as PSID));
        }
        if let Some(h) = &h {
            if !image.contains('\\') {
                path = image_path(h.0).unwrap_or_default();
            }
            cmd = command_line(h.0, 2048).unwrap_or_default();
            unsafe {
                let mut m = 0u16;
                let mut native = 0u16;
                if IsWow64Process2(h.0, &mut m, &mut native) != 0 {
                    wow64 = m != 0;
                }
                let mut brk = 0u32;
                NtQueryInformationProcess(h.0, ProcessBreakOnTermination, (&mut brk as *mut u32).cast(), 4, std::ptr::null_mut());
                critical = brk != 0;
                let mut tok = std::ptr::null_mut();
                if OpenProcessToken(h.0, TOKEN_QUERY, &mut tok) != 0 {
                    let tok = Handle(tok);
                    let mut el = TOKEN_ELEVATION { TokenIsElevated: 0 };
                    let mut r = 0;
                    GetTokenInformation(tok.0, TokenElevation, (&mut el as *mut TOKEN_ELEVATION).cast(), 4, &mut r);
                    elevated = el.TokenIsElevated != 0;
                    if user.is_none() {
                        let mut b = [0u64; 16];
                        if GetTokenInformation(tok.0, TokenUser, b.as_mut_ptr().cast(), 128, &mut r) != 0 {
                            user = Some(self.user_name((*(b.as_ptr() as *const TOKEN_USER)).User.Sid));
                        }
                    }
                }
            }
        }
        if path.is_empty() && key.pid != 4 {
            if let Some(nt) = image_path_nt(key.pid) {
                path = self.devmap.to_dos(&nt);
            }
        }
        // Kernel-hosted pseudo processes (Registry, Memory Compression) have no file and no parent to protect.
        if key.pid == 4 || (path.is_empty() && p.InheritedFromUniqueProcessId == 4) {
            critical = true;
        }
        let image = self.image(if path.is_empty() { &name } else { &path }, !path.is_empty(), new_images);
        Arc::new(ProcInfo {
            key,
            ppid: p.InheritedFromUniqueProcessId as u32,
            name: name.into(),
            image,
            cmd: cmd.into(),
            user: user.unwrap_or_else(|| self.empty.clone()),
            session: p.SessionId,
            elevated,
            wow64,
            critical,
        })
    }

    fn image(&mut self, path: &str, real: bool, new_images: &mut NewImages) -> Arc<Image> {
        let k = hash_ci(path);
        if let Some(i) = self.images.get(&k) {
            return i.clone();
        }
        let i = Arc::new(Image { path: if real { path.to_string() } else { String::new() }, version: OnceLock::new(), icon: AtomicIsize::new(if real { 0 } else { -1 }) });
        if real {
            new_images.push(i.clone());
        }
        self.images.insert(k, i.clone());
        i
    }

    fn user_name(&mut self, sid: PSID) -> Arc<str> {
        unsafe {
            let len = GetLengthSid(sid) as usize;
            if len == 0 || len > 128 {
                return self.empty.clone();
            }
            let raw = std::slice::from_raw_parts(sid as *const u8, len).to_vec();
            if let Some(u) = self.users.get(&raw) {
                return u.clone();
            }
            let u: Arc<str> = sid_name(sid).into();
            self.users.insert(raw, u.clone());
            u
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let h = self.icon.load(Ordering::Relaxed);
        if h > 0 {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(h as _) };
        }
    }
}

/// Account name for a SID, without the domain.
///
/// # Safety
/// `sid` must point at a valid SID.
pub unsafe fn sid_name(sid: PSID) -> String {
    let mut n = [0u16; 256];
    let mut d = [0u16; 256];
    let (mut nl, mut dl, mut u) = (256u32, 256u32, 0);
    if LookupAccountSidW(std::ptr::null(), sid, n.as_mut_ptr(), &mut nl, d.as_mut_ptr(), &mut dl, &mut u) != 0 {
        from_w(&n)
    } else {
        String::new()
    }
}

pub fn image_path(h: HANDLE) -> Option<String> {
    let mut b = [0u16; 1024];
    let mut n = b.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h, 0, b.as_mut_ptr(), &mut n) } != 0 {
        Some(String::from_utf16_lossy(&b[..n as usize]))
    } else {
        None
    }
}

/// Reads a command line through the kernel, so no memory access to the target is needed.
pub fn command_line(h: HANDLE, max_chars: usize) -> Option<String> {
    let mut buf = vec![0u64; 512];
    for _ in 0..3 {
        let mut ret = 0;
        let st = unsafe { NtQueryInformationProcess(h, ProcessCommandLineInformation, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut ret) };
        if st == STATUS_INFO_LENGTH_MISMATCH || st == STATUS_BUFFER_TOO_SMALL || st == STATUS_BUFFER_OVERFLOW {
            buf.resize(ret as usize / 8 + 16, 0);
            continue;
        }
        if st < 0 {
            return None;
        }
        let mut us = unsafe { *(buf.as_ptr() as *const UNICODE_STRING) };
        us.Length = us.Length.min((max_chars * 2).min(65534) as u16);
        return Some(unsafe { us.to_string() }.trim().to_string());
    }
    None
}

/// Friendly name for a base priority.
pub fn priority_name(p: i32) -> &'static str {
    match p {
        i32::MIN..=4 => "Low",
        5..=6 => "Below normal",
        7..=8 => "Normal",
        9..=10 => "Above normal",
        11..=15 => "High",
        _ => "Realtime",
    }
}
