//! Signed-in users.
#![allow(non_upper_case_globals)]
use crate::util::*;
use std::ptr::null_mut;
use windows_sys::Win32::System::RemoteDesktop::*;

#[derive(Clone, Default)]
pub struct Session {
    pub id: u32,
    pub user: String,
    pub client: String,
    pub state: &'static str,
}

unsafe fn text(id: u32, class: i32) -> String {
    let mut p = null_mut();
    let mut n = 0;
    if WTSQuerySessionInformationW(null_mut(), id, class, &mut p, &mut n) == 0 {
        return String::new();
    }
    let s = from_wptr(p);
    WTSFreeMemory(p.cast());
    s
}

pub fn list() -> Vec<Session> {
    let mut out = vec![];
    unsafe {
        let mut p = null_mut();
        let mut n = 0;
        if WTSEnumerateSessionsW(null_mut(), 0, 1, &mut p, &mut n) == 0 {
            return out;
        }
        for s in std::slice::from_raw_parts(p, n as usize) {
            let user = text(s.SessionId, WTSUserName);
            if user.is_empty() {
                continue;
            }
            out.push(Session {
                id: s.SessionId,
                user,
                client: text(s.SessionId, WTSClientName),
                state: match s.State {
                    WTSActive => "Active",
                    WTSConnected => "Connected",
                    WTSDisconnected => "Disconnected",
                    WTSIdle => "Idle",
                    _ => "Other",
                },
            });
        }
        WTSFreeMemory(p.cast());
    }
    out
}

pub fn disconnect(id: u32) -> Result<(), String> {
    if unsafe { WTSDisconnectSession(null_mut(), id, 0) } == 0 {
        Err(last_err())
    } else {
        Ok(())
    }
}

pub fn sign_out(id: u32) -> Result<(), String> {
    if unsafe { WTSLogoffSession(null_mut(), id, 0) } == 0 {
        Err(last_err())
    } else {
        Ok(())
    }
}
