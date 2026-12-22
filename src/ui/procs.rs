//! The process page.
use super::list::*;
use super::tree::{self, Kind, Sum, View};
use super::*;

pub static COLS: [ColDef; 24] = [
    col(tree::NAME, "Name", 320),
    ncol(tree::PID, "PID", 58),
    col(tree::STATUS, "Status", 96),
    ncol(tree::CPU, "CPU", 62),
    ncol(tree::MEM, "Memory", 78),
    ncol(tree::DISK, "Disk", 78),
    ncol(tree::NET, "Network", 82),
    ncol(tree::GPU, "GPU", 58),
    ncol(tree::GPU_MEM, "GPU memory", 84).off(),
    ncol(tree::THREADS, "Threads", 62),
    ncol(tree::HANDLES, "Handles", 66).off(),
    ncol(tree::CPU_TIME, "CPU time", 84).off(),
    ncol(tree::COMMIT, "Commit", 78).off(),
    ncol(tree::WS, "Working set", 82).off(),
    col(tree::PRIORITY, "Priority", 92).off(),
    col(tree::USER, "User", 104),
    ncol(tree::SESSION, "Session", 60).off(),
    col(tree::ADMIN, "Admin", 54).off(),
    col(tree::ARCH, "Bits", 48).off(),
    ncol(tree::STARTED, "Started", 132).off(),
    col(tree::DESC, "Description", 200).off(),
    col(tree::COMPANY, "Company", 150).off(),
    col(tree::CMD, "Command line", 420).off(),
    col(tree::PATH, "Path", 340).off(),
];

/// "12.3" for table cells: enough digits to compare, no noise.
pub fn pct(v: f32) -> String {
    if v < 0.05 {
        "0".into()
    } else if v >= 99.95 {
        "100".into()
    } else {
        format!("{v:.1}")
    }
}

fn short_rate(v: f32) -> String {
    if v < 512.0 {
        "0".into()
    } else {
        rate(v as f64)
    }
}

/// Icon for a program, or a neutral glyph when it has none.
pub fn app_icon(u: &mut Ui, image: &Image, r: Rc) {
    let s = u.px(16);
    let h = image.hicon();
    if h != 0 {
        u.g.icon(h, r.x, r.y + (r.h - s) / 2, s);
    } else {
        let c = u.th.faint;
        u.text(Rc { w: s, ..r }, "\u{ECAA}", Font::Icon, c, Align::Center);
    }
}

impl App {
    pub(super) fn view(&self) -> View {
        match self.set.view {
            1 => View::Names,
            2 => View::Flat,
            _ => View::Apps,
        }
    }

    pub(super) fn build_procs(&mut self) {
        let Some(s) = &self.snap else { return };
        let rows = tree::build(s, self.view(), self.l(L::Procs), &self.toggled, &self.query());
        let keys = rows.rows.iter().map(|r| r.key).collect();
        self.rows = rows;
        self.lm(L::Procs).set_keys(keys);
    }

    pub(super) fn paint_procs(&mut self, u: &mut Ui, mut rc: Rc) {
        let mut bar = rc.top(u.px(38)).inset(u.px(10), 0);
        let v = self.view();
        let mut x = bar.x;
        x += u.segments(
            x,
            bar,
            &[("By app", Act::View(View::Apps), v == View::Apps), ("By name", Act::View(View::Names), v == View::Names), ("All", Act::View(View::Flat), v == View::Flat)],
        );
        let any = !self.l(L::Procs).sel.is_empty();
        let run = bar.right(u.g.width("Run", Font::Body) + u.px(46));
        u.button(run.x, run, "\u{E768}", "Run", Act::RunTask, true, Look::Quiet);
        x += u.button(x, bar, "\u{E711}", "End", Act::End, any, Look::Danger);
        x += u.button(x, bar, "", "End tree", Act::EndTree, any, Look::Danger);
        u.button(x, bar, "\u{E946}", "Details", Act::Details, any, if self.pane.is_some() { Look::Active } else { Look::Plain });

        let mut l = self.lists[L::Procs as usize].take().expect("process list");
        let empty = if self.snap.is_none() { "Reading processes..." } else { "Nothing matches your search" };
        u.list(L::Procs, &mut l, rc, empty, |u, i, c, r| self.proc_cell(u, i, c, r));
        self.lists[L::Procs as usize] = Some(l);
    }

    /// Dim text after a process name: what tells one python.exe from the next.
    fn detail(&self, s: &Snapshot, p: &Proc) -> String {
        if let Some(h) = s.hosted.get(&p.info.key.pid) {
            return h.clone();
        }
        if let Some(w) = s.windows.get(&p.info.key.pid) {
            return w.title.clone();
        }
        if self.set.show_args {
            p.info.args().chars().take(300).collect()
        } else {
            String::new()
        }
    }

    fn proc_cell(&self, u: &mut Ui, i: usize, c: u8, r: Rc) {
        let (Some(s), Some(row)) = (&self.snap, self.rows.rows.get(i)) else { return };
        let t = u.th;
        let (p, group) = match row.kind {
            Kind::Group(g) => {
                let g = &self.rows.groups[g as usize];
                (&s.procs[g.roots[0] as usize], Some(g))
            }
            Kind::Proc(p) => (&s.procs[p as usize], None),
        };
        let sum = &row.sum;
        // Columns that describe one process stay blank on a group.
        let single = group.is_none();
        match c {
            tree::NAME => {
                let mut n = r.inset(u.px(4), 0);
                n.left(u.px(16) * row.depth as i32);
                let tw = n.left(u.px(18));
                if row.kids {
                    let hot = u.hover == Hit::Twist(L::Procs, i);
                    u.text(tw, if row.open { "\u{E70D}" } else { "\u{E76C}" }, Font::Icon, if hot { t.text } else { t.dim }, Align::Center);
                    let body = self.rows_body(u, r);
                    u.hit(tw.and(body), Hit::Twist(L::Procs, i));
                }
                let ic = n.left(u.px(22));
                app_icon(u, group.map_or(&p.info.image, |g| &g.image), ic);
                let (name, bold) = match group {
                    Some(g) => (g.name.as_str(), true),
                    None => (&*p.info.name, false),
                };
                let w = u.text(n, name, if bold { Font::Bold } else { Font::Body }, t.text, Align::Left);
                n.left(w + u.px(6));
                if row.kids && !(single && row.open) {
                    let label = sum.count.to_string();
                    let w = u.g.width(&label, Font::Small) + u.px(10);
                    if n.w > w {
                        let pill = Rc::new(n.x, r.y + (r.h - u.px(15)) / 2, w, u.px(15));
                        let rad = pill.h / 2;
                        u.g.round(pill, rad, mix(t.raised, t.text, 20));
                        u.text(pill, &label, Font::Small, t.dim, Align::Center);
                        n.left(w + u.px(6));
                    }
                }
                let extra = match group {
                    Some(g) => g.exe.to_string(),
                    None => self.detail(s, p),
                };
                u.text(n, &extra, Font::Small, t.faint, Align::Left);
            }
            tree::PID if single => u.cell(r, &p.info.key.pid.to_string(), true, t.dim),
            tree::STATUS => {
                let (hung, sus) = match group {
                    Some(g) => {
                        let count = |st| g.procs.iter().filter(|q| s.procs[**q as usize].state == st).count();
                        (count(State::NotResponding), count(State::Suspended))
                    }
                    None => ((p.state == State::NotResponding) as usize, (p.state == State::Suspended) as usize),
                };
                let (txt, col) = match (hung, sus) {
                    (0, 0) if single && p.eco => ("Efficiency".into(), t.disk),
                    (0, 0) => return,
                    (0, 1) if single => ("Suspended".into(), t.net),
                    (0, n) => (format!("{n} suspended"), t.net),
                    _ => ("Not responding".to_string(), t.red),
                };
                u.cell(r, &txt, false, col);
            }
            tree::CPU => u.heat(r, &pct(sum.cpu), sum.cpu / 40.0, t.cpu),
            tree::MEM => {
                let total = s.mem.total.max(1) as f32;
                u.heat(r, &bytes(sum.mem), sum.mem as f32 / total * 3.0, t.mem)
            }
            tree::DISK => u.heat(r, &short_rate(sum.disk), sum.disk / 100e6, t.disk),
            tree::NET if s.net_ok => u.heat(r, &if sum.net < 16.0 { "0".into() } else { bits(sum.net as f64) }, sum.net / 5e6, t.net),
            tree::NET => u.cell(r, "admin only", true, t.faint),
            tree::GPU => u.heat(r, &pct(sum.gpu), sum.gpu / 60.0, t.gpu),
            tree::GPU_MEM => u.heat(r, &if sum.gpu_mem < 1 << 20 { "0".into() } else { bytes(sum.gpu_mem) }, sum.gpu_mem as f32 / 8e9, t.gpu),
            tree::THREADS => u.cell(r, &num(sum.threads as u64), true, t.dim),
            tree::HANDLES => u.cell(r, &num(sum.handles as u64), true, t.dim),
            tree::CPU_TIME => u.cell(r, &duration(sum.cpu_time), true, t.dim),
            tree::COMMIT => u.cell(r, &bytes(sum.commit), true, t.text),
            tree::WS => u.cell(r, &bytes(sum.ws), true, t.text),
            tree::PRIORITY if single => u.cell(r, priority_name(p.priority), false, if p.priority == 8 { t.dim } else { t.text }),
            tree::USER if single => u.cell(r, &p.info.user, false, t.dim),
            tree::SESSION if single => u.cell(r, &p.info.session.to_string(), true, t.dim),
            tree::ADMIN if single => u.cell(r, if p.info.elevated { "Yes" } else { "" }, false, t.text),
            tree::ARCH if single => u.cell(r, if p.info.wow64 { "32" } else { "64" }, false, t.dim),
            tree::STARTED if single => u.cell(r, &local_time(p.info.key.created), true, t.dim),
            tree::DESC => u.cell(r, p.info.image.description(), false, t.dim),
            tree::COMPANY => u.cell(r, p.info.image.company(), false, t.dim),
            tree::CMD if single => u.cell(r, &p.info.cmd, false, t.dim),
            tree::PATH => u.cell(r, &p.info.image.path, false, t.dim),
            _ => {}
        }
    }

    /// Everything below the table header, for clipping the expander's click area.
    fn rows_body(&self, u: &Ui, r: Rc) -> Rc {
        let top = u.px(56 + 38 + 38 + 24);
        Rc::new(r.x, top, r.w, u.g.h - top)
    }

    pub(super) fn selection_summary(&self) -> Option<String> {
        let l = self.l(L::Procs);
        let q = !self.query().is_empty();
        if self.page != Page::Procs || (l.sel.len() < 2 && !q) {
            return None;
        }
        let mut s = Sum::default();
        let some = l.sel.len() > 1;
        self.rows.rows.iter().filter(|r| !some || l.sel.contains(&r.key)).for_each(|r| s.add(&r.sum));
        Some(format!("{} {}:   CPU {}%   memory {}   disk {}", num(s.count as u64), if some { "selected" } else { "found" }, pct(s.cpu), bytes(s.mem), rate(s.disk as f64)))
    }
}
