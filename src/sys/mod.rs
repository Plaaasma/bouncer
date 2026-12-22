//! Data collection. A single sampler thread owns all of it and hands finished snapshots to the UI,
//! so the window never waits on Windows. While the window is hidden the thread is parked and uses
//! no CPU at all.
pub mod actions;
pub mod conns;
pub mod details;
pub mod etw;
pub mod gpu;
pub mod locks;
pub mod nt;
pub mod procs;
pub mod services;
pub mod sessions;
pub mod startup;
pub mod system;
pub mod windows;

use procs::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Extra data only some pages need.
pub const WANT_CONNS: u32 = 1;
pub const WANT_SERVICES: u32 = 2;
pub const WANT_SESSIONS: u32 = 4;
pub const WANT_MHZ: u32 = 8;

pub struct Snapshot {
    /// False on the first sample after opening, when there is nothing to compare against yet.
    pub rates: bool,
    pub procs: Vec<Proc>,
    pub cpu: system::CpuStat,
    pub mem: system::MemStat,
    pub disks: Vec<system::DiskStat>,
    pub nics: Vec<system::NicStat>,
    pub gpus: Vec<gpu::GpuStat>,
    pub threads: Option<(ProcKey, Vec<ThreadRow>)>,
    pub conns: Option<Vec<conns::Conn>>,
    pub services: Option<Vec<services::Service>>,
    pub sessions: Option<Vec<sessions::Session>>,
    /// Services hosted by each process.
    pub hosted: Arc<HashMap<u32, String>>,
    pub windows: HashMap<u32, windows::WinInfo>,
    pub net_ok: bool,
    pub disk_exact: bool,
    pub uptime_ms: u64,
    /// How long collecting this took, in total and by stage.
    pub cost_ms: f32,
    pub stages: Vec<(&'static str, f32)>,
}
impl Snapshot {
    pub fn find(&self, key: ProcKey) -> Option<&Proc> {
        self.procs.iter().find(|p| p.info.key == key)
    }
    pub fn by_pid(&self, pid: u32) -> Option<&Proc> {
        self.procs.iter().find(|p| p.info.key.pid == pid)
    }
}

pub enum Cmd {
    /// Start sampling at this interval. Zero means paused.
    Run(u32),
    Hide,
    /// Sample right now, for example after ending a process.
    Now,
    /// Service settings changed, so read them again.
    ServicesChanged,
}

pub struct Shared {
    pub wants: AtomicU32,
    pub focus: Mutex<Option<ProcKey>>,
    latest: Mutex<Option<Box<Snapshot>>>,
}
impl Shared {
    pub fn take(&self) -> Option<Box<Snapshot>> {
        self.latest.lock().ok()?.take()
    }
}

pub struct SamplerHandle {
    pub shared: Arc<Shared>,
    pub tx: mpsc::Sender<Cmd>,
}

/// Starts the sampler. `ready` is called from its thread whenever a new snapshot is waiting, and
/// `images` whenever new executables need their icon and description loaded.
pub fn start(ready: impl Fn() + Send + 'static, images: impl Fn(NewImages) + Send + 'static) -> SamplerHandle {
    let shared = Arc::new(Shared { wants: AtomicU32::new(0), focus: Mutex::new(None), latest: Mutex::new(None) });
    let (tx, rx) = mpsc::channel();
    let s = shared.clone();
    std::thread::Builder::new()
        .name("sampler".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            use windows_sys::Win32::System::Threading::*;
            // Stay responsive when something else is eating every core.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
            run(rx, s, ready, images)
        })
        .expect("sampler thread");
    SamplerHandle { shared, tx }
}

fn run(rx: mpsc::Receiver<Cmd>, shared: Arc<Shared>, ready: impl Fn(), images: impl Fn(NewImages)) {
    let mut c = Collector::new();
    let mut interval: Option<u32> = None;
    let mut next = Instant::now();
    loop {
        let cmd = match interval {
            None | Some(0) => match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            },
            Some(_) => match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            },
        };
        match cmd {
            Some(Cmd::Hide) => {
                interval = None;
                c.release();
                if let Ok(mut l) = shared.latest.lock() {
                    *l = None;
                }
                continue;
            }
            Some(Cmd::Run(ms)) => interval = Some(ms),
            Some(Cmd::ServicesChanged) => c.services.invalidate(),
            Some(Cmd::Now) if interval.is_none() => continue,
            Some(Cmd::Now) | None => {}
        }
        if interval.is_none() {
            continue;
        }
        let started = Instant::now();
        let mut fresh = vec![];
        let focus = shared.focus.lock().map(|f| *f).unwrap_or(None);
        let snap = c.sample(shared.wants.load(Relaxed), focus, &mut fresh);
        if !fresh.is_empty() {
            images(fresh);
        }
        let rates = snap.rates;
        if let Ok(mut l) = shared.latest.lock() {
            *l = Some(Box::new(snap));
        }
        ready();
        let ms = interval.unwrap_or(1000).max(1) as u64;
        // The first sample only sets a baseline, so follow it quickly with one that has rates.
        let wait = if rates { ms } else { 250 };
        next = started + Duration::from_millis(wait);
        // A paused window still needs that second sample.
        if !rates && interval == Some(0) {
            std::thread::sleep(Duration::from_millis(250));
            let mut fresh = vec![];
            let snap = c.sample(shared.wants.load(Relaxed), focus, &mut fresh);
            if let Ok(mut l) = shared.latest.lock() {
                *l = Some(Box::new(snap));
            }
            ready();
        }
    }
}

pub struct Collector {
    procs: ProcSampler,
    cpu: system::CpuSampler,
    disks: system::DiskSampler,
    nics: system::NicSampler,
    gpu: Option<gpu::GpuSampler>,
    net: Option<etw::NetTrace>,
    /// When to try starting `net` again.
    net_next: Option<Instant>,
    services: services::ServiceLister,
    hosted: Arc<HashMap<u32, String>>,
    hosts: Vec<u32>,
    last: Option<Instant>,
    base_mhz: u32,
    cpus: u32,
}

impl Collector {
    pub fn new() -> Self {
        for p in [nt::SE_DEBUG_PRIVILEGE, nt::SE_PROFILE_SINGLE_PROCESS_PRIVILEGE, nt::SE_INC_WORKING_SET_PRIVILEGE] {
            nt::enable_privilege(p);
        }
        Collector {
            procs: ProcSampler::new(),
            cpu: system::CpuSampler::new(),
            disks: system::DiskSampler::new(),
            nics: system::NicSampler::new(),
            gpu: None,
            net: None,
            net_next: None,
            services: Default::default(),
            hosted: Default::default(),
            hosts: vec![],
            last: None,
            base_mhz: system::CpuFacts::load().base_mhz,
            cpus: system::logical_processors(),
        }
    }

    /// Lets go of everything that costs memory or events while nobody is looking.
    pub fn release(&mut self) {
        self.net = None;
        self.net_next = None;
        self.gpu = None;
        self.procs.release();
        self.services.release();
        self.cpu = system::CpuSampler::new();
        self.disks = system::DiskSampler::new();
        self.nics = system::NicSampler::new();
        self.last = None;
    }

    pub fn sample(&mut self, wants: u32, focus: Option<ProcKey>, fresh: &mut NewImages) -> Snapshot {
        let t = Instant::now();
        let mut stages = Vec::with_capacity(12);
        let mut mark = t;
        let mut stage = |name| {
            let n = Instant::now();
            stages.push((name, n.duration_since(mark).as_secs_f32() * 1000.0));
            mark = n;
        };
        if self.net.is_none() && self.net_next.is_none_or(|n| t >= n) {
            self.net_next = Some(t + Duration::from_secs(10));
            self.net = etw::NetTrace::start();
        }
        let dt = self.last.map(|l| t.duration_since(l).as_secs_f64()).filter(|d| *d > 0.01);
        self.last = Some(t);

        stage("trace");
        let cpu = self.cpu.sample(wants & WANT_MHZ != 0, self.base_mhz);
        stage("cpu");
        let (mut list, threads) = self.procs.sample(dt, (cpu.total - cpu.interrupts).max(0.0), self.cpus, focus, fresh);
        stage("processes");
        let mut mem = system::memory();
        stage("memory");
        let wins = windows::scan();
        let net = self.net.as_ref().map(|n| n.take());
        for p in &mut list {
            if let Some(w) = wins.get(&p.info.key.pid) {
                p.window = true;
                if w.hung && p.state == State::Running {
                    p.state = State::NotResponding;
                }
            }
            if let (Some(n), Some(d)) = (&net, dt) {
                p.net = n.get(&p.info.key.pid).map_or(0.0, |b| (*b as f64 / d) as f32);
            }
            if &*p.info.name == "Memory Compression" {
                mem.compressed = p.ws;
            }
        }
        stage("windows");
        let gpus = self.gpu.get_or_insert_with(gpu::GpuSampler::new).sample(dt, &mut list);

        stage("gpu");
        // Which services live in which process changes only when a host comes or goes.
        let hosts: Vec<u32> = list.iter().filter(|p| p.info.session == 0 && p.info.ppid != 4).map(|p| p.info.key.pid).collect();
        let mut services = None;
        if hosts != self.hosts || wants & WANT_SERVICES != 0 {
            let all = self.services.list(wants & WANT_SERVICES != 0);
            let mut m: HashMap<u32, String> = HashMap::new();
            for s in all.iter().filter(|s| s.pid != 0) {
                let e = m.entry(s.pid).or_default();
                if !e.is_empty() {
                    e.push_str(", ");
                }
                e.push_str(&s.display);
            }
            self.hosted = Arc::new(m);
            self.hosts = hosts;
            if wants & WANT_SERVICES != 0 {
                services = Some(all);
            }
        }
        stage("services");
        let disks = self.disks.sample();
        stage("disks");
        let nics = self.nics.sample(dt);
        stage("nics");
        let conns = (wants & WANT_CONNS != 0).then(conns::list);
        let sessions = (wants & WANT_SESSIONS != 0).then(sessions::list);
        stage("other");
        Snapshot {
            rates: dt.is_some(),
            cpu,
            mem,
            disks,
            nics,
            gpus,
            threads,
            conns,
            services,
            sessions,
            hosted: self.hosted.clone(),
            windows: wins,
            net_ok: self.net.is_some(),
            disk_exact: self.procs.has_disk_counters(),
            uptime_ms: unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() },
            procs: list,
            stages,
            cost_ms: t.elapsed().as_secs_f32() * 1000.0,
        }
    }
}
