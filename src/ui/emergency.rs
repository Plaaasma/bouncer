//! Emergency view: the worst offenders, one key to end them, nothing else in the way.
use super::procs::{app_icon, pct};
use super::*;
use std::sync::Arc;

const ROWS: usize = 6;

#[derive(Clone)]
pub struct Hog {
    info: Arc<ProcInfo>,
    name: String,
    note: String,
    value: String,
    level: f32,
    roots: Vec<ProcKey>,
    count: usize,
    mem: u64,
}

#[derive(Default)]
pub struct State {
    /// Whole apps rather than single processes.
    pub apps: bool,
    cols: [Vec<Hog>; 4],
    col: usize,
    /// The highlighted process, so it stays put while the list reorders around it.
    cursor: Option<ProcKey>,
    row: usize,
}

const TITLES: [&str; 4] = ["CPU", "Memory", "Disk", "GPU"];

impl App {
    pub(super) fn enter_emergency(&mut self) {
        self.modal = None;
        self.kill = None;
        if self.emergency.is_none() {
            self.emergency = Some(State::default());
            self.effects.push(Effect::Emergency(true));
        }
        self.wants();
        self.hogs_sample(true);
        self.effects.push(Effect::Focus(None));
        if self.set.interval == 0 {
            self.set.interval = 1000;
        }
        self.send(Cmd::Run(self.set.interval));
    }

    /// Refreshes the four rankings. While keys are being pressed the order holds still and only the
    /// numbers move.
    pub(super) fn hogs_sample(&mut self, force: bool) {
        let (Some(e), Some(s)) = (&mut self.emergency, &self.snap) else { return };
        let hold = !force && self.last_input.elapsed().as_millis() < 2500 && e.cols.iter().any(|c| !c.is_empty());
        let me = std::process::id();
        let view = if e.apps { tree::View::Apps } else { tree::View::Flat };
        let order = List::new(&super::procs::COLS, tree::CPU);
        let rows = tree::build(s, view, &order, &HashSet::new(), "");
        let total = s.mem.total.max(1) as f32;
        let make = |r: &tree::Row, c: usize| -> Option<(f32, Hog)> {
            let (info, name, roots, idx): (_, String, Vec<ProcKey>, Vec<u32>) = match r.kind {
                tree::Kind::Group(g) => {
                    let g = &rows.groups[g as usize];
                    (s.procs[g.roots[0] as usize].info.clone(), g.name.clone(), g.roots.iter().map(|i| s.procs[*i as usize].info.key).collect(), g.procs.clone())
                }
                tree::Kind::Proc(i) => {
                    let p = &s.procs[i as usize].info;
                    (p.clone(), p.name.to_string(), vec![p.key], vec![i])
                }
            };
            if info.key.pid == me || (e.apps && info.name.eq_ignore_ascii_case("svchost.exe")) {
                return None;
            }
            let m = &r.sum;
            let (v, text, level) = match c {
                0 => (m.cpu, format!("{}%", pct(m.cpu)), m.cpu / 50.0),
                1 => (m.mem as f32, bytes(m.mem), m.mem as f32 / total * 3.0),
                2 => (m.disk, rate(m.disk as f64), m.disk / 200e6),
                _ => (m.gpu, format!("{}%", pct(m.gpu)), m.gpu / 80.0),
            };
            // Too small to matter in an emergency.
            if v < [0.1, 1e6, 10_000.0, 0.1][c] {
                return None;
            }
            let note = if idx.len() > 1 {
                format!("{} processes", idx.len())
            } else {
                s.hosted
                    .get(&info.key.pid)
                    .cloned()
                    .or_else(|| s.windows.get(&info.key.pid).map(|w| w.title.clone()))
                    .unwrap_or_else(|| format!("{}  {}", info.key.pid, info.args().chars().take(120).collect::<String>()))
            };
            Some((v, Hog { info, name, note, value: text, level, roots, count: idx.len(), mem: m.mem }))
        };
        for c in 0..4 {
            let mut v: Vec<(f32, Hog)> = rows.rows.iter().filter_map(|r| make(r, c)).collect();
            if hold {
                let fresh: HashMap<ProcKey, Hog> = v.into_iter().map(|h| (h.1.info.key, h.1)).collect();
                e.cols[c].retain_mut(|h| match fresh.get(&h.info.key) {
                    Some(f) => {
                        *h = f.clone();
                        true
                    }
                    // Still running but idle now, or gone.
                    None => s.find(h.info.key).is_some(),
                });
            } else {
                v.sort_by(|a, b| b.0.total_cmp(&a.0));
                v.truncate(ROWS);
                e.cols[c] = v.into_iter().map(|h| h.1).collect();
            }
        }
        e.settle();
    }

    pub(super) fn paint_emergency(&mut self, u: &mut Ui, all: Rc) {
        let t = u.th;
        let mut rc = all.inset(u.px(18), u.px(12));
        let mut head = rc.top(u.px(44));
        let b = head.right(u.px(128));
        u.button_at(Rc { y: b.y + u.px(8), h: u.px(28), ..b }, "", "Full view (Esc)", Act::LeaveEmergency, true, Look::Plain);
        head.right(u.px(10));
        let Some(e) = &self.emergency else { return };
        let (a, p) = (u.g.width("Whole apps", Font::Body) + u.px(20), u.g.width("Processes", Font::Body) + u.px(20));
        let seg = head.right(a + p);
        u.segments(seg.x, seg, &[("Processes", Act::HogMode(false), !e.apps), ("Whole apps", Act::HogMode(true), e.apps)]);
        u.text(head, "What's using your PC", Font::Title, t.text, Align::Left);

        let mut foot = rc.bottom(u.px(48));
        foot.top(u.px(10));
        let pick = e.current();
        let label = pick.map_or("End process".to_string(), |h| if h.count > 1 { format!("End {} ({} processes)", h.name, h.count) } else { format!("End {}", h.name) });
        let w = (u.g.width(&label, Font::Body) + u.px(48)).min(foot.w / 2);
        let b = foot.right(w);
        let ok = pick.is_some_and(|h| !h.info.critical);
        u.button_at(b, "", &label, Act::HogEnd, ok, Look::Danger);
        let hint = if pick.is_some_and(|h| h.info.critical) {
            "Windows needs this one to keep running"
        } else {
            "Arrow keys choose, Enter ends it, Tab switches between processes and whole apps"
        };
        u.text(foot, hint, Font::Body, t.dim, Align::Left);

        let gap = u.px(12);
        let w = (rc.w - gap * 3) / 4;
        let Some(s) = &self.snap else {
            u.text(rc, "Reading processes...", Font::Body, t.dim, Align::Center);
            return;
        };
        let totals = [
            format!("{:.0}%", s.cpu.total),
            format!("{:.0}%", s.mem.percent()),
            format!("{:.0}%", s.disks.iter().map(|d| d.active).fold(0.0, f32::max)),
            format!("{:.0}%", s.gpus.iter().map(|g| g.util).fold(0.0, f32::max)),
        ];
        let colors = [t.cpu, t.mem, t.disk, t.gpu];
        for c in 0..4 {
            let mut col = Rc::new(rc.x + c as i32 * (w + gap), rc.y, w, rc.h);
            let mut h = col.top(u.px(36));
            u.g.fill(Rc { y: h.b() - u.px(2), h: u.px(2), ..h }, colors[c]);
            h.bottom(u.px(4));
            u.text(h, TITLES[c], Font::Bold, t.text, Align::Left);
            u.text(h, if s.rates || c == 1 { &totals[c] } else { "..." }, Font::Title, colors[c], Align::Right);
            col.top(u.px(6));
            let rh = (col.h / ROWS as i32).min(u.px(58));
            if e.cols[c].is_empty() {
                let r = col.top(u.px(30));
                u.text(r, if s.rates { "Nothing heavy" } else { "Measuring..." }, Font::Body, t.faint, Align::Left);
            }
            for (i, g) in e.cols[c].iter().enumerate() {
                let r = col.top(rh);
                let r = Rc { h: r.h - u.px(5), ..r };
                let hit = Hit::Hog(c as u8, i as u8);
                let on = e.col == c && e.cursor == Some(g.info.key);
                let rad = u.px(5);
                u.g.round(
                    r,
                    rad,
                    if on {
                        t.sel
                    } else if u.hover == hit {
                        t.raised
                    } else {
                        t.panel
                    },
                );
                if on {
                    u.g.fill(Rc { w: u.px(3), ..r.inset(0, u.px(5)) }, t.accent);
                }
                let bar = r.inset(u.px(10), 0);
                let bar = Rc { y: r.b() - u.px(5), h: u.px(2), ..bar };
                u.g.fill(Rc { w: (bar.w as f32 * g.level.clamp(0.0, 1.0)) as i32, ..bar }, colors[c]);
                let mut i2 = r.inset(u.px(10), u.px(5));
                let mut line = i2.top(u.px(20));
                let ic = line.left(u.px(22));
                app_icon(u, &g.info.image, ic);
                let vw = u.g.width(&g.value, Font::Bold) + u.px(6);
                let v = line.right(vw);
                u.text(v, &g.value, Font::Bold, t.text, Align::Right);
                u.text(line, &g.name, Font::Bold, if g.info.critical { t.dim } else { t.text }, Align::Left);
                u.text(i2.top(u.px(16)), &g.note, Font::Small, t.dim, Align::Left);
                u.hit(r, hit);
            }
        }
    }

    pub(super) fn hog_click(&mut self, c: u8, i: u8) {
        if let Some(e) = &mut self.emergency {
            e.select(c as usize, i as usize);
        }
    }

    pub(super) fn emergency_key(&mut self, vk: u16) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        let Some(e) = &mut self.emergency else { return false };
        if matches!(vk, VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT) && e.pick_first() {
            return true;
        }
        match vk {
            VK_UP => e.select(e.col, e.row.saturating_sub(1)),
            VK_DOWN => e.select(e.col, e.row + 1),
            VK_LEFT => e.sideways(3),
            VK_RIGHT => e.sideways(1),
            VK_TAB => {
                let a = !e.apps;
                self.act(Act::HogMode(a));
            }
            VK_RETURN | VK_DELETE => self.act(Act::HogEnd),
            VK_ESCAPE => self.act(Act::LeaveEmergency),
            _ => return false,
        }
        true
    }

    pub(super) fn hog_end(&mut self) {
        let Some(h) = self.emergency.as_ref().and_then(|e| e.current()).cloned() else { return };
        if h.info.critical {
            self.complain("Windows needs this one to keep running");
            return;
        }
        let kill = super::actions::Kill { keys: h.roots, tree: h.count > 1, label: h.name.clone(), count: h.count, mem: h.mem };
        if h.count > 1 && (self.set.confirm || h.count >= 50) {
            use super::modal::*;
            self.kill = Some(kill);
            self.modal = Some(Modal::Confirm {
                title: format!("End {}?", h.name),
                body: format!("This ends {} processes and loses any unsaved work in them. Frees about {}.", num(h.count as u64), bytes(h.mem)),
                choices: vec![Choice::danger("End them", Act::KillPending), Choice::plain("Cancel", Act::CloseModal)],
                focus: 0,
            });
            return;
        }
        self.run_kill(kill);
    }
}

impl State {
    fn current(&self) -> Option<&Hog> {
        let k = self.cursor?;
        self.cols[self.col].iter().find(|h| h.info.key == k)
    }

    fn select(&mut self, c: usize, r: usize) {
        self.col = c;
        self.row = r.min(self.cols[c].len().saturating_sub(1));
        self.cursor = self.cols[c].get(self.row).map(|h| h.info.key);
    }

    /// With nothing chosen, any arrow key lands on the worst offender. True if it did.
    fn pick_first(&mut self) -> bool {
        if self.current().is_some() || self.cols[self.col].is_empty() {
            return false;
        }
        self.select(self.col, 0);
        true
    }

    /// Steps to the next column that has anything in it.
    fn sideways(&mut self, by: usize) {
        for k in 1..=4 {
            let c = (self.col + by * k) % 4;
            if !self.cols[c].is_empty() {
                self.select(c, self.row);
                return;
            }
        }
    }

    /// Keeps the highlight on the same process after a refresh, or drops it if that one is gone.
    /// Never slides onto a neighbour: the next Enter would end something nobody chose.
    fn settle(&mut self) {
        match self.cursor {
            Some(k) => match self.cols[self.col].iter().position(|h| h.info.key == k) {
                Some(i) => self.row = i,
                None => self.cursor = None,
            },
            None if self.cols[self.col].is_empty() => {
                if let Some(c) = self.cols.iter().position(|c| !c.is_empty()) {
                    self.col = c;
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hog(pid: u32) -> Hog {
        let info = tree::tests::proc(pid, 1, pid as i64, "a.exe", 1.0).info;
        Hog { info, name: String::new(), note: String::new(), value: String::new(), level: 0.0, roots: vec![], count: 1, mem: 0 }
    }
    fn chosen(s: &State) -> Option<u32> {
        s.current().map(|h| h.info.key.pid)
    }

    #[test]
    fn the_first_arrow_key_picks_the_worst_offender() {
        let mut s = State { cols: [vec![hog(10), hog(11)], vec![], vec![hog(12)], vec![]], ..Default::default() };
        assert_eq!(chosen(&s), None, "nothing is chosen until someone chooses");
        assert!(s.pick_first());
        assert_eq!(chosen(&s), Some(10));
        assert!(!s.pick_first(), "later presses move instead");
        s.sideways(1);
        assert_eq!(chosen(&s), Some(12), "empty columns are skipped");
    }

    #[test]
    fn the_choice_follows_its_process_and_never_jumps() {
        let mut s = State { cols: [vec![hog(10), hog(11)], vec![], vec![], vec![]], ..Default::default() };
        s.select(0, 1);
        s.cols[0] = vec![hog(11), hog(10)];
        s.settle();
        assert_eq!((chosen(&s), s.row), (Some(11), 0));
        s.cols[0] = vec![hog(10)];
        s.settle();
        assert_eq!(chosen(&s), None, "a neighbour must not inherit the choice");
    }
}
