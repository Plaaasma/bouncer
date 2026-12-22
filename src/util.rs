//! Small helpers shared by everything: UTF-16 strings, owned handles, formatting.
use windows_sys::Win32::Foundation::*;

/// UTF-8 to NUL-terminated UTF-16.
pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 buffer to String, stopping at the first NUL.
pub fn from_w(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}

/// # Safety
/// `p` must be null or point at a NUL-terminated UTF-16 string.
pub unsafe fn from_wptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// A kernel handle closed on drop. Null and INVALID_HANDLE_VALUE both count as "none".
pub struct Handle(pub HANDLE);
impl Handle {
    pub fn new(h: HANDLE) -> Option<Handle> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Handle(h))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
unsafe impl Send for Handle {}

/// Human-readable text for a Win32 error code.
pub fn win_err(code: u32) -> String {
    use windows_sys::Win32::System::Diagnostics::Debug::*;
    let mut buf = [0u16; 512];
    let n = unsafe { FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, std::ptr::null(), code, 0, buf.as_mut_ptr(), buf.len() as u32, std::ptr::null()) };
    let s = String::from_utf16_lossy(&buf[..n as usize]);
    let s = s.trim();
    if s.is_empty() {
        format!("error {code}")
    } else {
        s.to_string()
    }
}

pub fn last_err() -> String {
    win_err(unsafe { GetLastError() })
}

const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];

/// 1536 -> "1.5 KB". Three significant digits at most, so columns stay narrow.
pub fn bytes(v: u64) -> String {
    let mut f = v as f64;
    let mut u = 0;
    while f >= 1000.0 && u < UNITS.len() - 1 {
        f /= 1024.0;
        u += 1;
    }
    if u == 0 || f >= 100.0 {
        format!("{:.0} {}", f, UNITS[u])
    } else {
        format!("{:.1} {}", f, UNITS[u])
    }
}

/// Bytes per second.
pub fn rate(v: f64) -> String {
    if v < 1.0 {
        "0".into()
    } else {
        format!("{}/s", bytes(v as u64))
    }
}

/// Bytes per second shown as network bits per second.
pub fn bits(v: f64) -> String {
    let mut f = v * 8.0;
    let mut u = 0;
    const B: [&str; 5] = ["bps", "Kbps", "Mbps", "Gbps", "Tbps"];
    while f >= 1000.0 && u < B.len() - 1 {
        f /= 1000.0;
        u += 1;
    }
    if u == 0 || f >= 100.0 {
        format!("{:.0} {}", f, B[u])
    } else {
        format!("{:.1} {}", f, B[u])
    }
}

/// Thousands separators.
pub fn num(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 100 ns units to h:mm:ss, with days when needed.
pub fn duration(t: i64) -> String {
    let s = (t.max(0) / 10_000_000) as u64;
    let (d, h, m, s) = (s / 86400, s / 3600 % 24, s / 60 % 60, s % 60);
    if d > 0 {
        format!("{d}d {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h}:{m:02}:{s:02}")
    }
}

/// FILETIME ticks to local "YYYY-MM-DD HH:MM:SS".
pub fn local_time(ft: i64) -> String {
    use windows_sys::Win32::System::Time::*;
    if ft <= 0 {
        return String::new();
    }
    unsafe {
        let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        let mut loc: SYSTEMTIME = std::mem::zeroed();
        FileTimeToSystemTime(&f, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut loc);
        format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", loc.wYear, loc.wMonth, loc.wDay, loc.wHour, loc.wMinute, loc.wSecond)
    }
}

pub fn now_filetime() -> i64 {
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    unsafe {
        let mut f: FILETIME = std::mem::zeroed();
        GetSystemTimeAsFileTime(&mut f);
        ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64
    }
}

/// Case-insensitive ASCII/Unicode substring test. `needle` must already be lowercase.
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.is_ascii() && needle.is_ascii() {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|win| win.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b));
    }
    hay.to_lowercase().contains(needle)
}

/// `C:\Windows\System32`, asked from Windows itself. Never use %SystemRoot% for this: a user can
/// redefine it for their account, which would let an unprivileged program choose what an elevated
/// one runs.
pub fn system_dir() -> String {
    let mut b = [0u16; 260];
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(b.as_mut_ptr(), 260) };
    from_w(&b)
}

pub fn windows_dir() -> String {
    let mut b = [0u16; 260];
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(b.as_mut_ptr(), 260) };
    from_w(&b)
}

pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// FNV-1a over lowercase ASCII, for case-insensitive path keys.
pub fn hash_ci(s: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in s.bytes() {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Splits a command line into (program, rest).
pub fn split_command(cmd: &str) -> (&str, &str) {
    let c = cmd.trim_start();
    if let Some(r) = c.strip_prefix('"') {
        match r.find('"') {
            Some(i) => (&r[..i], r[i + 1..].trim_start()),
            None => (r, ""),
        }
    } else {
        match c.find([' ', '\t']) {
            Some(i) => (&c[..i], c[i..].trim_start()),
            None => (c, ""),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1000), "1.0 KB");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(150 * 1024 * 1024), "150 MB");
        assert_eq!(bytes(u64::MAX), "16384 PB");
    }

    #[test]
    fn formats_rates_and_numbers() {
        assert_eq!(rate(0.4), "0");
        assert_eq!(bits(125_000.0), "1.0 Mbps");
        assert_eq!(num(0), "0");
        assert_eq!(num(1234567), "1,234,567");
        assert_eq!(duration(10_000_000 * 3661), "1:01:01");
        assert_eq!(duration(10_000_000 * 90061), "1d 01:01:01");
    }

    #[test]
    fn splits_command_lines() {
        assert_eq!(split_command("\"C:\\a b\\c.exe\" --x 1"), ("C:\\a b\\c.exe", "--x 1"));
        assert_eq!(split_command("bash -c ls"), ("bash", "-c ls"));
        assert_eq!(split_command("bash"), ("bash", ""));
        assert_eq!(split_command("\"unterminated"), ("unterminated", ""));
        assert_eq!(split_command(""), ("", ""));
    }

    #[test]
    fn searches_case_insensitively() {
        assert!(contains_ci("Chrome.EXE", "chrome"));
        assert!(contains_ci("Ünïcode", "ünï"));
        assert!(!contains_ci("abc", "abcd"));
        assert!(contains_ci("anything", ""));
    }
}
