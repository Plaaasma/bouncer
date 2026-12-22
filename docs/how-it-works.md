# How it works

One exe with one dependency, `windows-sys`, which only declares Windows functions. There is no
runtime, web view or UI framework.

## Staying light

- **Drawing** is plain software drawing into a bitmap. A GPU device sounds faster but costs about
  50 MB of memory before it draws anything, and this window rarely changes more than once a second.
- **Hidden means stopped.** With the window closed or minimized the measuring thread waits on a
  channel, the bitmap is freed, and the network trace is stopped.
- **One system call lists every process.** Per-process handles are only opened for what that call
  doesn't include, in rotation where possible.
- **Nothing is polled that the page doesn't show.** Connections, services, sessions and thread lists
  are read only while visible.

## Where the numbers come from

| Figure | Source |
|---|---|
| Process list, memory, disk | `NtQuerySystemInformation`, the detailed class when running as admin |
| CPU per process | Processor cycle counts, shared out over the measured total |
| GPU | `D3DKMTQueryStatistics`, the busiest engine |
| Network per process | An event trace of the kernel's network provider, admin only |
| CPU speed | Performance counters |

CPU shares use cycle counts because Windows updates per-process CPU *times* lazily. On a busy PC those
can miss a third of what long-running threads use. The figures can therefore differ a little from
the Windows Task Manager.

## Source map

| Path | What it holds |
|---|---|
| `src/main.rs` | Command line, single instance, handover between copies |
| `src/setup.rs` | Install, uninstall, the shortcut takeover, scheduled tasks |
| `src/sys/` | Everything read from or done to Windows; no interface code |
| `src/ui/window.rs` | The window, tray icon, text boxes and message loop |
| `src/ui/gfx.rs`, `widgets.rs` | Drawing and controls |
| `src/ui/*.rs` | One file per page |
