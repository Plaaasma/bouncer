# Bouncer

A fast, native task manager for Windows 10 and 11. Bouncer knows who's inside, what they're up to, and
how to show them out. It replaces the built-in one on Ctrl+Shift+Esc, uses a fraction of its resources,
and is still there when your PC is on its knees.

![The CPU page: a graph of total use, one small graph per core, and the main figures](docs/cpu.png)

| Same PC, same moment, about 1,400 processes | CPU, share of one core | Memory |
|---|---|---|
| Windows Task Manager, open | 115% | 206 MB |
| Bouncer, open | 4% | 19 MB |
| Bouncer, waiting in the tray | 0% | 4 MB |

Measured over 20 seconds on an i9-13900K with Windows 11, both refreshing at their normal speed. The gap
will be smaller on a PC with fewer processes.

## Install

1. Download `Bouncer.exe` from the [latest release](../../releases/latest) and run it.
2. Choose **Install** and approve the one admin prompt. Or choose **Use it without installing**.

Windows may warn that the publisher is unknown, because the file isn't signed. Choose **More info**, then
**Run anyway**. Each release lists a SHA-256 checksum you can compare first.

Uninstall from Windows Settings or from the app. That gives Ctrl+Shift+Esc back to Windows.

## What it does

- **Processes**, grouped by the app that launched them, so one click ends all of it. Also by name or as a flat list, with 24 columns to choose from.
- **Emergency view**: the heaviest CPU, memory, disk and GPU users side by side, usable with arrow keys and Enter. **Ctrl+Alt+Esc** opens it from anywhere without Windows having to start anything.
- **Performance**: the CPU and every core, memory, disks, network adapters and GPUs, with temperatures where the hardware reports them.
- **Details**: command line, threads, modules, open handles and environment of any process.
- **Network**: every connection and listening port, and the process behind it.
- **File locks**: drop in a file or folder to see what's using it.
- **Startup apps, services and users.**

## Keys

| Key | Does |
|---|---|
| Ctrl+Shift+Esc | Opens the app. Press it again for the emergency view |
| Ctrl+Alt+Esc | Emergency view, from anywhere |
| Just type | Search |
| Del, Shift+Del | End process, end process tree |
| Enter | Details |
| Hold Ctrl | Freeze the list so rows stay put |
| Ctrl+1 to 7, Ctrl+Tab | Switch page |
| Ctrl+N | Run a program |
| F5, F8, Pause | Refresh, emergency view, pause |

In the emergency view, arrows choose, Enter ends, Tab switches between processes and whole apps, and Esc leaves.

## Good to know

- It has no App history page, and screen readers can't read its lists yet.
- Per-process network use needs admin rights, which the installed version always has.
- Figures can differ slightly from the Windows Task Manager. [How it works](docs/how-it-works.md) explains why.
- [SECURITY.md](SECURITY.md) lists everything installing changes, and the trade-offs of running as admin without a prompt.

## Build it yourself

Install [Rust](https://rustup.rs) with the MSVC toolchain, then:

```
cargo build --release
```

The result is a single file, `target\release\bouncer.exe`. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). This is an independent project, not made or endorsed by Microsoft.
Windows is a trademark of Microsoft.
