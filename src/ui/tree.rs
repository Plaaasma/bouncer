//! Turns a flat process list into the rows on screen. Pure data in, rows out.
use super::list::List;
use crate::sys::procs::*;
use crate::sys::Snapshot;
use crate::util::*;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    /// Everything an app started, directly or not, rolls up under it.
    Apps,
    /// One group per executable name.
    Names,
    Flat,
}

// Column ids for the process table.
pub const NAME: u8 = 0;
pub const PID: u8 = 1;
pub const STATUS: u8 = 2;
pub const CPU: u8 = 3;
pub const MEM: u8 = 4;
pub const DISK: u8 = 5;
pub const NET: u8 = 6;
pub const GPU: u8 = 7;
pub const GPU_MEM: u8 = 8;
pub const THREADS: u8 = 9;
pub const HANDLES: u8 = 10;
pub const CPU_TIME: u8 = 11;
pub const COMMIT: u8 = 12;
pub const WS: u8 = 13;
pub const PRIORITY: u8 = 14;
pub const USER: u8 = 15;
pub const SESSION: u8 = 16;
pub const ADMIN: u8 = 17;
pub const ARCH: u8 = 18;
pub const STARTED: u8 = 19;
pub const DESC: u8 = 20;
pub const COMPANY: u8 = 21;
pub const CMD: u8 = 22;
pub const PATH: u8 = 23;

#[derive(Clone, Copy, Default, Debug)]
pub struct Sum {
    pub count: u32,
    pub cpu: f32,
    pub cpu_time: i64,
    pub mem: u64,
    pub ws: u64,
    pub commit: u64,
    pub disk: f32,
    pub net: f32,
    pub gpu: f32,
    pub gpu_mem: u64,
    pub threads: u32,
    pub handles: u32,
}
impl Sum {
    pub fn of(p: &Proc) -> Sum {
        Sum {
            count: 1,
            cpu: p.cpu,
            cpu_time: p.cpu_time,
            mem: p.mem,
            ws: p.ws,
            commit: p.commit,
            disk: p.disk,
            net: p.net,
            gpu: p.gpu,
            gpu_mem: p.gpu_mem,
            threads: p.threads,
            handles: p.handles,
        }
    }
    pub fn add(&mut self, o: &Sum) {
        self.count += o.count;
        self.cpu += o.cpu;
        self.cpu_time += o.cpu_time;
        self.mem += o.mem;
        self.ws += o.ws;
        self.commit += o.commit;
        self.disk += o.disk;
        self.net += o.net;
        self.gpu = (self.gpu + o.gpu).min(100.0);
        self.gpu_mem += o.gpu_mem;
        self.threads += o.threads;
        self.handles += o.handles;
    }
}

pub struct Group {
    pub name: String,
    pub exe: Box<str>,
    pub image: Arc<Image>,
    /// Indexes into the snapshot.
    pub procs: Vec<u32>,
    pub roots: Vec<u32>,
    pub window: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Group(u32),
    Proc(u32),
}

pub struct Row {
    pub key: u64,
    pub kind: Kind,
    pub depth: u8,
    pub kids: bool,
    pub open: bool,
    /// What the row shows: the whole subtree when folded, otherwise just the process.
    pub sum: Sum,
}

#[derive(Default)]
pub struct Rows {
    pub rows: Vec<Row>,
    pub groups: Vec<Group>,
    /// Children of each process within its group.
    pub kids: Vec<Vec<u32>>,
}

/// Programs that start things on everyone's behalf. Being launched by one of these doesn't make a
/// process part of it.
fn launches_for_others(name: &str) -> bool {
    const HOSTS: [&str; 14] = [
        "explorer.exe",
        "services.exe",
        "svchost.exe",
        "wininit.exe",
        "winlogon.exe",
        "userinit.exe",
        "smss.exe",
        "csrss.exe",
        "system",
        "sihost.exe",
        "taskhostw.exe",
        "wmiprvse.exe",
        "runtimebroker.exe",
        "bouncer.exe",
    ];
    HOSTS.iter().any(|h| h.eq_ignore_ascii_case(name))
}

/// Real parent of each process: alive, and older than the child. Windows keeps reporting a dead
/// parent's PID, which may since have been reused by something unrelated.
pub fn parents(procs: &[Proc]) -> Vec<Option<u32>> {
    let at: HashMap<u32, u32> = procs.iter().enumerate().map(|(i, p)| (p.info.key.pid, i as u32)).collect();
    procs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            // Windows lists processes in creation order, so "earlier in the list" also rules out loops.
            at.get(&p.info.ppid).copied().filter(|q| (*q as usize) < i && procs[*q as usize].info.key.created <= p.info.key.created)
        })
        .collect()
}

pub fn matches(p: &Proc, snap: &Snapshot, needle: &str) -> bool {
    needle.split_whitespace().all(|n| {
        contains_ci(&p.info.name, n)
            || contains_ci(&p.info.cmd, n)
            || contains_ci(&p.info.image.path, n)
            || contains_ci(p.info.image.description(), n)
            || contains_ci(&p.info.user, n)
            || p.info.key.pid.to_string() == n
            || snap.hosted.get(&p.info.key.pid).is_some_and(|h| contains_ci(h, n))
            || snap.windows.get(&p.info.key.pid).is_some_and(|w| contains_ci(&w.title, n))
    })
}

fn title(name: &str) -> String {
    name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name).to_string()
}

struct Builder<'a> {
    snap: &'a Snapshot,
    list: &'a List,
    toggled: &'a HashSet<u64>,
    /// Totals including all descendants.
    deep: Vec<Sum>,
    out: Rows,
}

pub fn build(snap: &Snapshot, view: View, list: &List, toggled: &HashSet<u64>, filter: &str) -> Rows {
    let procs = &snap.procs;
    let mut b = Builder { snap, list, toggled, deep: procs.iter().map(Sum::of).collect(), out: Rows::default() };
    if !filter.is_empty() || view == View::Flat {
        let mut v: Vec<u32> = (0..procs.len() as u32).filter(|i| filter.is_empty() || matches(&procs[*i as usize], snap, filter)).collect();
        b.sort(&mut v);
        for i in v {
            b.push(i, 0, false, false);
        }
        return b.out;
    }

    let mut group_of: HashMap<u64, u32> = HashMap::new();
    let mut kids: Vec<Vec<u32>> = vec![vec![]; procs.len()];
    let mut member: Vec<u32> = Vec::with_capacity(procs.len());
    let parent = parents(procs);
    for (i, p) in procs.iter().enumerate() {
        let up = parent[i].filter(|q| view == View::Apps && !launches_for_others(&procs[*q as usize].info.name));
        let g = match up {
            Some(q) => {
                kids[q as usize].push(i as u32);
                member[q as usize]
            }
            None => {
                let id = if view == View::Apps && !p.info.image.path.is_empty() { &p.info.image.path } else { &*p.info.name };
                *group_of.entry(hash_ci(id)).or_insert_with(|| {
                    let d = p.info.image.description();
                    let name = if p.info.name.eq_ignore_ascii_case("svchost.exe") {
                        "Windows services".to_string()
                    } else if view == View::Names || d.is_empty() {
                        title(&p.info.name)
                    } else {
                        d.to_string()
                    };
                    b.out.groups.push(Group { name, exe: p.info.name.clone(), image: p.info.image.clone(), procs: vec![], roots: vec![], window: false });
                    b.out.groups.len() as u32 - 1
                })
            }
        };
        member.push(g);
        let g = &mut b.out.groups[g as usize];
        g.procs.push(i as u32);
        g.window |= p.window;
        if up.is_none() {
            g.roots.push(i as u32);
        }
    }
    // Children always come after their parent, so one backwards pass totals every subtree.
    for i in (0..procs.len()).rev() {
        for k in 0..kids[i].len() {
            let s = b.deep[kids[i][k] as usize];
            b.deep[i].add(&s);
        }
    }
    b.out.kids = kids;

    let sums: Vec<Sum> = b
        .out
        .groups
        .iter()
        .map(|g| {
            let mut s = Sum::default();
            g.procs.iter().for_each(|p| s.add(&Sum::of(&procs[*p as usize])));
            s
        })
        .collect();
    let mut order: Vec<u32> = (0..b.out.groups.len() as u32).collect();
    order.sort_by(|x, y| {
        let (gx, gy) = (&b.out.groups[*x as usize], &b.out.groups[*y as usize]);
        let (px, py) = (&procs[gx.roots[0] as usize], &procs[gy.roots[0] as usize]);
        compare(list, (&sums[*x as usize], px, &gx.name), (&sums[*y as usize], py, &gy.name))
    });
    for gi in order {
        let g = &b.out.groups[gi as usize];
        if g.procs.len() == 1 {
            let p = g.procs[0];
            b.push(p, 0, false, false);
            continue;
        }
        let key = (hash_ci(&g.name) ^ hash_ci(&g.image.path).rotate_left(21) ^ hash_ci(&g.exe).rotate_left(42)) | 1 << 63;
        let open = toggled.contains(&key);
        let mut roots = g.roots.clone();
        b.out.rows.push(Row { key, kind: Kind::Group(gi), depth: 0, kids: true, open, sum: sums[gi as usize] });
        if open {
            // Opening a group with a single root would otherwise show one more thing to open.
            let only = roots.len() == 1;
            b.sort(&mut roots);
            for r in roots {
                b.branch(r, 1, only);
            }
        }
    }
    b.out
}

impl Builder<'_> {
    fn sort(&self, v: &mut [u32]) {
        v.sort_by(|x, y| {
            let (px, py) = (&self.snap.procs[*x as usize], &self.snap.procs[*y as usize]);
            compare(self.list, (&self.deep[*x as usize], px, &px.info.name), (&self.deep[*y as usize], py, &py.info.name))
        });
    }

    fn push(&mut self, i: u32, depth: u8, kids: bool, open: bool) {
        let p = &self.snap.procs[i as usize];
        let sum = if kids && !open { self.deep[i as usize] } else { Sum::of(p) };
        self.out.rows.push(Row { key: p.info.key.row(), kind: Kind::Proc(i), depth, kids, open, sum });
    }

    fn branch(&mut self, i: u32, depth: u8, open_by_default: bool) {
        let mut kids = self.out.kids[i as usize].clone();
        let open = !kids.is_empty() && (self.toggled.contains(&self.snap.procs[i as usize].info.key.row()) != open_by_default);
        self.push(i, depth, !kids.is_empty(), open);
        if open {
            self.sort(&mut kids);
            for k in kids {
                self.branch(k, depth.saturating_add(1), false);
            }
        }
    }
}

type Side<'a> = (&'a Sum, &'a Proc, &'a str);

fn text(a: &str, b: &str) -> Ordering {
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

fn compare(l: &List, a: Side, b: Side) -> Ordering {
    // Tiny wobbles in live figures would shuffle rows every second, so compare what's displayed.
    let r = |x: f32, y: f32| ((x * 10.0).round() as i64).cmp(&((y * 10.0).round() as i64));
    let kb = |x: f32, y: f32| ((x / 1024.0) as i64).cmp(&((y / 1024.0) as i64));
    let mb = |x: u64, y: u64| (x >> 20).cmp(&(y >> 20));
    let (sa, sb, ia, ib) = (a.0, b.0, &a.1.info, &b.1.info);
    let o = match l.sort {
        PID => ia.key.pid.cmp(&ib.key.pid),
        STATUS => (a.1.state as u8, a.1.eco).cmp(&(b.1.state as u8, b.1.eco)),
        CPU => r(sa.cpu, sb.cpu),
        MEM => mb(sa.mem, sb.mem),
        DISK => kb(sa.disk, sb.disk),
        NET => kb(sa.net, sb.net),
        GPU => r(sa.gpu, sb.gpu),
        GPU_MEM => mb(sa.gpu_mem, sb.gpu_mem),
        THREADS => sa.threads.cmp(&sb.threads),
        HANDLES => sa.handles.cmp(&sb.handles),
        CPU_TIME => (sa.cpu_time / 10_000_000).cmp(&(sb.cpu_time / 10_000_000)),
        COMMIT => mb(sa.commit, sb.commit),
        WS => mb(sa.ws, sb.ws),
        PRIORITY => a.1.priority.cmp(&b.1.priority),
        USER => text(&ia.user, &ib.user),
        SESSION => ia.session.cmp(&ib.session),
        ADMIN => ia.elevated.cmp(&ib.elevated),
        ARCH => ia.wow64.cmp(&ib.wow64),
        STARTED => ia.key.created.cmp(&ib.key.created),
        DESC => text(ia.image.description(), ib.image.description()),
        COMPANY => text(ia.image.company(), ib.image.company()),
        CMD => text(&ia.cmd, &ib.cmd),
        PATH => text(&ia.image.path, &ib.image.path),
        _ => text(a.2, b.2),
    };
    let o = if l.desc { o.reverse() } else { o };
    // Settle ties the same way every time.
    o.then_with(|| if l.sort == NAME { Ordering::Equal } else { mb(sb.mem, sa.mem) }).then_with(|| text(a.2, b.2)).then_with(|| ia.key.pid.cmp(&ib.key.pid))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::ui::list::*;
    use std::sync::atomic::AtomicIsize;
    use std::sync::OnceLock;

    static DEFS: [ColDef; 2] = [col(NAME, "Name", 200), ncol(CPU, "CPU", 60)];

    pub fn proc(pid: u32, ppid: u32, created: i64, name: &str, cpu: f32) -> Proc {
        let image = Arc::new(Image { path: format!("C:\\{name}"), version: OnceLock::new(), icon: AtomicIsize::new(-1) });
        let info = ProcInfo {
            key: ProcKey { pid, created },
            ppid,
            name: name.into(),
            image,
            cmd: format!("{name} --id {pid}").into(),
            user: "me".into(),
            session: 1,
            elevated: false,
            wow64: false,
            critical: false,
        };
        Proc {
            info: Arc::new(info),
            cpu,
            cpu_time: 0,
            mem: 1 << 20,
            ws: 0,
            commit: 0,
            disk: 0.0,
            net: 0.0,
            gpu: 0.0,
            gpu_mem: 0,
            threads: 1,
            handles: 1,
            priority: 8,
            state: State::Running,
            window: false,
            eco: false,
        }
    }

    pub fn snap(procs: Vec<Proc>) -> Snapshot {
        Snapshot {
            rates: true,
            procs,
            cpu: Default::default(),
            mem: Default::default(),
            disks: vec![],
            nics: vec![],
            gpus: vec![],
            threads: None,
            conns: None,
            services: None,
            sessions: None,
            hosted: Default::default(),
            windows: Default::default(),
            net_ok: true,
            disk_exact: true,
            uptime_ms: 0,
            cost_ms: 0.0,
            stages: vec![],
        }
    }

    fn sample() -> Snapshot {
        snap(vec![
            proc(100, 1, 1, "explorer.exe", 0.0),
            proc(200, 100, 2, "terminal.exe", 1.0),
            proc(201, 200, 3, "bash.exe", 2.0),
            proc(202, 201, 4, "python.exe", 30.0),
            proc(300, 100, 5, "game.exe", 5.0),
            // Orphans whose parents are gone.
            proc(400, 999, 6, "bash.exe", 1.0),
            proc(401, 998, 7, "bash.exe", 1.0),
            // Claims python (202) as its parent but is older, so the PID was reused.
            proc(50, 202, 0, "old.exe", 0.0),
        ])
    }

    fn names(r: &Rows, s: &Snapshot) -> Vec<String> {
        r.rows
            .iter()
            .map(|x| match x.kind {
                Kind::Group(g) => format!("{}+{}", r.groups[g as usize].name, x.sum.count),
                Kind::Proc(p) => format!("{}{}", " ".repeat(x.depth as usize), s.procs[p as usize].info.key.pid),
            })
            .collect()
    }

    #[test]
    fn apps_roll_up_under_what_launched_them() {
        let s = sample();
        let l = List::new(&DEFS, CPU);
        let r = build(&s, View::Apps, &l, &HashSet::new(), "");
        // The last two tie on CPU and memory, so they fall back to name order: explorer, old.
        assert_eq!(names(&r, &s), ["terminal+3", "300", "bash+2", "100", "50"]);
        assert_eq!(r.rows[0].sum.cpu, 33.0);
        // Explorer launched both, but isn't their owner.
        assert_eq!(r.rows.iter().map(|x| x.sum.count).sum::<u32>(), s.procs.len() as u32);
    }

    #[test]
    fn opening_a_group_shows_its_tree() {
        let s = sample();
        let l = List::new(&DEFS, CPU);
        let g = build(&s, View::Apps, &l, &HashSet::new(), "").rows[0].key;
        let r = build(&s, View::Apps, &l, &HashSet::from([g]), "");
        // The single root opens itself; bash stays folded and shows python's CPU as its own.
        assert_eq!(names(&r, &s)[..3], ["terminal+3", " 200", "  201"]);
        assert_eq!((r.rows[1].sum.cpu, r.rows[2].sum.cpu, r.rows[2].kids), (1.0, 32.0, true));
        let r = build(&s, View::Apps, &l, &HashSet::from([g, r.rows[2].key]), "");
        assert_eq!(names(&r, &s)[..4], ["terminal+3", " 200", "  201", "   202"]);
        assert_eq!(r.rows[2].sum.cpu, 2.0);
    }

    #[test]
    fn grouping_by_name_and_searching() {
        let s = sample();
        let l = List::new(&DEFS, NAME);
        let r = build(&s, View::Names, &l, &HashSet::new(), "");
        assert!(names(&r, &s).contains(&"bash+3".to_string()));
        let f = build(&s, View::Apps, &l, &HashSet::new(), "bash");
        assert_eq!(f.rows.len(), 3);
        assert_eq!(build(&s, View::Apps, &l, &HashSet::new(), "--id 202").rows.len(), 1);
        assert_eq!(build(&s, View::Flat, &l, &HashSet::new(), "").rows.len(), 8);
        assert_eq!(build(&snap(vec![]), View::Apps, &l, &HashSet::new(), "").rows.len(), 0);
    }

    #[test]
    fn copes_with_thousands_of_processes() {
        let v: Vec<Proc> = (0..5000).map(|i| proc(i + 10, if i % 7 == 0 { 1 } else { i + 9 - i % 3 }, i as i64, &format!("p{}.exe", i % 40), (i % 13) as f32)).collect();
        let s = snap(v);
        let l = List::new(&DEFS, CPU);
        let t = std::time::Instant::now();
        let r = build(&s, View::Apps, &l, &HashSet::new(), "");
        assert_eq!(r.rows.iter().map(|x| x.sum.count).sum::<u32>(), 5000);
        assert!(t.elapsed().as_millis() < 500, "{:?}", t.elapsed());
    }
}
