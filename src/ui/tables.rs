//! Network, startup, services, users and file locks: one table each.
use super::list::*;
use super::procs::{app_icon, pct};
use super::*;
use std::cmp::Ordering;

pub static NET_COLS: [ColDef; 8] = [
    col(0, "Process", 240),
    ncol(1, "PID", 64),
    col(2, "Protocol", 72),
    col(3, "Local address", 210),
    ncol(4, "Local port", 76),
    col(5, "Remote address", 230),
    ncol(6, "Remote port", 86),
    col(7, "State", 104),
];
pub static STARTUP_COLS: [ColDef; 7] = [
    col(0, "Name", 220),
    col(1, "Status", 80),
    col(2, "Impact", 96),
    ncol(3, "CPU at sign-in", 100),
    ncol(4, "Disk at sign-in", 100),
    col(5, "Publisher", 190),
    col(6, "Where it's set", 170),
];
pub static SERVICE_COLS: [ColDef; 6] = [col(0, "Service", 260), col(1, "Name", 190), ncol(2, "PID", 64), col(3, "Status", 82), col(4, "Starts", 136), col(5, "Group", 180)];
pub static USER_COLS: [ColDef; 6] = [col(0, "User", 220), col(1, "Status", 110), ncol(2, "Session", 74), ncol(3, "Processes", 82), ncol(4, "CPU", 74), ncol(5, "Memory", 90)];
pub static LOCK_COLS: [ColDef; 5] = [col(0, "Process", 240), ncol(1, "PID", 64), ncol(2, "Files", 60), col(3, "User", 110), col(4, "Using", 460)];

fn ci(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

/// Sorts `v` by the list's column, then by a tie-breaker, and hands the keys to the list.
fn arrange<T>(l: &mut List, v: &mut [T], key: impl Fn(&T) -> u64, cmp: impl Fn(u8, &T, &T) -> Ordering) {
    let (c, desc) = (l.sort, l.desc);
    v.sort_by(|a, b| {
        let o = cmp(c, a, b);
        if desc { o.reverse() } else { o }.then_with(|| if c == 0 { Ordering::Equal } else { cmp(0, a, b) }).then_with(|| key(a).cmp(&key(b)))
    });
    l.set_keys(v.iter().map(key).collect());
}

impl App {
    fn name_of(&self, pid: u32) -> &str {
        self.snap.as_ref().and_then(|s| s.by_pid(pid)).map_or(if pid == 0 { "(closed)" } else { "" }, |p| &p.info.name)
    }

    fn table(&mut self, u: &mut Ui, id: L, rc: Rc, empty: &str, cell: impl Fn(&App, &mut Ui, usize, u8, Rc)) {
        let mut l = self.lists[id as usize].take().expect("list is only out while painting");
        u.list(id, &mut l, rc, empty, |u, i, c, r| cell(self, u, i, c, r));
        self.lists[id as usize] = Some(l);
    }

    /// Icon plus name, for the first column of tables about processes.
    fn who(&self, u: &mut Ui, r: Rc, pid: u32) {
        let mut n = r.inset(u.px(6), 0);
        let ic = n.left(u.px(22));
        let t = u.th;
        if let Some(p) = self.snap.as_ref().and_then(|s| s.by_pid(pid)) {
            app_icon(u, &p.info.image, ic);
        }
        let w = u.text(n, self.name_of(pid), Font::Body, t.text, Align::Left);
        n.left(w + u.px(6));
        if let Some(h) = self.snap.as_ref().and_then(|s| s.hosted.get(&pid)) {
            u.text(n, h, Font::Small, t.faint, Align::Left);
        }
    }

    // ---------------------------------------------------------------- network

    pub(super) fn build_net(&mut self) {
        let q = self.query();
        let names: HashMap<u32, String> = self.snap.iter().flat_map(|s| s.procs.iter()).map(|p| (p.info.key.pid, p.info.name.to_lowercase())).collect();
        let show = |c: &conns::Conn| {
            (!self.listening || c.state == 2 || !c.tcp)
                && q.split_whitespace().all(|n| match n.strip_prefix(':').unwrap_or(n).parse::<u32>() {
                    // A number means a port or a PID, exactly.
                    Ok(x) => c.lport as u32 == x || c.remote.is_some_and(|r| r.1 as u32 == x) || c.pid == x,
                    Err(_) => {
                        names.get(&c.pid).is_some_and(|p| p.contains(n))
                            || c.local.to_string().contains(n)
                            || c.remote.is_some_and(|r| r.0.to_string().contains(n))
                            || c.state_name().to_lowercase().contains(n)
                            || c.proto().to_lowercase() == n
                    }
                })
        };
        let mut v: Vec<conns::Conn> = self.conns.iter().filter(|c| show(c)).cloned().collect();
        let l = self.lists[L::Net as usize].as_mut().expect("list is only out while painting");
        arrange(
            l,
            &mut v,
            |c| c.key(),
            |c, a, b| match c {
                1 => a.pid.cmp(&b.pid),
                2 => a.proto().cmp(b.proto()),
                3 => a.local.cmp(&b.local),
                4 => a.lport.cmp(&b.lport),
                5 => a.remote.map(|r| r.0).cmp(&b.remote.map(|r| r.0)),
                6 => a.remote.map(|r| r.1).cmp(&b.remote.map(|r| r.1)),
                7 => a.state_name().cmp(b.state_name()),
                // Leftovers of closed connections belong to nobody. They go last.
                _ => names.contains_key(&b.pid).cmp(&names.contains_key(&a.pid)).then_with(|| names.get(&a.pid).cmp(&names.get(&b.pid))).then(a.lport.cmp(&b.lport)),
            },
        );
        self.conns_view = v;
    }

    pub(super) fn paint_net(&mut self, u: &mut Ui, mut rc: Rc) {
        let t = u.th;
        let bar = rc.top(u.px(38)).inset(u.px(10), 0);
        let any = !self.l(L::Net).sel.is_empty();
        let mut x = bar.x;
        x += u.segments(x, bar, &[("Everything", Act::ListeningOnly, !self.listening), ("Listening only", Act::ListeningOnly, self.listening)]);
        x += u.button(x, bar, "\u{E711}", "End process", Act::End, any, Look::Danger);
        x += u.button(x, bar, "", "Go to process", Act::GoToProcess, any, Look::Plain);
        let note = Rc::new(x + u.px(8), bar.y, bar.r() - x - u.px(8), bar.h);
        u.text(note, &format!("{} shown. Search takes a name, address, or port such as 3000", num(self.l(L::Net).keys.len() as u64)), Font::Small, t.dim, Align::Left);
        self.table(u, L::Net, rc, "No matching connections", |a, u, i, c, r| {
            let Some(k) = a.conns_view.get(i) else { return };
            let t = u.th;
            match c {
                0 => a.who(u, r, k.pid),
                1 => u.cell(r, &k.pid.to_string(), true, t.dim),
                2 => u.cell(r, k.proto(), false, t.dim),
                3 => u.cell(r, &if k.local.is_unspecified() { "Any address".into() } else { k.local.to_string() }, false, t.text),
                4 => u.cell(r, &k.lport.to_string(), true, t.text),
                5 => u.cell(r, &k.remote.map_or(String::new(), |x| x.0.to_string()), false, t.text),
                6 => u.cell(r, &k.remote.map_or(String::new(), |x| x.1.to_string()), true, t.text),
                _ => u.cell(
                    r,
                    k.state_name(),
                    false,
                    if k.state == 5 {
                        t.disk
                    } else if k.state == 2 {
                        t.cpu
                    } else {
                        t.dim
                    },
                ),
            }
        });
    }

    // ---------------------------------------------------------------- startup

    pub(super) fn load_startup(&mut self) {
        if self.startup_busy {
            return;
        }
        self.startup_busy = true;
        self.background(|| {
            let v = startup::list();
            Box::new(|a: &mut App| {
                a.startup_busy = false;
                a.startup = Some(v);
                a.build_startup();
            })
        });
    }

    fn startup_rows(&self) -> impl Iterator<Item = &startup::StartupItem> {
        let q = self.query();
        self.startup
            .iter()
            .flatten()
            .filter(move |i| q.split_whitespace().all(|n| contains_ci(&i.name, n) || contains_ci(&i.command, n) || contains_ci(&i.publisher, n) || contains_ci(i.source, n)))
    }

    pub(super) fn build_startup(&mut self) {
        let Some(mut v) = self.startup.take() else { return };
        let l = self.lists[L::Startup as usize].as_mut().expect("list is only out while painting");
        arrange(
            l,
            &mut v,
            |i| i.key(),
            |c, a, b| match c {
                1 => b.enabled.cmp(&a.enabled),
                2 => b.impact.cmp(&a.impact),
                3 => a.cpu_ms.cmp(&b.cpu_ms),
                4 => a.disk.cmp(&b.disk),
                5 => ci(&a.publisher, &b.publisher),
                6 => a.source.cmp(b.source),
                _ => ci(&a.name, &b.name),
            },
        );
        self.startup = Some(v);
        let keys = self.startup_rows().map(|i| i.key()).collect();
        self.lm(L::Startup).set_keys(keys);
    }

    pub(super) fn startup_pick(&self) -> Option<&startup::StartupItem> {
        let l = self.l(L::Startup);
        self.startup_rows().find(|i| l.sel.contains(&i.key()))
    }

    pub(super) fn paint_startup(&mut self, u: &mut Ui, mut rc: Rc) {
        let t = u.th;
        let bar = rc.top(u.px(38)).inset(u.px(10), 0);
        let pick = self.startup_pick().map(|i| i.enabled);
        let mut x = bar.x;
        x += u.button(x, bar, "", if pick == Some(false) { "Enable" } else { "Disable" }, Act::StartupToggle, pick.is_some(), Look::Plain);
        x += u.button(x, bar, "", "Open file location", Act::Reveal, pick.is_some(), Look::Plain);
        let on = self.startup.iter().flatten().filter(|i| i.enabled).count();
        let all = self.startup.iter().flatten().count();
        let note = Rc::new(x + u.px(8), bar.y, bar.r() - x - u.px(8), bar.h);
        u.text(note, &format!("{on} of {all} run when you sign in. Impact is what Windows measured last time"), Font::Small, t.dim, Align::Left);
        let rows: Vec<startup::StartupItem> = self.startup_rows().cloned().collect();
        let empty = if self.startup.is_none() { "Reading startup items..." } else { "No matching startup items" };
        self.table(u, L::Startup, rc, empty, |_, u, i, c, r| {
            let Some(k) = rows.get(i) else { return };
            let t = u.th;
            use startup::Impact::*;
            match c {
                0 => {
                    let mut n = r.inset(u.px(10), 0);
                    let w = u.text(n, &k.name, Font::Body, if k.enabled { t.text } else { t.dim }, Align::Left);
                    n.left(w + u.px(8));
                    u.text(n, &k.command, Font::Small, t.faint, Align::Left);
                }
                1 => u.cell(r, if k.enabled { "On" } else { "Off" }, false, if k.enabled { t.disk } else { t.faint }),
                2 => u.cell(
                    r,
                    k.impact.name(),
                    false,
                    match k.impact {
                        High => t.red,
                        Medium => t.net,
                        _ => t.dim,
                    },
                ),
                3 if k.cpu_ms > 0 => u.cell(r, &format!("{} ms", num(k.cpu_ms as u64)), true, t.text),
                4 if k.disk > 0 => u.cell(r, &bytes(k.disk), true, t.text),
                5 => u.cell(r, &k.publisher, false, t.dim),
                6 => u.cell(r, k.source, false, t.dim),
                _ => {}
            }
        });
    }

    pub(super) fn toggle_startup(&mut self) {
        let Some(i) = self.startup_pick().cloned() else { return };
        let on = !i.enabled;
        self.background(move || {
            let r = startup::set_enabled(&i, on);
            Box::new(move |a: &mut App| {
                match r {
                    Ok(()) => a.say(format!("{} {} start when you sign in", i.name, if on { "will" } else { "won't" })),
                    Err(e) => a.complain(format!("Couldn't change {}: {e}", i.name)),
                }
                a.load_startup();
            })
        });
    }

    // ---------------------------------------------------------------- services

    pub(super) fn build_services(&mut self) {
        let q = self.query();
        let keep = |s: &&services::Service| {
            q.split_whitespace()
                .all(|n| contains_ci(&s.name, n) || contains_ci(&s.display, n) || s.pid.to_string() == n || contains_ci(s.state_name(), n) || contains_ci(&s.config.group, n))
        };
        let mut v: Vec<services::Service> = self.services.iter().filter(keep).cloned().collect();
        let l = self.lists[L::Services as usize].as_mut().expect("list is only out while painting");
        arrange(
            l,
            &mut v,
            |s| hash_ci(&s.name),
            |c, a, b| match c {
                1 => ci(&a.name, &b.name),
                2 => a.pid.cmp(&b.pid),
                3 => a.state_name().cmp(b.state_name()),
                4 => a.config.start.cmp(b.config.start),
                5 => ci(&a.config.group, &b.config.group),
                _ => ci(&a.display, &b.display),
            },
        );
        self.services_view = v;
    }

    pub(super) fn paint_services(&mut self, u: &mut Ui, mut rc: Rc) {
        use services::ServiceAction::*;
        let t = u.th;
        let bar = rc.top(u.px(38)).inset(u.px(10), 0);
        let l = self.l(L::Services);
        let pick = self.services.iter().find(|s| l.sel.contains(&hash_ci(&s.name)));
        let (run, stopped) = (pick.is_some_and(|s| s.state == 4), pick.is_some_and(|s| s.state == 1));
        let desc = pick.map(|s| s.config.desc.clone()).unwrap_or_default();
        let mut x = bar.x;
        x += u.button(x, bar, "", "Start", Act::Service(Start), stopped, Look::Plain);
        x += u.button(x, bar, "", "Stop", Act::Service(Stop), run, Look::Plain);
        x += u.button(x, bar, "", "Restart", Act::Service(Restart), run, Look::Plain);
        let note = Rc::new(x + u.px(8), bar.y, bar.r() - x - u.px(8), bar.h);
        u.text(note, &desc, Font::Small, t.dim, Align::Left);
        let empty = if self.services.is_empty() && self.query().is_empty() { "Reading services..." } else { "No matching services" };
        self.table(u, L::Services, rc, empty, |a, u, i, c, r| {
            let Some(k) = a.services_view.get(i) else { return };
            let t = u.th;
            match c {
                0 => u.cell(r, &k.display, false, t.text),
                1 => u.cell(r, &k.name, false, t.dim),
                2 if k.pid != 0 => u.cell(r, &k.pid.to_string(), true, t.dim),
                3 => u.cell(
                    r,
                    k.state_name(),
                    false,
                    if k.state == 4 {
                        t.disk
                    } else if k.state == 1 {
                        t.faint
                    } else {
                        t.net
                    },
                ),
                4 => u.cell(r, k.config.start, false, t.dim),
                5 => u.cell(r, &k.config.group, false, t.dim),
                _ => {}
            }
        });
    }

    pub(super) fn control_service(&mut self, what: services::ServiceAction) {
        let l = self.l(L::Services);
        let Some(s) = self.services.iter().find(|s| l.sel.contains(&hash_ci(&s.name))).cloned() else { return };
        let (doing, done) = match what {
            services::ServiceAction::Start => ("Starting", "started"),
            services::ServiceAction::Stop => ("Stopping", "stopped"),
            services::ServiceAction::Restart => ("Restarting", "restarted"),
        };
        self.say(format!("{doing} {}...", s.display));
        self.background(move || {
            let r = services::control(&s.name, what);
            Box::new(move |a: &mut App| {
                match r {
                    Ok(()) => a.say(format!("{} {done}", s.display)),
                    Err(e) => a.complain(format!("{}: {e}", s.display)),
                }
                a.send(Cmd::ServicesChanged);
            })
        });
    }

    // ---------------------------------------------------------------- users

    pub(super) fn build_users(&mut self) {
        let mut v = std::mem::take(&mut self.sessions);
        let l = self.lists[L::Users as usize].as_mut().expect("list is only out while painting");
        arrange(
            l,
            &mut v,
            |s| s.id as u64,
            |c, a, b| match c {
                1 => a.state.cmp(b.state),
                2 => a.id.cmp(&b.id),
                _ => ci(&a.user, &b.user),
            },
        );
        self.sessions = v;
    }

    pub(super) fn paint_users(&mut self, u: &mut Ui, mut rc: Rc) {
        let bar = rc.top(u.px(38)).inset(u.px(10), 0);
        let any = !self.l(L::Users).sel.is_empty();
        let mut x = bar.x;
        x += u.button(x, bar, "", "Disconnect", Act::Disconnect, any, Look::Plain);
        u.button(x, bar, "", "Sign out", Act::SignOut, any, Look::Danger);
        self.table(u, L::Users, rc, "Reading users...", |a, u, i, c, r| {
            let (Some(k), Some(s)) = (a.sessions.get(i), &a.snap) else { return };
            let t = u.th;
            let mine = || s.procs.iter().filter(|p| p.info.session == k.id);
            match c {
                0 => u.cell(r, &if k.client.is_empty() { k.user.clone() } else { format!("{} (from {})", k.user, k.client) }, false, t.text),
                1 => u.cell(r, k.state, false, if k.state == "Active" { t.disk } else { t.dim }),
                2 => u.cell(r, &k.id.to_string(), true, t.dim),
                3 => u.cell(r, &num(mine().count() as u64), true, t.text),
                4 => {
                    let v = mine().map(|p| p.cpu).sum::<f32>();
                    u.heat(r, &format!("{}%", pct(v)), v / 60.0, t.cpu)
                }
                _ => {
                    let v = mine().map(|p| p.mem).sum::<u64>();
                    u.heat(r, &bytes(v), v as f32 / s.mem.total.max(1) as f32, t.mem)
                }
            }
        });
    }

    pub(super) fn session_pick(&self) -> Option<&sessions::Session> {
        let l = self.l(L::Users);
        self.sessions.iter().find(|s| l.sel.contains(&(s.id as u64)))
    }

    pub(super) fn session_action(&mut self, f: fn(u32) -> Result<(), String>, done: &str) {
        let Some(s) = self.session_pick().cloned() else { return };
        match f(s.id) {
            Ok(()) => self.say(format!("{done} {}", s.user)),
            Err(e) => self.complain(format!("{}: {e}", s.user)),
        }
        self.send(Cmd::Now);
    }

    // ---------------------------------------------------------------- file locks

    pub fn dropped(&mut self, path: String) {
        self.go(Page::Locks);
        self.path_text = path.clone();
        self.effects.push(Effect::SetText(Edit::Path, path));
        self.find_locks();
    }

    pub(super) fn path_from_clipboard(&mut self) {
        match window::clipboard_text().map(|s| locks::clean_path(&s)).filter(|s| !s.is_empty()) {
            Some(p) => self.dropped(p),
            None => self.complain("The clipboard has no path in it"),
        }
    }

    pub(super) fn find_locks(&mut self) {
        if self.locks_busy || self.path_text.trim().is_empty() {
            return;
        }
        self.locks_busy = true;
        self.locks = None;
        self.build_locks();
        let p = self.path_text.clone();
        self.background(move || {
            let r = locks::find(&p);
            Box::new(move |a: &mut App| {
                a.locks_busy = false;
                a.locks = Some(r);
                a.build_locks();
                a.send(Cmd::Now);
            })
        });
    }

    pub(super) fn build_locks(&mut self) {
        let q = self.query();
        let names: HashMap<u32, String> = self.snap.iter().flat_map(|s| s.procs.iter()).map(|p| (p.info.key.pid, p.info.name.to_lowercase())).collect();
        let none = String::new();
        let mut v = self.locks.take();
        let l = self.lists[L::Locks as usize].as_mut().expect("list is only out while painting");
        match &mut v {
            Some(r) => {
                // A process that has gone no longer holds anything.
                if !names.is_empty() {
                    r.hits.retain(|h| names.contains_key(&h.pid));
                }
                arrange(
                    l,
                    &mut r.hits,
                    |h| h.pid as u64,
                    |c, a, b| match c {
                        1 => a.pid.cmp(&b.pid),
                        2 => a.files.len().cmp(&b.files.len()),
                        4 => a.files.first().cmp(&b.files.first()),
                        _ => names.get(&a.pid).unwrap_or(&none).cmp(names.get(&b.pid).unwrap_or(&none)),
                    },
                );
                if !q.is_empty() {
                    let keep =
                        r.hits.iter().filter(|h| names.get(&h.pid).is_some_and(|n| n.contains(&q)) || h.files.iter().any(|f| contains_ci(f, &q))).map(|h| h.pid as u64).collect();
                    l.set_keys(keep);
                }
            }
            None => l.set_keys(vec![]),
        }
        self.locks = v;
    }

    pub(super) fn paint_locks(&mut self, u: &mut Ui, mut rc: Rc) {
        let t = u.th;
        let mut bar = rc.top(u.px(46)).inset(u.px(10), 0);
        let w = u.g.width("Find", Font::Body) + u.px(20);
        let paste = u.g.width("Paste path", Font::Body) + u.px(20);
        let b = bar.right(w);
        u.button(b.x, b, "", "Find", Act::FindLocks, !self.path_text.trim().is_empty() && !self.locks_busy, Look::Primary);
        bar.right(u.px(6));
        let b = bar.right(paste);
        u.button(b.x, b, "", "Paste path", Act::PickFolder, true, Look::Plain);
        bar.right(u.px(8));
        self.edit_box(u, Rc::new(bar.x, bar.y + u.px(9), bar.w, u.px(28)), Edit::Path, "", "\u{E8B7}");

        let bar = rc.top(u.px(34)).inset(u.px(10), 0);
        let any = !self.l(L::Locks).sel.is_empty();
        let mut x = bar.x;
        x += u.button(x, bar, "\u{E711}", "End process", Act::End, any, Look::Danger);
        x += u.button(x, bar, "", "Go to process", Act::GoToProcess, any, Look::Plain);
        let (msg, color) = match &self.locks {
            Some(r) => match &r.error {
                Some(e) => (e.clone(), t.red),
                None if r.hits.is_empty() => (format!("Nothing is using this {}", if r.folder { "folder" } else { "file" }), t.disk),
                None => {
                    let blind = if r.skipped > 0 && !self.elevated { ". Restart as admin to check every process" } else { "" };
                    (format!("{} {} using it{blind}", r.hits.len(), if r.hits.len() == 1 { "process is" } else { "processes are" }), t.dim)
                }
            },
            None if self.locks_busy => ("Checking every process...".into(), t.dim),
            None => ("Drop a file or folder here, or paste its path".into(), t.dim),
        };
        u.text(Rc::new(x + u.px(8), bar.y, bar.r() - x - u.px(8), bar.h), &msg, Font::Body, color, Align::Left);
        let empty = if self.locks.is_none() && !self.locks_busy { "See what's stopping a file or folder from being deleted, moved or changed" } else { "" };
        let rows: Vec<locks::LockHit> = {
            let l = self.l(L::Locks);
            self.locks.iter().flat_map(|r| r.hits.iter()).filter(|h| l.index(h.pid as u64).is_some()).cloned().collect()
        };
        self.table(u, L::Locks, rc, empty, |a, u, i, c, r| {
            let Some(k) = rows.get(i) else { return };
            let t = u.th;
            match c {
                0 => a.who(u, r, k.pid),
                1 => u.cell(r, &k.pid.to_string(), true, t.dim),
                2 => u.cell(r, &num(k.files.len() as u64), true, t.dim),
                3 => u.cell(r, a.snap.as_ref().and_then(|s| s.by_pid(k.pid)).map_or("", |p| &p.info.user), false, t.dim),
                _ => u.cell(r, &k.files.join("   "), false, t.text),
            }
        });
    }
}
