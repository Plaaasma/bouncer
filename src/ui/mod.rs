//! Application state and behaviour. Window plumbing lives in `window`; each page draws itself in its
//! own module.
pub mod gfx;
pub mod hist;
pub mod list;
pub mod theme;
pub mod tree;
pub mod widgets;
pub mod window;

mod actions;
mod emergency;
mod modal;
mod pane;
mod perf;
mod procs;
mod settings_page;
mod tables;

use crate::settings::*;
use crate::sys::procs::*;
use crate::sys::*;
use crate::util::*;
use gfx::*;
use hist::Hist;
use list::*;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Mutex};
use std::time::Instant;
use theme::*;
use widgets::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Procs,
    Perf,
    Net,
    Startup,
    Services,
    Users,
    Locks,
    Settings,
}
pub const PAGES: [(Page, &str); 7] = [
    (Page::Procs, "Processes"),
    (Page::Perf, "Performance"),
    (Page::Net, "Network"),
    (Page::Startup, "Startup"),
    (Page::Services, "Services"),
    (Page::Users, "Users"),
    (Page::Locks, "File locks"),
];

/// Every table in the app.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum L {
    Procs,
    Net,
    Startup,
    Services,
    Users,
    Locks,
    Pane,
}
const LISTS: usize = 7;

/// What's under the mouse.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    None,
    Act(Act),
    Row(L, usize),
    Twist(L, usize),
    Blank(L),
    Head(L, u8),
    Edge(L, u8),
    Thumb(L),
    Track(L),
    Split,
    Graph,
    Hog(u8, u8),
    /// Swallows clicks behind a dialog.
    Shield,
}

/// Everything the user can do, whether by button, menu or key.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Page(Page),
    View(tree::View),
    Device(u64),
    Search,
    End,
    EndTree,
    KillPending,
    KillOnly,
    CloseNicely,
    Suspend,
    Resume,
    Priority(u32),
    Eco,
    Affinity,
    AffinityBit(u8),
    AffinitySet(u8),
    AffinityApply,
    Dump,
    Reveal,
    Properties,
    SearchWeb,
    Copy(u8),
    Details,
    PaneTab(u8),
    PaneClose,
    CloseHandle,
    CloseHandleNow,
    ConnsOf,
    ServiceOf,
    RestartExplorer,
    RunTask,
    RunGo,
    RunAdmin,
    Refresh,
    Interval(u32),
    Elevate,
    WindowsTaskManager,
    Emergency,
    LeaveEmergency,
    HogMode(bool),
    HogEnd,
    CloseModal,
    CloseConn,
    ListeningOnly,
    GoToProcess,
    StartupToggle,
    Service(services::ServiceAction),
    ServicesConsole,
    Disconnect,
    SignOut,
    SignOutNow,
    FindLocks,
    PickFolder,
    Column(L, u8),
    Theme(u32),
    Set(u8),
    Install,
    Uninstall,
    Portable,
    ExpandAll,
    FoldAll,
    Exit,
}

/// Text boxes. These are real Windows edit controls, for input methods, clipboard and undo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edit {
    Search,
    Path,
    Run,
}

/// Work that must happen after the app state is released, because Windows may call straight back in.
pub enum Effect {
    Menu(Vec<Item>, Option<(i32, i32)>),
    SetText(Edit, String),
    Focus(Option<Edit>),
    Clipboard(String),
    Topmost(bool),
    Emergency(bool),
    Frame,
    Hide,
    Quit,
}

pub struct Item {
    pub label: String,
    pub act: Option<Act>,
    pub on: bool,
    pub check: bool,
    pub sub: Vec<Item>,
}
impl Item {
    pub fn new(label: impl Into<String>, act: Act) -> Item {
        Item { label: label.into(), act: Some(act), on: true, check: false, sub: vec![] }
    }
    pub fn sep() -> Item {
        Item { label: String::new(), act: None, on: true, check: false, sub: vec![] }
    }
    pub fn sub(label: &str, sub: Vec<Item>) -> Item {
        Item { label: label.into(), act: None, on: true, check: false, sub }
    }
    pub fn on(mut self, on: bool) -> Item {
        self.on = on;
        self
    }
    pub fn check(mut self, c: bool) -> Item {
        self.check = c;
        self
    }
}

enum Drag {
    None,
    Thumb(L, i32),
    Col(L, u8, i32, i32),
    Split(i32),
}

/// Runs on the UI thread with the result of background work.
pub type Done = Box<dyn FnOnce(&mut App) + Send>;
static DONE: Mutex<Vec<Done>> = Mutex::new(vec![]);

#[derive(Default)]
struct DevHist {
    a: Hist,
    b: Hist,
}

pub struct App {
    pub ui: Ui,
    pub set: Settings,
    pub effects: Vec<Effect>,
    pub page: Page,
    pub visible: bool,
    pub elevated: bool,
    pub installed: bool,
    snap: Option<Box<Snapshot>>,
    held: Option<Box<Snapshot>>,
    sampler: SamplerHandle,
    lists: [Option<List>; LISTS],

    toggled: HashSet<u64>,
    rows: tree::Rows,
    kill: Option<actions::Kill>,

    search: [String; 8],
    path_text: String,
    run_text: String,
    /// Where each text box should be, decided while painting.
    pub boxes: [Option<Rc>; 3],

    device: u64,
    /// Pixels the device list is scrolled by.
    dev_scroll: i32,
    hist: HashMap<u64, DevHist>,
    cores: Vec<Hist>,
    cpu_facts: system::CpuFacts,
    ram: Option<system::RamFacts>,
    graph: Rc,

    conns: Vec<conns::Conn>,
    /// The filtered, sorted rows on screen.
    conns_view: Vec<conns::Conn>,
    listening: bool,
    startup: Option<Vec<startup::StartupItem>>,
    startup_busy: bool,
    services: Vec<services::Service>,
    services_view: Vec<services::Service>,
    sessions: Vec<sessions::Session>,
    locks: Option<locks::LockResult>,
    locks_busy: bool,

    pane: Option<pane::Pane>,
    modal: Option<modal::Modal>,
    emergency: Option<emergency::State>,
    toast: Option<(String, bool, Instant)>,
    drag: Drag,
    last_input: Instant,
    own: (f32, u64),
}

impl App {
    pub fn new(dpi: i32, elevated: bool, installed: bool) -> App {
        let set = Settings::load();
        let (worker, jobs) = mpsc::channel::<NewImages>();
        std::thread::Builder::new().name("images".into()).stack_size(256 * 1024).spawn(move || image_worker(jobs)).expect("image worker");
        let sampler = start(
            || window::post(window::WM_SAMPLE),
            move |v| {
                let _ = worker.send(v);
            },
        );
        let mut procs = List::new(&procs::COLS, tree::CPU);
        procs.load(&set.columns);
        let page = PAGES.get(set.page as usize).map_or(Page::Procs, |p| p.0);
        App {
            ui: Ui { g: Gfx::new(dpi), th: DARK, hits: vec![], hover: Hit::None, down: Hit::None, mouse: (-1, -1), focused: true },
            effects: vec![],
            page,
            visible: false,
            elevated,
            installed,
            snap: None,
            held: None,
            sampler,
            lists: [
                Some(procs),
                Some(List::new(&tables::NET_COLS, 0)),
                Some(List::new(&tables::STARTUP_COLS, 0)),
                Some(List::new(&tables::SERVICE_COLS, 0)),
                Some(List::new(&tables::USER_COLS, 0)),
                Some(List::new(&tables::LOCK_COLS, 0)),
                Some(List::new(&pane::MODULE_COLS, 0)),
            ],
            toggled: HashSet::new(),
            rows: Default::default(),
            kill: None,
            search: Default::default(),
            path_text: String::new(),
            run_text: String::new(),
            boxes: [None; 3],
            device: perf::DEV_CPU,
            dev_scroll: 0,
            hist: HashMap::new(),
            cores: vec![],
            cpu_facts: system::CpuFacts::load(),
            ram: None,
            graph: Rc::default(),
            conns: vec![],
            conns_view: vec![],
            listening: false,
            startup: None,
            startup_busy: false,
            services: vec![],
            services_view: vec![],
            sessions: vec![],
            locks: None,
            locks_busy: false,
            pane: None,
            modal: None,
            emergency: None,
            toast: None,
            drag: Drag::None,
            last_input: Instant::now(),
            own: (0.0, 0),
            set,
        }
    }

    // ------------------------------------------------------------ plumbing

    pub fn theme(&mut self) {
        let dark = match self.set.theme {
            1 => true,
            2 => false,
            _ => system_dark(),
        };
        self.ui.th = if dark { DARK } else { LIGHT };
        self.effects.push(Effect::Frame);
    }

    fn l(&self, id: L) -> &List {
        self.lists[id as usize].as_ref().expect("list is only out while painting")
    }
    fn lm(&mut self, id: L) -> &mut List {
        self.lists[id as usize].as_mut().expect("list is only out while painting")
    }

    /// Runs `f` on its own thread, then its result on this one.
    fn background(&self, f: impl FnOnce() -> Done + Send + 'static) {
        let _ = std::thread::Builder::new().stack_size(1 << 20).spawn(move || {
            let d = f();
            if let Ok(mut q) = DONE.lock() {
                q.push(d);
            }
            window::post(window::WM_DONE);
        });
    }

    pub fn finish_background(&mut self) {
        let done = DONE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for d in done {
            d(self);
        }
        window::repaint();
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), false, Instant::now()));
        window::toast_timer();
    }
    fn complain(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), true, Instant::now()));
        window::toast_timer();
    }
    pub fn toast_expired(&mut self) {
        if self.toast.as_ref().is_some_and(|t| t.2.elapsed().as_millis() > 4500) {
            self.toast = None;
            window::repaint();
        }
    }

    fn send(&self, c: Cmd) {
        let _ = self.sampler.tx.send(c);
    }

    /// Tells the sampler which optional data the current page needs.
    fn wants(&self) {
        let w = match self.page {
            _ if self.emergency.is_some() => 0,
            Page::Net => WANT_CONNS,
            Page::Services => WANT_SERVICES,
            Page::Users => WANT_SESSIONS,
            Page::Perf if self.device == perf::DEV_CPU => WANT_MHZ,
            _ => 0,
        };
        self.sampler.shared.wants.store(w, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut f) = self.sampler.shared.focus.lock() {
            *f = self.pane.as_ref().filter(|p| p.tab == 1).map(|p| p.info.key);
        }
    }

    pub fn shown(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        if visible {
            // Old points would sit right next to new ones as if no time had passed.
            self.hist.clear();
            self.cores.clear();
            self.wants();
            self.send(Cmd::Run(self.set.interval));
        } else {
            self.send(Cmd::Hide);
            self.ui.g.free_bitmap();
            self.snap = None;
            self.held = None;
            self.rows = Default::default();
            self.hist = HashMap::new();
            self.cores = vec![];
            self.conns = vec![];
            self.conns_view = vec![];
            self.services = vec![];
            self.services_view = vec![];
            self.startup = None;
            self.locks = None;
            self.pane = None;
            self.modal = None;
            self.toast = None;
            let _ = self.lists.iter_mut().flatten().map(|l| l.set_keys(vec![])).count();
            self.save();
        }
    }

    pub fn save(&mut self) {
        self.set.page = PAGES.iter().position(|p| p.0 == self.page).unwrap_or(0) as u32;
        self.set.columns = self.l(L::Procs).save();
        self.set.save();
    }

    // ------------------------------------------------------------ data

    pub fn sample_ready(&mut self) {
        let Some(s) = self.sampler.shared.take() else { return };
        self.record(&s);
        // Holding Ctrl freezes the list, so a row can't slide away from under the cursor.
        if self.frozen() {
            self.held = Some(s);
            return;
        }
        self.adopt(s);
        window::repaint();
    }

    fn frozen(&self) -> bool {
        self.emergency.is_none() && self.page == Page::Procs && self.modal.is_none() && window::ctrl_down() && self.ui.focused && self.snap.is_some()
    }

    pub fn thaw(&mut self) {
        if let Some(s) = self.held.take() {
            self.adopt(s);
            window::repaint();
        }
    }

    fn record(&mut self, s: &Snapshot) {
        if !s.rates {
            return;
        }
        for (k, a, b) in perf::points(s) {
            let h = self.hist.entry(k).or_default();
            h.a.push(a);
            h.b.push(b);
        }
        self.cores.resize_with(s.cpu.cores.len(), Hist::default);
        for (h, v) in self.cores.iter_mut().zip(&s.cpu.cores) {
            h.push(*v);
        }
        if let Some(me) = s.by_pid(std::process::id()) {
            // Smoothed, because a single reading jumps around.
            self.own = (if self.own.1 == 0 { me.cpu } else { self.own.0 * 0.8 + me.cpu * 0.2 }, me.mem);
        }
    }

    fn adopt(&mut self, mut s: Box<Snapshot>) {
        if let Some(c) = s.conns.take() {
            self.conns = c;
        }
        if let Some(v) = s.services.take() {
            self.services = v;
        }
        if let Some(v) = s.sessions.take() {
            self.sessions = v;
        }
        self.snap = Some(s);
        self.rebuild();
        self.pane_sample();
        self.hogs_sample(false);
    }

    /// Recomputes the rows of whatever page is showing.
    fn rebuild(&mut self) {
        match self.page {
            Page::Procs => self.build_procs(),
            Page::Net => self.build_net(),
            Page::Startup => self.build_startup(),
            Page::Services => self.build_services(),
            Page::Users => self.build_users(),
            Page::Locks => self.build_locks(),
            Page::Perf | Page::Settings => {}
        }
    }

    fn query(&self) -> String {
        self.search[self.page as usize].trim().to_lowercase()
    }

    pub fn text_changed(&mut self, e: Edit, s: String) {
        match e {
            Edit::Search => {
                if self.search[self.page as usize] == s {
                    return;
                }
                self.search[self.page as usize] = s;
                self.rebuild();
                if let Some(l) = page_list(self.page) {
                    self.lm(l).scroll = 0;
                }
            }
            Edit::Path => self.path_text = s,
            Edit::Run => self.run_text = s,
        }
        window::repaint();
    }

    pub fn images_ready(&mut self) {
        // Group names come from file descriptions, which have just arrived.
        if self.page == Page::Procs && self.snap.is_some() && !self.frozen() {
            self.build_procs();
        }
        window::repaint();
    }

    pub fn go(&mut self, p: Page) {
        if self.page != p {
            self.page = p;
            self.toast = None;
            self.effects.push(Effect::SetText(Edit::Search, self.search[p as usize].clone()));
        }
        self.effects.push(Effect::Focus(None));
        self.wants();
        match p {
            Page::Startup if self.startup.is_none() => self.load_startup(),
            Page::Net | Page::Services | Page::Users => self.send(Cmd::Now),
            Page::Perf => {
                self.ram.get_or_insert_with(system::ram_facts);
            }
            _ => {}
        }
        self.rebuild();
        window::repaint();
    }

    // ------------------------------------------------------------ drawing

    pub fn paint(&mut self, dirty: Rc) {
        let blank = Ui { g: Gfx::default(), th: self.ui.th, hits: vec![], hover: Hit::None, down: Hit::None, mouse: (0, 0), focused: false };
        let mut u = std::mem::replace(&mut self.ui, blank);
        u.hits.clear();
        self.boxes = [None; 3];
        let all = Rc::new(0, 0, u.g.w, u.g.h);
        u.g.clip = all.and(dirty);
        u.g.fill(all, u.th.bg);
        let mut rc = all;
        if self.emergency.is_some() {
            self.paint_emergency(&mut u, rc);
        } else {
            let tiles = rc.top(u.px(56));
            self.paint_tiles(&mut u, tiles);
            let tabs = rc.top(u.px(38));
            self.paint_tabs(&mut u, tabs);
            let status = rc.bottom(u.px(26));
            self.paint_status(&mut u, status);
            if self.pane.is_some() && matches!(self.page, Page::Procs | Page::Net | Page::Locks | Page::Services) {
                let h = u.px(self.set.pane).min(rc.h - u.px(140)).max(u.px(100));
                let p = rc.bottom(h);
                self.paint_pane(&mut u, p);
            }
            match self.page {
                Page::Procs => self.paint_procs(&mut u, rc),
                Page::Perf => self.paint_perf(&mut u, rc),
                Page::Net => self.paint_net(&mut u, rc),
                Page::Startup => self.paint_startup(&mut u, rc),
                Page::Services => self.paint_services(&mut u, rc),
                Page::Users => self.paint_users(&mut u, rc),
                Page::Locks => self.paint_locks(&mut u, rc),
                Page::Settings => self.paint_settings(&mut u, rc),
            }
        }
        self.paint_toast(&mut u, all);
        if self.modal.is_some() {
            self.boxes = [None; 3];
            self.paint_modal(&mut u, all);
        }
        self.ui = u;
    }

    /// Reserves space for a text box and draws its frame.
    fn edit_box(&mut self, u: &mut Ui, r: Rc, which: Edit, hint: &str, icon: &str) {
        let t = u.th;
        let rad = u.px(4);
        u.g.round(r, rad, t.raised);
        let mut i = r.inset(u.px(8), 0);
        if !icon.is_empty() {
            let c = i.left(u.px(20));
            u.text(c, icon, Font::Icon, t.dim, Align::Left);
        }
        let empty = match which {
            Edit::Search => self.search[self.page as usize].is_empty(),
            Edit::Path => self.path_text.is_empty(),
            Edit::Run => self.run_text.is_empty(),
        };
        let _ = (empty, hint);
        self.boxes[which as usize] = Some(Rc::new(i.x, r.y + (r.h - u.px(17)) / 2, i.w, u.px(17)));
    }

    fn paint_tiles(&mut self, u: &mut Ui, rc: Rc) {
        let t = u.th;
        u.g.fill(rc, t.panel);
        u.g.fill(Rc { y: rc.b() - 1, h: 1, ..rc }, t.line);
        let tiles = self.snap.as_ref().map(|s| perf::tiles(s)).unwrap_or_default();
        if tiles.is_empty() {
            u.text(rc.inset(u.px(14), 0), "Reading the system...", Font::Body, t.dim, Align::Left);
            return;
        }
        let w = rc.w / tiles.len() as i32;
        for (i, tile) in tiles.iter().enumerate() {
            let r = Rc::new(rc.x + i as i32 * w, rc.y, if i + 1 == tiles.len() { rc.w - i as i32 * w } else { w }, rc.h - 1);
            let act = Act::Device(tile.dev);
            if u.hover == Hit::Act(act) {
                u.g.fill(r, t.raised);
            }
            let color = tile.color(&t);
            if let Some(h) = self.hist.get(&tile.dev) {
                let max = if tile.percent { 100.0 } else { hist::nice_max(h.a.peak().max(h.b.peak()), 100_000.0) };
                // The graph gets what the text leaves, in steps so it doesn't twitch with every digit.
                let step = u.px(24).max(1);
                let text = u.px(12) + u.g.width(&tile.value, Font::Title) + if tile.note.is_empty() { 0 } else { u.px(8) + u.g.width(&tile.note, Font::Small) };
                let x = (r.w * 45 / 100).max((text + u.px(6) + step - 1) / step * step);
                let c = Rc::new(r.x + x, r.y + u.px(6), r.w - x - u.px(8), r.h - u.px(10));
                if c.w > u.px(24) {
                    u.g.chart(c, h.a.recent(), hist::SPAN, max, mix(t.panel, color, 170), 40);
                }
            }
            let i2 = r.inset(u.px(12), u.px(7));
            let mut lines = i2;
            let top = lines.top(u.px(16));
            u.text(top, tile.name, Font::Small, t.dim, Align::Left);
            let mid = lines.top(u.px(24));
            let vw = u.g.width(&tile.value, Font::Title);
            u.text(mid, &tile.value, Font::Title, t.text, Align::Left);
            let mut rest = mid;
            rest.left(vw + u.px(8));
            u.text(Rc { y: rest.y + u.px(2), ..rest }, &tile.note, Font::Small, t.dim, Align::Left);
            if i > 0 {
                u.g.fill(Rc::new(r.x, r.y + u.px(10), 1, r.h - u.px(20)), t.line);
            }
            u.hit(r, Hit::Act(act));
        }
    }

    fn paint_tabs(&mut self, u: &mut Ui, rc: Rc) {
        let t = u.th;
        u.g.fill(Rc { y: rc.b() - 1, h: 1, ..rc }, t.line);
        let mut x = rc.x + u.px(6);
        for (p, name) in PAGES {
            let w = u.g.width(name, Font::Bold) + u.px(22);
            let r = Rc::new(x, rc.y, w, rc.h - 1);
            let on = p == self.page;
            let hot = u.hover == Hit::Act(Act::Page(p));
            u.text(r, name, if on { Font::Bold } else { Font::Body }, if on || hot { t.text } else { t.dim }, Align::Center);
            if on {
                let k = u.px(2);
                u.g.fill(Rc::new(r.x + u.px(10), r.b() - k, r.w - u.px(20), k), t.accent);
            }
            u.hit(r, Hit::Act(Act::Page(p)));
            x += w;
        }
        let mut right = rc;
        right.right(u.px(8));
        let gear = right.right(u.px(30));
        let b = Rc::new(gear.x, gear.y + u.px(6), gear.w, u.px(26));
        u.button_at(b, "\u{E713}", "", Act::Page(Page::Settings), true, if self.page == Page::Settings { Look::Active } else { Look::Quiet });
        right.right(u.px(6));
        let room = right.r() - x - u.px(10);
        if !matches!(self.page, Page::Perf | Page::Settings) && room > u.px(90) {
            let s = right.right(room.min(u.px(280)));
            self.edit_box(u, Rc::new(s.x, s.y + u.px(6), s.w, u.px(26)), Edit::Search, "Search", "\u{E721}");
        }
    }

    fn paint_status(&mut self, u: &mut Ui, rc: Rc) {
        let t = u.th;
        u.g.fill(rc, t.panel);
        u.g.fill(Rc { h: 1, ..rc }, t.line);
        let mut r = rc.inset(u.px(12), 0);
        // Right side first, so the left can be shortened if space runs out.
        let speed = INTERVALS.iter().find(|i| i.0 == self.set.interval).map_or("", |i| i.1);
        let w = u.g.width(speed, Font::Small) + u.px(34);
        let b = r.right(w);
        let next = INTERVALS.iter().position(|i| i.0 == self.set.interval).map_or(0, |i| (i + 1) % INTERVALS.len());
        let act = Act::Interval(INTERVALS[next].0);
        let hot = u.hover == Hit::Act(act);
        let mut bi = b;
        let ic = bi.left(u.px(18));
        let paused = self.set.interval == 0;
        let c = if paused {
            t.net
        } else if hot {
            t.text
        } else {
            t.dim
        };
        u.text(ic, if paused { "\u{E769}" } else { "\u{E72C}" }, Font::Icon, c, Align::Left);
        u.text(bi, speed, Font::Small, c, Align::Left);
        u.hit(b, Hit::Act(act));
        if self.elevated {
            let w = u.g.width("Admin", Font::Small) + u.px(34);
            let mut a = r.right(w);
            let ic = a.left(u.px(18));
            u.text(ic, "\u{EA18}", Font::Icon, t.disk, Align::Left);
            u.text(a, "Admin", Font::Small, t.dim, Align::Left);
        } else {
            let label = "Restart as admin";
            let w = u.g.width(label, Font::Small) + u.px(34);
            let mut a = r.right(w);
            u.hit(a, Hit::Act(Act::Elevate));
            let ic = a.left(u.px(18));
            u.text(ic, "\u{EA18}", Font::Icon, t.net, Align::Left);
            u.text(a, label, Font::Small, if u.hover == Hit::Act(Act::Elevate) { t.text } else { t.net }, Align::Left);
        }
        if self.own.1 > 0 {
            let s = format!("This app {:.2}%  {}", self.own.0, bytes(self.own.1));
            let w = u.g.width(&s, Font::Small) + u.px(18);
            let o = r.right(w);
            u.text(o, &s, Font::Small, t.faint, Align::Left);
        }
        let Some(s) = &self.snap else { return };
        let left = match self.selection_summary() {
            Some(x) => x,
            None if self.held.is_some() => "Frozen while Ctrl is held".into(),
            None => format!(
                "{} processes    {} threads    {} handles    up {}",
                num(s.procs.len() as u64),
                num(s.mem.threads as u64),
                num(s.mem.handles as u64),
                duration(s.uptime_ms as i64 * 10_000)
            ),
        };
        u.text(r, &left, Font::Small, t.dim, Align::Left);
    }

    fn paint_toast(&mut self, u: &mut Ui, all: Rc) {
        let Some((msg, bad, _)) = &self.toast else { return };
        let t = u.th;
        let w = (u.g.width(msg, Font::Body) + u.px(36)).min(all.w - u.px(40));
        let r = Rc::new(all.x + (all.w - w) / 2, all.b() - u.px(74), w, u.px(34));
        let rad = u.px(6);
        u.g.round(Rc::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2), rad + 1, if *bad { t.red } else { t.line });
        u.g.round(r, rad, t.raised);
        u.text(r.inset(u.px(14), 0), msg, Font::Body, if *bad { mix(t.text, t.red, 130) } else { t.text }, Align::Center);
    }

    // ------------------------------------------------------------ input

    pub fn mouse_move(&mut self, x: i32, y: i32) {
        self.ui.mouse = (x, y);
        match self.drag {
            Drag::Thumb(id, grab) => {
                let min = self.ui.px(28);
                let l = self.lm(id);
                let track = Rc { x: l.body.r(), w: 12, ..l.body };
                let h = widgets::thumb(l, track, min).h;
                let room = (track.h - h).max(1);
                l.scroll = ((y - grab - track.y) as i64 * l.max_scroll() as i64 / room as i64) as i32;
                l.clamp();
                window::repaint();
                return;
            }
            Drag::Col(id, c, x0, w0) => {
                let dpi = self.ui.g.dpi;
                let l = self.lm(id);
                if let Some(col) = l.cols.iter_mut().find(|k| k.0 == c) {
                    col.1 = (w0 + (x - x0) * 96 / dpi).clamp(30, 2000);
                }
                window::repaint();
                return;
            }
            Drag::Split(off) => {
                let bottom = self.ui.g.h - self.ui.px(26);
                self.set.pane = ((bottom - y + off) * 96 / self.ui.g.dpi).clamp(120, 2000);
                window::repaint();
                return;
            }
            Drag::None => {}
        }
        let (r, h) = self.ui.at(x, y);
        if h == Hit::Graph {
            window::repaint_rc(r);
        }
        if h != self.ui.hover {
            // Only the old and new spots change, except in lists where a thumb changes shape.
            let old = std::mem::replace(&mut self.ui.hover, h);
            let hits: Vec<Rc> = self.ui.hits.iter().filter(|k| k.1 == old || k.1 == h || same_row(k.1, old) || same_row(k.1, h)).map(|k| k.0).collect();
            hits.into_iter().for_each(window::repaint_rc);
        }
    }

    pub fn mouse_leave(&mut self) {
        self.ui.mouse = (-1, -1);
        if self.ui.hover != Hit::None {
            self.ui.hover = Hit::None;
            window::repaint();
        }
    }

    /// True for places where the mouse resizes something sideways / up and down.
    pub fn cursor(&self) -> u8 {
        match (&self.drag, self.ui.hover) {
            (Drag::Col(..), _) | (Drag::None, Hit::Edge(..)) => 1,
            (Drag::Split(_), _) | (Drag::None, Hit::Split) => 2,
            _ => 0,
        }
    }

    pub fn mouse_down(&mut self, x: i32, y: i32, ctrl: bool, shift: bool, double: bool) {
        self.last_input = Instant::now();
        let (r, h) = self.ui.at(x, y);
        self.ui.down = h;
        match h {
            Hit::Row(id, i) => {
                if id != L::Pane {
                    self.effects.push(Effect::Focus(None));
                }
                self.lm(id).click(i, ctrl, shift);
                if double && !ctrl && !shift {
                    self.open_row(id, i);
                } else {
                    self.follow(id);
                }
            }
            Hit::Twist(id, i) => {
                let k = self.l(id).keys.get(i).copied();
                self.toggle(k);
            }
            Hit::Blank(id) => {
                self.lm(id).sel.clear();
                self.effects.push(Effect::Focus(None));
            }
            Hit::Head(id, c) => {
                self.lm(id).sort_by(c);
                if id == L::Pane {
                    self.pane_sort();
                } else {
                    self.rebuild();
                }
            }
            Hit::Edge(id, c) => {
                let w = self.l(id).cols.iter().find(|k| k.0 == c).map_or(60, |k| k.1);
                self.drag = Drag::Col(id, c, x, w);
            }
            Hit::Thumb(id) => self.drag = Drag::Thumb(id, y - r.y),
            Hit::Track(id) => {
                let l = self.lm(id);
                let mid = l.body.y + (l.body.h as i64 * l.scroll as i64 / l.max_scroll().max(1) as i64) as i32;
                let page = l.body.h - l.row_h;
                l.scroll_by(if y < mid { -page } else { page });
            }
            Hit::Split => self.drag = Drag::Split(y - r.y),
            Hit::Hog(c, i) => self.hog_click(c, i),
            Hit::Act(_) | Hit::Graph | Hit::Shield | Hit::None => {}
        }
        window::repaint();
    }

    pub fn mouse_up(&mut self, x: i32, y: i32) {
        let was_dragging = !matches!(std::mem::replace(&mut self.drag, Drag::None), Drag::None);
        let down = std::mem::replace(&mut self.ui.down, Hit::None);
        if let (Hit::Act(a), false) = (down, was_dragging) {
            if self.ui.at(x, y).1 == down {
                self.act(a);
            }
        }
        self.mouse_move(x, y);
        window::repaint();
    }

    pub fn right_click(&mut self, x: i32, y: i32) {
        self.last_input = Instant::now();
        let menu = match self.ui.at(x, y).1 {
            Hit::Row(id, i) | Hit::Twist(id, i) => {
                self.lm(id).context_click(i);
                self.row_menu(id)
            }
            Hit::Head(id, _) if id != L::Pane => {
                let l = self.l(id);
                l.defs.iter().map(|d| Item::new(d.title, Act::Column(id, d.id)).check(l.cols.iter().any(|c| c.0 == d.id)).on(d.id != l.defs[0].id)).collect()
            }
            Hit::Act(Act::Interval(_)) => INTERVALS.iter().map(|i| Item::new(i.1, Act::Interval(i.0)).check(i.0 == self.set.interval)).collect(),
            _ => vec![],
        };
        window::repaint();
        if !menu.is_empty() {
            self.effects.push(Effect::Menu(menu, Some((x, y))));
        }
    }

    pub fn wheel(&mut self, x: i32, y: i32, delta: i32, sideways: bool) {
        let id = match self.ui.at(x, y).1 {
            Hit::Act(Act::Device(_)) if self.page == Page::Perf => {
                // Painting keeps this within range.
                self.dev_scroll -= delta * self.ui.px(66) / 120;
                return window::repaint();
            }
            Hit::Row(l, _) | Hit::Twist(l, _) | Hit::Blank(l) | Hit::Thumb(l) | Hit::Track(l) => l,
            _ => return,
        };
        let step = self.ui.px(22) * 3;
        let l = self.lm(id);
        if sideways {
            l.hscroll -= delta * step / 120;
            l.clamp();
        } else {
            l.scroll_by(-delta * step / 120);
        }
        self.mouse_move(x, y);
        window::repaint();
    }

    fn open_row(&mut self, id: L, i: usize) {
        match id {
            L::Procs => match self.rows.rows.get(i).map(|r| (r.kind, r.key)) {
                Some((tree::Kind::Group(_), k)) => self.toggle(Some(k)),
                Some(_) => self.show_details(),
                None => {}
            },
            L::Net | L::Locks => self.show_details(),
            L::Startup => self.act(Act::Reveal),
            L::Pane | L::Services | L::Users => {}
        }
    }

    fn show_details(&mut self) {
        if let Some(p) = self.pick() {
            if self.pane.as_ref().is_none_or(|x| x.info.key != p.info.key) {
                self.open_pane(p.info, 0);
            }
        }
    }

    /// An open details pane shows whatever is selected.
    fn follow(&mut self, id: L) {
        if id == L::Pane {
            return;
        }
        if let (Some(tab), Some(p)) = (self.pane.as_ref().map(|p| p.tab), self.pick()) {
            if self.pane.as_ref().is_some_and(|x| x.info.key != p.info.key) {
                self.open_pane(p.info, tab);
            }
        }
    }

    fn toggle(&mut self, k: Option<u64>) {
        if let Some(k) = k {
            if !self.toggled.remove(&k) {
                self.toggled.insert(k);
            }
            self.build_procs();
        }
    }

    /// Returns false for keys the app doesn't use.
    pub fn key(&mut self, vk: u16, ctrl: bool, shift: bool, from: Option<Edit>) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        self.last_input = Instant::now();
        window::repaint();
        if self.modal.is_some() {
            return self.modal_key(vk, ctrl);
        }
        if self.emergency.is_some() {
            return self.emergency_key(vk);
        }
        let digit = vk.wrapping_sub(b'1' as u16) as usize;
        match vk {
            _ if ctrl && digit < PAGES.len() => self.go(PAGES[digit].0),
            VK_TAB if ctrl => {
                let n = PAGES.len();
                let i = PAGES.iter().position(|p| p.0 == self.page).unwrap_or(0);
                self.go(PAGES[if shift { i + n - 1 } else { i + 1 } % n].0);
            }
            VK_F if ctrl => self.act(Act::Search),
            VK_N if ctrl => self.act(Act::RunTask),
            VK_F5 => self.act(Act::Refresh),
            VK_F8 => self.act(Act::Emergency),
            VK_PAUSE => self.act(Act::Interval(if self.set.interval == 0 { 1000 } else { 0 })),
            VK_ESCAPE => {
                if self.pane.is_some() && from.is_none() {
                    self.act(Act::PaneClose);
                } else if !self.search[self.page as usize].is_empty() {
                    self.effects.push(Effect::SetText(Edit::Search, String::new()));
                    self.effects.push(Effect::Focus(None));
                } else if from.is_some() {
                    self.effects.push(Effect::Focus(None));
                } else {
                    self.effects.push(Effect::Hide);
                }
            }
            VK_RETURN if from == Some(Edit::Path) => self.act(Act::FindLocks),
            VK_DOWN | VK_RETURN if from.is_some() => {
                self.effects.push(Effect::Focus(None));
                if let Some(l) = page_list(self.page) {
                    if self.l(l).cursor.is_none_or(|c| self.l(l).index(c).is_none()) {
                        self.lm(l).step(0, false);
                    }
                }
            }
            _ if from.is_some() => return false,
            _ => return self.list_key(vk, ctrl, shift),
        }
        true
    }

    fn list_key(&mut self, vk: u16, ctrl: bool, shift: bool) -> bool {
        let Some(id) = page_list(self.page) else { return false };
        let page = self.l(id).page_rows();
        let before = self.l(id).cursor;
        let used = self.list_key_on(id, page, vk, ctrl, shift);
        if self.l(id).cursor != before {
            self.follow(id);
        }
        used
    }

    fn list_key_on(&mut self, id: L, page: i64, vk: u16, ctrl: bool, shift: bool) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        match vk {
            VK_UP => self.lm(id).step(-1, shift),
            VK_DOWN => self.lm(id).step(1, shift),
            VK_PRIOR => self.lm(id).step(-page, shift),
            VK_NEXT => self.lm(id).step(page, shift),
            VK_HOME => self.lm(id).step(i64::MIN / 2, shift),
            VK_END => self.lm(id).step(i64::MAX / 2, shift),
            VK_A if ctrl => self.lm(id).select_all(),
            VK_C if ctrl => self.act(Act::Copy(0)),
            VK_LEFT | VK_RIGHT if id == L::Procs => {
                let cur = self.l(id).cursor;
                let Some(i) = cur.and_then(|c| self.l(id).index(c)) else { return true };
                let (kids, open, depth) = self.rows.rows.get(i).map_or((false, false, 0), |r| (r.kids, r.open, r.depth));
                if kids && open != (vk == VK_RIGHT) {
                    self.toggle(cur);
                } else if vk == VK_LEFT && depth > 0 {
                    // Jump to the parent row.
                    if let Some(p) = (0..i).rev().find(|j| self.rows.rows[*j].depth < depth) {
                        self.lm(id).click(p, false, false);
                        self.lm(id).reveal(p);
                    }
                }
            }
            VK_RETURN => {
                let i = self.l(id).cursor.and_then(|c| self.l(id).index(c));
                if let Some(i) = i {
                    self.open_row(id, i);
                }
            }
            VK_DELETE if shift => self.act(Act::EndTree),
            VK_DELETE => self.act(Act::End),
            VK_APPS => {
                if self.l(id).sel.is_empty() {
                    return true;
                }
                let at = self.l(id).cursor.and_then(|c| self.l(id).index(c)).map(|i| self.l(id).row_rc(i));
                let m = self.row_menu(id);
                self.effects.push(Effect::Menu(m, at.map(|r| (r.x + 40, r.b()))));
            }
            _ => return false,
        }
        true
    }

    /// Typing with the list focused goes to the search box.
    pub fn typed(&mut self, c: char) {
        if self.modal.is_none() && self.emergency.is_none() && !c.is_control() && c != ' ' && self.boxes[Edit::Search as usize].is_some() {
            let s = format!("{}{c}", self.search[self.page as usize]);
            self.effects.push(Effect::SetText(Edit::Search, s));
            self.effects.push(Effect::Focus(Some(Edit::Search)));
        }
    }

    /// Ctrl+Shift+Esc, the tray icon, or a second launch.
    pub fn summoned(&mut self, page: Option<Page>, emergency: bool) {
        if emergency || (self.visible && self.ui.focused && self.emergency.is_none() && page.is_none()) {
            self.act(Act::Emergency);
        } else if let Some(p) = page {
            self.go(p);
        }
    }
}

fn same_row(a: Hit, b: Hit) -> bool {
    match (a, b) {
        (Hit::Row(l, i) | Hit::Twist(l, i), Hit::Row(m, j) | Hit::Twist(m, j)) => l == m && i == j,
        _ => false,
    }
}

fn page_list(p: Page) -> Option<L> {
    Some(match p {
        Page::Procs => L::Procs,
        Page::Net => L::Net,
        Page::Startup => L::Startup,
        Page::Services => L::Services,
        Page::Users => L::Users,
        Page::Locks => L::Locks,
        Page::Perf | Page::Settings => return None,
    })
}

/// Loads icons and file descriptions as new programs appear, at low priority.
fn image_worker(jobs: mpsc::Receiver<NewImages>) {
    use std::sync::atomic::Ordering::Relaxed;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    while let Ok(batch) = jobs.recv() {
        let size = window::icon_size();
        for i in batch {
            let _ = i.version.set(startup::version_info(&i.path));
            let mut path = [0u16; 260];
            let p = w(&i.path);
            let mut icon = std::ptr::null_mut();
            let mut id = 0;
            if p.len() <= 260 {
                path[..p.len()].copy_from_slice(&p);
                unsafe { PrivateExtractIconsW(path.as_ptr(), 0, size, size, &mut icon, &mut id, 1, 0) };
            }
            i.icon.store(if icon.is_null() { -1 } else { icon as isize }, Relaxed);
        }
        window::post(window::WM_IMAGES);
    }
}
