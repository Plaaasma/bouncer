//! Machine-wide figures: CPU, memory, disks and network adapters.
use super::nt::*;
use crate::util::*;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{mpsc, Arc};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

// ---------------------------------------------------------------- CPU

#[derive(Clone, Default)]
pub struct CpuStat {
    /// 0..100 across the whole machine.
    pub total: f32,
    pub kernel: f32,
    /// Time spent servicing hardware, which belongs to no process.
    pub interrupts: f32,
    pub cores: Vec<f32>,
    /// Current speed, 0 when not measured.
    pub mhz: u32,
}

#[derive(Clone, Default)]
pub struct CpuFacts {
    pub name: String,
    pub base_mhz: u32,
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    /// Efficiency class per logical processor. All equal on non-hybrid chips.
    pub class: Vec<u8>,
    pub l1: u64,
    pub l2: u64,
    pub l3: u64,
    pub virt: bool,
}
impl CpuFacts {
    pub fn hybrid(&self) -> bool {
        self.class.iter().any(|c| *c != self.class[0])
    }

    pub fn load() -> Self {
        use windows_sys::Win32::System::Registry::*;
        use windows_sys::Win32::System::SystemInformation::*;
        use windows_sys::Win32::System::Threading::*;
        let mut f = CpuFacts { logical: logical_processors(), ..Default::default() };
        unsafe {
            let key = w("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0");
            let mut b = [0u16; 256];
            let mut n = 512u32;
            if RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), w("ProcessorNameString").as_ptr(), RRF_RT_REG_SZ, null_mut(), b.as_mut_ptr().cast(), &mut n) == 0 {
                f.name = from_w(&b).trim().to_string();
            }
            let mut mhz = 0u32;
            let mut n = 4u32;
            RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), w("~MHz").as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut mhz as *mut u32).cast(), &mut n);
            f.base_mhz = mhz;

            let mut len = 0u32;
            GetLogicalProcessorInformationEx(RelationAll, null_mut(), &mut len);
            let mut buf = vec![0u64; len as usize / 8 + 1];
            if GetLogicalProcessorInformationEx(RelationAll, buf.as_mut_ptr().cast(), &mut len) != 0 {
                let mut off = 0usize;
                while off < len as usize {
                    let r = &*((buf.as_ptr() as *const u8).add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
                    if r.Relationship == RelationProcessorCore {
                        f.cores += 1;
                    } else if r.Relationship == RelationProcessorPackage {
                        f.sockets += 1;
                    } else if r.Relationship == RelationCache {
                        let c = &r.Anonymous.Cache;
                        match c.Level {
                            1 => f.l1 += c.CacheSize as u64,
                            2 => f.l2 += c.CacheSize as u64,
                            3 => f.l3 += c.CacheSize as u64,
                            _ => {}
                        }
                    }
                    off += (r.Size as usize).max(8);
                }
            }
            f.class = vec![0; f.logical as usize];
            let mut len = 0u32;
            GetSystemCpuSetInformation(null_mut(), 0, &mut len, GetCurrentProcess(), 0);
            let mut buf = vec![0u64; len as usize / 8 + 1];
            if GetSystemCpuSetInformation(buf.as_mut_ptr().cast(), len, &mut len, GetCurrentProcess(), 0) != 0 {
                let mut off = 0usize;
                let mut i = 0;
                while off < len as usize {
                    let c = &*((buf.as_ptr() as *const u8).add(off) as *const SYSTEM_CPU_SET_INFORMATION);
                    if i < f.class.len() {
                        f.class[i] = c.Anonymous.CpuSet.EfficiencyClass;
                    }
                    i += 1;
                    off += (c.Size as usize).max(8);
                }
            }
            f.virt = IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) != 0;
            if !f.virt {
                // Reported as "off" while a hypervisor owns the extensions, so check for one too.
                #[cfg(target_arch = "x86_64")]
                {
                    f.virt = std::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0;
                }
            }
        }
        f
    }
}

pub fn logical_processors() -> u32 {
    use windows_sys::Win32::System::Threading::*;
    unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1)
}

pub struct CpuSampler {
    prev: Vec<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>,
    freq: Option<Freq>,
}
impl CpuSampler {
    pub fn new() -> Self {
        CpuSampler { prev: vec![], freq: None }
    }

    pub fn sample(&mut self, want_mhz: bool, base_mhz: u32) -> CpuStat {
        use windows_sys::Win32::System::Threading::*;
        let mut cur = Vec::with_capacity(self.prev.len());
        unsafe {
            for g in 0..GetActiveProcessorGroupCount() {
                let n = GetActiveProcessorCount(g) as usize;
                let mut v = vec![SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); n];
                let mut r = 0;
                NtQuerySystemInformationEx(
                    SystemProcessorPerformanceInformation,
                    (&g as *const u16).cast(),
                    2,
                    v.as_mut_ptr().cast(),
                    (n * size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>()) as u32,
                    &mut r,
                );
                cur.extend(v);
            }
        }
        let mut s = CpuStat::default();
        if self.prev.len() == cur.len() {
            let (mut busy, mut kern, mut all, mut irq) = (0i64, 0i64, 0i64, 0i64);
            for (a, b) in self.prev.iter().zip(&cur) {
                let idle = b.IdleTime - a.IdleTime;
                let k = b.KernelTime - a.KernelTime;
                let t = k + b.UserTime - a.UserTime;
                s.cores.push(if t > 0 { ((t - idle).max(0) as f64 / t as f64 * 100.0) as f32 } else { 0.0 });
                busy += (t - idle).max(0);
                kern += (k - idle).max(0);
                irq += b.DpcTime - a.DpcTime + b.InterruptTime - a.InterruptTime;
                all += t;
            }
            if all > 0 {
                s.total = (busy as f64 / all as f64 * 100.0) as f32;
                s.kernel = (kern as f64 / all as f64 * 100.0) as f32;
                s.interrupts = (irq.clamp(0, busy) as f64 / all as f64 * 100.0) as f32;
            }
        } else {
            s.cores = vec![0.0; cur.len()];
        }
        self.prev = cur;
        if want_mhz {
            let f = self.freq.get_or_insert_with(Freq::start);
            let _ = f.ask.send(());
            s.mhz = (f.permille.load(Relaxed) as f64 / 1000.0 * base_mhz as f64) as u32;
        } else {
            self.freq = None;
        }
        s
    }
}

/// Lets the counter read above 100 % while the CPU is boosting.
const PDH_FMT_NOCAP100_FLAG: u32 = 0x8000;

/// Effective clock speed. The performance counter library can take half a second to open, so it gets
/// its own thread, alive only while the CPU graph is on screen.
struct Freq {
    ask: mpsc::Sender<()>,
    permille: Arc<AtomicU32>,
}
impl Freq {
    fn start() -> Self {
        let (ask, rx) = mpsc::channel::<()>();
        let permille = Arc::new(AtomicU32::new(0));
        let out = permille.clone();
        let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || unsafe {
            use windows_sys::Win32::System::Performance::*;
            let (mut q, mut c) = (null_mut(), null_mut());
            if PdhOpenQueryW(null(), 0, &mut q) != 0 {
                return;
            }
            let path = w("\\Processor Information(_Total)\\% Processor Performance");
            if PdhAddEnglishCounterW(q, path.as_ptr(), 0, &mut c) == 0 {
                PdhCollectQueryData(q);
                while rx.recv().is_ok() {
                    let mut v: PDH_FMT_COUNTERVALUE = zeroed();
                    if PdhCollectQueryData(q) == 0 && PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100_FLAG, null_mut(), &mut v) == 0 {
                        out.store((v.Anonymous.doubleValue * 10.0) as u32, Relaxed);
                    }
                }
            }
            PdhCloseQuery(q);
        });
        Freq { ask, permille }
    }
}

// ---------------------------------------------------------------- Memory

#[derive(Clone, Default)]
pub struct MemStat {
    pub total: u64,
    pub avail: u64,
    pub commit: u64,
    pub commit_limit: u64,
    pub cached: u64,
    pub paged: u64,
    pub nonpaged: u64,
    /// Zero unless elevated.
    pub modified: u64,
    pub standby: u64,
    pub free: u64,
    pub compressed: u64,
    pub threads: u32,
    pub handles: u32,
}
impl MemStat {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.avail)
    }
    pub fn percent(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.used() as f64 / self.total as f64 * 100.0) as f32
        }
    }
}

pub fn memory() -> MemStat {
    use windows_sys::Win32::System::ProcessStatus::*;
    unsafe {
        let mut p: PERFORMANCE_INFORMATION = zeroed();
        p.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
        if GetPerformanceInfo(&mut p, p.cb) == 0 {
            return MemStat::default();
        }
        let pg = p.PageSize as u64;
        let mut m = MemStat {
            total: p.PhysicalTotal as u64 * pg,
            avail: p.PhysicalAvailable as u64 * pg,
            commit: p.CommitTotal as u64 * pg,
            commit_limit: p.CommitLimit as u64 * pg,
            cached: p.SystemCache as u64 * pg,
            paged: p.KernelPaged as u64 * pg,
            nonpaged: p.KernelNonpaged as u64 * pg,
            threads: p.ThreadCount,
            handles: p.HandleCount,
            ..Default::default()
        };
        let mut l = SYSTEM_MEMORY_LIST_INFORMATION::default();
        let sz = size_of::<SYSTEM_MEMORY_LIST_INFORMATION>() as u32;
        if NtQuerySystemInformation(SystemMemoryListInformation, (&mut l as *mut SYSTEM_MEMORY_LIST_INFORMATION).cast(), sz, null_mut()) >= 0 {
            m.modified = (l.ModifiedPageCount + l.ModifiedNoWritePageCount) as u64 * pg;
            m.standby = l.PageCountByPriority.iter().sum::<usize>() as u64 * pg;
            m.free = (l.FreePageCount + l.ZeroPageCount) as u64 * pg;
        }
        m
    }
}

#[derive(Clone, Default)]
pub struct RamFacts {
    pub mts: u32,
    pub slots: u32,
    pub used_slots: u32,
    pub form: &'static str,
    pub kind: &'static str,
    pub installed: u64,
}

/// Module details from the firmware's SMBIOS table.
pub fn ram_facts() -> RamFacts {
    use windows_sys::Win32::System::SystemInformation::*;
    unsafe {
        let sig = u32::from_be_bytes(*b"RSMB");
        let n = GetSystemFirmwareTable(sig, 0, null_mut(), 0);
        let mut b = vec![0u8; n as usize];
        GetSystemFirmwareTable(sig, 0, b.as_mut_ptr().cast(), n);
        parse_smbios(b.get(8..).unwrap_or(&[]))
    }
}

fn parse_smbios(t: &[u8]) -> RamFacts {
    let mut f = RamFacts::default();
    let mut i = 0;
    while i + 4 <= t.len() {
        let (kind, len) = (t[i], t[i + 1] as usize);
        if len < 4 || i + len > t.len() || kind == 127 {
            break;
        }
        let s = &t[i..i + len];
        let u16at = |o: usize| if o + 2 <= s.len() { u16::from_le_bytes([s[o], s[o + 1]]) } else { 0 };
        let u32at = |o: usize| if o + 4 <= s.len() { u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]) } else { 0 };
        if kind == 17 {
            f.slots += 1;
            let size = u16at(0x0C);
            if size != 0 && size != 0xFFFF {
                f.used_slots += 1;
                f.installed += match size {
                    0x7FFF => (u32at(0x1C) as u64) << 20,
                    v if v & 0x8000 != 0 => ((v & 0x7FFF) as u64) << 10,
                    v => (v as u64) << 20,
                };
                let speed = match u16at(0x20) {
                    0 => u16at(0x15),
                    v => v,
                };
                f.mts = f.mts.max(speed as u32);
                f.form = match s.get(0x0E) {
                    Some(9) => "DIMM",
                    Some(13) => "SODIMM",
                    Some(11) => "Soldered",
                    Some(16) => "CAMM",
                    _ => "",
                };
                f.kind = match s.get(0x12) {
                    Some(24) => "DDR3",
                    Some(26) => "DDR4",
                    Some(29) => "LPDDR3",
                    Some(30) => "LPDDR4",
                    Some(34) => "DDR5",
                    Some(35) => "LPDDR5",
                    _ => "",
                };
            }
        }
        // Strings follow the formatted area and end with a double NUL.
        let mut j = i + len;
        while j + 1 < t.len() && (t[j] != 0 || t[j + 1] != 0) {
            j += 1;
        }
        i = j + 2;
    }
    f
}

// ---------------------------------------------------------------- Disks

#[derive(Clone, Default)]
pub struct DiskStat {
    pub index: u32,
    pub model: String,
    pub kind: &'static str,
    pub letters: String,
    pub capacity: u64,
    pub free: u64,
    /// Share of time the disk had work queued, 0..100.
    pub active: f32,
    pub read: f64,
    pub write: f64,
    /// Average response time in milliseconds.
    pub latency: f32,
    pub temp: Option<i32>,
    pub system: bool,
}

#[derive(Clone, Copy, Default)]
struct DiskCounters {
    read: i64,
    write: i64,
    read_time: i64,
    write_time: i64,
    idle: i64,
    query: i64,
    ops: u32,
}

pub struct DiskSampler {
    disks: Vec<(DiskStat, Option<DiskCounters>)>,
    age: u32,
}

fn open_device(path: &str) -> Option<Handle> {
    // Zero access rights: enough for these queries, needs no admin, and never wakes a sleeping disk.
    Handle::new(unsafe { CreateFileW(w(path).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut()) })
}

unsafe fn ioctl<O>(h: &Handle, code: u32, input: &[u8], out: *mut O, len: usize) -> Option<u32> {
    let mut r = 0;
    let ip = if input.is_empty() { null() } else { input.as_ptr().cast() };
    let ok = DeviceIoControl(h.0, code, ip, input.len() as u32, out.cast(), len as u32, &mut r, null_mut());
    // A variable-length reply that doesn't fit still fills in the fixed part.
    (ok != 0 || GetLastError() == ERROR_MORE_DATA).then_some(r)
}

impl DiskSampler {
    pub fn new() -> Self {
        DiskSampler { disks: vec![], age: 0 }
    }

    fn rescan(&mut self) {
        let mut letters: Vec<(u32, char, u64)> = vec![];
        let sys = std::env::var("SystemDrive").unwrap_or("C:".into()).chars().next().unwrap_or('C');
        unsafe {
            let mask = GetLogicalDrives();
            for i in 0..26u8 {
                let c = (b'A' + i) as char;
                let root = w(&format!("{c}:\\"));
                if mask & (1 << i) == 0 || !matches!(GetDriveTypeW(root.as_ptr()), 2 | 3) {
                    continue;
                }
                let Some(h) = open_device(&format!("\\\\.\\{c}:")) else { continue };
                let mut n: STORAGE_DEVICE_NUMBER = zeroed();
                if ioctl(&h, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut n, size_of::<STORAGE_DEVICE_NUMBER>()).is_some() {
                    let mut free = 0u64;
                    GetDiskFreeSpaceExW(root.as_ptr(), null_mut(), null_mut(), &mut free);
                    letters.push((n.DeviceNumber, c, free));
                }
            }
        }
        let mut next = vec![];
        for idx in 0..32u32 {
            let Some(h) = open_device(&format!("\\\\.\\PhysicalDrive{idx}")) else { continue };
            let old = self.disks.iter().find(|d| d.0.index == idx);
            let mut d = DiskStat { index: idx, ..Default::default() };
            unsafe {
                let mut b = [0u64; 128];
                let query = |id: i32| {
                    let mut q = [0u8; 12];
                    q[..4].copy_from_slice(&id.to_le_bytes());
                    q
                };
                if ioctl(&h, IOCTL_STORAGE_QUERY_PROPERTY, &query(StorageDeviceProperty), b.as_mut_ptr(), 1024).is_some() {
                    let s = &*(b.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR);
                    let raw = std::slice::from_raw_parts(b.as_ptr() as *const u8, 1024);
                    let text = |o: u32| -> String {
                        if o == 0 || o as usize >= raw.len() {
                            return String::new();
                        }
                        let e = raw[o as usize..].iter().position(|c| *c == 0).unwrap_or(0);
                        String::from_utf8_lossy(&raw[o as usize..o as usize + e]).trim().to_string()
                    };
                    let vendor = text(s.VendorIdOffset);
                    let product = text(s.ProductIdOffset);
                    d.model = if vendor.is_empty() || vendor.eq_ignore_ascii_case("ATA") || vendor.eq_ignore_ascii_case("NVMe") { product } else { format!("{vendor} {product}") };
                    #[allow(non_upper_case_globals)]
                    let kind = match s.BusType {
                        BusTypeNvme => "NVMe SSD",
                        BusTypeUsb => "USB",
                        BusTypeSd | BusTypeMmc => "SD card",
                        BusTypeVirtual | BusTypeFileBackedVirtual => "Virtual",
                        _ => "Disk",
                    };
                    d.kind = kind;
                }
                if d.kind == "Disk" {
                    let mut p: DEVICE_SEEK_PENALTY_DESCRIPTOR = zeroed();
                    if ioctl(&h, IOCTL_STORAGE_QUERY_PROPERTY, &query(StorageDeviceSeekPenaltyProperty), &mut p, size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()).is_some() {
                        d.kind = if p.IncursSeekPenalty { "HDD" } else { "SSD" };
                    }
                }
                let mut g = [0u64; 32];
                if ioctl(&h, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], g.as_mut_ptr(), 256).is_some() {
                    d.capacity = (*(g.as_ptr() as *const DISK_GEOMETRY_EX)).DiskSize as u64;
                }
                let mut t = [0u64; 32];
                if ioctl(&h, IOCTL_STORAGE_QUERY_PROPERTY, &query(StorageDeviceTemperatureProperty), t.as_mut_ptr(), 256).is_some() {
                    let s = &*(t.as_ptr() as *const STORAGE_TEMPERATURE_DATA_DESCRIPTOR);
                    let v = s.TemperatureInfo[0].Temperature as i32;
                    if s.InfoCount > 0 && (1..150).contains(&v) {
                        d.temp = Some(v);
                    }
                }
            }
            for (_, c, free) in letters.iter().filter(|l| l.0 == idx) {
                if !d.letters.is_empty() {
                    d.letters.push(' ');
                }
                d.letters.push(*c);
                d.letters.push(':');
                d.free += free;
                d.system |= c.eq_ignore_ascii_case(&sys);
            }
            next.push((d, old.and_then(|o| o.1)));
        }
        self.disks = next;
    }

    pub fn sample(&mut self) -> Vec<DiskStat> {
        if self.age % 10 == 0 {
            self.rescan();
        }
        self.age += 1;
        for (d, prev) in &mut self.disks {
            let cur = open_device(&format!("\\\\.\\PhysicalDrive{}", d.index)).and_then(|h| unsafe {
                let mut p: DISK_PERFORMANCE = zeroed();
                ioctl(&h, IOCTL_DISK_PERFORMANCE, &[], &mut p, size_of::<DISK_PERFORMANCE>()).map(|_| DiskCounters {
                    read: p.BytesRead,
                    write: p.BytesWritten,
                    read_time: p.ReadTime,
                    write_time: p.WriteTime,
                    idle: p.IdleTime,
                    query: p.QueryTime,
                    ops: p.ReadCount.wrapping_add(p.WriteCount),
                })
            });
            if let (Some(a), Some(b)) = (*prev, cur) {
                let dt = (b.query - a.query) as f64;
                if dt > 0.0 {
                    let secs = dt / 1e7;
                    d.active = ((1.0 - (b.idle - a.idle) as f64 / dt) * 100.0).clamp(0.0, 100.0) as f32;
                    d.read = (b.read - a.read).max(0) as f64 / secs;
                    d.write = (b.write - a.write).max(0) as f64 / secs;
                    let ops = b.ops.wrapping_sub(a.ops);
                    let busy = (b.read_time - a.read_time + b.write_time - a.write_time).max(0) as f64;
                    d.latency = if ops > 0 { (busy / ops as f64 / 1e4) as f32 } else { 0.0 };
                }
            }
            *prev = cur;
        }
        self.disks.iter().map(|d| d.0.clone()).collect()
    }
}

// ---------------------------------------------------------------- Network adapters

#[derive(Clone, Default)]
pub struct NicStat {
    pub luid: u64,
    pub name: String,
    pub desc: String,
    pub kind: &'static str,
    pub ipv4: String,
    pub ipv6: String,
    pub dns: String,
    pub mac: String,
    /// Link speed, bits per second.
    pub link: u64,
    pub rx: f64,
    pub tx: f64,
}

pub struct NicSampler {
    nics: Vec<(NicStat, Option<(u64, u64)>)>,
    age: u32,
}

impl NicSampler {
    pub fn new() -> Self {
        NicSampler { nics: vec![], age: 0 }
    }

    fn rescan(&mut self) {
        use windows_sys::Win32::NetworkManagement::IpHelper::*;
        use windows_sys::Win32::Networking::WinSock::*;
        let mut next = vec![];
        unsafe {
            let mut len = 32 * 1024u32;
            let mut buf = vec![0u64; len as usize / 8];
            let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
            let mut r = GetAdaptersAddresses(AF_UNSPEC as u32, flags, null(), buf.as_mut_ptr().cast(), &mut len);
            if r == ERROR_BUFFER_OVERFLOW {
                buf.resize(len as usize / 8 + 1, 0);
                r = GetAdaptersAddresses(AF_UNSPEC as u32, flags, null(), buf.as_mut_ptr().cast(), &mut len);
            }
            if r != 0 {
                return;
            }
            let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
            while !a.is_null() {
                let x = &*a;
                a = x.Next;
                // Connected adapters only, and not loopback.
                if x.OperStatus != 1 || x.IfType == 24 || x.FirstUnicastAddress.is_null() {
                    continue;
                }
                let luid = x.Luid.Value;
                let mut n = NicStat {
                    luid,
                    name: from_wptr(x.FriendlyName),
                    desc: from_wptr(x.Description),
                    kind: match x.IfType {
                        6 => "Ethernet",
                        71 => "Wi-Fi",
                        243 | 244 => "Cellular",
                        53 | 131 | 23 => "VPN",
                        _ => "Network",
                    },
                    ..Default::default()
                };
                let mut u = x.FirstUnicastAddress;
                while !u.is_null() {
                    let sa = (*u).Address.lpSockaddr;
                    match (*sa).sa_family {
                        AF_INET if n.ipv4.is_empty() => n.ipv4 = sockaddr_text(sa),
                        AF_INET6 if n.ipv6.is_empty() => n.ipv6 = sockaddr_text(sa),
                        _ => {}
                    }
                    u = (*u).Next;
                }
                let mut d = x.FirstDnsServerAddress;
                let mut seen = 0;
                while !d.is_null() && seen < 2 {
                    if !n.dns.is_empty() {
                        n.dns.push_str(", ");
                    }
                    n.dns.push_str(&sockaddr_text((*d).Address.lpSockaddr));
                    seen += 1;
                    d = (*d).Next;
                }
                n.mac = x.PhysicalAddress[..(x.PhysicalAddressLength as usize).min(8)].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-");
                let old = self.nics.iter().find(|o| o.0.luid == luid);
                n.rx = old.map_or(0.0, |o| o.0.rx);
                n.tx = old.map_or(0.0, |o| o.0.tx);
                next.push((n, old.and_then(|o| o.1)));
            }
        }
        // Physical links first, then virtual ones.
        next.sort_by_key(|n| match n.0.kind {
            "Ethernet" if !is_virtual(&n.0.desc) => 0,
            "Wi-Fi" => 1,
            "Cellular" => 2,
            _ => 3,
        });
        self.nics = next;
    }

    pub fn sample(&mut self, dt: Option<f64>) -> Vec<NicStat> {
        use windows_sys::Win32::NetworkManagement::IpHelper::*;
        if self.age % 10 == 0 {
            self.rescan();
        }
        self.age += 1;
        for (n, prev) in &mut self.nics {
            unsafe {
                let mut row: MIB_IF_ROW2 = zeroed();
                row.InterfaceLuid.Value = n.luid;
                if GetIfEntry2(&mut row) != 0 {
                    continue;
                }
                n.link = row.TransmitLinkSpeed.max(row.ReceiveLinkSpeed);
                if n.link == u64::MAX {
                    n.link = 0;
                }
                if let (Some((r, t)), Some(d)) = (*prev, dt) {
                    n.rx = row.InOctets.saturating_sub(r) as f64 / d;
                    n.tx = row.OutOctets.saturating_sub(t) as f64 / d;
                }
                *prev = Some((row.InOctets, row.OutOctets));
            }
        }
        self.nics.iter().map(|n| n.0.clone()).collect()
    }
}

fn is_virtual(desc: &str) -> bool {
    let d = desc.to_lowercase();
    ["virtual", "hyper-v", "vmware", "virtualbox", "tap", "wsl", "tunnel"].iter().any(|k| d.contains(k))
}

/// # Safety
/// `sa` must point at a valid IPv4 or IPv6 socket address.
unsafe fn sockaddr_text(sa: *const windows_sys::Win32::Networking::WinSock::SOCKADDR) -> String {
    use windows_sys::Win32::Networking::WinSock::*;
    match (*sa).sa_family {
        AF_INET => {
            let b = (*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes();
            std::net::Ipv4Addr::from(b).to_string()
        }
        AF_INET6 => std::net::Ipv6Addr::from((*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte).to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_smbios_memory_modules() {
        let mut m = vec![0u8; 0x28];
        m[0] = 17;
        m[1] = 0x28;
        m[0x0C..0x0E].copy_from_slice(&0x7FFFu16.to_le_bytes());
        m[0x0E] = 9;
        m[0x12] = 34;
        m[0x15..0x17].copy_from_slice(&5600u16.to_le_bytes());
        m[0x1C..0x20].copy_from_slice(&32768u32.to_le_bytes());
        m[0x20..0x22].copy_from_slice(&6000u16.to_le_bytes());
        let mut empty = vec![0u8; 0x28];
        empty[0] = 17;
        empty[1] = 0x28;
        let mut t = m;
        t.extend(b"DIMM_A1\0\0");
        t.extend(empty);
        t.extend([0, 0]);
        t.extend([127, 4, 0, 0, 0, 0]);
        let f = parse_smbios(&t);
        assert_eq!((f.slots, f.used_slots, f.mts), (2, 1, 6000));
        assert_eq!((f.form, f.kind, f.installed), ("DIMM", "DDR5", 32 << 30));
    }

    #[test]
    fn smbios_survives_truncated_tables() {
        for n in 0..60 {
            let mut t = vec![17u8, 0x28];
            t.resize(n, 1);
            parse_smbios(&t);
        }
    }
}
