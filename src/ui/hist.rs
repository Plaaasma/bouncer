//! Fixed-size history for graphs.
pub const KEEP: usize = 120;
/// Samples across a full-width graph.
pub const SPAN: usize = 60;

#[derive(Clone, Default)]
pub struct Hist(Vec<f32>);

impl Hist {
    pub fn push(&mut self, v: f32) {
        if self.0.len() >= KEEP {
            self.0.drain(..KEEP - SPAN);
        }
        self.0.push(if v.is_finite() { v } else { 0.0 });
    }
    /// Up to one graph's worth, oldest first.
    pub fn recent(&self) -> &[f32] {
        &self.0[self.0.len().saturating_sub(SPAN)..]
    }
    pub fn peak(&self) -> f32 {
        self.recent().iter().copied().fold(0.0, f32::max)
    }
    pub fn last(&self) -> f32 {
        self.0.last().copied().unwrap_or(0.0)
    }
    /// The value `ago` samples back.
    pub fn back(&self, ago: usize) -> Option<f32> {
        self.0.len().checked_sub(ago + 1).map(|i| self.0[i])
    }
}

/// Rounds a peak up to 1, 2 or 5 times a power of ten so the scale doesn't twitch.
pub fn nice_max(v: f32, floor: f32) -> f32 {
    let v = v.max(floor);
    let p = 10f32.powf(v.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * p).find(|m| *m >= v * 0.999).unwrap_or(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_a_bounded_window() {
        let mut h = Hist::default();
        for i in 0..1000 {
            h.push(i as f32);
        }
        assert!(h.0.len() <= KEEP);
        assert_eq!(h.recent().len(), SPAN);
        assert_eq!((h.last(), h.back(0), h.back(5)), (999.0, Some(999.0), Some(994.0)));
        h.push(f32::NAN);
        assert_eq!(h.last(), 0.0);
    }
    #[test]
    fn scales_are_round() {
        assert_eq!(nice_max(3.0, 1.0), 5.0);
        assert_eq!(nice_max(0.0, 100.0), 100.0);
        assert_eq!(nice_max(1200.0, 1.0), 2000.0);
    }
}
