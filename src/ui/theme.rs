//! Colours, light and dark.
#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: u32,
    pub panel: u32,
    pub raised: u32,
    pub line: u32,
    pub text: u32,
    pub dim: u32,
    pub faint: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub sel: u32,
    pub hover: u32,
    pub red: u32,
    pub cpu: u32,
    pub mem: u32,
    pub disk: u32,
    pub net: u32,
    pub gpu: u32,
}

pub const DARK: Theme = Theme {
    dark: true,
    bg: 0x16181B,
    panel: 0x1C1F23,
    raised: 0x272B31,
    line: 0x2C3036,
    text: 0xE7E9EC,
    dim: 0x9AA1AA,
    faint: 0x626A74,
    accent: 0x4F9FEA,
    on_accent: 0x0B1622,
    sel: 0x24405C,
    hover: 0x21252A,
    red: 0xF2695F,
    cpu: 0x5BA8F5,
    mem: 0xB48CF0,
    disk: 0x6CC56F,
    net: 0xE9A15B,
    gpu: 0xE8709A,
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: 0xFCFCFD,
    panel: 0xF3F4F6,
    raised: 0xE6E9ED,
    line: 0xDDE0E5,
    text: 0x1A1D21,
    dim: 0x59616B,
    faint: 0x949CA6,
    accent: 0x1B6FC4,
    on_accent: 0xFFFFFF,
    sel: 0xCFE3F8,
    hover: 0xEEF1F4,
    red: 0xC4302B,
    cpu: 0x1F77D0,
    mem: 0x7E4CC9,
    disk: 0x2B8A3A,
    net: 0xB3620B,
    gpu: 0xC23A6E,
};

/// Whether Windows is set to dark apps.
pub fn system_dark() -> bool {
    use crate::sys::startup::Key;
    use windows_sys::Win32::System::Registry::*;
    Key::open(HKEY_CURRENT_USER, "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize", KEY_READ).and_then(|k| k.dword("AppsUseLightTheme")).is_none_or(|v| v == 0)
}
