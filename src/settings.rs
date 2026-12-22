//! User preferences, kept as plain numbers and column layouts under HKCU. Nothing read from here is
//! ever executed or used as a path: this app runs elevated and that key is writable by anyone.
use crate::sys::startup::Key;
use windows_sys::Win32::System::Registry::*;

const PATH: &str = "Software\\Bouncer";

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// Milliseconds between samples. 0 is paused.
    pub interval: u32,
    /// 0 follow Windows, 1 dark, 2 light.
    pub theme: u32,
    pub topmost: bool,
    pub confirm: bool,
    pub show_args: bool,
    /// Closing the window keeps the app ready in the tray.
    pub tray: bool,
    pub view: u32,
    pub page: u32,
    /// Window rectangle in screen pixels. Zero width means "never saved".
    pub win: [i32; 4],
    pub maximized: bool,
    pub pane: i32,
    pub columns: String,
    pub welcomed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            interval: 1000,
            theme: 0,
            topmost: false,
            confirm: true,
            show_args: true,
            tray: true,
            view: 0,
            page: 0,
            win: [0; 4],
            maximized: false,
            pane: 260,
            columns: String::new(),
            welcomed: false,
        }
    }
}

pub const INTERVALS: [(u32, &str); 5] = [(500, "0.5 s"), (1000, "1 s"), (2000, "2 s"), (5000, "5 s"), (0, "Paused")];

impl Settings {
    pub fn load() -> Self {
        let mut s = Settings::default();
        let Some(k) = Key::open(HKEY_CURRENT_USER, PATH, KEY_READ) else { return s };
        let n = |name: &str, d: u32| k.dword(name).unwrap_or(d);
        s.interval = Some(n("Interval", s.interval)).filter(|v| INTERVALS.iter().any(|i| i.0 == *v)).unwrap_or(1000);
        s.theme = n("Theme", 0).min(2);
        s.topmost = n("AlwaysOnTop", 0) != 0;
        s.confirm = n("ConfirmTrees", 1) != 0;
        s.show_args = n("ShowCommandLines", 1) != 0;
        s.tray = n("KeepInTray", 1) != 0;
        s.view = n("View", 0).min(2);
        s.page = n("Page", 0).min(7);
        for (i, v) in s.win.iter_mut().enumerate() {
            *v = n(["X", "Y", "W", "H"][i], 0) as i32;
        }
        s.maximized = n("Maximized", 0) != 0;
        s.pane = (n("DetailsHeight", 260) as i32).clamp(120, 2000);
        s.columns = k.text("Columns").unwrap_or_default();
        s.welcomed = n("Welcomed", 0) != 0;
        s
    }

    pub fn save(&self) {
        let Ok(k) = Key::create(HKEY_CURRENT_USER, PATH) else { return };
        let n = |name: &str, v: u32| {
            let _ = k.set_dword(name, v);
        };
        n("Interval", self.interval);
        n("Theme", self.theme);
        n("AlwaysOnTop", self.topmost as u32);
        n("ConfirmTrees", self.confirm as u32);
        n("ShowCommandLines", self.show_args as u32);
        n("KeepInTray", self.tray as u32);
        n("View", self.view);
        n("Page", self.page);
        for (i, v) in self.win.iter().enumerate() {
            n(["X", "Y", "W", "H"][i], *v as u32);
        }
        n("Maximized", self.maximized as u32);
        n("DetailsHeight", self.pane as u32);
        n("Welcomed", self.welcomed as u32);
        let _ = k.set_text("Columns", &self.columns);
    }

    pub fn erase() {
        use crate::util::w;
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, w(PATH).as_ptr()) };
    }
}
