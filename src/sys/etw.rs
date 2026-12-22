//! Per-process network rates. Windows keeps no such counter, so this listens to the kernel's network
//! events, the way Task Manager does. The session exists only while the window is visible.
use crate::util::w;
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::sync::{Arc, Mutex};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Diagnostics::Etw::*;

const SESSION: &str = "BouncerTaskManager-Net";
const KERNEL_NETWORK: GUID = GUID::from_u128(0x7DD42A49_5329_4832_8DFD_43D979153A88);
const IDS: [u16; 8] = [10, 11, 26, 27, 42, 43, 58, 59];

type Bytes = Arc<Mutex<HashMap<u32, u64>>>;

pub struct NetTrace {
    session: CONTROLTRACE_HANDLE,
    bytes: Bytes,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[repr(C)]
struct Props {
    p: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn props() -> Props {
    let mut p: Props = unsafe { zeroed() };
    p.p.Wnode.BufferSize = size_of::<Props>() as u32;
    p.p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.p.Wnode.ClientContext = 1;
    p.p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.p.BufferSize = 64;
    p.p.MinimumBuffers = 4;
    p.p.MaximumBuffers = 32;
    p.p.FlushTimer = 1;
    p.p.LoggerNameOffset = std::mem::offset_of!(Props, name) as u32;
    p
}

unsafe extern "system" fn on_event(e: *mut EVENT_RECORD) {
    let e = &*e;
    if e.EventHeader.ProviderId.data1 != KERNEL_NETWORK.data1 || e.UserDataLength < 8 || e.UserContext.is_null() {
        return;
    }
    // Every one of these events starts with { u32 pid; u32 size; ... }.
    let d = e.UserData as *const u32;
    let (pid, size) = (d.read_unaligned(), d.add(1).read_unaligned());
    let map = &*(e.UserContext as *const Mutex<HashMap<u32, u64>>);
    if let Ok(mut m) = map.lock() {
        *m.entry(pid).or_default() += size as u64;
    }
}

/// True once the app is leaving. Held while a session starts, so none can start unnoticed.
static LEAVING: Mutex<bool> = Mutex::new(false);

/// Call before the process ends. Windows keeps a session going after its owner is gone, collecting
/// events for nobody.
pub fn shutdown() {
    *LEAVING.lock().unwrap_or_else(|e| e.into_inner()) = true;
    stop_session();
}

/// Ends a session left behind by a crash, or this one.
pub fn stop_session() {
    let mut p = props();
    unsafe { ControlTraceW(zeroed(), w(SESSION).as_ptr(), &mut p.p, EVENT_TRACE_CONTROL_STOP) };
}

impl NetTrace {
    /// Needs admin. None when Windows refuses.
    pub fn start() -> Option<NetTrace> {
        let leaving = LEAVING.lock().unwrap_or_else(|e| e.into_inner());
        if *leaving {
            return None;
        }
        unsafe {
            let name = w(SESSION);
            let mut h: CONTROLTRACE_HANDLE = zeroed();
            let mut p = props();
            let mut r = StartTraceW(&mut h, name.as_ptr(), &mut p.p);
            if r == ERROR_ALREADY_EXISTS {
                stop_session();
                p = props();
                r = StartTraceW(&mut h, name.as_ptr(), &mut p.p);
            }
            if r != 0 {
                return None;
            }
            // Ask only for the send/receive events, filtered in the kernel.
            #[repr(C)]
            struct Filter {
                on: u8,
                res: u8,
                count: u16,
                ids: [u16; 8],
            }
            let f = Filter { on: 1, res: 0, count: 8, ids: IDS };
            let mut desc = EVENT_FILTER_DESCRIPTOR { Ptr: &f as *const Filter as u64, Size: size_of::<Filter>() as u32, Type: EVENT_FILTER_TYPE_EVENT_ID };
            let mut ep: ENABLE_TRACE_PARAMETERS = zeroed();
            ep.Version = 2;
            ep.EnableFilterDesc = &mut desc;
            ep.FilterDescCount = 1;
            // 0x10 | 0x20: the IPv4 and IPv6 keywords.
            if EnableTraceEx2(h, &KERNEL_NETWORK, EVENT_CONTROL_CODE_ENABLE_PROVIDER, TRACE_LEVEL_INFORMATION as u8, 0x30, 0, 0, &ep) != 0 {
                stop_session();
                return None;
            }
            let bytes: Bytes = Default::default();
            let ctx = bytes.clone();
            let thread = std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(move || {
                    let mut name = w(SESSION);
                    let mut log: EVENT_TRACE_LOGFILEW = zeroed();
                    log.LoggerName = name.as_mut_ptr();
                    log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
                    log.Anonymous2.EventRecordCallback = Some(on_event);
                    log.Context = Arc::as_ptr(&ctx) as *mut _;
                    let t = OpenTraceW(&mut log);
                    if t.Value != u64::MAX {
                        // Returns once the session is stopped.
                        ProcessTrace(&t, 1, std::ptr::null(), std::ptr::null());
                        CloseTrace(t);
                    }
                })
                .ok()?;
            Some(NetTrace { session: h, bytes, thread: Some(thread) })
        }
    }

    /// Bytes moved per process since the last call.
    pub fn take(&self) -> HashMap<u32, u64> {
        self.bytes.lock().map(|mut m| std::mem::take(&mut *m)).unwrap_or_default()
    }
}

impl Drop for NetTrace {
    fn drop(&mut self) {
        let mut p = props();
        unsafe { ControlTraceW(self.session, std::ptr::null(), &mut p.p, EVENT_TRACE_CONTROL_STOP) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
