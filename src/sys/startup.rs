//! Everything that launches at sign-in: Run keys, Startup folders, Store apps and scheduled tasks.
use crate::util::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN32: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved";
const STORE: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\SystemAppData";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Impact {
    Unknown,
    None,
    Low,
    Medium,
    High,
}
impl Impact {
    pub fn name(self) -> &'static str {
        match self {
            Impact::Unknown => "Not measured",
            Impact::None => "None",
            Impact::Low => "Low",
            Impact::Medium => "Medium",
            Impact::High => "High",
        }
    }
}

#[derive(Clone)]
enum Origin {
    /// Hive, StartupApproved subkey.
    Approved {
        machine: bool,
        sub: &'static str,
    },
    Store {
        family: String,
        task: String,
    },
    Task,
}

#[derive(Clone)]
pub struct StartupItem {
    pub name: String,
    pub command: String,
    pub path: String,
    pub source: &'static str,
    pub enabled: bool,
    pub impact: Impact,
    pub cpu_ms: u32,
    pub disk: u64,
    pub publisher: String,
    origin: Origin,
    /// Registry value, file name or task path used to toggle it.
    id: String,
}
impl StartupItem {
    pub fn key(&self) -> u64 {
        (hash_ci(&self.id) ^ hash_ci(self.source).rotate_left(17)) & !(1 << 63)
    }
}

// ---- small registry wrapper ----

pub struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}
impl Key {
    pub fn open(root: HKEY, path: &str, access: u32) -> Option<Key> {
        let mut k = null_mut();
        (unsafe { RegOpenKeyExW(root, w(path).as_ptr(), 0, access, &mut k) } == 0).then_some(Key(k))
    }
    pub fn create(root: HKEY, path: &str) -> Result<Key, String> {
        let mut k = null_mut();
        match unsafe { RegCreateKeyExW(root, w(path).as_ptr(), 0, null(), 0, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY, null(), &mut k, null_mut()) } {
            0 => Ok(Key(k)),
            e => Err(win_err(e)),
        }
    }
    pub fn values(&self) -> Vec<(String, u32, Vec<u8>)> {
        let mut out = vec![];
        for i in 0.. {
            let mut name = [0u16; 1024];
            let mut nl = 1024u32;
            let mut data = vec![0u8; 16 * 1024];
            let mut dl = data.len() as u32;
            let mut ty = 0;
            let r = unsafe { RegEnumValueW(self.0, i, name.as_mut_ptr(), &mut nl, null(), &mut ty, data.as_mut_ptr(), &mut dl) };
            if r == ERROR_MORE_DATA {
                continue;
            }
            if r != 0 {
                break;
            }
            data.truncate(dl as usize);
            out.push((String::from_utf16_lossy(&name[..nl as usize]), ty, data));
        }
        out
    }
    pub fn subkeys(&self) -> Vec<String> {
        let mut out = vec![];
        for i in 0.. {
            let mut name = [0u16; 260];
            let mut nl = 260u32;
            if unsafe { RegEnumKeyExW(self.0, i, name.as_mut_ptr(), &mut nl, null(), null_mut(), null_mut(), null_mut()) } != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..nl as usize]));
        }
        out
    }
    pub fn get(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        let mut b = vec![0u8; 4096];
        let mut n = b.len() as u32;
        let mut ty = 0;
        let r = unsafe { RegQueryValueExW(self.0, w(name).as_ptr(), null(), &mut ty, b.as_mut_ptr(), &mut n) };
        (r == 0).then(|| {
            b.truncate(n as usize);
            (ty, b)
        })
    }
    pub fn dword(&self, name: &str) -> Option<u32> {
        self.get(name).filter(|v| v.1.len() >= 4).map(|v| u32::from_le_bytes([v.1[0], v.1[1], v.1[2], v.1[3]]))
    }
    pub fn text(&self, name: &str) -> Option<String> {
        self.get(name).map(|v| reg_text(&v.1))
    }
    pub fn set(&self, name: &str, ty: u32, data: &[u8]) -> Result<(), String> {
        match unsafe { RegSetValueExW(self.0, w(name).as_ptr(), 0, ty, data.as_ptr(), data.len() as u32) } {
            0 => Ok(()),
            e => Err(win_err(e)),
        }
    }
    pub fn set_text(&self, name: &str, v: &str) -> Result<(), String> {
        let b: Vec<u8> = w(v).iter().flat_map(|c| c.to_le_bytes()).collect();
        self.set(name, REG_SZ, &b)
    }
    pub fn set_dword(&self, name: &str, v: u32) -> Result<(), String> {
        self.set(name, REG_DWORD, &v.to_le_bytes())
    }
    pub fn delete_value(&self, name: &str) {
        unsafe { RegDeleteValueW(self.0, w(name).as_ptr()) };
    }
}

pub fn reg_text(b: &[u8]) -> String {
    let v: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    from_w(&v)
}

fn expand(s: &str) -> String {
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    if !s.contains('%') {
        return s.to_string();
    }
    let mut b = [0u16; 2048];
    unsafe { ExpandEnvironmentStringsW(w(s).as_ptr(), b.as_mut_ptr(), 2048) };
    from_w(&b)
}

/// The executable a command line points at, allowing for unquoted paths with spaces.
pub fn program_of(cmd: &str) -> String {
    let cmd = expand(cmd.trim());
    if cmd.starts_with('"') {
        return split_command(&cmd).0.to_string();
    }
    if Path::new(&cmd).is_file() {
        return cmd;
    }
    for (i, _) in cmd.match_indices(' ') {
        for cand in [cmd[..i].to_string(), format!("{}.exe", &cmd[..i])] {
            if Path::new(&cand).is_file() {
                return cand;
            }
        }
    }
    split_command(&cmd).0.to_string()
}

// ---- listing ----

pub fn list() -> Vec<StartupItem> {
    let mut out = vec![];
    for (root, machine, path, sub, source) in [
        (HKEY_CURRENT_USER, false, RUN, "Run", "Registry (you)"),
        (HKEY_LOCAL_MACHINE, true, RUN, "Run", "Registry (all users)"),
        (HKEY_LOCAL_MACHINE, true, RUN32, "Run32", "Registry (32-bit)"),
    ] {
        let Some(k) = Key::open(root, path, KEY_READ | KEY_WOW64_64KEY) else { continue };
        let approved = approvals(root, sub);
        for (name, ty, data) in k.values() {
            if name.is_empty() || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
                continue;
            }
            let command = reg_text(&data);
            out.push(item(name.clone(), command, source, enabled(&approved, &name), Origin::Approved { machine, sub }, name));
        }
    }
    for (dir, root, machine, source) in [
        (std::env::var("APPDATA").unwrap_or_default(), HKEY_CURRENT_USER, false, "Startup folder (you)"),
        (std::env::var("ProgramData").unwrap_or_default(), HKEY_LOCAL_MACHINE, true, "Startup folder (all users)"),
    ] {
        let approved = approvals(root, "StartupFolder");
        let p = PathBuf::from(dir).join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
        for f in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let file = f.file_name().to_string_lossy().to_string();
            if file.eq_ignore_ascii_case("desktop.ini") || !f.path().is_file() {
                continue;
            }
            let path = f.path().to_string_lossy().to_string();
            let target = if file.to_lowercase().ends_with(".lnk") { shortcut_target(&path).unwrap_or(path) } else { path };
            let name = file.rsplit_once('.').map(|x| x.0.to_string()).unwrap_or(file.clone());
            out.push(item(name, format!("\"{target}\""), source, enabled(&approved, &file), Origin::Approved { machine, sub: "StartupFolder" }, file));
        }
    }
    if let Some(k) = Key::open(HKEY_CURRENT_USER, STORE, KEY_READ) {
        for family in k.subkeys() {
            let Some(app) = Key::open(HKEY_CURRENT_USER, &format!("{STORE}\\{family}"), KEY_READ) else { continue };
            for task in app.subkeys() {
                let Some(t) = Key::open(HKEY_CURRENT_USER, &format!("{STORE}\\{family}\\{task}"), KEY_READ) else { continue };
                let Some(state) = t.dword("State") else { continue };
                if t.dword("UserEnabledStartupOnce").is_none() && t.dword("LastDisabledTime").is_none() {
                    continue;
                }
                let base = family.split('_').next().unwrap_or(&family);
                let name = base.rsplit('.').next().unwrap_or(base).to_string();
                let id = format!("{family}\\{task}");
                let mut i = item(name, format!("{task} ({family})"), "Store app", state == 2 || state == 4, Origin::Store { family: family.clone(), task }, id);
                i.path.clear();
                i.publisher = base.rsplit_once('.').map(|x| x.0.to_string()).unwrap_or_default();
                out.push(i);
            }
        }
    }
    tasks(&PathBuf::from(system_dir()).join("Tasks"), "", &mut out);

    let cost = measured_costs();
    for i in &mut out {
        if let Some((cpu_us, disk)) = cost.get(&hash_ci(&i.path)) {
            i.cpu_ms = (cpu_us / 1000) as u32;
            i.disk = *disk;
            // The same thresholds Windows uses.
            i.impact = if i.cpu_ms > 1000 || *disk > 3 << 20 {
                Impact::High
            } else if i.cpu_ms > 300 || *disk > 300 << 10 {
                Impact::Medium
            } else {
                Impact::Low
            };
        }
        if !i.enabled {
            i.impact = Impact::None;
        }
        if i.publisher.is_empty() && !i.path.is_empty() {
            i.publisher = version_info(&i.path).1;
        }
    }
    out
}

fn item(name: String, command: String, source: &'static str, enabled: bool, origin: Origin, id: String) -> StartupItem {
    let path = program_of(&command);
    StartupItem { name, command, path, source, enabled, impact: Impact::Unknown, cpu_ms: 0, disk: 0, publisher: String::new(), origin, id }
}

fn approvals(root: HKEY, sub: &str) -> HashMap<String, u8> {
    Key::open(root, &format!("{APPROVED}\\{sub}"), KEY_READ | KEY_WOW64_64KEY)
        .map(|k| k.values().into_iter().filter(|v| !v.2.is_empty()).map(|v| (v.0.to_lowercase(), v.2[0])).collect())
        .unwrap_or_default()
}

/// Entries with no approval record are enabled. An odd first byte means the user switched it off.
fn enabled(map: &HashMap<String, u8>, name: &str) -> bool {
    map.get(&name.to_lowercase()).is_none_or(|b| b & 1 == 0)
}

fn tasks(dir: &Path, prefix: &str, out: &mut Vec<StartupItem>) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().to_string();
        let id = format!("{prefix}\\{name}");
        let Ok(t) = f.file_type() else { continue };
        if t.is_dir() {
            // Windows' own maintenance tasks are noise here, and disabling them breaks things.
            if !(prefix.is_empty() && name.eq_ignore_ascii_case("Microsoft")) {
                tasks(&f.path(), &id, out);
            }
            continue;
        }
        let Some(xml) = read_text(&f.path()) else { continue };
        if !xml.contains("<LogonTrigger") {
            continue;
        }
        let Some(cmd) = tag(&xml, "Command") else { continue };
        let cmd = unescape(cmd.trim());
        let args = tag(&xml, "Arguments").map(unescape).unwrap_or_default();
        let settings = xml.split("<Settings>").nth(1).unwrap_or("");
        let on = tag(settings, "Enabled").is_none_or(|e| e.trim() == "true");
        let quoted = if cmd.starts_with('"') { cmd } else { format!("\"{cmd}\"") };
        out.push(item(name, format!("{quoted} {args}").trim().to_string(), "Scheduled task", on, Origin::Task, id));
    }
}

/// Reads UTF-16 or UTF-8 text.
fn read_text(p: &Path) -> Option<String> {
    let b = std::fs::read(p).ok()?;
    Some(if b.starts_with(&[0xFF, 0xFE]) {
        String::from_utf16_lossy(&b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(&b).into_owned()
    })
}

fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let a = xml.find(&open)? + open.len();
    let b = xml[a..].find(&format!("</{name}>"))? + a;
    Some(&xml[a..b])
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// What Windows measured at the most recent sign-in: program path -> (CPU µs, disk bytes).
fn measured_costs() -> HashMap<u64, (u64, u64)> {
    let dir = format!("{}\\wdi\\LogFiles\\StartupInfo", system_dir());
    let newest = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path()))).max_by_key(|f| f.0);
    newest.and_then(|n| read_text(&n.1)).map(|x| parse_costs(&x)).unwrap_or_default()
}

fn parse_costs(xml: &str) -> HashMap<u64, (u64, u64)> {
    let mut m: HashMap<u64, (u64, u64)> = HashMap::new();
    for p in xml.split("<Process Name=\"").skip(1) {
        let Some(name) = p.split('"').next() else { continue };
        let value = |t: &str| -> u64 {
            p.find(&format!("<{t} ")).and_then(|i| p[i..].find('>').and_then(|j| p[i + j + 1..].split('<').next())).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
        };
        let e = m.entry(hash_ci(&unescape(name))).or_default();
        e.0 += value("CpuUsage");
        e.1 += value("DiskUsage");
    }
    m
}

// ---- changing ----

pub fn set_enabled(i: &StartupItem, on: bool) -> Result<(), String> {
    match &i.origin {
        Origin::Approved { machine, sub } => {
            let root = if *machine { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
            let mut v = [0u8; 12];
            v[0] = if on { 2 } else { 3 };
            if !on {
                v[4..].copy_from_slice(&now_filetime().to_le_bytes());
            }
            Key::create(root, &format!("{APPROVED}\\{sub}"))?.set(&i.id, REG_BINARY, &v)
        }
        Origin::Store { family, task } => {
            let k = Key::create(HKEY_CURRENT_USER, &format!("{STORE}\\{family}\\{task}"))?;
            k.set_dword("State", if on { 2 } else { 1 })?;
            k.set_dword("UserEnabledStartupOnce", 1)
        }
        Origin::Task => super::actions::run_hidden("schtasks.exe", &format!("/change /tn \"{}\" {}", i.id, if on { "/enable" } else { "/disable" })),
    }
}

// ---- file facts ----

/// (description, company) from a file's version resource.
pub fn version_info(path: &str) -> (String, String) {
    use windows_sys::Win32::Storage::FileSystem::*;
    let none = (String::new(), String::new());
    unsafe {
        let p = w(path);
        let mut z = 0;
        let n = GetFileVersionInfoSizeW(p.as_ptr(), &mut z);
        if n == 0 {
            return none;
        }
        let mut b = vec![0u64; n as usize / 8 + 1];
        if GetFileVersionInfoW(p.as_ptr(), 0, n, b.as_mut_ptr().cast()) == 0 {
            return none;
        }
        let q = |s: &str| -> Option<(*const u8, u32)> {
            let mut out = null_mut();
            let mut len = 0;
            (VerQueryValueW(b.as_ptr().cast(), w(s).as_ptr(), &mut out, &mut len) != 0 && len > 0).then_some((out as *const u8, len))
        };
        let mut langs = vec![];
        if let Some((t, len)) = q("\\VarFileInfo\\Translation") {
            for i in 0..len as usize / 4 {
                let t = t.add(i * 4) as *const u16;
                langs.push(format!("{:04x}{:04x}", t.read_unaligned(), t.add(1).read_unaligned()));
            }
        }
        langs.extend(["040904b0".to_string(), "040904e4".into(), "000004b0".into()]);
        let get = |field: &str| -> String {
            for l in &langs {
                if let Some((v, len)) = q(&format!("\\StringFileInfo\\{l}\\{field}")) {
                    let s = from_w(std::slice::from_raw_parts(v as *const u16, len as usize));
                    let s = s.trim();
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
            }
            String::new()
        };
        (get("FileDescription"), get("CompanyName"))
    }
}

/// Reads the target path stored in a .lnk file directly, without loading the shell.
fn shortcut_target(path: &str) -> Option<String> {
    let b = std::fs::read(path).ok()?;
    parse_lnk(&b)
}

fn parse_lnk(b: &[u8]) -> Option<String> {
    let u32at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize);
    if u32at(0)? != 0x4C {
        return None;
    }
    let flags = u32at(0x14)?;
    let mut o = 0x4C;
    if flags & 1 != 0 {
        o += 2 + u16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?]) as usize;
    }
    if flags & 2 == 0 {
        return None;
    }
    let header = u32at(o + 4)?;
    if u32at(o + 8)? & 1 == 0 {
        return None;
    }
    if header >= 0x24 {
        let p = o + u32at(o + 0x1C)?;
        let wide: Vec<u16> = b.get(p..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
        return Some(String::from_utf16_lossy(&wide));
    }
    let p = o + u32at(o + 0x10)?;
    let s: Vec<u8> = b.get(p..)?.iter().copied().take_while(|c| *c != 0).collect();
    Some(String::from_utf8_lossy(&s).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_bytes() {
        let m = HashMap::from([("a".to_string(), 2u8), ("b".into(), 3), ("c".into(), 6), ("d".into(), 7)]);
        assert!(enabled(&m, "A") && enabled(&m, "c") && enabled(&m, "missing"));
        assert!(!enabled(&m, "B") && !enabled(&m, "D"));
    }

    #[test]
    fn parses_costs() {
        let xml = r#"<StartupData><Process Name="C:\A&amp;B\x.exe" PID="1"><DiskUsage Units="bytes">4015616</DiskUsage><CpuUsage Units="us">386644</CpuUsage></Process>
            <Process Name="C:\A&amp;B\X.EXE" PID="2"><DiskUsage Units="bytes">1</DiskUsage><CpuUsage Units="us">2</CpuUsage></Process></StartupData>"#;
        let m = parse_costs(xml);
        assert_eq!(m[&hash_ci("c:\\a&b\\x.exe")], (386646, 4015617));
    }

    #[test]
    fn finds_programs() {
        assert_eq!(program_of("\"C:\\x y\\z.exe\" --a"), "C:\\x y\\z.exe");
        let sys = expand("%SystemRoot%\\System32\\notepad.exe");
        assert_eq!(program_of("%SystemRoot%\\System32\\notepad.exe /x"), sys);
        assert_eq!(program_of(""), "");
    }

    #[test]
    fn lnk_rejects_garbage() {
        assert_eq!(parse_lnk(&[]), None);
        assert_eq!(parse_lnk(&[0x4C, 0, 0, 0]), None);
        let mut b = vec![0u8; 0x4C];
        b[0] = 0x4C;
        b[0x14] = 3;
        b.extend([0xFF, 0xFF]);
        assert_eq!(parse_lnk(&b), None);
    }
}
