//! What each command does.
use super::modal::{Choice, Modal};
use super::tree::{self, Kind};
use super::*;
use crate::sys::actions as os;
use std::sync::Arc;
use windows_sys::Win32::System::Threading::*;

/// One selected thing that can be acted on: a process, or a whole group.
pub struct Pick {
    pub info: Arc<ProcInfo>,
    pub label: String,
    pub group: bool,
    /// Topmost processes covered by it.
    pub roots: Vec<ProcKey>,
    /// Every process the row stands for, itself included.
    pub all: Vec<u32>,
}

/// A kill waiting for confirmation.
pub struct Kill {
    pub keys: Vec<ProcKey>,
    pub tree: bool,
    pub label: String,
    pub count: usize,
    pub mem: u64,
}

impl App {
    /// Processes meant by the current selection, whichever page it is on.
    pub(super) fn picks(&self) -> Vec<Pick> {
        let Some(s) = &self.snap else { return vec![] };
        let one = |p: &Proc| Pick { info: p.info.clone(), label: p.info.name.to_string(), group: false, roots: vec![p.info.key], all: vec![] };
        let by_pids = |v: Vec<u32>| {
            let mut v = v;
            v.sort();
            v.dedup();
            v.into_iter().filter_map(|pid| s.by_pid(pid)).map(one).collect::<Vec<_>>()
        };
        match self.page {
            Page::Procs => {
                let sel = &self.l(L::Procs).sel;
                self.rows
                    .rows
                    .iter()
                    .filter(|r| sel.contains(&r.key))
                    .map(|r| match r.kind {
                        Kind::Group(g) => {
                            let g = &self.rows.groups[g as usize];
                            Pick {
                                info: s.procs[g.roots[0] as usize].info.clone(),
                                label: g.name.clone(),
                                group: true,
                                roots: g.roots.iter().map(|i| s.procs[*i as usize].info.key).collect(),
                                all: g.procs.clone(),
                            }
                        }
                        Kind::Proc(i) => {
                            let mut p = one(&s.procs[i as usize]);
                            p.all.push(i);
                            if r.kids && !r.open {
                                let mut at = 0;
                                while at < p.all.len() {
                                    p.all.extend(&self.rows.kids[p.all[at] as usize]);
                                    at += 1;
                                }
                            }
                            p
                        }
                    })
                    .collect()
            }
            Page::Net => {
                let l = self.l(L::Net);
                by_pids(self.conns.iter().filter(|c| l.sel.contains(&c.key())).map(|c| c.pid).collect())
            }
            Page::Locks => {
                let l = self.l(L::Locks);
                by_pids(l.sel.iter().map(|k| *k as u32).collect())
            }
            Page::Services => {
                let l = self.l(L::Services);
                by_pids(self.services.iter().filter(|v| v.pid != 0 && l.sel.contains(&hash_ci(&v.name))).map(|v| v.pid).collect())
            }
            _ => vec![],
        }
    }

    pub(super) fn pick(&self) -> Option<Pick> {
        self.picks().into_iter().next()
    }

    pub(super) fn act(&mut self, a: Act) {
        window::repaint();
        match a {
            Act::Page(p) => self.go(p),
            Act::View(v) => {
                self.set.view = v as u32;
                self.build_procs();
            }
            Act::Device(d) => {
                self.device = d;
                self.go(Page::Perf);
                self.send(Cmd::Now);
            }
            Act::Search => self.effects.push(Effect::Focus(Some(if self.page == Page::Locks { Edit::Path } else { Edit::Search }))),
            Act::End => match self.page {
                Page::Startup | Page::Users => {}
                Page::Services => self.act(Act::Service(services::ServiceAction::Stop)),
                _ => self.end(false),
            },
            Act::EndTree => self.end(true),
            Act::KillPending => {
                self.modal = None;
                if let Some(k) = self.kill.take() {
                    self.run_kill(k);
                }
            }
            Act::KillOnly => {
                self.modal = None;
                if let Some(mut k) = self.kill.take() {
                    k.tree = false;
                    k.count = k.keys.len();
                    self.run_kill(k);
                }
            }
            Act::CloseNicely => {
                let n: usize = self.picks().iter().flat_map(|p| p.roots.clone()).map(|k| os::close_windows(k.pid)).sum();
                match n {
                    0 => self.complain("It has no window to close"),
                    _ => self.say("Asked it to close"),
                }
            }
            Act::Suspend => self.each("Suspended", |p| os::suspend(p.key, &p.name)),
            Act::Resume => self.each("Resumed", |p| os::resume(p.key)),
            Act::Priority(c) => self.each("Priority changed for", move |p| os::set_priority(p.key, c)),
            Act::Eco => {
                let on = !self.pick().is_some_and(|p| self.snap.as_ref().and_then(|s| s.find(p.info.key)).is_some_and(|q| q.eco));
                self.each(if on { "Efficiency mode on for" } else { "Efficiency mode off for" }, move |p| os::set_eco(p.key, on));
            }
            Act::Affinity => {
                if let Some(p) = self.pick() {
                    match os::affinity(p.info.key) {
                        Ok((mask, system)) => self.modal = Some(Modal::Affinity { info: p.info, mask, system }),
                        Err(e) => self.complain(format!("Can't read affinity: {e}")),
                    }
                }
            }
            Act::AffinityBit(b) => {
                if let Some(Modal::Affinity { mask, .. }) = &mut self.modal {
                    *mask ^= 1 << b;
                }
            }
            Act::AffinitySet(k) => self.affinity_preset(k),
            Act::AffinityApply => {
                if let Some(Modal::Affinity { info, mask, .. }) = &self.modal {
                    match os::set_affinity(info.key, *mask) {
                        Ok(()) => {
                            let m = format!("{} now runs on {} of {} processors", info.name, mask.count_ones(), self.cpu_facts.logical);
                            self.modal = None;
                            self.say(m);
                        }
                        Err(e) => self.complain(format!("Couldn't change affinity: {e}")),
                    }
                }
            }
            Act::Dump => {
                if let Some(p) = self.pick() {
                    self.say(format!("Writing a memory dump of {}...", p.info.name));
                    self.background(move || {
                        let r = os::dump(p.info.key, &p.info.name);
                        Box::new(move |a: &mut App| match r {
                            Ok(path) => {
                                a.say(format!("Saved {path}"));
                                let _ = os::reveal(&path);
                            }
                            Err(e) => a.complain(format!("Couldn't write the dump: {e}")),
                        })
                    });
                }
            }
            Act::Reveal | Act::Properties => {
                let path = match self.page {
                    Page::Startup => self.startup_pick().map(|s| s.path.clone()),
                    _ => self.pick().map(|p| p.info.image.path.clone()),
                };
                match path.filter(|p| !p.is_empty()) {
                    Some(p) => {
                        let r = if a == Act::Reveal { os::reveal(&p) } else { os::shell_open(&format!("--properties \"{p}\"")) };
                        if let Err(e) = r {
                            self.complain(e);
                        }
                    }
                    None => self.complain("Windows doesn't say where that file is"),
                }
            }
            Act::SearchWeb => {
                if let Some(p) = self.pick() {
                    let q: String = format!("{} {}", p.info.name, p.info.image.description())
                        .bytes()
                        .map(|b| if b.is_ascii_alphanumeric() || b == b'.' { (b as char).to_string() } else { format!("%{b:02X}") })
                        .collect();
                    if let Err(e) = os::shell_open(&format!("https://www.bing.com/search?q={q}")) {
                        self.complain(e);
                    }
                }
            }
            Act::Copy(k) => {
                let s = self.copy_text(k);
                if !s.is_empty() {
                    self.effects.push(Effect::Clipboard(s));
                    self.say("Copied");
                }
            }
            Act::Details => match self.pick() {
                Some(p) if self.pane.as_ref().is_some_and(|x| x.info.key == p.info.key) => self.act(Act::PaneClose),
                Some(p) => self.open_pane(p.info, 0),
                None => self.act(Act::PaneClose),
            },
            Act::PaneTab(t) => {
                if let Some(i) = self.pane.as_ref().map(|p| p.info.clone()) {
                    self.open_pane(i, t);
                }
            }
            Act::PaneClose => {
                self.pane = None;
                self.wants();
            }
            Act::CloseHandle => {
                self.modal = Some(Modal::Confirm {
                    title: "Close this handle?".into(),
                    body: "The program isn't told, so it may misbehave or lose data. Useful when it is holding a file you need.".into(),
                    choices: vec![Choice::danger("Close handle", Act::CloseHandleNow), Choice::plain("Cancel", Act::CloseModal)],
                    focus: 1,
                });
            }
            Act::CloseHandleNow => {
                self.modal = None;
                self.close_handles();
            }
            Act::ConnsOf => {
                if let Some(p) = self.pick() {
                    self.search[Page::Net as usize] = p.info.key.pid.to_string();
                    self.go(Page::Net);
                }
            }
            Act::ServiceOf => {
                if let Some(p) = self.pick() {
                    self.search[Page::Services as usize] = p.info.key.pid.to_string();
                    self.go(Page::Services);
                }
            }
            Act::GoToProcess => {
                if let Some(p) = self.pick() {
                    self.search[Page::Procs as usize].clear();
                    self.go(Page::Procs);
                    self.show_process(p.info.key);
                }
            }
            Act::RestartExplorer => {
                let keys: Vec<ProcKey> = self.snap.iter().flat_map(|s| s.procs.iter()).filter(|p| p.info.name.eq_ignore_ascii_case("explorer.exe")).map(|p| p.info.key).collect();
                self.say("Restarting Windows Explorer...");
                self.background(move || {
                    let r = os::restart_explorer(&keys);
                    Box::new(move |a: &mut App| match r {
                        Ok(()) => a.say("Windows Explorer restarted"),
                        Err(e) => a.complain(format!("Couldn't restart Explorer: {e}")),
                    })
                });
            }
            Act::RunTask => {
                self.modal = Some(Modal::Run { admin: false, error: None });
                self.effects.push(Effect::SetText(Edit::Run, String::new()));
                self.effects.push(Effect::Focus(Some(Edit::Run)));
            }
            Act::RunAdmin => {
                if let Some(Modal::Run { admin, .. }) = &mut self.modal {
                    *admin = !*admin;
                }
            }
            Act::RunGo => self.run_task(),
            Act::Refresh => {
                if self.page == Page::Startup {
                    self.load_startup();
                }
                self.send(Cmd::Now);
            }
            Act::Interval(ms) => {
                self.set.interval = ms;
                self.send(Cmd::Run(ms));
            }
            Act::Elevate => self.elevate(),
            Act::WindowsTaskManager => {
                if let Err(e) = os::windows_task_manager() {
                    self.complain(format!("Couldn't open it: {e}"));
                }
            }
            Act::Emergency => self.enter_emergency(),
            Act::LeaveEmergency => {
                self.emergency = None;
                self.effects.push(Effect::Emergency(false));
                self.wants();
                self.rebuild();
            }
            Act::HogMode(apps) => {
                if let Some(e) = &mut self.emergency {
                    e.apps = apps;
                }
                self.hogs_sample(true);
            }
            Act::HogEnd => self.hog_end(),
            Act::CloseModal => {
                self.modal = None;
                self.kill = None;
                self.effects.push(Effect::Focus(None));
            }
            Act::CloseConn => {
                let l = self.l(L::Net);
                let v: Vec<_> = self.conns.iter().filter(|c| l.sel.contains(&c.key())).map(conns::close).collect();
                match v.into_iter().find_map(|r| r.err()) {
                    Some(e) => self.complain(format!("Couldn't close it: {e}")),
                    None => self.say("Connection closed"),
                }
                self.send(Cmd::Now);
            }
            Act::ListeningOnly => {
                self.listening = !self.listening;
                self.build_net();
            }
            Act::StartupToggle => self.toggle_startup(),
            Act::Service(what) => self.control_service(what),
            Act::ServicesConsole => {
                if let Err(e) = os::shell_execute("services.msc", "", None) {
                    self.complain(e);
                }
            }
            Act::Disconnect => self.session_action(sessions::disconnect, "Disconnected"),
            Act::SignOut => {
                if let Some(s) = self.session_pick() {
                    self.modal = Some(Modal::Confirm {
                        title: format!("Sign out {}?", s.user),
                        body: "Their programs will close and unsaved work will be lost.".into(),
                        choices: vec![Choice::danger("Sign out", Act::SignOutNow), Choice::plain("Cancel", Act::CloseModal)],
                        focus: 1,
                    });
                }
            }
            Act::SignOutNow => {
                self.modal = None;
                self.session_action(sessions::sign_out, "Signed out");
            }
            Act::FindLocks => self.find_locks(),
            Act::PickFolder => self.path_from_clipboard(),
            Act::Column(id, c) => {
                self.lm(id).toggle_col(c);
                self.rebuild();
            }
            Act::Theme(t) => {
                self.set.theme = t;
                self.theme();
                self.set.save();
            }
            Act::Set(k) => self.toggle_setting(k),
            Act::Install => self.install(),
            Act::Uninstall => {
                let me = std::env::current_exe().unwrap_or_default();
                if let Err(e) = os::shell_execute(&me.to_string_lossy(), "--uninstall", if self.elevated { None } else { Some("runas") }) {
                    self.complain(e);
                }
            }
            Act::Portable => {
                self.modal = None;
                self.set.welcomed = true;
                self.set.save();
            }
            Act::ExpandAll => {
                if let Some(s) = &self.snap {
                    // Group keys come from the current rows; process keys cover every nested branch.
                    let mut open: HashSet<u64> = self.rows.rows.iter().filter(|r| matches!(r.kind, Kind::Group(_))).map(|r| r.key).collect();
                    for g in &self.rows.groups {
                        let lone = (g.roots.len() == 1).then(|| g.roots[0]);
                        // A lone root is already open by default, and toggling would close it.
                        open.extend(g.procs.iter().filter(|p| Some(**p) != lone).map(|p| s.procs[*p as usize].info.key.row()));
                    }
                    self.toggled = open;
                }
                self.build_procs();
            }
            Act::FoldAll => {
                self.toggled.clear();
                self.build_procs();
            }
            Act::Exit => self.effects.push(Effect::Quit),
        }
    }

    /// Applies `f` to every selected process and reports how it went.
    fn each(&mut self, done: &str, f: impl Fn(&ProcInfo) -> Result<(), String>) {
        let infos: Vec<Arc<ProcInfo>> = {
            let Some(s) = &self.snap else { return };
            self.picks().iter().flat_map(|p| if p.all.is_empty() { vec![p.info.clone()] } else { p.all.iter().map(|i| s.procs[*i as usize].info.clone()).collect() }).collect()
        };
        let errs: Vec<String> = infos.iter().filter_map(|i| f(i).err().map(|e| format!("{}: {e}", i.name))).collect();
        let what = match infos.len() {
            0 => return,
            1 => infos[0].name.to_string(),
            n => format!("{n} processes"),
        };
        if errs.is_empty() {
            self.say(format!("{done} {what}"));
        } else if errs.len() == infos.len() {
            self.complain(errs[0].clone());
        } else {
            self.complain(format!("{done} {} of {}. {}", infos.len() - errs.len(), infos.len(), errs[0]));
        }
        self.send(Cmd::Now);
    }

    fn end(&mut self, tree: bool) {
        let picks = self.picks();
        let Some(s) = &self.snap else { return };
        if picks.is_empty() {
            return;
        }
        // One click must not take down dozens of unrelated system services.
        if let Some(p) = picks.iter().find(|p| p.group && p.info.name.eq_ignore_ascii_case("svchost.exe")) {
            let m = format!("Open \"{}\" and end one at a time. Ending them all would break Windows", p.label);
            self.complain(m);
            return;
        }
        if let Some(p) = picks.iter().find(|p| tree && p.info.critical) {
            let m = format!("Windows itself runs under {}, so its whole tree can't be ended", p.info.name);
            self.complain(m);
            return;
        }
        let keys: Vec<ProcKey> = picks.iter().flat_map(|p| p.roots.clone()).collect();
        // Folded rows and groups stand for everything under them.
        let folded = picks.iter().any(|p| p.all.len() > 1);
        let tree = tree || folded;
        let hit: Vec<&Proc> = if tree { descend(s, &keys) } else { keys.iter().filter_map(|k| s.find(*k)).collect() };
        let label = match picks.as_slice() {
            [p] => p.label.clone(),
            v => format!("{} items", v.len()),
        };
        let mem = hit.iter().map(|p| p.mem).sum();
        let count = hit.len();
        let vital: Vec<&&Proc> = hit.iter().filter(|p| p.info.critical).collect();
        let kill = Kill { keys, tree, label: label.clone(), count, mem };
        if let (Some(v), false) = (vital.first(), tree) {
            self.modal = Some(Modal::Confirm {
                title: format!("Ending {} will crash Windows", v.info.name),
                body: "Windows can't run without this process. Ending it causes an immediate blue screen, and unsaved work in every program is lost.".into(),
                choices: vec![Choice::plain("Cancel", Act::CloseModal), Choice::danger("Crash Windows", Act::KillPending)],
                focus: 0,
            });
            self.kill = Some(kill);
            return;
        }
        // Large trees always ask, whatever the setting says.
        if count <= 1 || (!self.set.confirm && count < 50) {
            self.run_kill(kill);
            return;
        }
        let mut names: HashMap<&str, u32> = HashMap::new();
        hit.iter().for_each(|p| *names.entry(&p.info.name).or_default() += 1);
        let mut names: Vec<_> = names.into_iter().collect();
        names.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let more = names.len().saturating_sub(6);
        let mut body = names.iter().take(6).map(|(n, c)| if *c > 1 { format!("{n} ({c})") } else { n.to_string() }).collect::<Vec<_>>().join(", ");
        if more > 0 {
            body += &format!(" and {more} more");
        }
        body += &format!("\nUnsaved work in these programs will be lost. Frees about {}.", bytes(mem));
        let single = picks.len() == 1 && !picks[0].group;
        let mut choices = vec![Choice::danger(&format!("End all {}", num(count as u64)), Act::KillPending)];
        if single {
            choices.push(Choice::plain(&format!("Only {label}"), Act::KillOnly));
        }
        choices.push(Choice::plain("Cancel", Act::CloseModal));
        let title = if single { format!("End {label} and what it started?") } else { format!("End {label}?") };
        self.modal = Some(Modal::Confirm { title, body, choices, focus: 0 });
        self.kill = Some(kill);
    }

    pub(super) fn run_kill(&mut self, k: Kill) {
        self.background(move || {
            let r = if k.tree {
                os::kill_tree(&k.keys)
            } else {
                let mut r = os::KillReport::default();
                for key in &k.keys {
                    match os::kill(*key) {
                        Ok(()) => r.ended += 1,
                        Err(e) => r.failed.push((key.pid, e)),
                    }
                }
                r
            };
            Box::new(move |a: &mut App| {
                match (r.ended, r.failed.first()) {
                    (0, Some((_, e))) => a.complain(format!("Couldn't end {}: {e}", k.label)),
                    (0, None) => a.say(format!("{} had already exited", k.label)),
                    (n, Some((pid, e))) => a.complain(format!("Ended {n}, but {} wouldn't stop. PID {pid}: {e}", r.failed.len())),
                    (1, None) => a.say(format!("Ended {}, freeing about {}", k.label, bytes(k.mem))),
                    (n, None) => a.say(format!("Ended {n} processes, freeing about {}", bytes(k.mem))),
                }
                a.send(Cmd::Now);
            })
        });
    }

    fn affinity_preset(&mut self, k: u8) {
        let class = self.cpu_facts.class.clone();
        if let Some(Modal::Affinity { mask, system, .. }) = &mut self.modal {
            let best = class.iter().copied().max().unwrap_or(0);
            let of = |fast: bool| (0..64).filter(|i| class.get(*i).is_some_and(|c| (*c == best) == fast)).fold(0usize, |m, i| m | 1 << i);
            *mask = match k {
                0 => *system,
                1 => of(true) & *system,
                _ => of(false) & *system,
            };
        }
    }

    fn copy_text(&self, k: u8) -> String {
        if self.pane.is_some() && !self.l(L::Pane).sel.is_empty() && k == 0 && self.l(L::Procs).sel.is_empty() {
            return self.pane_copy();
        }
        match (self.page, k) {
            (Page::Procs | Page::Locks, k) => {
                let v = self.picks();
                v.iter()
                    .map(|p| match k {
                        1 => p.info.name.to_string(),
                        2 => p.info.key.pid.to_string(),
                        3 => p.info.image.path.clone(),
                        4 => p.info.cmd.to_string(),
                        _ => {
                            let q = self.snap.as_ref().and_then(|s| s.find(p.info.key));
                            format!(
                                "{}\t{}\t{}\t{}\t{}",
                                p.info.name,
                                p.info.key.pid,
                                q.map_or(String::new(), |q| procs::pct(q.cpu)),
                                q.map_or(String::new(), |q| bytes(q.mem)),
                                p.info.cmd
                            )
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\r\n")
            }
            (Page::Net, _) => {
                let l = self.l(L::Net);
                self.conns
                    .iter()
                    .filter(|c| l.sel.contains(&c.key()))
                    .map(|c| {
                        let remote = c.remote.map_or(String::new(), |r| std::net::SocketAddr::from(r).to_string());
                        format!("{}\t{}\t{}\t{}\t{}", c.pid, c.proto(), std::net::SocketAddr::from((c.local, c.lport)), remote, c.state_name())
                    })
                    .collect::<Vec<_>>()
                    .join("\r\n")
            }
            (Page::Startup, _) => self.startup_pick().map(|s| s.command.clone()).unwrap_or_default(),
            (Page::Services, _) => {
                let l = self.l(L::Services);
                self.services.iter().filter(|v| l.sel.contains(&hash_ci(&v.name))).map(|v| format!("{}\t{}", v.name, v.display)).collect::<Vec<_>>().join("\r\n")
            }
            _ => String::new(),
        }
    }

    /// Opens whatever is folded around a process and scrolls to it.
    fn show_process(&mut self, key: ProcKey) {
        let row = key.row();
        for _ in 0..64 {
            if let Some(i) = self.l(L::Procs).index(row) {
                let l = self.lm(L::Procs);
                l.click(i, false, false);
                l.reveal(i);
                return;
            }
            let Some(s) = &self.snap else { return };
            let Some(target) = s.procs.iter().position(|p| p.info.key == key) else { return };
            // Find the deepest folded row that contains it, and open that.
            let parent = tree::parents(&s.procs);
            let mut chain = vec![target as u32];
            while let Some(p) = parent[*chain.last().unwrap_or(&0) as usize] {
                chain.push(p);
            }
            let next = self.rows.rows.iter().rev().find(|r| {
                !r.open
                    && match r.kind {
                        Kind::Proc(i) => r.kids && chain.contains(&i),
                        Kind::Group(g) => self.rows.groups[g as usize].procs.contains(&(target as u32)),
                    }
            });
            let Some(k) = next.map(|r| r.key) else { return };
            self.toggle(Some(k));
        }
    }

    fn run_task(&mut self) {
        let cmd = self.run_text.trim().to_string();
        let Some(Modal::Run { admin, .. }) = self.modal else { return };
        if cmd.is_empty() {
            return;
        }
        let r = if admin {
            let (file, args) = split_command(&cmd);
            // An exact path with spaces works unquoted too.
            if std::path::Path::new(&cmd).exists() {
                os::shell_execute(&cmd, "", Some("runas"))
            } else {
                os::shell_execute(file, args, Some("runas"))
            }
        } else {
            os::shell_open(&cmd)
        };
        match r {
            Ok(()) => {
                self.modal = None;
                self.effects.push(Effect::Focus(None));
            }
            Err(e) => {
                if let Some(Modal::Run { error, .. }) = &mut self.modal {
                    *error = Some(e);
                }
            }
        }
    }

    fn elevate(&mut self) {
        let me = std::env::current_exe().unwrap_or_default();
        self.save();
        match os::shell_execute(&me.to_string_lossy(), "--takeover", Some("runas")) {
            Ok(()) => self.effects.push(Effect::Quit),
            Err(e) => self.complain(format!("Not elevated: {e}")),
        }
    }

    // ------------------------------------------------------------ menus

    pub(super) fn row_menu(&self, id: L) -> Vec<Item> {
        match id {
            L::Procs => self.process_menu(),
            L::Net => {
                let v4 = self.conns.iter().any(|c| self.l(L::Net).sel.contains(&c.key()) && c.remote.is_some() && c.tcp && c.local.is_ipv4());
                vec![
                    Item::new("Go to process", Act::GoToProcess),
                    Item::new("Process details", Act::Details),
                    Item::sep(),
                    Item::new("Close connection", Act::CloseConn).on(v4),
                    Item::new("End process\tDel", Act::End),
                    Item::sep(),
                    Item::new("Copy\tCtrl+C", Act::Copy(0)),
                ]
            }
            L::Locks => vec![
                Item::new("End process\tDel", Act::End),
                Item::new("Close window", Act::CloseNicely),
                Item::sep(),
                Item::new("Process details", Act::Details),
                Item::new("Go to process", Act::GoToProcess),
                Item::new("Copy\tCtrl+C", Act::Copy(0)),
            ],
            L::Startup => {
                let i = self.startup_pick();
                vec![
                    Item::new(if i.is_some_and(|i| i.enabled) { "Disable" } else { "Enable" }, Act::StartupToggle),
                    Item::sep(),
                    Item::new("Open file location", Act::Reveal).on(i.is_some_and(|i| !i.path.is_empty())),
                    Item::new("Properties", Act::Properties).on(i.is_some_and(|i| !i.path.is_empty())),
                    Item::new("Copy command\tCtrl+C", Act::Copy(0)),
                ]
            }
            L::Services => {
                use services::ServiceAction::*;
                let run = self.services.iter().any(|v| v.pid != 0 && self.l(L::Services).sel.contains(&hash_ci(&v.name)));
                vec![
                    Item::new("Start", Act::Service(Start)).on(!run),
                    Item::new("Stop", Act::Service(Stop)).on(run),
                    Item::new("Restart", Act::Service(Restart)).on(run),
                    Item::sep(),
                    Item::new("Go to process", Act::GoToProcess).on(run),
                    Item::new("Process details", Act::Details).on(run),
                    Item::new("Open Services console", Act::ServicesConsole),
                    Item::new("Copy\tCtrl+C", Act::Copy(0)),
                ]
            }
            L::Users => vec![Item::new("Disconnect", Act::Disconnect), Item::new("Sign out", Act::SignOut)],
            L::Pane => {
                let mut v = vec![Item::new("Copy", Act::Copy(9))];
                if self.pane.as_ref().is_some_and(|p| p.tab == 3) {
                    v.push(Item::new("Close handle", Act::CloseHandle));
                }
                v
            }
        }
    }

    fn process_menu(&self) -> Vec<Item> {
        let v = self.picks();
        let Some(p) = v.first() else { return vec![] };
        let s = self.snap.as_ref().and_then(|s| s.find(p.info.key));
        let one = v.len() == 1 && p.all.len() <= 1;
        let path = !p.info.image.path.is_empty();
        let paused = s.is_some_and(|s| s.state == State::Suspended) || os::is_paused(p.info.key);
        let base = s.map_or(8, |s| s.priority);
        let pri = |label: &str, class: u32, name: &str| Item::new(label, Act::Priority(class)).check(one && priority_name(base) == name);
        let mut m = vec![
            Item::new("End process\tDel", Act::End),
            Item::new("End process tree\tShift+Del", Act::EndTree),
            Item::new("Close window", Act::CloseNicely).on(s.is_some_and(|s| s.window)),
        ];
        if one && p.info.name.eq_ignore_ascii_case("explorer.exe") {
            m.push(Item::new("Restart Explorer", Act::RestartExplorer));
        }
        m.extend([
            Item::sep(),
            if paused { Item::new("Resume", Act::Resume) } else { Item::new("Suspend", Act::Suspend) },
            Item::new("Efficiency mode", Act::Eco).check(s.is_some_and(|s| s.eco)),
            Item::sub(
                "Priority",
                vec![
                    pri("Realtime", REALTIME_PRIORITY_CLASS, "Realtime"),
                    pri("High", HIGH_PRIORITY_CLASS, "High"),
                    pri("Above normal", ABOVE_NORMAL_PRIORITY_CLASS, "Above normal"),
                    pri("Normal", NORMAL_PRIORITY_CLASS, "Normal"),
                    pri("Below normal", BELOW_NORMAL_PRIORITY_CLASS, "Below normal"),
                    pri("Low", IDLE_PRIORITY_CLASS, "Low"),
                ],
            ),
            Item::new("Processor affinity...", Act::Affinity).on(one),
            Item::sep(),
            Item::new("Details\tEnter", Act::Details),
            Item::new("Network connections", Act::ConnsOf).on(one),
            Item::new("Services in this process", Act::ServiceOf).on(one && self.snap.as_ref().is_some_and(|s| s.hosted.contains_key(&p.info.key.pid))),
            Item::sep(),
            Item::new("Open file location", Act::Reveal).on(path),
            Item::new("Properties", Act::Properties).on(path),
            Item::new("Search the web", Act::SearchWeb),
            Item::new("Create memory dump", Act::Dump).on(one),
            Item::sub(
                "Copy",
                vec![
                    Item::new("Row\tCtrl+C", Act::Copy(0)),
                    Item::new("Name", Act::Copy(1)),
                    Item::new("PID", Act::Copy(2)),
                    Item::new("Path", Act::Copy(3)),
                    Item::new("Command line", Act::Copy(4)),
                ],
            ),
        ]);
        if self.view() != tree::View::Flat {
            m.extend([Item::sep(), Item::new("Expand all", Act::ExpandAll), Item::new("Collapse all", Act::FoldAll)]);
        }
        m
    }
}

/// The given processes and everything beneath them, from the snapshot on screen.
fn descend<'a>(s: &'a Snapshot, keys: &[ProcKey]) -> Vec<&'a Proc> {
    let parent = tree::parents(&s.procs);
    let mut inside = vec![false; s.procs.len()];
    for (i, p) in s.procs.iter().enumerate() {
        // Parents always come first in the list, so one pass is enough.
        inside[i] = keys.contains(&p.info.key) || parent[i].is_some_and(|q| inside[q as usize]);
    }
    s.procs.iter().zip(inside).filter(|x| x.1).map(|x| x.0).collect()
}
