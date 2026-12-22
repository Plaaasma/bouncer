//! State for a sortable, scrollable, multi-select table. Rows are identified by key, never by
//! position, so a selection survives re-sorting and always means the same process.
use super::gfx::Rc;
use std::collections::HashSet;

pub struct ColDef {
    pub id: u8,
    pub title: &'static str,
    pub width: i32,
    pub right: bool,
    /// Shown unless the user hides it.
    pub on: bool,
    /// Numbers sort largest first by default.
    pub desc: bool,
}

pub const fn col(id: u8, title: &'static str, width: i32) -> ColDef {
    ColDef { id, title, width, right: false, on: true, desc: false }
}
pub const fn ncol(id: u8, title: &'static str, width: i32) -> ColDef {
    ColDef { id, title, width, right: true, on: true, desc: true }
}
impl ColDef {
    pub const fn off(mut self) -> Self {
        self.on = false;
        self
    }
}

pub struct List {
    pub defs: &'static [ColDef],
    /// Visible columns in order, with widths at 96 dpi. The first one absorbs spare width.
    pub cols: Vec<(u8, i32)>,
    pub sort: u8,
    pub desc: bool,
    pub scroll: i32,
    pub hscroll: i32,
    pub sel: HashSet<u64>,
    pub cursor: Option<u64>,
    anchor: Option<u64>,
    /// Row keys in display order.
    pub keys: Vec<u64>,
    /// Where the rows were last drawn.
    pub body: Rc,
    pub row_h: i32,
    pub content_w: i32,
}

impl List {
    pub fn new(defs: &'static [ColDef], sort: u8) -> Self {
        let desc = defs.iter().find(|d| d.id == sort).is_some_and(|d| d.desc);
        List {
            defs,
            cols: defs.iter().filter(|d| d.on).map(|d| (d.id, d.width)).collect(),
            sort,
            desc,
            scroll: 0,
            hscroll: 0,
            sel: HashSet::new(),
            cursor: None,
            anchor: None,
            keys: vec![],
            body: Rc::default(),
            row_h: 22,
            content_w: 0,
        }
    }

    pub fn def(&self, id: u8) -> &'static ColDef {
        self.defs.iter().find(|d| d.id == id).unwrap_or(&self.defs[0])
    }

    pub fn sort_by(&mut self, id: u8) {
        if self.sort == id {
            self.desc = !self.desc;
        } else {
            self.sort = id;
            self.desc = self.def(id).desc;
        }
    }

    pub fn toggle_col(&mut self, id: u8) {
        if id == self.defs[0].id {
            return;
        }
        if let Some(i) = self.cols.iter().position(|c| c.0 == id) {
            self.cols.remove(i);
            return;
        }
        // Put it back where the definition order says it belongs.
        let order = |x: u8| self.defs.iter().position(|d| d.id == x).unwrap_or(0);
        let at = self.cols.iter().position(|c| order(c.0) > order(id)).unwrap_or(self.cols.len());
        self.cols.insert(at, (id, self.def(id).width));
    }

    /// "0:260,1:60,..." for settings.
    pub fn save(&self) -> String {
        self.cols.iter().map(|c| format!("{}:{}", c.0, c.1)).collect::<Vec<_>>().join(",")
    }

    pub fn load(&mut self, s: &str) {
        let mut v: Vec<(u8, i32)> = vec![];
        for part in s.split(',') {
            if let Some((a, b)) = part.split_once(':') {
                if let (Ok(id), Ok(w)) = (a.parse::<u8>(), b.parse::<i32>()) {
                    if self.defs.iter().any(|d| d.id == id) && !v.iter().any(|x| x.0 == id) {
                        v.push((id, w.clamp(30, 2000)));
                    }
                }
            }
        }
        if v.first().map(|c| c.0) == Some(self.defs[0].id) {
            self.cols = v;
        }
    }

    pub fn set_keys(&mut self, keys: Vec<u64>) {
        self.keys = keys;
        if !self.sel.is_empty() {
            let live: HashSet<u64> = self.keys.iter().copied().collect();
            self.sel.retain(|k| live.contains(k));
        }
        self.clamp();
    }

    pub fn max_scroll(&self) -> i32 {
        (self.keys.len() as i32 * self.row_h - self.body.h).max(0)
    }

    pub fn clamp(&mut self) {
        self.scroll = self.scroll.clamp(0, self.max_scroll());
        self.hscroll = self.hscroll.clamp(0, (self.content_w - self.body.w).max(0));
    }

    pub fn scroll_by(&mut self, d: i32) {
        self.scroll += d;
        self.clamp();
    }

    /// Rows currently on screen.
    pub fn window(&self) -> std::ops::Range<usize> {
        let a = (self.scroll / self.row_h.max(1)).max(0) as usize;
        let b = ((self.scroll + self.body.h) / self.row_h.max(1) + 1) as usize;
        a.min(self.keys.len())..b.min(self.keys.len())
    }

    pub fn row_rc(&self, i: usize) -> Rc {
        Rc::new(self.body.x, self.body.y + i as i32 * self.row_h - self.scroll, self.body.w, self.row_h)
    }

    pub fn index(&self, key: u64) -> Option<usize> {
        self.keys.iter().position(|k| *k == key)
    }

    pub fn click(&mut self, i: usize, ctrl: bool, shift: bool) {
        let Some(&k) = self.keys.get(i) else { return };
        if shift {
            let a = self.anchor.and_then(|a| self.index(a)).unwrap_or(i);
            if !ctrl {
                self.sel.clear();
            }
            self.sel.extend(&self.keys[a.min(i)..=a.max(i)]);
        } else if ctrl {
            if !self.sel.remove(&k) {
                self.sel.insert(k);
            }
            self.anchor = Some(k);
        } else {
            self.sel.clear();
            self.sel.insert(k);
            self.anchor = Some(k);
        }
        self.cursor = Some(k);
    }

    /// Right-click keeps an existing multi-selection when it lands inside it.
    pub fn context_click(&mut self, i: usize) {
        if self.keys.get(i).is_some_and(|k| !self.sel.contains(k)) {
            self.click(i, false, false);
        }
    }

    pub fn select_all(&mut self) {
        self.sel = self.keys.iter().copied().collect();
    }

    pub fn reveal(&mut self, i: usize) {
        let y = i as i32 * self.row_h;
        if y < self.scroll {
            self.scroll = y;
        } else if y + self.row_h > self.scroll + self.body.h {
            self.scroll = y + self.row_h - self.body.h;
        }
        self.clamp();
    }

    /// Moves the cursor by `d` rows. Ctrl is not needed here; Shift extends the selection.
    pub fn step(&mut self, d: i64, shift: bool) {
        if self.keys.is_empty() {
            return;
        }
        let last = self.keys.len() as i64 - 1;
        let i = match self.cursor.and_then(|c| self.index(c)) {
            Some(i) => (i as i64 + d).clamp(0, last),
            None => {
                if d < 0 && d > i64::MIN / 4 {
                    last
                } else {
                    d.clamp(0, 0)
                }
            }
        } as usize;
        self.click(i, false, shift);
        self.reveal(i);
    }

    pub fn page_rows(&self) -> i64 {
        (self.body.h / self.row_h.max(1) - 1).max(1) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static DEFS: [ColDef; 3] = [col(0, "Name", 200), ncol(1, "CPU", 60), ncol(2, "Mem", 70).off()];

    fn list() -> List {
        let mut l = List::new(&DEFS, 1);
        l.body = Rc::new(0, 0, 300, 100);
        l.row_h = 20;
        l.set_keys((10..30).collect());
        l
    }

    #[test]
    fn selection_follows_keys_not_rows() {
        let mut l = list();
        l.click(3, false, false);
        assert!(l.sel.contains(&13));
        let mut k = l.keys.clone();
        k.reverse();
        l.set_keys(k);
        assert_eq!(l.sel, HashSet::from([13]));
        l.set_keys(vec![1, 2, 3]);
        assert!(l.sel.is_empty(), "a vanished process must not stay selected");
    }

    #[test]
    fn range_and_toggle_selection() {
        let mut l = list();
        l.click(2, false, false);
        l.click(5, false, true);
        assert_eq!(l.sel.len(), 4);
        l.click(3, true, false);
        assert_eq!(l.sel.len(), 3);
        l.context_click(4);
        assert_eq!(l.sel.len(), 3);
        l.context_click(10);
        assert_eq!(l.sel, HashSet::from([20]));
    }

    #[test]
    fn keyboard_and_scrolling_stay_in_range() {
        let mut l = list();
        l.step(1, false);
        assert_eq!(l.cursor, Some(10));
        l.step(1000, false);
        assert_eq!(l.cursor, Some(29));
        assert_eq!(l.scroll, l.max_scroll());
        l.step(-1000, true);
        assert_eq!((l.sel.len(), l.scroll), (20, 0));
        l.scroll_by(-50);
        assert_eq!(l.scroll, 0);
        l.set_keys(vec![]);
        l.step(1, false);
    }

    #[test]
    fn columns_round_trip() {
        let mut l = list();
        l.toggle_col(2);
        assert_eq!(l.cols.iter().map(|c| c.0).collect::<Vec<_>>(), [0, 1, 2]);
        l.toggle_col(0);
        assert_eq!(l.cols.len(), 3);
        l.toggle_col(1);
        let s = l.save();
        let mut m = list();
        m.load(&s);
        assert_eq!(m.cols, l.cols);
        m.load("garbage,9:9,1:abc");
        assert_eq!(m.cols, l.cols, "bad settings are ignored");
    }
}
