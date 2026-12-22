//! Immediate-mode drawing state: every paint redraws the layout and records what was clickable where.
use super::gfx::*;
use super::list::List;
use super::theme::Theme;
use super::{Act, Hit, L};

pub struct Ui {
    pub g: Gfx,
    pub th: Theme,
    pub hits: Vec<(Rc, Hit)>,
    pub hover: Hit,
    pub down: Hit,
    pub mouse: (i32, i32),
    /// The list keyboard input goes to gets a brighter cursor.
    pub focused: bool,
}

impl Ui {
    pub fn px(&self, v: i32) -> i32 {
        self.g.px(v)
    }

    pub fn hit(&mut self, r: Rc, h: Hit) {
        if !r.empty() {
            self.hits.push((r, h));
        }
    }

    pub fn at(&self, x: i32, y: i32) -> (Rc, Hit) {
        self.hits.iter().rev().find(|h| h.0.has(x, y)).copied().unwrap_or((Rc::default(), Hit::None))
    }

    pub fn text(&mut self, r: Rc, s: &str, f: Font, c: u32, al: Align) -> i32 {
        self.g.text(r, s, f, c, al)
    }

    /// Text button. Returns its width including the gap after it.
    pub fn button(&mut self, x: i32, r: Rc, icon: &str, label: &str, act: Act, on: bool, look: Look) -> i32 {
        let (p, ic) = (self.px(10), if icon.is_empty() { 0 } else { self.px(20) });
        let w = self.g.width(label, Font::Body) + p * 2 + ic - if label.is_empty() { p } else { 0 };
        let b = Rc::new(x, r.y + (r.h - self.px(26)) / 2, w, self.px(26));
        self.button_at(b, icon, label, act, on, look);
        w + self.px(6)
    }

    pub fn button_at(&mut self, b: Rc, icon: &str, label: &str, act: Act, on: bool, look: Look) {
        let t = self.th;
        let hot = on && self.hover == Hit::Act(act);
        let (bg, fg) = match look {
            Look::Plain => (t.raised, t.text),
            Look::Danger => (mix(t.raised, t.red, 60), if t.dark { 0xFFB4AD } else { t.red }),
            Look::Primary => (t.accent, t.on_accent),
            Look::Quiet => (t.bg, t.dim),
            Look::Active => (t.sel, t.text),
        };
        let bg = if hot { mix(bg, t.text, if self.down == Hit::Act(act) { 48 } else { 24 }) } else { bg };
        let fg = if on { fg } else { t.faint };
        if on || look != Look::Quiet {
            let bg = if on { bg } else { mix(t.bg, t.raised, 128) };
            let r = self.px(4);
            self.g.round(b, r, bg);
        }
        let mut r = b.inset(self.px(if label.is_empty() { 0 } else { 10 }), 0);
        if !icon.is_empty() {
            let w = if label.is_empty() { r.w } else { self.px(20) };
            let i = r.left(w);
            self.text(i, icon, Font::Icon, fg, if label.is_empty() { Align::Center } else { Align::Left });
        }
        self.text(r, label, Font::Body, fg, if icon.is_empty() { Align::Center } else { Align::Left });
        if on {
            self.hit(b, Hit::Act(act));
        }
    }

    /// A row of mutually exclusive choices. Returns the width used.
    pub fn segments(&mut self, x: i32, r: Rc, items: &[(&str, Act, bool)]) -> i32 {
        let t = self.th;
        let h = self.px(26);
        let y = r.y + (r.h - h) / 2;
        let ws: Vec<i32> = items.iter().map(|i| self.g.width(i.0, Font::Body) + self.px(20)).collect();
        let total: i32 = ws.iter().sum();
        let rad = self.px(4);
        self.g.round(Rc::new(x, y, total, h), rad, t.raised);
        let mut cx = x;
        for ((label, act, on), w) in items.iter().zip(ws) {
            let b = Rc::new(cx, y, w, h);
            let hot = self.hover == Hit::Act(*act);
            if *on {
                self.g.round(b.inset(self.px(2), self.px(2)), rad, t.sel);
            } else if hot {
                self.g.round(b.inset(self.px(2), self.px(2)), rad, mix(t.raised, t.text, 24));
            }
            self.text(b, label, Font::Body, if *on || hot { t.text } else { t.dim }, Align::Center);
            self.hit(b, Hit::Act(*act));
            cx += w;
        }
        total + self.px(10)
    }

    /// On/off switch.
    pub fn switch(&mut self, r: Rc, on: bool, act: Act) {
        let t = self.th;
        let b = Rc::new(r.x, r.y + (r.h - self.px(18)) / 2, self.px(36), self.px(18));
        let hot = self.hover == Hit::Act(act);
        let base = if on { t.accent } else { mix(t.raised, t.text, 40) };
        self.g.round(b, b.h / 2, if hot { mix(base, t.text, 24) } else { base });
        let k = b.h - self.px(6);
        let x = if on { b.r() - k - self.px(3) } else { b.x + self.px(3) };
        self.g.round(Rc::new(x, b.y + self.px(3), k, k), k / 2, if on { t.on_accent } else { t.dim });
        self.hit(b, Hit::Act(act));
    }

    /// Draws a table. `cell` paints one cell; column 0 is responsible for its own indent and icon.
    pub fn list(&mut self, id: L, l: &mut List, rc: Rc, empty: &str, mut cell: impl FnMut(&mut Ui, usize, u8, Rc)) {
        let t = self.th;
        let mut body = rc;
        let head = body.top(self.px(24));
        let bar = self.px(12);
        body.w -= bar;
        l.row_h = self.px(22);
        l.body = body;
        let fixed: i32 = l.cols.iter().skip(1).map(|c| self.px(c.1)).sum();
        let first = self.px(l.cols[0].1.min(180)).max(body.w - fixed);
        l.content_w = first + fixed;
        l.clamp();

        self.g.fill(head, t.panel);
        self.g.fill(Rc { y: head.b() - 1, h: 1, ..head }, t.line);
        let outer = self.g.set_clip(rc);
        let mut spans = vec![];
        let mut x = body.x - l.hscroll;
        for (i, c) in l.cols.iter().enumerate() {
            let w = if i == 0 { first } else { self.px(c.1) };
            spans.push((c.0, x, w));
            x += w;
        }
        for (cid, x, w) in &spans {
            let d = l.def(*cid);
            let h = Rc::new(*x, head.y, *w, head.h - 1);
            let hot = self.hover == Hit::Head(id, *cid);
            if hot {
                self.g.fill(h, t.raised);
            }
            let sorted = l.sort == *cid;
            let mut tr = h.inset(self.px(8), 0);
            if sorted {
                let a = if d.right { tr.left(self.px(14)) } else { tr.right(self.px(14)) };
                self.text(a, if l.desc { "\u{E70D}" } else { "\u{E70E}" }, Font::Icon, t.accent, Align::Center);
            }
            self.text(tr, d.title, Font::Small, if sorted || hot { t.text } else { t.dim }, if d.right { Align::Right } else { Align::Left });
            self.hit(h.and(head), Hit::Head(id, *cid));
            self.g.fill(Rc::new(x + w - 1, head.y + self.px(6), 1, head.h - self.px(12)), t.line);
        }
        // Resize grips go on top of the headers they sit between.
        for (cid, x, w) in spans.iter().skip(1) {
            let grip = Rc::new(x + w - self.px(4), head.y, self.px(7), head.h);
            self.hit(grip.and(head), Hit::Edge(id, *cid));
        }

        self.g.set_clip(body);
        self.g.fill(body, t.bg);
        self.hit(body, Hit::Blank(id));
        if l.keys.is_empty() {
            let mut m = body;
            let m = m.top(self.px(80));
            self.text(m, empty, Font::Body, t.dim, Align::Center);
        }
        for i in l.window() {
            let r = l.row_rc(i);
            let vis = r.and(body);
            self.hit(vis, Hit::Row(id, i));
            if !self.g.visible(r) {
                // Still let the first column register its expander.
                continue;
            }
            let k = l.keys[i];
            let sel = l.sel.contains(&k);
            if sel {
                self.g.fill(r, t.sel);
            } else if matches!(self.hover, Hit::Row(li, ri) | Hit::Twist(li, ri) if li == id && ri == i) {
                self.g.fill(r, t.hover);
            }
            if l.cursor == Some(k) && self.focused {
                self.g.fill(Rc { w: self.px(2), ..r }, t.accent);
            }
            for (cid, x, w) in &spans {
                let c = Rc::new(*x, r.y, *w, r.h);
                if self.g.visible(c) {
                    cell(self, i, *cid, c);
                }
            }
        }
        self.g.clip = outer;

        let track = Rc::new(body.r(), body.y, bar, body.h);
        self.g.fill(track, t.bg);
        if l.max_scroll() > 0 {
            let th = thumb(l, track, self.px(28));
            let hot = matches!(self.hover, Hit::Thumb(x) if x == id) || matches!(self.down, Hit::Thumb(x) if x == id);
            self.hit(track, Hit::Track(id));
            let slim = th.inset(self.px(if hot { 2 } else { 4 }), 0);
            self.g.round(slim, slim.w / 2, if hot { t.dim } else { mix(t.raised, t.faint, 128) });
            self.hit(th, Hit::Thumb(id));
        }
    }

    /// Plain text cell.
    pub fn cell(&mut self, r: Rc, s: &str, right: bool, c: u32) {
        let i = r.inset(self.px(8), 0);
        self.text(i, s, Font::Body, c, if right { Align::Right } else { Align::Left });
    }

    /// Number with a tint that deepens as `level` goes from 0 to 1.
    pub fn heat(&mut self, r: Rc, s: &str, level: f32, c: u32) {
        let l = level.clamp(0.0, 1.0).sqrt();
        if l > 0.04 {
            self.g.blend(Rc { w: r.w - 1, h: r.h - 1, ..r }, c, (l * 110.0) as u32);
        }
        let col = if s == "0" { self.th.faint } else { self.th.text };
        self.cell(r, s, true, col);
    }
}

pub fn thumb(l: &List, track: Rc, min: i32) -> Rc {
    let total = (l.keys.len() as i32 * l.row_h).max(1);
    let h = ((track.h as i64 * track.h as i64 / total as i64) as i32).max(min).min(track.h);
    let y = track.y + ((track.h - h) as i64 * l.scroll as i64 / l.max_scroll().max(1) as i64) as i32;
    Rc { y, h, ..track }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Plain,
    Danger,
    Primary,
    Quiet,
    Active,
}
