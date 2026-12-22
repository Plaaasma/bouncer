//! Windows services: listing, start, stop, restart.
use crate::util::*;
use std::collections::HashMap;
use std::ptr::null;
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Services::*;

#[derive(Default)]
pub struct ServiceConfig {
    pub start: &'static str,
    pub desc: String,
    pub group: String,
}

#[derive(Clone)]
pub struct Service {
    pub name: Arc<str>,
    pub display: Arc<str>,
    pub pid: u32,
    pub state: u32,
    pub config: Arc<ServiceConfig>,
}
impl Service {
    pub fn state_name(&self) -> &'static str {
        match self.state {
            SERVICE_STOPPED => "Stopped",
            SERVICE_START_PENDING => "Starting",
            SERVICE_STOP_PENDING => "Stopping",
            SERVICE_RUNNING => "Running",
            SERVICE_CONTINUE_PENDING => "Resuming",
            SERVICE_PAUSE_PENDING => "Pausing",
            SERVICE_PAUSED => "Paused",
            _ => "Unknown",
        }
    }
}

struct Scm(SC_HANDLE);
impl Drop for Scm {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> Option<Scm> {
    let h = unsafe { OpenSCManagerW(null(), null(), access) };
    (!h.is_null()).then_some(Scm(h))
}

#[derive(Default)]
pub struct ServiceLister {
    names: HashMap<String, (Arc<str>, Arc<str>, Arc<ServiceConfig>)>,
    buf: Vec<u64>,
    full: bool,
}

impl ServiceLister {
    pub fn release(&mut self) {
        self.buf = Vec::new();
    }

    /// Forget cached settings, after something changed them.
    pub fn invalidate(&mut self) {
        self.names.clear();
    }

    /// `full` also reads start type and description, which costs a call per service the first time.
    pub fn list(&mut self, full: bool) -> Vec<Service> {
        if full && !self.full {
            self.names.clear();
        }
        self.full |= full;
        let Some(m) = manager(SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT) else { return vec![] };
        if self.buf.is_empty() {
            self.buf.resize(32 * 1024, 0);
        }
        let mut out = Vec::with_capacity(400);
        unsafe {
            let mut resume = 0u32;
            loop {
                let (mut need, mut n) = (0u32, 0u32);
                let ok = EnumServicesStatusExW(
                    m.0,
                    SC_ENUM_PROCESS_INFO,
                    SERVICE_WIN32,
                    SERVICE_STATE_ALL,
                    self.buf.as_mut_ptr().cast(),
                    (self.buf.len() * 8) as u32,
                    &mut need,
                    &mut n,
                    &mut resume,
                    null(),
                );
                if ok == 0 && GetLastError() != ERROR_MORE_DATA {
                    break;
                }
                let rows = std::slice::from_raw_parts(self.buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, n as usize);
                for r in rows {
                    let name = from_wptr(r.lpServiceName);
                    let known = self.names.entry(name).or_insert_with_key(|name| {
                        ((name.as_str()).into(), from_wptr(r.lpDisplayName).into(), Arc::new(if full { config(&m, r.lpServiceName) } else { ServiceConfig::default() }))
                    });
                    out.push(Service {
                        name: known.0.clone(),
                        display: known.1.clone(),
                        pid: r.ServiceStatusProcess.dwProcessId,
                        state: r.ServiceStatusProcess.dwCurrentState,
                        config: known.2.clone(),
                    });
                }
                if ok != 0 || n == 0 {
                    break;
                }
            }
        }
        out
    }
}

unsafe fn config(m: &Scm, name: *const u16) -> ServiceConfig {
    let mut c = ServiceConfig::default();
    let h = OpenServiceW(m.0, name, SERVICE_QUERY_CONFIG);
    if h.is_null() {
        return c;
    }
    let s = Scm(h);
    let mut buf = [0u64; 1024];
    let mut need = 0;
    if QueryServiceConfigW(s.0, buf.as_mut_ptr().cast(), 8192, &mut need) != 0 {
        let q = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
        c.start = match q.dwStartType {
            SERVICE_AUTO_START => "Automatic",
            SERVICE_DEMAND_START => "Manual",
            SERVICE_DISABLED => "Disabled",
            SERVICE_BOOT_START => "Boot",
            SERVICE_SYSTEM_START => "System",
            _ => "",
        };
        // "svchost.exe -k netsvcs -p" belongs to group netsvcs.
        let cmd = from_wptr(q.lpBinaryPathName);
        if let Some(i) = cmd.find("-k ") {
            c.group = cmd[i + 3..].split(' ').next().unwrap_or("").to_string();
        }
    }
    if c.start == "Automatic"
        && QueryServiceConfig2W(s.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, buf.as_mut_ptr().cast(), 8192, &mut need) != 0
        && (*(buf.as_ptr() as *const i32)) != 0
    {
        c.start = "Automatic (delayed)";
    }
    if QueryServiceConfig2W(s.0, SERVICE_CONFIG_DESCRIPTION, buf.as_mut_ptr().cast(), 8192, &mut need) != 0 {
        c.desc = from_wptr((*(buf.as_ptr() as *const SERVICE_DESCRIPTIONW)).lpDescription);
    }
    c
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

/// Blocks until the service settles, for up to 20 seconds. Run on a worker thread.
pub fn control(name: &str, what: ServiceAction) -> Result<(), String> {
    let m = manager(SC_MANAGER_CONNECT).ok_or_else(last_err)?;
    let h = unsafe { OpenServiceW(m.0, w(name).as_ptr(), SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS) };
    if h.is_null() {
        return Err(last_err());
    }
    let s = Scm(h);
    if what != ServiceAction::Start {
        stop(&s)?;
    }
    if what != ServiceAction::Stop {
        if unsafe { StartServiceW(s.0, 0, null()) } == 0 {
            return Err(last_err());
        }
        wait(&s, SERVICE_RUNNING)?;
    }
    Ok(())
}

fn stop(s: &Scm) -> Result<(), String> {
    unsafe {
        // Running dependents block a stop, so stop those first. Restart doesn't bring them back up,
        // so refuse instead and say which ones are in the way.
        let mut buf = [0u64; 2048];
        let (mut need, mut n) = (0, 0);
        if EnumDependentServicesW(s.0, SERVICE_ACTIVE, buf.as_mut_ptr().cast(), 16384, &mut need, &mut n) != 0 && n > 0 {
            let rows = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUSW, n as usize);
            let names: Vec<String> = rows.iter().map(|r| from_wptr(r.lpDisplayName)).collect();
            return Err(format!("these running services depend on it: {}", names.join(", ")));
        }
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        if ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) == 0 {
            let e = GetLastError();
            if e != ERROR_SERVICE_NOT_ACTIVE {
                return Err(win_err(e));
            }
        }
    }
    wait(s, SERVICE_STOPPED)
}

fn wait(s: &Scm, want: u32) -> Result<(), String> {
    for _ in 0..200 {
        unsafe {
            let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
            let mut need = 0;
            if QueryServiceStatusEx(s.0, SC_STATUS_PROCESS_INFO, (&mut st as *mut SERVICE_STATUS_PROCESS).cast(), std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32, &mut need)
                == 0
            {
                return Err(last_err());
            }
            if st.dwCurrentState == want {
                return Ok(());
            }
            if want == SERVICE_RUNNING && st.dwCurrentState == SERVICE_STOPPED {
                return Err(match st.dwWin32ExitCode {
                    0 => "it stopped again right away".into(),
                    e => win_err(e),
                });
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("it didn't respond within 20 seconds".into())
}
