//! Open TCP and UDP endpoints with their owning processes.
use crate::util::*;
use std::net::IpAddr;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

#[derive(Clone, PartialEq)]
pub struct Conn {
    pub pid: u32,
    pub tcp: bool,
    pub local: IpAddr,
    pub lport: u16,
    pub remote: Option<(IpAddr, u16)>,
    /// MIB_TCP_STATE, 0 for UDP.
    pub state: u32,
}
impl Conn {
    pub fn state_name(&self) -> &'static str {
        match self.state {
            1 => "Closed",
            2 => "Listening",
            3 => "SYN sent",
            4 => "SYN received",
            5 => "Established",
            6 => "FIN wait 1",
            7 => "FIN wait 2",
            8 => "Close wait",
            9 => "Closing",
            10 => "Last ACK",
            11 => "Time wait",
            12 => "Deleting",
            _ => "",
        }
    }
    pub fn proto(&self) -> &'static str {
        match (self.tcp, self.local.is_ipv4()) {
            (true, true) => "TCP",
            (true, false) => "TCPv6",
            (false, true) => "UDP",
            (false, false) => "UDPv6",
        }
    }
    pub fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.pid, self.tcp, self.local, self.lport, self.remote).hash(&mut h);
        h.finish() & !(1 << 63)
    }
}

fn port(p: u32) -> u16 {
    u16::from_be(p as u16)
}

unsafe fn table(tcp: bool, family: u16, buf: &mut Vec<u64>) -> bool {
    if buf.is_empty() {
        buf.resize(8192, 0);
    }
    for _ in 0..4 {
        let mut n = (buf.len() * 8) as u32;
        let r = if tcp {
            GetExtendedTcpTable(buf.as_mut_ptr().cast(), &mut n, 0, family as u32, TCP_TABLE_OWNER_PID_ALL, 0)
        } else {
            GetExtendedUdpTable(buf.as_mut_ptr().cast(), &mut n, 0, family as u32, UDP_TABLE_OWNER_PID, 0)
        };
        match r {
            0 => return true,
            ERROR_INSUFFICIENT_BUFFER => buf.resize(n as usize / 8 + 512, 0),
            _ => return false,
        }
    }
    false
}

pub fn list() -> Vec<Conn> {
    let mut out = Vec::with_capacity(1024);
    let mut buf: Vec<u64> = vec![];
    unsafe {
        // SAFETY (all four): a table is a u32 count followed by that many rows at the row's alignment.
        if table(true, AF_INET, &mut buf) {
            let t = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
            for r in std::slice::from_raw_parts(t.table.as_ptr(), t.dwNumEntries as usize) {
                let remote = (IpAddr::from(r.dwRemoteAddr.to_ne_bytes()), port(r.dwRemotePort));
                out.push(Conn {
                    pid: r.dwOwningPid,
                    tcp: true,
                    local: IpAddr::from(r.dwLocalAddr.to_ne_bytes()),
                    lport: port(r.dwLocalPort),
                    remote: (r.dwState != 2).then_some(remote),
                    state: r.dwState,
                });
            }
        }
        if table(true, AF_INET6, &mut buf) {
            let t = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
            for r in std::slice::from_raw_parts(t.table.as_ptr(), t.dwNumEntries as usize) {
                let remote = (IpAddr::from(r.ucRemoteAddr), port(r.dwRemotePort));
                out.push(Conn {
                    pid: r.dwOwningPid,
                    tcp: true,
                    local: IpAddr::from(r.ucLocalAddr),
                    lport: port(r.dwLocalPort),
                    remote: (r.dwState != 2).then_some(remote),
                    state: r.dwState,
                });
            }
        }
        if table(false, AF_INET, &mut buf) {
            let t = &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID);
            for r in std::slice::from_raw_parts(t.table.as_ptr(), t.dwNumEntries as usize) {
                out.push(Conn { pid: r.dwOwningPid, tcp: false, local: IpAddr::from(r.dwLocalAddr.to_ne_bytes()), lport: port(r.dwLocalPort), remote: None, state: 0 });
            }
        }
        if table(false, AF_INET6, &mut buf) {
            let t = &*(buf.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID);
            for r in std::slice::from_raw_parts(t.table.as_ptr(), t.dwNumEntries as usize) {
                out.push(Conn { pid: r.dwOwningPid, tcp: false, local: IpAddr::from(r.ucLocalAddr), lport: port(r.dwLocalPort), remote: None, state: 0 });
            }
        }
    }
    out
}

/// Drops an established IPv4 TCP connection. Windows offers no equivalent for IPv6.
pub fn close(c: &Conn) -> Result<(), String> {
    let (IpAddr::V4(l), Some((IpAddr::V4(r), rp)), true) = (c.local, c.remote, c.tcp) else {
        return Err("Windows can only close IPv4 TCP connections".into());
    };
    unsafe {
        let mut row: MIB_TCPROW_LH = std::mem::zeroed();
        row.Anonymous.dwState = 12;
        row.dwLocalAddr = u32::from_ne_bytes(l.octets());
        row.dwLocalPort = c.lport.to_be() as u32;
        row.dwRemoteAddr = u32::from_ne_bytes(r.octets());
        row.dwRemotePort = rp.to_be() as u32;
        match SetTcpEntry(&row) {
            0 => Ok(()),
            317 | ERROR_ACCESS_DENIED => Err("needs admin".into()),
            e => Err(win_err(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_our_own_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        let me = std::process::id();
        assert!(super::list().iter().any(|c| c.pid == me && c.tcp && c.lport == p && c.state == 2));
    }

    #[test]
    fn closes_a_connection() {
        use std::io::Read;
        if !crate::sys::actions::is_elevated() {
            return;
        }
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let mut a = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _b = l.accept().unwrap();
        a.set_read_timeout(Some(std::time::Duration::from_millis(500))).unwrap();
        let mine = a.local_addr().unwrap().port();
        let c = super::list().into_iter().find(|c| c.tcp && c.lport == mine && c.pid == std::process::id()).expect("listed");
        super::close(&c).unwrap();
        let e = a.read(&mut [0; 1]).unwrap_err();
        assert_ne!(e.kind(), std::io::ErrorKind::TimedOut, "still open: {e}");
    }
}
