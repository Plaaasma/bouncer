//! GPU figures straight from the graphics kernel, the same source Task Manager uses. No D3D device is
//! created, which would load the full driver and cost about 50 MB.
use super::procs::*;
use crate::util::*;
use std::collections::{HashMap, HashSet};
use std::mem::{size_of, zeroed};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows_sys::Wdk::Graphics::Direct3D::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Threading::*;

#[derive(Clone, Default)]
pub struct GpuStat {
    pub name: String,
    pub driver: String,
    pub location: String,
    /// Busiest engine, 0..100.
    pub util: f32,
    pub engines: Vec<(String, f32)>,
    pub dedicated: u64,
    pub dedicated_total: u64,
    pub shared: u64,
    pub shared_total: u64,
    pub temp: Option<f32>,
    pub fan: Option<u32>,
    pub npu: bool,
}

struct Adapter {
    handle: u32,
    luid: LUID,
    segments: Vec<bool>,
    stat: GpuStat,
    running: Vec<i64>,
}

#[derive(Default)]
struct ProcGpu {
    key: ProcKey,
    running: Vec<i64>,
    idle: u32,
}

pub struct GpuSampler {
    adapters: Vec<Adapter>,
    procs: HashMap<u32, ProcGpu>,
    /// Processes last seen in Efficiency mode. Checked while the handle is open for the GPU probe.
    eco: HashSet<ProcKey>,
    tick: u32,
}

const TYPE_ADAPTER: i32 = 0;
const TYPE_PROCESS_ADAPTER: i32 = 2;
const TYPE_SEGMENT: i32 = 3;
const TYPE_PROCESS_SEGMENT: i32 = 4;
const TYPE_NODE: i32 = 5;
const TYPE_PROCESS_NODE: i32 = 6;

fn stats(kind: i32, luid: LUID, process: HANDLE, index: u32) -> Option<D3DKMT_QUERYSTATISTICS_RESULT> {
    unsafe {
        let mut q: D3DKMT_QUERYSTATISTICS = zeroed();
        q.Type = kind;
        q.AdapterLuid = luid;
        q.hProcess = process;
        q.Anonymous.QueryNode.NodeId = index;
        (D3DKMTQueryStatistics(&q) >= 0).then_some(q.QueryResult)
    }
}

unsafe fn info<T>(adapter: u32, kind: i32, v: &mut T) -> bool {
    let mut q = D3DKMT_QUERYADAPTERINFO { hAdapter: adapter, Type: kind, pPrivateDriverData: (v as *mut T).cast(), PrivateDriverDataSize: size_of::<T>() as u32 };
    D3DKMTQueryAdapterInfo(&mut q) >= 0
}

impl GpuSampler {
    pub fn new() -> Self {
        let mut s = GpuSampler { adapters: vec![], procs: HashMap::new(), eco: HashSet::new(), tick: 0 };
        s.enumerate();
        s
    }

    fn enumerate(&mut self) {
        unsafe {
            let mut list: [D3DKMT_ADAPTERINFO; 16] = zeroed();
            let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: 16, pAdapters: list.as_mut_ptr() };
            if D3DKMTEnumAdapters2(&mut e) < 0 {
                return;
            }
            for a in &list[..e.NumAdapters as usize] {
                let mut kind = 0u32;
                info(a.hAdapter, KMTQAITYPE_ADAPTERTYPE, &mut kind);
                let bit = |n: u32| kind & (1 << n) != 0;
                let (render, software, indirect, compute_only) = (bit(0), bit(2), bit(6), bit(11));
                let Some(r) = stats(TYPE_ADAPTER, a.AdapterLuid, std::ptr::null_mut(), 0).filter(|_| !software && !indirect && (render || compute_only)) else {
                    D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.hAdapter });
                    continue;
                };
                let (nseg, nnode) = (r.AdapterInformation.NbSegments, r.AdapterInformation.NodeCount);
                let mut g = GpuStat { npu: compute_only, ..Default::default() };
                let mut reg: D3DKMT_ADAPTERREGISTRYINFO = zeroed();
                if info(a.hAdapter, KMTQAITYPE_ADAPTERREGISTRYINFO, &mut reg) {
                    g.name = from_w(&reg.AdapterString);
                }
                if g.name.is_empty() {
                    g.name = if compute_only { "Neural processor".into() } else { "Graphics adapter".into() };
                }
                // Packed as four 16-bit parts.
                let mut umd = 0i64;
                if info(a.hAdapter, KMTQAITYPE_UMD_DRIVER_VERSION, &mut umd) && umd != 0 {
                    g.driver = format!("{}.{}.{}.{}", umd >> 48 & 0xFFFF, umd >> 32 & 0xFFFF, umd >> 16 & 0xFFFF, umd & 0xFFFF);
                }
                let mut addr: D3DKMT_ADAPTERADDRESS = zeroed();
                if info(a.hAdapter, KMTQAITYPE_ADAPTERADDRESS, &mut addr) {
                    g.location = format!("PCI bus {}, device {}, function {}", addr.BusNumber, addr.DeviceNumber, addr.FunctionNumber);
                }
                let mut seg: D3DKMT_SEGMENTSIZEINFO = zeroed();
                if info(a.hAdapter, KMTQAITYPE_GETSEGMENTSIZE, &mut seg) {
                    g.dedicated_total = seg.DedicatedVideoMemorySize + seg.DedicatedSystemMemorySize;
                    g.shared_total = seg.SharedSystemMemorySize;
                }
                for n in 0..nnode {
                    let mut m: D3DKMT_NODEMETADATA = zeroed();
                    m.NodeOrdinalAndAdapterIndex = n;
                    let name = if info(a.hAdapter, KMTQAITYPE_NODEMETADATA, &mut m) {
                        let friendly = m.NodeData.FriendlyName;
                        match m.NodeData.EngineType {
                            1 => "3D".to_string(),
                            2 => "Video decode".into(),
                            3 => "Video encode".into(),
                            4 => "Video processing".into(),
                            5 => "Scene assembly".into(),
                            6 => "Copy".into(),
                            7 => "Overlay".into(),
                            _ => {
                                let f = from_w(&friendly);
                                if f.is_empty() {
                                    format!("Engine {n}")
                                } else {
                                    f
                                }
                            }
                        }
                    } else {
                        format!("Engine {n}")
                    };
                    g.engines.push((name, 0.0));
                }
                let segments = (0..nseg).map(|i| stats(TYPE_SEGMENT, a.AdapterLuid, std::ptr::null_mut(), i).is_none_or(|s| s.SegmentInformation.Aperture != 0)).collect();
                self.adapters.push(Adapter { handle: a.hAdapter, luid: a.AdapterLuid, segments, stat: g, running: vec![] });
            }
        }
    }

    /// Updates `procs` with per-process GPU use and returns one entry per adapter.
    pub fn sample(&mut self, dt: Option<f64>, procs: &mut [Proc]) -> Vec<GpuStat> {
        self.tick = self.tick.wrapping_add(1);
        let cap = dt.map(|d| d * 1e7);
        let mut lost = false;
        for a in &mut self.adapters {
            let mut now = Vec::with_capacity(a.stat.engines.len());
            for i in 0..a.stat.engines.len() {
                match stats(TYPE_NODE, a.luid, std::ptr::null_mut(), i as u32) {
                    Some(r) => now.push(unsafe { r.NodeInformation.GlobalInformation.RunningTime }),
                    None => {
                        lost = true;
                        now.push(0);
                    }
                }
            }
            a.stat.util = 0.0;
            for (i, e) in a.stat.engines.iter_mut().enumerate() {
                e.1 = match (a.running.get(i), cap) {
                    (Some(p), Some(c)) => ((now[i] - p).max(0) as f64 / c * 100.0).min(100.0) as f32,
                    _ => 0.0,
                };
                a.stat.util = a.stat.util.max(e.1);
            }
            a.running = now;
            a.stat.dedicated = 0;
            a.stat.shared = 0;
            for (i, aperture) in a.segments.iter().enumerate() {
                if let Some(r) = stats(TYPE_SEGMENT, a.luid, std::ptr::null_mut(), i as u32) {
                    let b = unsafe { r.SegmentInformation.BytesResident };
                    if *aperture {
                        a.stat.shared += b;
                    } else {
                        a.stat.dedicated += b;
                    }
                }
            }
            unsafe {
                let mut p: D3DKMT_ADAPTER_PERFDATA = zeroed();
                if info(a.handle, KMTQAITYPE_ADAPTERPERFDATA, &mut p) {
                    // Tenths of a degree.
                    a.stat.temp = (p.Temperature > 0 && p.Temperature < 2000).then_some(p.Temperature as f32 / 10.0);
                    a.stat.fan = (p.FanRPM > 0).then_some(p.FanRPM);
                }
            }
        }
        self.per_process(cap, procs);
        // Driver update or adapter removed: start over with whatever is there now.
        if lost {
            self.close();
            self.enumerate();
        }
        self.adapters.iter().map(|a| a.stat.clone()).collect()
    }

    fn per_process(&mut self, cap: Option<f64>, procs: &mut [Proc]) {
        let tick = self.tick;
        let all = tick <= 1 || PROBE_ALL.swap(false, Relaxed);
        if tick % 64 == 0 {
            let live: HashSet<ProcKey> = procs.iter().map(|p| p.info.key).collect();
            self.eco.retain(|k| live.contains(k));
        }
        for p in procs.iter_mut() {
            let key = p.info.key;
            let known = self.procs.get(&key.pid).is_some_and(|g| g.key == key);
            // Few processes touch the GPU. Probe the rest in rotation, an eighth of them each time,
            // and everything at once on the first pass.
            if !known && !all && (key.pid / 4 + tick) % 8 != 0 && !p.window {
                p.eco = self.eco.contains(&key);
                continue;
            }
            let Some(h) = Handle::new(unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, key.pid) }) else { continue };
            p.eco = eco(h.0);
            if p.eco {
                self.eco.insert(key);
            } else {
                self.eco.remove(&key);
            }
            let mut running = vec![];
            let mut uses = false;
            let mut mem = 0;
            for a in &self.adapters {
                let on = stats(TYPE_PROCESS_ADAPTER, a.luid, h.0, 0).is_some_and(|r| unsafe { r.ProcessAdapterInformation.NodeCount != 0 });
                if !on {
                    running.resize(running.len() + a.stat.engines.len(), 0);
                    continue;
                }
                uses = true;
                for n in 0..a.stat.engines.len() {
                    running.push(stats(TYPE_PROCESS_NODE, a.luid, h.0, n as u32).map_or(0, |r| unsafe { r.ProcessNodeInformation.RunningTime }));
                }
                for (i, aperture) in a.segments.iter().enumerate() {
                    if !aperture {
                        mem += stats(TYPE_PROCESS_SEGMENT, a.luid, h.0, i as u32).map_or(0, |r| unsafe { r.ProcessSegmentInformation.BytesCommitted });
                    }
                }
            }
            if !uses {
                if known {
                    self.procs.remove(&key.pid);
                }
                continue;
            }
            p.gpu_mem = mem;
            let g = self.procs.entry(key.pid).or_default();
            if g.key == key && g.running.len() == running.len() {
                if let Some(c) = cap {
                    let best = g.running.iter().zip(&running).map(|(a, b)| (b - a).max(0)).max().unwrap_or(0);
                    p.gpu = (best as f64 / c * 100.0).min(100.0) as f32;
                }
            }
            g.key = key;
            g.running = running;
            g.idle = tick;
        }
        self.procs.retain(|_, g| g.idle == tick);
    }

    fn close(&mut self) {
        for a in self.adapters.drain(..) {
            unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.handle }) };
        }
    }
}

impl Drop for GpuSampler {
    fn drop(&mut self) {
        self.close();
    }
}

/// Makes the next sample look at every process, so a change just made shows up at once.
pub static PROBE_ALL: AtomicBool = AtomicBool::new(false);

/// Whether Windows is running the process in Efficiency mode.
pub fn eco(h: HANDLE) -> bool {
    unsafe {
        let mut s: PROCESS_POWER_THROTTLING_STATE = zeroed();
        s.Version = 1;
        GetProcessInformation(h, ProcessPowerThrottling, (&mut s as *mut PROCESS_POWER_THROTTLING_STATE).cast(), size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32) != 0
            && s.ControlMask & 1 != 0
            && s.StateMask & 1 != 0
    }
}

const _: () = assert!(size_of::<D3DKMT_QUERYSTATISTICS>() == 0x328);
