//! Dialogs drawn inside the window.
use super::*;
use std::sync::Arc;

pub struct Choice {
    pub label: String,
    pub act: Act,
    pub danger: bool,
}
impl Choice {
    pub fn danger(l: &str, act: Act) -> Choice {
        Choice { label: l.into(), act, danger: true }
    }
    pub fn plain(l: &str, act: Act) -> Choice {
        Choice { label: l.into(), act, danger: false }
    }
}

pub enum Modal {
    Confirm { title: String, body: String, choices: Vec<Choice>, focus: usize },
    Run { admin: bool, error: Option<String> },
    Affinity { info: Arc<ProcInfo>, mask: usize, system: usize },
    Welcome,
}

impl App {
    pub fn welcome(&mut self) {
        self.modal = Some(Modal::Welcome);
    }

    pub(super) fn paint_modal(&mut self, u: &mut Ui, all: Rc) {
        let t = u.th;
        u.g.blend(all, 0x000000, if t.dark { 130 } else { 80 });
        u.hits.clear();
        u.hit(all, Hit::Shield);
        let Some(m) = &self.modal else { return };
        let frame = |u: &mut Ui, w: i32, h: i32| -> Rc {
            let (w, h) = (u.px(w).min(all.w - u.px(24)), u.px(h).min(all.h - u.px(24)));
            let r = Rc::new(all.x + (all.w - w) / 2, all.y + (all.h - h) * 2 / 5, w, h);
            let rad = u.px(8);
            u.g.round(Rc::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2), rad + 1, mix(t.line, t.text, 40));
            u.g.round(r, rad, t.panel);
            r.inset(u.px(22), u.px(18))
        };
        match m {
            Modal::Confirm { title, body, choices, focus } => {
                let mut r = frame(u, 480, 190);
                u.text(r.top(u.px(28)), title, Font::Title, t.text, Align::Left);
                r.top(u.px(4));
                let mut foot = r.bottom(u.px(30));
                u.g.paragraph(r, body, Font::Body, t.dim);
                for (i, c) in choices.iter().enumerate().rev() {
                    let w = u.g.width(&c.label, Font::Body) + u.px(28);
                    let b = foot.right(w);
                    if i == *focus {
                        let rad = u.px(6);
                        u.g.round(Rc::new(b.x - u.px(2), b.y - u.px(2), b.w + u.px(4), b.h + u.px(4)), rad, t.accent);
                        let rad = u.px(5);
                        u.g.round(b, rad, t.panel);
                    }
                    u.button_at(b.inset(0, 0), "", &c.label, c.act, true, if c.danger { Look::Danger } else { Look::Plain });
                    foot.right(u.px(8));
                }
            }
            Modal::Run { admin, error } => {
                let (admin, error) = (*admin, error.clone());
                let mut r = frame(u, 520, 200);
                u.text(r.top(u.px(28)), "Run a program", Font::Title, t.text, Align::Left);
                r.top(u.px(6));
                let e = r.top(u.px(30));
                self.edit_box(u, e, Edit::Run, "", "\u{E756}");
                r.top(u.px(8));
                let mut line = r.top(u.px(26));
                let sw = line.left(u.px(46));
                u.switch(sw, admin, Act::RunAdmin);
                u.text(line, "Run as admin", Font::Body, t.text, Align::Left);
                let mut foot = r.bottom(u.px(28));
                if let Some(e) = error {
                    let l = foot.left(foot.w - u.px(170));
                    u.text(l, &e, Font::Body, t.red, Align::Left);
                }
                let b = foot.right(u.px(76));
                u.button_at(b, "", "Run", Act::RunGo, true, Look::Primary);
                foot.right(u.px(8));
                let b = foot.right(u.px(76));
                u.button_at(b, "", "Cancel", Act::CloseModal, true, Look::Plain);
            }
            Modal::Affinity { info, mask, system } => {
                let f = &self.cpu_facts;
                let n = system.count_ones() as i32;
                let cols = 8;
                let rows = (n + cols - 1) / cols;
                let mut r = frame(u, 560, 170 + rows * 32);
                u.text(r.top(u.px(28)), &format!("Processors {} may use", info.name), Font::Title, t.text, Align::Left);
                let mut foot = r.bottom(u.px(28));
                r.top(u.px(8));
                let best = f.class.iter().copied().max().unwrap_or(0);
                let w = r.w / cols;
                for (k, bit) in (0..usize::BITS as usize).filter(|b| system >> b & 1 != 0).enumerate() {
                    let c = Rc::new(r.x + (k as i32 % cols) * w, r.y + (k as i32 / cols) * u.px(32), w - u.px(6), u.px(27));
                    let on = mask >> bit & 1 != 0;
                    let kind = if !f.hybrid() {
                        ""
                    } else if f.class.get(bit) == Some(&best) {
                        "P"
                    } else {
                        "E"
                    };
                    u.button_at(c, "", &format!("{kind}{bit}"), Act::AffinityBit(bit as u8), true, if on { Look::Active } else { Look::Plain });
                }
                let mut x = foot.x;
                x += u.button(x, foot, "", "All", Act::AffinitySet(0), true, Look::Plain);
                if f.hybrid() {
                    x += u.button(x, foot, "", "Performance cores", Act::AffinitySet(1), true, Look::Plain);
                    u.button(x, foot, "", "Efficiency cores", Act::AffinitySet(2), true, Look::Plain);
                }
                let b = foot.right(u.px(76));
                u.button_at(b, "", "Apply", Act::AffinityApply, *mask != 0, Look::Primary);
                foot.right(u.px(8));
                let b = foot.right(u.px(76));
                u.button_at(b, "", "Cancel", Act::CloseModal, true, Look::Plain);
            }
            Modal::Welcome => {
                let mut r = frame(u, 540, 262);
                u.text(r.top(u.px(30)), "Bouncer", Font::Title, t.text, Align::Left);
                r.top(u.px(4));
                let mut foot = r.bottom(u.px(30));
                let body = "Installing copies this program to Program Files and asks for admin approval once. After that:\n\
                    \u{2022}  Ctrl+Shift+Esc opens it instead of the Windows Task Manager\n\
                    \u{2022}  It waits in the tray from sign-in, ready even when the PC is struggling\n\
                    \u{2022}  It always has admin rights, with no further prompts\n\
                    You can change each of these in Settings, and uninstalling puts everything back.";
                u.g.paragraph(r, body, Font::Body, t.dim);
                let b = foot.right(u.px(96));
                u.button_at(b, "", "Install", Act::Install, true, Look::Primary);
                foot.right(u.px(8));
                let b = foot.right(u.px(180));
                u.button_at(b, "", "Use it without installing", Act::Portable, true, Look::Plain);
            }
        }
    }

    pub(super) fn modal_key(&mut self, vk: u16, _ctrl: bool) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        let a = match (&mut self.modal, vk) {
            (Some(Modal::Welcome), VK_ESCAPE) => Act::Portable,
            (_, VK_ESCAPE) => Act::CloseModal,
            (Some(Modal::Confirm { choices, focus, .. }), VK_LEFT | VK_RIGHT | VK_TAB) => {
                let n = choices.len();
                *focus = (*focus + if vk == VK_LEFT { n - 1 } else { 1 }) % n;
                return true;
            }
            (Some(Modal::Confirm { choices, focus, .. }), VK_RETURN) => choices[*focus].act,
            (Some(Modal::Run { .. }), VK_RETURN) => Act::RunGo,
            (Some(Modal::Affinity { mask, .. }), VK_RETURN) if *mask != 0 => Act::AffinityApply,
            _ => return false,
        };
        self.act(a);
        true
    }
}
