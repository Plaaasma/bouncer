//! `bouncer --dump [what]` prints what the app sees as text. Handy for scripts and bug reports.
use crate::sys::*;
use crate::util::*;
use std::io::Write;

/// Like the standard one, but leaves quietly when the reader has gone, as with `| head`.
macro_rules! println {
    ($($a:tt)*) => {
        if writeln!(std::io::stdout(), $($a)*).is_err() {
            crate::sys::etw::shutdown();
            std::process::exit(0);
        }
    };
}

fn attach() {
    use windows_sys::Win32::System::Console::*;
    unsafe {
        // Keep a redirected stdout. Otherwise borrow the console this was started from.
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

pub fn run(args: &[String]) {
    attach();
    let what = args.first().map(|s| s.as_str()).unwrap_or("summary");
    match what {
        "startup" => {
            for i in startup::list() {
                println!("{:8} {:14} {:28} {:32} {}", if i.enabled { "on" } else { "off" }, i.impact.name(), i.source, i.name, i.command);
            }
            return;
        }
        "locks" => {
            let t = std::time::Instant::now();
            nt::enable_privilege(nt::SE_DEBUG_PRIVILEGE);
            let r = locks::find(&args[1..].join(" "));
            for h in &r.hits {
                let n = nt::image_path_nt(h.pid).unwrap_or_default();
                println!("{:7} {:24} {}", h.pid, file_name(&n), h.files.first().map_or("", |s| s));
            }
            println!("{} processes, {} handles skipped, {:?} in {:.0} ms", r.hits.len(), r.skipped, r.error, t.elapsed().as_secs_f64() * 1e3);
            return;
        }
        "summary" | "procs" | "conns" | "services" | "sessions" => {}
        _ => {
            println!("usage: bouncer --dump [summary|procs|conns|services|sessions|startup|locks <path>]");
            return;
        }
    }
    let mut c = Collector::new();
    let mut fresh = vec![];
    let all = if what == "summary" { WANT_MHZ } else { WANT_CONNS | WANT_SERVICES | WANT_SESSIONS };
    let first = c.sample(all, None, &mut fresh);
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let s = c.sample(all, None, &mut fresh);
    match what {
        "conns" => {
            for c in s.conns.unwrap_or_default() {
                let who = s.procs.iter().find(|p| p.info.key.pid == c.pid).map_or("", |p| &p.info.name);
                println!("{:6} {:7} {:24} {}:{} -> {:?} {}", c.proto(), c.pid, who, c.local, c.lport, c.remote, c.state_name());
            }
        }
        "services" => {
            for v in s.services.unwrap_or_default() {
                println!("{:7} {:9} {:20} {:32} {}", v.pid, v.state_name(), v.config.start, v.name, v.display);
            }
        }
        "sessions" => {
            for v in s.sessions.unwrap_or_default() {
                println!("{} {} {} {}", v.id, v.user, v.state, v.client);
            }
        }
        "procs" => {
            let mut v: Vec<_> = s.procs.iter().collect();
            v.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)));
            println!("{:>7} {:>6} {:>9} {:>10} {:>10} {:>5} {:>9} {:>5} {:>6} {:14} name", "pid", "cpu%", "mem", "disk", "net", "gpu%", "gpumem", "thr", "hnd", "user");
            for p in v {
                println!(
                    "{:>7} {:>6.2} {:>9} {:>10} {:>10} {:>5.1} {:>9} {:>5} {:>6} {:14} {}{}{}",
                    p.info.key.pid,
                    p.cpu,
                    bytes(p.mem),
                    rate(p.disk as f64),
                    rate(p.net as f64),
                    p.gpu,
                    bytes(p.gpu_mem),
                    p.threads,
                    p.handles,
                    p.info.user,
                    p.info.name,
                    if p.state != procs::State::Running { format!(" [{:?}]", p.state) } else { String::new() },
                    if p.eco { " [eco]" } else { "" },
                );
            }
        }
        _ => {
            let f = system::CpuFacts::load();
            println!(
                "cpu    {} | {} cores {} threads base {} MHz hybrid {} virt {} L1 {} L2 {} L3 {}",
                f.name,
                f.cores,
                f.logical,
                f.base_mhz,
                f.hybrid(),
                f.virt,
                bytes(f.l1),
                bytes(f.l2),
                bytes(f.l3)
            );
            println!("       {:.1}% (kernel {:.1}%) at {} MHz; sum of processes {:.1}%", s.cpu.total, s.cpu.kernel, s.cpu.mhz, s.procs.iter().map(|p| p.cpu).sum::<f32>());
            let r = system::ram_facts();
            println!(
                "memory {} of {} | commit {}/{} cached {} modified {} standby {} free {} compressed {}",
                bytes(s.mem.used()),
                bytes(s.mem.total),
                bytes(s.mem.commit),
                bytes(s.mem.commit_limit),
                bytes(s.mem.cached),
                bytes(s.mem.modified),
                bytes(s.mem.standby),
                bytes(s.mem.free),
                bytes(s.mem.compressed)
            );
            println!("       {} {} {} MT/s {}/{} slots installed {}", r.kind, r.form, r.mts, r.used_slots, r.slots, bytes(r.installed));
            for d in &s.disks {
                println!(
                    "disk {} {} [{}] {} {:.1}% r {} w {} {:.2} ms cap {} temp {:?} sys {}",
                    d.index,
                    d.model,
                    d.kind,
                    d.letters,
                    d.active,
                    rate(d.read),
                    rate(d.write),
                    d.latency,
                    bytes(d.capacity),
                    d.temp,
                    d.system
                );
            }
            for n in &s.nics {
                println!("nic  {} [{}] {} | link {} rx {} tx {} v4 {}", n.name, n.kind, n.desc, bits(n.link as f64 / 8.0), bits(n.rx), bits(n.tx), !n.ipv4.is_empty());
            }
            for g in &s.gpus {
                println!(
                    "gpu  {} drv {} {} util {:.1}% ded {}/{} shared {}/{} temp {:?} fan {:?} npu {}",
                    g.name,
                    g.driver,
                    g.location,
                    g.util,
                    bytes(g.dedicated),
                    bytes(g.dedicated_total),
                    bytes(g.shared),
                    bytes(g.shared_total),
                    g.temp,
                    g.fan,
                    g.npu
                );
                println!("     engines {:?}", g.engines.iter().map(|e| format!("{} {:.1}", e.0, e.1)).collect::<Vec<_>>());
            }
            println!("{} processes {} threads {} handles, net trace {}, exact disk {}", s.procs.len(), s.mem.threads, s.mem.handles, s.net_ok, s.disk_exact);
            println!(
                "windows {} hung {} suspended {}",
                s.windows.len(),
                s.windows.values().filter(|w| w.hung).count(),
                s.procs.iter().filter(|p| p.state == procs::State::Suspended).count()
            );
            println!("stages (ms): {}", s.stages.iter().map(|x| format!("{} {:.1}", x.0, x.1)).collect::<Vec<_>>().join(", "));
            println!("first  (ms): {}", first.stages.iter().map(|x| format!("{} {:.1}", x.0, x.1)).collect::<Vec<_>>().join(", "));
            println!("cost: first sample {:.1} ms, second {:.1} ms", first.cost_ms, s.cost_ms);
        }
    }
}
