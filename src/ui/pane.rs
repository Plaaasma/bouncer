//! The details pane: one process in depth.
use super::list::*;
use super::procs::{app_icon, pct};
use super::*;
use crate::sys::details::*;
use std::sync::Arc;

pub static THREAD_COLS: [ColDef; 7] = [
    col(0, "Started at", 320),
    ncol(1, "TID", 66),
    ncol(2, "CPU (one core)", 122),
    ncol(3, "CPU time", 84),
    ncol(4, "Priority", 62),
    ncol(5, "Switches", 90),
    col(6, "State", 150),
];
pub static MODULE_COLS: [ColDef; 5] = [col(0, "Module", 220), ncol(1, "Size", 80), col(2, "Company", 180), col(3, "Path", 460), ncol(4, "Base address", 130)];
pub static HANDLE_COLS: [ColDef; 4] = [col(0, "Name", 560), col(1, "Type", 150), ncol(2, "Handle", 74), ncol(3, "Access", 100)];
pub static ENV_COLS: [ColDef; 2] = [col(0, "Variable", 260), col(1, "Value", 760)];

const TABS: [&str; 5] = ["Overview", "Threads", "Modules", "Handles", "Environment"];

pub struct Pane {
    pub info: Arc<ProcInfo>,
    pub tab: u8,
    over: Option<Overview>,
    threads: Vec<ThreadRow>,
    mods: Vec<Module>,
    handles: Vec<HandleRow>,
    env: Vec<(String, String)>,
    /// None while loading.
    state: Option<Result<(), String>>,
    exited: bool,
}

fn wait_reason(state: u32, wait: u32) -> &'static str {
    match (state, wait) {
        (2, _) => "Running",
        (1 | 3 | 7, _) => "Ready",
        (4, _) => "Ended",
        (5, 5 | 12) => "Suspended",
        (5, 4 | 11) => "Sleeping",
        (5, 6 | 13) => "Waiting for input",
        (5, 15) => "Waiting for work",
        (5, 16 | 17) => "Waiting for a message",
        (5, 37) => "Waiting for a lock",
        (5, _) => "Waiting",
        _ => "",
    }
}

impl App {
    pub(super) fn open_pane(&mut self, info: Arc<ProcInfo>, tab: u8) {
        let same = self.pane.as_ref().is_some_and(|p| p.info.key == info.key);
        let over = if same { self.pane.take().and_then(|p| p.over) } else { None };
        let mut l = List::new(
            match tab {
                1 => &THREAD_COLS,
                3 => &HANDLE_COLS,
                4 => &ENV_COLS,
                _ => &MODULE_COLS,
            },
            if tab == 1 {
                2
            } else if tab == 3 {
                1
            } else {
                0
            },
        );
        l.body = self.l(L::Pane).body;
        self.lists[L::Pane as usize] = Some(l);
        self.pane = Some(Pane { info: info.clone(), tab, over, threads: vec![], mods: vec![], handles: vec![], env: vec![], state: None, exited: false });
        self.wants();
        if tab == 1 {
            self.send(Cmd::Now);
        }
        let key = info.key;
        self.background(move || {
            let over = overview(key);
            // Thread start addresses are shown relative to their module, so threads need modules too.
            let mods = if tab == 1 || tab == 2 { modules(key) } else { Ok(vec![]) };
            let hs = if tab == 3 { handles(key) } else { Ok(vec![]) };
            let env = if tab == 4 { environment(key) } else { Ok(vec![]) };
            Box::new(move |a: &mut App| {
                let Some(p) = a.pane.as_mut().filter(|p| p.info.key == key && p.tab == tab) else { return };
                let err = match tab {
                    0 => over.as_ref().err().cloned(),
                    1 => None,
                    2 => mods.as_ref().err().cloned(),
                    3 => hs.as_ref().err().cloned(),
                    _ => env.as_ref().err().cloned(),
                };
                p.over = over.ok();
                p.mods = mods.unwrap_or_default();
                p.handles = hs.unwrap_or_default();
                p.env = env.unwrap_or_default();
                p.state = Some(err.map_or(Ok(()), Err));
                a.pane_sort();
            })
        });
    }

    /// Folds a new sample into the pane.
    pub(super) fn pane_sample(&mut self) {
        let (Some(p), Some(s)) = (&mut self.pane, &mut self.snap) else { return };
        p.exited = s.find(p.info.key).is_none();
        if let Some((k, t)) = s.threads.take() {
            if k == p.info.key && p.tab == 1 {
                p.threads = t;
                self.pane_sort();
            }
        }
    }

    pub(super) fn pane_sort(&mut self) {
        let (Some(p), Some(l)) = (&mut self.pane, self.lists[L::Pane as usize].as_mut()) else { return };
        let (c, desc) = (l.sort, l.desc);
        let dir = |o: std::cmp::Ordering| if desc { o.reverse() } else { o };
        let ci = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase());
        let keys = match p.tab {
            1 => {
                let mods = &p.mods;
                p.threads.sort_by(|a, b| {
                    dir(match c {
                        1 => a.tid.cmp(&b.tid),
                        2 => ((a.cpu * 10.0) as i32).cmp(&((b.cpu * 10.0) as i32)),
                        3 => (a.cpu_time / 10_000_000).cmp(&(b.cpu_time / 10_000_000)),
                        4 => a.priority.cmp(&b.priority),
                        5 => a.switches.cmp(&b.switches),
                        6 => wait_reason(a.state, a.wait).cmp(wait_reason(b.state, b.wait)),
                        _ => symbolize(mods, a.start).cmp(&symbolize(mods, b.start)),
                    })
                    .then(a.tid.cmp(&b.tid))
                });
                p.threads.iter().map(|t| t.tid as u64).collect()
            }
            2 => {
                p.mods.sort_by(|a, b| {
                    dir(match c {
                        1 => a.size.cmp(&b.size),
                        2 => ci(&a.company, &b.company),
                        3 => ci(&a.path, &b.path),
                        4 => a.base.cmp(&b.base),
                        _ => ci(&a.name, &b.name),
                    })
                });
                p.mods.iter().map(|m| m.base as u64).collect()
            }
            3 => {
                p.handles.sort_by(|a, b| {
                    // Unnamed handles say little, so they always go last.
                    a.name.is_empty().cmp(&b.name.is_empty()).then_with(|| {
                        dir(match c {
                            1 => a.kind.cmp(&b.kind).then_with(|| ci(&a.name, &b.name)),
                            2 => a.value.cmp(&b.value),
                            3 => a.access.cmp(&b.access),
                            _ => ci(&a.name, &b.name),
                        })
                    })
                });
                p.handles.iter().map(|h| h.value as u64).collect()
            }
            4 => {
                p.env.sort_by(|a, b| dir(if c == 1 { ci(&a.1, &b.1) } else { ci(&a.0, &b.0) }));
                p.env.iter().map(|e| hash_ci(&e.0)).collect()
            }
            _ => vec![],
        };
        l.set_keys(keys);
    }

    pub(super) fn pane_copy(&self) -> String {
        let Some(p) = &self.pane else { return String::new() };
        let l = self.l(L::Pane);
        let on = |k: u64| l.sel.contains(&k);
        let v: Vec<String> = match p.tab {
            1 => p.threads.iter().filter(|t| on(t.tid as u64)).map(|t| format!("{}\t{}", t.tid, symbolize(&p.mods, t.start))).collect(),
            2 => p.mods.iter().filter(|m| on(m.base as u64)).map(|m| m.path.clone()).collect(),
            3 => p.handles.iter().filter(|h| on(h.value as u64)).map(|h| format!("0x{:x}\t{}\t{}", h.value, h.kind, h.name)).collect(),
            4 => p.env.iter().filter(|e| on(hash_ci(&e.0))).map(|e| format!("{}={}", e.0, e.1)).collect(),
            _ => p.over.iter().map(|o| o.cmd.clone()).collect(),
        };
        v.join("\r\n")
    }

    pub(super) fn close_handles(&mut self) {
        let Some(p) = &self.pane else { return };
        let (info, l) = (p.info.clone(), self.l(L::Pane));
        let v: Vec<usize> = p.handles.iter().filter(|h| l.sel.contains(&(h.value as u64))).map(|h| h.value).collect();
        let err = v.iter().find_map(|h| close_handle(info.key, *h).err());
        match err {
            Some(e) => self.complain(format!("Couldn't close it: {e}")),
            None => self.say(if v.len() == 1 { "Handle closed".to_string() } else { format!("{} handles closed", v.len()) }),
        }
        self.open_pane(info, 3);
    }

    pub(super) fn paint_pane(&mut self, u: &mut Ui, mut rc: Rc) {
        let Some(p) = &self.pane else { return };
        let t = u.th;
        let grip = rc.top(u.px(5));
        u.g.fill(grip, if u.hover == Hit::Split { t.accent } else { t.line });
        u.hit(grip, Hit::Split);
        let mut head = rc.top(u.px(34));
        u.g.fill(head, t.panel);
        let x = head.right(u.px(38));
        let b = Rc::new(x.x, x.y + u.px(4), u.px(30), u.px(26));
        u.button_at(b, "\u{E711}", "", Act::PaneClose, true, Look::Quiet);
        head.left(u.px(10));
        let ic = head.left(u.px(24));
        app_icon(u, &p.info.image, ic);
        let name = format!("{}  {}", p.info.name, p.info.key.pid);
        let w = u.g.width(&name, Font::Bold) + u.px(14);
        let nr = head.left(w);
        u.text(nr, &name, Font::Bold, t.text, Align::Left);
        if p.exited {
            let w = u.g.width("Exited", Font::Body) + u.px(14);
            let e = head.left(w);
            u.text(e, "Exited", Font::Body, t.red, Align::Left);
        }
        for (i, n) in TABS.iter().enumerate() {
            let act = Act::PaneTab(i as u8);
            let on = p.tab == i as u8;
            let w = u.g.width(n, Font::Bold) + u.px(18);
            let r = head.left(w);
            u.text(r, n, if on { Font::Bold } else { Font::Body }, if on || u.hover == Hit::Act(act) { t.text } else { t.dim }, Align::Center);
            if on {
                let k = u.px(2);
                u.g.fill(Rc::new(r.x + u.px(8), r.b() - k, r.w - u.px(16), k), t.accent);
            }
            u.hit(r, Hit::Act(act));
        }
        u.g.fill(rc, t.bg);
        if p.tab == 0 {
            self.pane_overview(u, rc);
            return;
        }
        let msg = match &p.state {
            None => "Reading...".to_string(),
            Some(Err(e)) => format!("Can't read this: {e}"),
            Some(Ok(())) => "Nothing here".into(),
        };
        self.table_pane(u, rc, &msg);
    }

    fn table_pane(&mut self, u: &mut Ui, rc: Rc, empty: &str) {
        let mut l = self.lists[L::Pane as usize].take().expect("list is only out while painting");
        let p = self.pane.as_ref().expect("pane is open");
        u.list(L::Pane, &mut l, rc, empty, |u, i, c, r| {
            let t = u.th;
            match p.tab {
                1 => {
                    let Some(k) = p.threads.get(i) else { return };
                    match c {
                        0 => u.cell(r, &symbolize(&p.mods, k.start), false, t.text),
                        1 => u.cell(r, &k.tid.to_string(), true, t.dim),
                        2 => u.heat(r, &pct(k.cpu), k.cpu / 100.0, t.cpu),
                        3 => u.cell(r, &duration(k.cpu_time), true, t.dim),
                        4 => u.cell(r, &k.priority.to_string(), true, t.dim),
                        5 => u.cell(r, &num(k.switches as u64), true, t.dim),
                        _ => u.cell(r, wait_reason(k.state, k.wait), false, if k.state == 2 { t.cpu } else { t.dim }),
                    }
                }
                2 => {
                    let Some(k) = p.mods.get(i) else { return };
                    match c {
                        0 => u.cell(r, &k.name, false, t.text),
                        1 => u.cell(r, &bytes(k.size as u64), true, t.dim),
                        2 => u.cell(r, &k.company, false, t.dim),
                        3 => u.cell(r, &k.path, false, t.dim),
                        _ => u.cell(r, &format!("0x{:x}", k.base), true, t.dim),
                    }
                }
                3 => {
                    let Some(k) = p.handles.get(i) else { return };
                    match c {
                        0 => u.cell(r, if k.name.is_empty() { "(unnamed)" } else { &k.name }, false, if k.name.is_empty() { t.faint } else { t.text }),
                        1 => u.cell(r, &k.kind, false, t.dim),
                        2 => u.cell(r, &format!("0x{:x}", k.value), true, t.dim),
                        _ => u.cell(r, &format!("0x{:08x}", k.access), true, t.faint),
                    }
                }
                _ => {
                    let Some(k) = p.env.get(i) else { return };
                    u.cell(r, if c == 0 { &k.0 } else { &k.1 }, false, if c == 0 { t.text } else { t.dim });
                }
            }
        });
        self.lists[L::Pane as usize] = Some(l);
    }

    fn pane_overview(&self, u: &mut Ui, rc: Rc) {
        let (Some(p), Some(s)) = (&self.pane, &self.snap) else { return };
        let t = u.th;
        let i = &p.info;
        let mut body = rc.inset(u.px(14), u.px(10));
        let none = Overview::default();
        let o = p.over.as_ref().unwrap_or(&none);
        let parent = s.by_pid(i.ppid).filter(|q| q.info.key.created <= i.key.created);
        let started_by = match parent {
            Some(q) => format!("{} ({})", q.info.name, i.ppid),
            None => format!("a program that has since exited ({})", i.ppid),
        };
        for (k, v) in
            [("Command", if o.cmd.is_empty() { i.cmd.to_string() } else { o.cmd.clone() }), ("Path", i.image.path.clone()), ("Folder", o.cwd.clone()), ("Started by", started_by)]
        {
            if v.is_empty() {
                continue;
            }
            let mut r = body.top(u.px(20));
            let k2 = r.left(u.px(86));
            u.text(k2, k, Font::Small, t.dim, Align::Left);
            u.text(r, &v, if k == "Started by" { Font::Body } else { Font::Mono }, t.text, Align::Left);
        }
        body.top(u.px(8));
        let live = s.find(i.key);
        let aff = o.affinity.map_or(String::new(), |(m, all)| if m == all { "All processors".into() } else { format!("{} of {}", m.count_ones(), all.count_ones()) });
        let f = |g: fn(&Proc) -> String| live.map_or(String::new(), g);
        let items: Vec<(&str, String)> = vec![
            ("Description", i.image.description().to_string()),
            ("Company", i.image.company().to_string()),
            ("User", i.user.to_string()),
            ("Trust level", o.integrity.to_string()),
            ("Started", local_time(i.key.created)),
            ("CPU", f(|p| format!("{}%", pct(p.cpu)))),
            ("CPU time", f(|p| duration(p.cpu_time))),
            ("Memory", f(|p| bytes(p.mem))),
            ("Commit", f(|p| bytes(p.commit))),
            ("Working set", f(|p| bytes(p.ws))),
            ("Peak working set", if o.peak_ws > 0 { bytes(o.peak_ws) } else { String::new() }),
            ("Read since start", if o.io_read > 0 { bytes(o.io_read) } else { String::new() }),
            ("Written since start", if o.io_write > 0 { bytes(o.io_write) } else { String::new() }),
            ("Threads", f(|p| num(p.threads as u64))),
            ("Handles", f(|p| num(p.handles as u64))),
            ("Priority", f(|p| priority_name(p.priority).to_string())),
            ("Affinity", aff),
            ("Architecture", if i.wow64 { "32-bit".into() } else { "64-bit".into() }),
            ("GDI / user objects", if o.gdi + o.user > 0 { format!("{} / {}", o.gdi, o.user) } else { String::new() }),
        ];
        let cols = (body.w / u.px(190)).clamp(1, 6);
        let (w, h) = (body.w / cols, u.px(38));
        for (n, (k, v)) in items.iter().filter(|x| !x.1.is_empty()).enumerate() {
            let mut c = Rc::new(body.x + (n as i32 % cols) * w, body.y + (n as i32 / cols) * h, w - u.px(12), h);
            if c.b() > rc.b() + u.px(4) {
                break;
            }
            u.text(c.top(u.px(16)), k, Font::Small, t.dim, Align::Left);
            u.text(c.top(u.px(18)), v, Font::Body, t.text, Align::Left);
        }
    }
}
