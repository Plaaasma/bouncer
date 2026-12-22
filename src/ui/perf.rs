//! The performance page and the summary tiles above every page.
use super::hist::*;
use super::procs::pct;
use super::*;

const KIND: u64 = 60;
pub const DEV_CPU: u64 = 1 << KIND;
pub const DEV_MEM: u64 = 2 << KIND;
const DISK: u64 = 3 << KIND;
const NIC: u64 = 4 << KIND;
const GPU: u64 = 5 << KIND;
/// All disks and all adapters combined, for the tiles.
const DISK_ALL: u64 = 6 << KIND;
const NIC_ALL: u64 = 7 << KIND;

fn nic_key(n: &system::NicStat) -> u64 {
    NIC | (n.luid.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 5)
}

/// (device, main value, second value) for every graph.
pub fn points(s: &Snapshot) -> Vec<(u64, f32, f32)> {
    let mut v = vec![(DEV_CPU, s.cpu.total, s.cpu.kernel), (DEV_MEM, s.mem.percent(), 0.0)];
    v.push((DISK_ALL, s.disks.iter().map(|d| d.active).fold(0.0, f32::max), 0.0));
    v.push((NIC_ALL, s.nics.iter().map(|n| n.rx + n.tx).fold(0.0, f64::max) as f32, 0.0));
    v.extend(s.disks.iter().map(|d| (DISK | d.index as u64, d.active, (d.read + d.write) as f32)));
    v.extend(s.nics.iter().map(|n| (nic_key(n), n.rx as f32, n.tx as f32)));
    for (i, g) in s.gpus.iter().enumerate() {
        let m = if g.dedicated_total > 0 { g.dedicated as f32 / g.dedicated_total as f32 * 100.0 } else { 0.0 };
        v.push((GPU | i as u64, g.util, m));
    }
    v
}

pub struct Tile {
    pub dev: u64,
    pub name: &'static str,
    pub value: String,
    pub note: String,
    pub percent: bool,
}
impl Tile {
    pub fn color(&self, t: &Theme) -> u32 {
        dev_color(self.dev, t)
    }
}

fn dev_color(d: u64, t: &Theme) -> u32 {
    match d >> KIND {
        1 => t.cpu,
        2 => t.mem,
        3 | 6 => t.disk,
        4 | 7 => t.net,
        _ => t.gpu,
    }
}

pub fn tiles(s: &Snapshot) -> Vec<Tile> {
    let p = |v: f32| if s.rates { format!("{v:.0}%") } else { "...".into() };
    let mut v = vec![
        Tile { dev: DEV_CPU, name: "CPU", value: p(s.cpu.total), note: String::new(), percent: true },
        Tile { dev: DEV_MEM, name: "Memory", value: format!("{:.0}%", s.mem.percent()), note: format!("{} of {}", bytes(s.mem.used()), bytes(s.mem.total)), percent: true },
    ];
    if let Some(d) = s.disks.iter().max_by(|a, b| a.active.total_cmp(&b.active)) {
        let who = if d.letters.is_empty() { format!("Disk {}", d.index) } else { d.letters.clone() };
        v.push(Tile { dev: DISK_ALL, name: "Disk", value: p(d.active), note: format!("{who} {}", rate(d.read + d.write)), percent: true });
    }
    if let Some(n) = s.nics.iter().max_by(|a, b| (a.rx + a.tx).total_cmp(&(b.rx + b.tx))) {
        v.push(Tile { dev: NIC_ALL, name: "Network", value: if s.rates { bits(n.rx + n.tx) } else { "...".into() }, note: String::new(), percent: false });
    }
    if let Some((_, g)) = s.gpus.iter().enumerate().max_by(|a, b| a.1.util.total_cmp(&b.1.util)) {
        let note = g.temp.map_or(String::new(), |t| format!("{t:.0} \u{b0}C"));
        v.push(Tile { dev: GPU, name: "GPU", value: p(g.util), note, percent: true });
    }
    v
}

struct Dev {
    key: u64,
    name: String,
    value: String,
    percent: bool,
}

impl App {
    fn devices(&self, s: &Snapshot) -> Vec<Dev> {
        let mut v = vec![
            Dev { key: DEV_CPU, name: "CPU".into(), value: format!("{:.0}%", s.cpu.total), percent: true },
            Dev { key: DEV_MEM, name: "Memory".into(), value: format!("{} ({:.0}%)", bytes(s.mem.used()), s.mem.percent()), percent: true },
        ];
        for g in s.gpus.iter().enumerate() {
            let name = if g.1.npu {
                "NPU".to_string()
            } else if s.gpus.len() > 1 {
                format!("GPU {}", g.0)
            } else {
                "GPU".into()
            };
            v.push(Dev { key: GPU | g.0 as u64, name, value: format!("{:.0}%{}", g.1.util, g.1.temp.map_or(String::new(), |t| format!("  {t:.0} \u{b0}C"))), percent: true });
        }
        for d in &s.disks {
            let l = if d.letters.is_empty() { String::new() } else { format!(" ({})", d.letters) };
            v.push(Dev { key: DISK | d.index as u64, name: format!("Disk {}{l}", d.index), value: format!("{:.0}%  {}", d.active, d.kind), percent: true });
        }
        for n in &s.nics {
            v.push(Dev { key: nic_key(n), name: n.name.clone(), value: format!("\u{2193} {}  \u{2191} {}", bits(n.rx), bits(n.tx)), percent: false });
        }
        v
    }

    pub(super) fn paint_perf(&mut self, u: &mut Ui, mut rc: Rc) {
        let Some(s) = &self.snap else {
            let mut m = rc;
            u.text(m.top(u.px(80)), "Reading the system...", Font::Body, u.th.dim, Align::Center);
            return;
        };
        let t = u.th;
        // A tile stands for its busiest device.
        let dev = match self.device {
            DISK_ALL => s.disks.iter().max_by(|a, b| a.active.total_cmp(&b.active)).map_or(DEV_CPU, |d| DISK | d.index as u64),
            NIC_ALL => s.nics.iter().max_by(|a, b| (a.rx + a.tx).total_cmp(&(b.rx + b.tx))).map_or(DEV_CPU, nic_key),
            d => d,
        };
        let devs = self.devices(s);
        let dev = if devs.iter().any(|d| d.key == dev) { dev } else { DEV_CPU };

        let side = rc.left(u.px(236));
        u.g.fill(side, t.panel);
        u.g.fill(Rc { x: side.r() - 1, w: 1, ..side }, t.line);
        let n = devs.len().max(1) as i32;
        let row = u.px(52).min((side.h / n).max(u.px(36)));
        let scroll = self.dev_scroll.clamp(0, (row * n - side.h).max(0));
        let outer = u.g.set_clip(side);
        for (i, d) in devs.iter().enumerate() {
            let r = Rc::new(side.x, side.y + i as i32 * row - scroll, side.w - 1, row);
            if r.and(side).h <= 0 {
                continue;
            }
            let on = d.key == dev;
            let act = Act::Device(d.key);
            if on {
                u.g.fill(r, t.sel);
            } else if u.hover == Hit::Act(act) {
                u.g.fill(r, t.raised);
            }
            u.hit(r.and(side), Hit::Act(act));
            let mut i = r.inset(u.px(10), u.px(if row < u.px(44) { 2 } else { 5 }));
            let c = i.left(u.px(62));
            let color = dev_color(d.key, &t);
            u.g.fill(c, t.bg);
            if let Some(h) = self.hist.get(&d.key) {
                let max = if d.percent { 100.0 } else { nice_max(h.a.peak().max(h.b.peak()), 12_500.0) };
                u.g.chart(c.inset(1, 1), h.a.recent(), SPAN, max, color, 60);
            }
            u.g.outline(c, t.line);
            i.left(u.px(10));
            let top = i.top(i.h / 2);
            u.text(top, &d.name, Font::Bold, t.text, Align::Left);
            u.text(i, &d.value, Font::Small, t.dim, Align::Left);
        }
        u.g.clip = outer;

        let mut main = rc.inset(u.px(18), u.px(12));
        let graph = match dev >> KIND {
            1 => self.perf_cpu(u, &mut main, s),
            2 => self.perf_mem(u, &mut main, s),
            3 => self.perf_disk(u, &mut main, s, dev),
            4 => self.perf_nic(u, &mut main, s, dev),
            _ => self.perf_gpu(u, &mut main, s, dev),
        };
        self.graph = graph;
        self.dev_scroll = scroll;
    }

    fn heading(&self, u: &mut Ui, rc: &mut Rc, left: &str, right: &str) {
        let t = u.th;
        let mut h = rc.top(u.px(34));
        let w = u.g.width(left, Font::Title) + u.px(16);
        let l = h.left(w);
        u.text(l, left, Font::Title, t.text, Align::Left);
        u.text(h, right, Font::Body, t.dim, Align::Right);
    }

    /// Graph with grid, scale, and a readout under the mouse. Returns its area.
    fn graph(&self, u: &mut Ui, rc: Rc, label: &str, lines: &[(&Hist, u32)], max: f32, unit: impl Fn(f32) -> String) -> Rc {
        let t = u.th;
        let mut r = rc;
        let cap = r.top(u.px(18));
        u.text(cap, label, Font::Small, t.dim, Align::Left);
        u.text(cap, &unit(max), Font::Small, t.faint, Align::Right);
        u.g.fill(r, mix(t.bg, t.panel, 160));
        for i in 1..4 {
            u.g.fill(Rc { y: r.y + r.h * i / 4, h: 1, ..r }, mix(t.bg, t.line, 150));
        }
        for i in 1..6 {
            u.g.fill(Rc { x: r.x + r.w * i / 6, w: 1, ..r }, mix(t.bg, t.line, 150));
        }
        let inner = r.inset(1, 1);
        for (i, (h, c)) in lines.iter().enumerate() {
            u.g.chart(inner, h.recent(), SPAN, max, *c, if i == 0 { 56 } else { 0 });
        }
        u.g.outline(r, t.line);
        u.hit(r, Hit::Graph);
        let (mx, my) = u.mouse;
        if r.has(mx, my) {
            let ago = ((inner.r() - 1 - mx).max(0) as f32 / (inner.w - 1).max(1) as f32 * (SPAN - 1) as f32).round() as usize;
            let vals: Vec<String> = lines.iter().filter_map(|l| l.0.back(ago)).map(&unit).collect();
            if !vals.is_empty() {
                let secs = ago as f32 * self.set.interval.max(500) as f32 / 1000.0;
                let s = format!("{}   {}", vals.join(" / "), if ago == 0 { "now".into() } else { format!("{secs:.0} s ago") });
                u.g.fill(Rc { x: mx, w: 1, ..r }, t.dim);
                let w = u.g.width(&s, Font::Small) + u.px(16);
                let x = if mx + w + u.px(8) > r.r() { mx - w - u.px(6) } else { mx + u.px(6) };
                let tip = Rc::new(x, r.y + u.px(8), w, u.px(22));
                let rad = u.px(4);
                u.g.round(tip, rad, t.raised);
                u.text(tip, &s, Font::Small, t.text, Align::Center);
            }
        }
        r
    }

    /// Label/value pairs in as many columns as fit.
    fn facts(&self, u: &mut Ui, rc: Rc, items: &[(&str, String)]) {
        let t = u.th;
        let cols = (rc.w / u.px(150)).clamp(1, 8);
        let (w, h) = (rc.w / cols, u.px(42));
        for (i, (k, v)) in items.iter().filter(|x| !x.1.is_empty()).enumerate() {
            let c = Rc::new(rc.x + (i as i32 % cols) * w, rc.y + (i as i32 / cols) * h, w - u.px(10), h);
            if c.b() > rc.b() + u.px(8) {
                break;
            }
            let mut c2 = c;
            u.text(c2.top(u.px(17)), k, Font::Small, t.dim, Align::Left);
            u.text(c2.top(u.px(19)), v, Font::Bold, t.text, Align::Left);
        }
    }

    fn perf_cpu(&self, u: &mut Ui, rc: &mut Rc, s: &Snapshot) -> Rc {
        let t = u.th;
        let f = &self.cpu_facts;
        self.heading(u, rc, "CPU", &f.name);
        let facts = rc.bottom(u.px(128));
        let empty = DevHist::default();
        let h = self.hist.get(&DEV_CPU).unwrap_or(&empty);
        let half = rc.h * 45 / 100;
        let top = rc.top(half);
        let g = self.graph(u, top, "Total, with kernel time as the darker line", &[(&h.a, t.cpu), (&h.b, mix(t.cpu, t.bg, 90))], 100.0, |v| format!("{v:.0}%"));
        rc.top(u.px(10));

        // One small graph per logical processor.
        let n = self.cores.len().max(1) as i32;
        let gap = u.px(4);
        let mut cols = 1;
        while cols < n && (rc.w / cols > u.px(150) || (n + cols - 1) / cols * u.px(30) > rc.h) {
            cols += 1;
        }
        // Prefer full rows.
        cols = (cols..=cols + 3).find(|c| n % c == 0).unwrap_or(cols);
        let rows = (n + cols - 1) / cols;
        let area = rc.inset(0, u.px(4));
        let (cw, ch) = ((area.w + gap) / cols, (area.h + gap) / rows);
        let fast = f.class.iter().copied().max().unwrap_or(0);
        for (i, c) in self.cores.iter().enumerate() {
            let r = Rc::new(area.x + (i as i32 % cols) * cw, area.y + (i as i32 / cols) * ch, cw - gap, ch - gap);
            if r.h < u.px(12) {
                break;
            }
            u.g.fill(r, mix(t.bg, t.panel, 160));
            // The labels get their own strip when there's height for it.
            let mut plot = r.inset(1, 1);
            if r.h >= u.px(38) {
                plot.top(u.px(16));
            }
            u.g.chart(plot, c.recent(), SPAN, 100.0, mix(t.bg, t.cpu, 170), 56);
            u.g.outline(r, t.line);
            let kind = if !f.hybrid() {
                ""
            } else if f.class.get(i) == Some(&fast) {
                "P"
            } else {
                "E"
            };
            let lab = r.inset(u.px(4), 0);
            let top = Rc { h: u.px(16).min(r.h), ..lab };
            // With little room the load matters more than the name.
            if lab.w > u.px(54) {
                u.text(top, &format!("{kind}{i}"), Font::Small, t.dim, Align::Left);
            }
            u.text(top, &format!("{:.0}%", c.last()), Font::Small, t.text, Align::Right);
        }
        let mhz = |v: u32| if v == 0 { "...".to_string() } else { format!("{:.2} GHz", v as f32 / 1000.0) };
        let (p, e) = (f.class.iter().filter(|c| **c == fast).count(), f.class.iter().filter(|c| **c != fast).count());
        let cache = |v: u64| if v > 0 { bytes(v) } else { String::new() };
        self.facts(
            u,
            facts.inset(0, u.px(4)),
            &[
                ("Usage", format!("{:.1}%", s.cpu.total)),
                ("Speed", mhz(s.cpu.mhz)),
                ("Base speed", mhz(f.base_mhz)),
                ("Interrupts", format!("{:.1}%", s.cpu.interrupts)),
                ("Processes", num(s.procs.len() as u64)),
                ("Threads", num(s.mem.threads as u64)),
                ("Handles", num(s.mem.handles as u64)),
                ("Up time", duration(s.uptime_ms as i64 * 10_000)),
                ("Cores", if f.hybrid() { format!("{}  ({p}P + {e}E threads)", f.cores) } else { f.cores.to_string() }),
                ("Logical processors", f.logical.to_string()),
                ("Sockets", f.sockets.to_string()),
                ("Virtualization", if f.virt { "On" } else { "Off" }.into()),
                ("L3 cache", cache(f.l3)),
                ("L2 cache", cache(f.l2)),
                ("L1 cache", cache(f.l1)),
            ],
        );
        g
    }

    fn perf_mem(&self, u: &mut Ui, rc: &mut Rc, s: &Snapshot) -> Rc {
        let t = u.th;
        let m = &s.mem;
        let ram = self.ram.clone().unwrap_or_default();
        let kind = [bytes(ram.installed.max(m.total)), ram.kind.into(), if ram.mts > 0 { format!("{} MT/s", ram.mts) } else { String::new() }].join(" ");
        self.heading(u, rc, "Memory", kind.trim());
        let facts = rc.bottom(u.px(128));
        let comp = rc.bottom(u.px(70));
        rc.bottom(u.px(8));
        let empty = DevHist::default();
        let h = self.hist.get(&DEV_MEM).unwrap_or(&empty);
        let total = m.total as f32;
        let g = self.graph(u, *rc, "In use", &[(&h.a, t.mem)], 100.0, move |v| bytes((v / 100.0 * total) as u64));

        // What physical memory is made of right now.
        let mut c = comp;
        u.text(c.top(u.px(18)), "What it's holding", Font::Small, t.dim, Align::Left);
        let bar = c.top(u.px(22));
        u.g.fill(bar, mix(t.bg, t.panel, 160));
        let active = m.used().saturating_sub(m.modified);
        let parts = [("In use", active, 200), ("Modified", m.modified, 130), ("Cached", m.standby, 70), ("Free", m.free, 0)];
        let mut x = bar.x;
        for (_, v, a) in parts {
            let w = (bar.w as f64 * v as f64 / m.total.max(1) as f64) as i32;
            u.g.blend(Rc { x, w: w.min(bar.r() - x), ..bar }, t.mem, a);
            x += w;
            u.g.fill(Rc { x: (x - 1).min(bar.r() - 1), w: 1, ..bar }, t.bg);
        }
        u.g.outline(bar, t.line);
        let mut k = c.top(u.px(24));
        for (n, v, a) in parts.iter().filter(|p| p.1 > 0) {
            let label = format!("{n} {}", bytes(*v));
            let w = u.g.width(&label, Font::Small) + u.px(32);
            let i = k.left(w);
            let d = Rc::new(i.x, i.y + (i.h - u.px(9)) / 2, u.px(9), u.px(9));
            u.g.fill(d, mix(t.bg, t.mem, *a));
            u.g.outline(d, t.faint);
            u.text(Rc { x: i.x + u.px(14), w: i.w, ..i }, &label, Font::Small, t.dim, Align::Left);
        }
        self.facts(
            u,
            facts.inset(0, u.px(4)),
            &[
                ("In use", bytes(m.used())),
                ("Available", bytes(m.avail)),
                ("Committed", format!("{} of {}", bytes(m.commit), bytes(m.commit_limit))),
                ("Cached", bytes(m.cached)),
                ("Compressed", if m.compressed > 0 { bytes(m.compressed) } else { String::new() }),
                ("Paged pool", bytes(m.paged)),
                ("Non-paged pool", bytes(m.nonpaged)),
                ("Slots used", if ram.slots > 0 { format!("{} of {}", ram.used_slots, ram.slots) } else { String::new() }),
                ("Form factor", ram.form.into()),
                ("Hardware reserved", if ram.installed > m.total { bytes(ram.installed - m.total) } else { String::new() }),
            ],
        );
        g
    }

    fn perf_disk(&self, u: &mut Ui, rc: &mut Rc, s: &Snapshot, dev: u64) -> Rc {
        let t = u.th;
        let Some(d) = s.disks.iter().find(|d| DISK | d.index as u64 == dev) else { return Rc::default() };
        self.heading(u, rc, &format!("Disk {} {}", d.index, d.letters), &d.model);
        let facts = rc.bottom(u.px(92));
        let empty = DevHist::default();
        let h = self.hist.get(&dev).unwrap_or(&empty);
        let half = rc.h * 55 / 100;
        let top = rc.top(half);
        let g = self.graph(u, top, "Active time", &[(&h.a, t.disk)], 100.0, |v| format!("{v:.0}%"));
        rc.top(u.px(10));
        let max = nice_max(h.b.peak() / 1_048_576.0, 0.1) * 1_048_576.0;
        self.graph(u, *rc, "Transfer rate", &[(&h.b, mix(t.disk, t.cpu, 100))], max, |v| rate(v as f64));
        self.facts(
            u,
            facts.inset(0, u.px(6)),
            &[
                ("Active", format!("{:.0}%", d.active)),
                ("Read", rate(d.read)),
                ("Write", rate(d.write)),
                ("Response", format!("{:.1} ms", d.latency)),
                ("Capacity", bytes(d.capacity)),
                ("Free", if d.letters.is_empty() { String::new() } else { bytes(d.free) }),
                ("Type", d.kind.into()),
                ("Temperature", d.temp.map_or(String::new(), |c| format!("{c} \u{b0}C"))),
                ("System disk", if d.system { "Yes" } else { "No" }.into()),
            ],
        );
        g
    }

    fn perf_nic(&self, u: &mut Ui, rc: &mut Rc, s: &Snapshot, dev: u64) -> Rc {
        let t = u.th;
        let Some(n) = s.nics.iter().find(|n| nic_key(n) == dev) else { return Rc::default() };
        self.heading(u, rc, &n.name, &n.desc);
        let facts = rc.bottom(u.px(92));
        let empty = DevHist::default();
        let h = self.hist.get(&dev).unwrap_or(&empty);
        let max = nice_max(h.a.peak().max(h.b.peak()) * 8.0, 100_000.0) / 8.0;
        let up = mix(t.net, t.text, 130);
        let g = self.graph(u, *rc, "Received, with sent as the lighter line", &[(&h.a, t.net), (&h.b, up)], max, |v| bits(v as f64));
        self.facts(
            u,
            facts.inset(0, u.px(6)),
            &[
                ("Receiving", bits(n.rx)),
                ("Sending", bits(n.tx)),
                ("Link speed", if n.link > 0 { bits(n.link as f64 / 8.0) } else { String::new() }),
                ("Type", n.kind.into()),
                ("IPv4", n.ipv4.clone()),
                ("DNS", n.dns.clone()),
                ("MAC", n.mac.clone()),
                ("IPv6", n.ipv6.clone()),
            ],
        );
        g
    }

    fn perf_gpu(&self, u: &mut Ui, rc: &mut Rc, s: &Snapshot, dev: u64) -> Rc {
        let t = u.th;
        let Some(d) = s.gpus.get((dev & 0xFF) as usize) else { return Rc::default() };
        self.heading(u, rc, if d.npu { "NPU" } else { "GPU" }, &d.name);
        let facts = rc.bottom(u.px(92));
        let empty = DevHist::default();
        let h = self.hist.get(&dev).unwrap_or(&empty);
        // Engines as bars: several share a name, so show the busiest of each.
        let mut eng: Vec<(&str, f32)> = vec![];
        for (n, v) in &d.engines {
            match eng.iter_mut().find(|e| e.0 == n) {
                Some(e) => e.1 = e.1.max(*v),
                None => eng.push((n, *v)),
            }
        }
        let cols = (rc.w / u.px(190)).clamp(1, 6);
        let rows = (eng.len() as i32 + cols - 1) / cols;
        let bars = rc.bottom((rows * u.px(24) + u.px(8)).min(rc.h / 3));
        let half = rc.h * 55 / 100;
        let top = rc.top(half);
        let g = self.graph(u, top, "Busiest engine", &[(&h.a, t.gpu)], 100.0, |v| format!("{v:.0}%"));
        rc.top(u.px(10));
        let total = d.dedicated_total as f32;
        self.graph(u, *rc, "Dedicated memory", &[(&h.b, t.mem)], 100.0, move |v| bytes((v / 100.0 * total) as u64));
        for (i, (n, v)) in eng.iter().enumerate() {
            let w = bars.w / cols;
            let r = Rc::new(bars.x + (i as i32 % cols) * w, bars.y + u.px(8) + (i as i32 / cols) * u.px(24), w - u.px(14), u.px(20));
            if r.b() > bars.b() {
                break;
            }
            let line = Rc { y: r.b() - u.px(3), h: u.px(2), ..r };
            u.g.fill(line, t.raised);
            u.g.fill(Rc { w: (r.w as f32 * v / 100.0) as i32, ..line }, t.gpu);
            u.text(Rc { h: r.h - u.px(3), ..r }, n, Font::Small, t.dim, Align::Left);
            u.text(Rc { h: r.h - u.px(3), ..r }, &pct(*v), Font::Small, if *v < 0.05 { t.faint } else { t.text }, Align::Right);
        }
        self.facts(
            u,
            facts.inset(0, u.px(6)),
            &[
                ("Usage", format!("{:.0}%", d.util)),
                ("Dedicated memory", format!("{} of {}", bytes(d.dedicated), bytes(d.dedicated_total))),
                ("Shared memory", format!("{} of {}", bytes(d.shared), bytes(d.shared_total))),
                ("Temperature", d.temp.map_or(String::new(), |c| format!("{c:.0} \u{b0}C"))),
                ("Fan", d.fan.map_or(String::new(), |r| format!("{} RPM", num(r as u64)))),
                ("Driver", d.driver.clone()),
                ("Location", d.location.clone()),
            ],
        );
        g
    }
}
