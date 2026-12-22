//! Settings.
use super::*;
use crate::setup;

impl App {
    pub(super) fn paint_settings(&mut self, u: &mut Ui, rc: Rc) {
        let t = u.th;
        let mut r = rc.inset(u.px(24), u.px(16));
        r.w = r.w.min(u.px(720));
        let section = |u: &mut Ui, r: &mut Rc, s: &str| {
            r.top(u.px(6));
            let h = r.top(u.px(28));
            u.text(h, s, Font::Bold, t.text, Align::Left);
        };
        // Label and explanation on the left; returns room for the control on the right.
        let line = |u: &mut Ui, r: &mut Rc, a: &str, b: &str| -> Rc {
            let mut l = r.top(u.px(44));
            u.g.fill(Rc { y: l.b() - 1, h: 1, ..l }, t.line);
            let c = l.right(u.px(300));
            if b.is_empty() {
                u.text(l, a, Font::Body, t.text, Align::Left);
                return c;
            }
            let mut l = l.inset(0, u.px(4));
            u.text(l.top(u.px(18)), a, Font::Body, t.text, Align::Left);
            u.text(l.top(u.px(16)), b, Font::Small, t.dim, Align::Left);
            c
        };
        let toggle = |u: &mut Ui, c: Rc, on: bool, k: u8| {
            let w = u.px(36);
            u.switch(Rc { x: c.r() - w, w, ..c }, on, Act::Set(k));
        };
        section(u, &mut r, "Look and feel");
        let c = line(u, &mut r, "Theme", "");
        let w: i32 = ["Windows", "Dark", "Light"].iter().map(|s| u.g.width(s, Font::Body) + u.px(20)).sum();
        let k = self.set.theme;
        u.segments(c.r() - w, c, &[("Windows", Act::Theme(0), k == 0), ("Dark", Act::Theme(1), k == 1), ("Light", Act::Theme(2), k == 2)]);
        let c = line(u, &mut r, "Refresh every", "Slower uses even less CPU. Pause key toggles it");
        let w: i32 = INTERVALS.iter().map(|s| u.g.width(s.1, Font::Body) + u.px(20)).sum();
        let items: Vec<_> = INTERVALS.iter().map(|i| (i.1, Act::Interval(i.0), self.set.interval == i.0)).collect();
        u.segments(c.r() - w, c, &items);
        let c = line(u, &mut r, "Stay on top of other windows", "");
        toggle(u, c, self.set.topmost, 0);
        let c = line(u, &mut r, "Show command lines next to names", "Tells one python.exe from another");
        toggle(u, c, self.set.show_args, 1);
        let c = line(u, &mut r, "Ask before ending more than one process", "50 or more always asks");
        toggle(u, c, self.set.confirm, 2);

        section(u, &mut r, "Startup and shortcut");
        let c = line(u, &mut r, "Keep ready in the tray", "Closing the window hides it, so it opens instantly next time");
        toggle(u, c, self.set.tray, 3);
        let ok = window::has_hotkey();
        let c = line(
            u,
            &mut r,
            "Emergency view",
            if ok { "Straight to what's using your PC, even when Windows is struggling" } else { "Another program uses Ctrl+Alt+Esc, so press F8 in this window instead" },
        );
        u.text(c, if ok { "Ctrl+Alt+Esc" } else { "F8" }, Font::Body, t.dim, Align::Right);
        if self.installed {
            let c = line(u, &mut r, "Start when you sign in", "Waits in the tray, using no CPU");
            if self.elevated {
                toggle(u, c, setup::autostart(), 4);
            } else {
                u.text(c, "Needs admin", Font::Small, t.faint, Align::Right);
            }
            let c = line(u, &mut r, "Replace the Windows Task Manager", "Ctrl+Shift+Esc, Ctrl+Alt+Del and the taskbar menu open this instead");
            if self.elevated {
                toggle(u, c, setup::replaced(), 5);
            } else {
                u.text(c, "Needs admin", Font::Small, t.faint, Align::Right);
            }
        }
        r.top(u.px(12));
        let b = r.top(u.px(32));
        let mut x = b.x;
        if self.installed {
            x += u.button(x, b, "", "Uninstall...", Act::Uninstall, true, Look::Plain);
        } else {
            x += u.button(x, b, "", "Install...", Act::Install, true, Look::Primary);
        }
        x += u.button(x, b, "", "Open Windows Task Manager", Act::WindowsTaskManager, true, Look::Plain);
        u.button(x, b, "", "Exit completely", Act::Exit, true, Look::Plain);
        r.top(u.px(10));
        let foot = r.top(u.px(20));
        u.text(foot, &format!("Version {}. Not affiliated with Microsoft. No data leaves your PC.", env!("CARGO_PKG_VERSION")), Font::Small, t.faint, Align::Left);
    }

    pub(super) fn toggle_setting(&mut self, k: u8) {
        let r = match k {
            0 => {
                self.set.topmost = !self.set.topmost;
                self.effects.push(Effect::Topmost(self.set.topmost));
                Ok(())
            }
            1 => {
                self.set.show_args = !self.set.show_args;
                Ok(())
            }
            2 => {
                self.set.confirm = !self.set.confirm;
                Ok(())
            }
            3 => {
                self.set.tray = !self.set.tray;
                Ok(())
            }
            4 => setup::set_autostart(!setup::autostart()),
            _ => setup::set_replaced(!setup::replaced()),
        };
        if let Err(e) = r {
            self.complain(e);
        }
        self.set.save();
    }

    pub(super) fn install(&mut self) {
        let me = std::env::current_exe().unwrap_or_default();
        self.set.welcomed = true;
        self.set.save();
        // The installed copy takes over from here, so this one steps aside.
        match crate::sys::actions::shell_execute(&me.to_string_lossy(), "--install", if self.elevated { None } else { Some("runas") }) {
            Ok(()) => self.effects.push(Effect::Quit),
            Err(e) => self.complain(format!("Not installed: {e}")),
        }
    }
}
