//! Software drawing into an off-screen bitmap: GDI for text, plain pixel loops for the rest.
//! Creating a GPU device instead would cost about 50 MB, and would leave nothing to draw with when
//! the graphics driver is the thing that hung.
use crate::util::w;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Rc {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Rc {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rc {
        Rc { x, y, w, h }
    }
    pub fn r(&self) -> i32 {
        self.x + self.w
    }
    pub fn b(&self) -> i32 {
        self.y + self.h
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.r() && y >= self.y && y < self.b()
    }
    pub fn and(&self, o: Rc) -> Rc {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rc { x, y, w: (self.r().min(o.r()) - x).max(0), h: (self.b().min(o.b()) - y).max(0) }
    }
    pub fn empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn inset(&self, dx: i32, dy: i32) -> Rc {
        Rc { x: self.x + dx, y: self.y + dy, w: (self.w - 2 * dx).max(0), h: (self.h - 2 * dy).max(0) }
    }
    /// Cuts `n` off the top and returns it.
    pub fn top(&mut self, n: i32) -> Rc {
        let n = n.min(self.h).max(0);
        let t = Rc { h: n, ..*self };
        self.y += n;
        self.h -= n;
        t
    }
    pub fn bottom(&mut self, n: i32) -> Rc {
        let n = n.min(self.h).max(0);
        self.h -= n;
        Rc { y: self.b(), h: n, ..*self }
    }
    pub fn left(&mut self, n: i32) -> Rc {
        let n = n.min(self.w).max(0);
        let t = Rc { w: n, ..*self };
        self.x += n;
        self.w -= n;
        t
    }
    pub fn right(&mut self, n: i32) -> Rc {
        let n = n.min(self.w).max(0);
        self.w -= n;
        Rc { x: self.r(), w: n, ..*self }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Body,
    Bold,
    Small,
    Title,
    Mono,
    Icon,
}
const FONTS: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Gfx {
    dc: HDC,
    bmp: HBITMAP,
    blank: HGDIOBJ,
    bits: *mut u32,
    /// Allocated size, which may exceed the visible one.
    cap: (i32, i32),
    pub w: i32,
    pub h: i32,
    pub dpi: i32,
    fonts: [HFONT; FONTS],
    heights: [i32; FONTS],
    /// Advance widths of printable ASCII, so most strings are measured without calling GDI.
    adv: Vec<[u16; 128]>,
    font: Option<Font>,
    color: u32,
    pub clip: Rc,
}

fn colorref(c: u32) -> u32 {
    (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF)
}

/// Mixes `b` into `a`; `t` runs 0..=256.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let t = t.min(256);
    let f = |s: u32| ((a >> s & 0xFF) * (256 - t) + (b >> s & 0xFF) * t) >> 8;
    f(16) << 16 | f(8) << 8 | f(0)
}

impl Default for Gfx {
    fn default() -> Self {
        Gfx {
            dc: null_mut(),
            bmp: null_mut(),
            blank: null_mut(),
            bits: null_mut(),
            cap: (0, 0),
            w: 0,
            h: 0,
            dpi: 96,
            fonts: [null_mut(); FONTS],
            heights: [0; FONTS],
            adv: vec![],
            font: None,
            color: u32::MAX,
            clip: Rc::default(),
        }
    }
}

impl Gfx {
    pub fn new(dpi: i32) -> Self {
        let mut g = Gfx::default();
        g.dc = unsafe { CreateCompatibleDC(null_mut()) };
        unsafe { SetBkMode(g.dc, TRANSPARENT as i32) };
        g.set_dpi(dpi);
        g
    }

    pub fn px(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
    }

    pub fn set_dpi(&mut self, dpi: i32) {
        self.dpi = dpi;
        self.adv.clear();
        self.font = None;
        for i in 0..FONTS {
            // (face, size in pixels at 96 dpi, weight)
            let (face, size, weight) = match i {
                0 => ("Segoe UI", 12, 400),
                1 => ("Segoe UI", 12, 600),
                2 => ("Segoe UI", 11, 400),
                3 => ("Segoe UI", 16, 600),
                4 => ("Consolas", 12, 400),
                _ => (icon_face(), 14, 400),
            };
            unsafe {
                let f = CreateFontW(-self.px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, w(face).as_ptr());
                let old = SelectObject(self.dc, f as _);
                if !self.fonts[i].is_null() {
                    // Never delete the font that is still selected.
                    DeleteObject(self.fonts[i] as _);
                }
                let _ = old;
                self.fonts[i] = f;
                let mut tm: TEXTMETRICW = std::mem::zeroed();
                GetTextMetricsW(self.dc, &mut tm);
                self.heights[i] = tm.tmHeight;
                let mut widths = [0i32; 96];
                GetCharWidth32W(self.dc, 32, 127, widths.as_mut_ptr());
                let mut t = [0u16; 128];
                for (k, v) in widths.iter().enumerate() {
                    t[k + 32] = (*v).max(0) as u16;
                }
                self.adv.push(t);
            }
        }
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        let fits = w <= self.cap.0 && h <= self.cap.1 && !self.bits.is_null();
        if !fits {
            self.free_bitmap();
        }
        (self.w, self.h) = (w, h);
        self.clip = Rc::new(0, 0, w, h);
        if fits {
            return;
        }
        // Round up so dragging the window edge doesn't reallocate for every pixel.
        let (cw, ch) = ((w + 127) & !127, (h + 127) & !127);
        unsafe {
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = cw;
            bi.bmiHeader.biHeight = -ch;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            self.bmp = CreateDIBSection(self.dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if self.bmp.is_null() {
                self.cap = (0, 0);
                return;
            }
            self.blank = SelectObject(self.dc, self.bmp as _);
            self.bits = bits.cast();
            self.cap = (cw, ch);
        }
    }

    /// Gives the pixel memory back, for when the window is hidden.
    pub fn free_bitmap(&mut self) {
        if !self.bmp.is_null() {
            unsafe {
                SelectObject(self.dc, self.blank);
                DeleteObject(self.bmp as _);
            }
        }
        self.bmp = null_mut();
        self.bits = null_mut();
        self.cap = (0, 0);
        // Forget the size too, so the next paint makes a new one even if the window hasn't changed.
        (self.w, self.h) = (0, 0);
    }

    pub fn present(&self, to: HDC, r: Rc) {
        unsafe { BitBlt(to, r.x, r.y, r.w, r.h, self.dc, r.x, r.y, SRCCOPY) };
    }

    /// Pixels of row `y` within the clip, or nothing.
    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        if self.bits.is_null() || y < self.clip.y || y >= self.clip.b() {
            return &mut [];
        }
        let (a, b) = (x0.max(self.clip.x), x1.min(self.clip.r()));
        if a >= b {
            return &mut [];
        }
        // SAFETY: the clip always lies inside w x h, which lies inside the allocation.
        unsafe { std::slice::from_raw_parts_mut(self.bits.add((y * self.cap.0 + a) as usize), (b - a) as usize) }
    }

    /// GDI queues its work, so it must finish before pixels are touched directly.
    fn sync(&self) {
        unsafe { GdiFlush() };
    }

    pub fn set_clip(&mut self, r: Rc) -> Rc {
        let old = self.clip;
        self.clip = old.and(r).and(Rc::new(0, 0, self.w, self.h));
        old
    }

    pub fn visible(&self, r: Rc) -> bool {
        !self.clip.and(r).empty()
    }

    pub fn fill(&mut self, r: Rc, c: u32) {
        self.sync();
        for y in r.y.max(self.clip.y)..r.b().min(self.clip.b()) {
            self.row(y, r.x, r.r()).fill(c);
        }
    }

    /// Translucent fill; `a` runs 0..=256.
    pub fn blend(&mut self, r: Rc, c: u32, a: u32) {
        self.sync();
        for y in r.y.max(self.clip.y)..r.b().min(self.clip.b()) {
            for p in self.row(y, r.x, r.r()) {
                *p = mix(*p, c, a);
            }
        }
    }

    /// Filled rounded rectangle with smooth corners.
    pub fn round(&mut self, r: Rc, rad: i32, c: u32) {
        self.round_blend(r, rad, c, 256);
    }

    pub fn round_blend(&mut self, r: Rc, rad: i32, c: u32, a: u32) {
        if !self.visible(r) {
            return;
        }
        self.sync();
        let rad = rad.min(r.w / 2).min(r.h / 2).max(0);
        let rf = rad as f32;
        for y in r.y.max(self.clip.y)..r.b().min(self.clip.b()) {
            // Distance into the rounded zone, measured at the pixel centre.
            let dy = if y < r.y + rad {
                (r.y + rad) as f32 - y as f32 - 0.5
            } else if y >= r.b() - rad {
                y as f32 + 0.5 - (r.b() - rad) as f32
            } else {
                0.0
            };
            let inset = if dy > 0.0 { rf - (rf * rf - dy * dy).max(0.0).sqrt() } else { 0.0 };
            let whole = inset.ceil() as i32;
            if a == 256 {
                self.row(y, r.x + whole, r.r() - whole).fill(c);
            } else {
                for p in self.row(y, r.x + whole, r.r() - whole) {
                    *p = mix(*p, c, a);
                }
            }
            if inset > 0.0 {
                let edge = ((whole as f32 - inset) * a as f32) as u32;
                for x in [r.x + whole - 1, r.r() - whole] {
                    if let Some(p) = self.row(y, x, x + 1).first_mut() {
                        *p = mix(*p, c, edge);
                    }
                }
            }
        }
    }

    pub fn outline(&mut self, r: Rc, c: u32) {
        self.fill(Rc { h: 1, ..r }, c);
        self.fill(Rc { y: r.b() - 1, h: 1, ..r }, c);
        self.fill(Rc { w: 1, ..r }, c);
        self.fill(Rc { x: r.r() - 1, w: 1, ..r }, c);
    }

    fn select(&mut self, f: Font) {
        if self.font != Some(f) {
            unsafe { SelectObject(self.dc, self.fonts[f as usize] as _) };
            self.font = Some(f);
        }
    }

    pub fn width(&mut self, s: &str, f: Font) -> i32 {
        if s.is_ascii() {
            let t = &self.adv[f as usize];
            return s.bytes().map(|b| t[b as usize] as i32).sum();
        }
        self.select(f);
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut sz = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
        unsafe { GetTextExtentPoint32W(self.dc, u.as_ptr(), u.len() as i32, &mut sz) };
        sz.cx
    }

    /// How many leading characters fit into `max` pixels.
    fn fit(&mut self, s: &str, f: Font, max: i32) -> usize {
        let mut used = 0;
        for (i, ch) in s.char_indices() {
            let cw = if ch.is_ascii() { self.adv[f as usize][ch as usize] as i32 } else { self.width(ch.encode_utf8(&mut [0; 4]), f) };
            used += cw;
            if used > max {
                return i;
            }
        }
        s.len()
    }

    /// One line of text, centred vertically, shortened with an ellipsis when it doesn't fit.
    /// Returns the width drawn.
    pub fn text(&mut self, r: Rc, s: &str, f: Font, c: u32, al: Align) -> i32 {
        if s.is_empty() || r.w <= 0 || !self.visible(r) || self.bits.is_null() {
            return 0;
        }
        // Nothing on screen shows more than this, and command lines can run to 32 KB.
        let mut s = match s.char_indices().nth(600) {
            Some((i, _)) => &s[..i],
            None => s,
        };
        let mut wd = self.width(s, f);
        let mut cut = false;
        // Icons are single glyphs. Cutting one short would leave nothing but dots.
        if wd > r.w && f != Font::Icon {
            let dots = self.width("...", f).min(r.w);
            s = s[..self.fit(s, f, r.w - dots)].trim_end();
            cut = true;
            wd = self.width(s, f) + dots;
        }
        let x = match al {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - wd) / 2,
            Align::Right => r.r() - wd,
        };
        self.select(f);
        if self.color != c {
            unsafe { SetTextColor(self.dc, colorref(c)) };
            self.color = c;
        }
        let y = r.y + (r.h - self.heights[f as usize]) / 2;
        let clip = self.clip.and(r);
        let rc = windows_sys::Win32::Foundation::RECT { left: clip.x, top: clip.y, right: clip.r(), bottom: clip.b() };
        let mut u: Vec<u16> = Vec::with_capacity(s.len() + 3);
        // Control characters would draw as boxes.
        u.extend(s.encode_utf16().map(|c| if c < 32 { 32 } else { c }));
        if cut {
            u.extend([46, 46, 46]);
        }
        unsafe { ExtTextOutW(self.dc, x, y, ETO_CLIPPED, &rc, u.as_ptr(), u.len() as u32, std::ptr::null()) };
        wd
    }

    /// Wraps to the width given and returns the height used.
    pub fn paragraph(&mut self, r: Rc, s: &str, f: Font, c: u32) -> i32 {
        let lh = self.heights[f as usize] + self.px(3);
        let mut y = r.y;
        for para in s.split('\n') {
            let mut line = String::new();
            for word in para.split(' ') {
                let cand = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if !line.is_empty() && self.width(&cand, f) > r.w {
                    self.text(Rc::new(r.x, y, r.w, lh), &line, f, c, Align::Left);
                    y += lh;
                    line = word.to_string();
                } else {
                    line = cand;
                }
            }
            self.text(Rc::new(r.x, y, r.w, lh), &line, f, c, Align::Left);
            y += lh;
        }
        y - r.y
    }

    pub fn icon(&mut self, h: isize, x: i32, y: i32, size: i32) {
        let r = Rc::new(x, y, size, size);
        // DrawIconEx knows nothing of our clip, so only draw when it can't spill out.
        if h != 0 && self.clip.and(r) == r {
            unsafe { DrawIconEx(self.dc, x, y, h as _, size, size, 0, null_mut(), DI_NORMAL) };
        }
    }

    /// Filled line chart. `vals` runs oldest to newest and always ends at the right edge; `span` is
    /// how many samples fill the full width.
    pub fn chart(&mut self, r: Rc, vals: &[f32], span: usize, max: f32, c: u32, fill: u32) {
        if vals.is_empty() || r.w < 2 || r.h < 2 || !self.visible(r) || span < 2 {
            return;
        }
        self.sync();
        let n = vals.len();
        let step = (r.w - 1) as f32 / (span - 1) as f32;
        let thick = (self.dpi as f32 / 96.0 * 1.4).max(1.2);
        let top = r.y as f32 + thick / 2.0;
        let usable = r.h as f32 - thick;
        let max = if max > 0.0 { max } else { 1.0 };
        let level = |v: f32| top + usable * (1.0 - (v / max).clamp(0.0, 1.0));
        // Height of the curve at a given x, or None left of the oldest sample.
        let at = |x: f32| -> Option<f32> {
            let p = (n - 1) as f32 - (r.w - 1) as f32 / step + x / step;
            if p < -0.001 {
                return None;
            }
            let i = (p.max(0.0) as usize).min(n - 1);
            let j = (i + 1).min(n - 1);
            let t = p.max(0.0) - i as f32;
            Some(level(vals[i]) * (1.0 - t) + level(vals[j]) * t)
        };
        let (stride, bits, clip) = (self.cap.0, self.bits, self.clip);
        if bits.is_null() {
            return;
        }
        for px in 0..r.w {
            let x = r.x + px;
            if x < clip.x || x >= clip.r() {
                continue;
            }
            let Some(mid) = at(px as f32) else { continue };
            let (a, b) = (at(px as f32 - 0.5).unwrap_or(mid), at(px as f32 + 0.5).unwrap_or(mid));
            let hi = a.min(b).min(mid) - thick / 2.0;
            let lo = a.max(b).max(mid) + thick / 2.0;
            for y in (hi.floor() as i32).max(clip.y).max(r.y)..r.b().min(clip.b()) {
                // SAFETY: x and y are inside the clip, which is inside the allocation.
                let p = unsafe { &mut *bits.add((y * stride + x) as usize) };
                if fill > 0 && y as f32 + 0.5 > mid {
                    *p = mix(*p, c, fill);
                }
                // Share of this pixel the line covers.
                let cover = (lo.min(y as f32 + 1.0) - hi.max(y as f32)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    *p = mix(*p, c, (cover * 256.0) as u32);
                }
            }
        }
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        if self.dc.is_null() {
            return;
        }
        self.free_bitmap();
        unsafe {
            DeleteDC(self.dc);
            for f in self.fonts {
                DeleteObject(f as _);
            }
        }
    }
}

/// Windows 11 ships Segoe Fluent Icons; Windows 10 has the same glyphs under another name.
fn icon_face() -> &'static str {
    use std::sync::OnceLock;
    static F: OnceLock<&str> = OnceLock::new();
    F.get_or_init(|| if std::path::Path::new(&crate::util::windows_dir()).join("Fonts\\SegoeIcons.ttf").exists() { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> Gfx {
        let mut g = Gfx::new(96);
        g.resize(100, 60);
        g.fill(Rc::new(0, 0, 100, 60), 0);
        g
    }

    fn at(g: &Gfx, x: i32, y: i32) -> u32 {
        g.sync();
        unsafe { *g.bits.add((y * g.cap.0 + x) as usize) & 0xFFFFFF }
    }

    #[test]
    fn mixes_colors() {
        assert_eq!(mix(0x000000, 0xFFFFFF, 0), 0);
        assert_eq!(mix(0x000000, 0xFFFFFF, 256), 0xFFFFFF);
        assert_eq!(mix(0x102030, 0x102030, 77), 0x102030);
    }

    #[test]
    fn a_freed_canvas_comes_back_at_the_same_size() {
        let mut g = canvas();
        let (w, h) = (g.w, g.h);
        g.free_bitmap();
        assert_ne!((g.w, g.h), (w, h), "must look different, or nothing would recreate it");
        g.resize(w, h);
        assert_eq!((g.w, g.h), (w, h));
        g.fill(Rc::new(0, 0, w, h), 0x123456);
        assert_eq!(at(&g, 5, 5) & 0xFFFFFF, 0x123456);
    }

    #[test]
    fn drawing_respects_the_clip() {
        let mut g = canvas();
        let old = g.set_clip(Rc::new(10, 10, 20, 20));
        let all = Rc::new(-500, -500, 2000, 2000);
        g.fill(all, 0xFF0000);
        g.blend(all, 0x00FF00, 128);
        g.round(all, 9, 0x0000FF);
        g.text(Rc::new(0, 0, 100, 60), "WWWWWWWWWWWWWW", Font::Title, 0xFFFFFF, Align::Left);
        g.chart(all, &[1.0, 0.0, 1.0], 3, 1.0, 0xFFFFFF, 100);
        g.clip = old;
        for (x, y) in [(9, 15), (30, 15), (15, 9), (15, 30), (0, 0), (99, 59)] {
            assert_eq!(at(&g, x, y), 0, "wrote outside the clip at {x},{y}");
        }
        assert_ne!(at(&g, 15, 15), 0);
    }

    #[test]
    fn odd_inputs_do_not_crash() {
        let mut g = canvas();
        let r = Rc::new(5, 5, 50, 20);
        for vals in [&[][..], &[f32::NAN], &[f32::INFINITY, -1.0], &[0.5; 500]] {
            for max in [0.0, 1.0, f32::NAN] {
                g.chart(r, vals, 60, max, 0xFFFFFF, 60);
            }
        }
        g.round(Rc::new(0, 0, 0, 0), 5, 1);
        g.round(Rc::new(0, 0, 3, 3), 50, 1);
        g.text(Rc::new(0, 0, 1, 10), "narrow", Font::Body, 1, Align::Right);
        g.text(r, "日本語 🙂 with\ttabs\nand lines that go on and on", Font::Body, 1, Align::Center);
        g.text(r, &"x".repeat(40_000), Font::Mono, 1, Align::Left);
        g.resize(1, 1);
        g.fill(Rc::new(0, 0, 10, 10), 1);
    }

    #[test]
    fn long_text_is_shortened_to_fit() {
        let mut g = canvas();
        let w = g.text(Rc::new(0, 0, 60, 20), "a fairly long piece of text", Font::Body, 0xFFFFFF, Align::Left);
        assert!(w <= 60);
    }
}
