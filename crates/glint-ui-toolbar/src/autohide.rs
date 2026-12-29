/// Fades the toolbar out while the pointer is idle.
#[derive(Clone, Debug, Default)]
pub struct AutoHide {
    idle_s: f32,
}

impl AutoHide {
    const DELAY_S: f32 = 2.5;
    const FADE_S: f32 = 0.3;

    /// Starts fully visible.
    pub fn new() -> Self {
        Self::default()
    }

    /// Advance by `dt_s` seconds and return the opacity, 0..=1. Movement or `pinned` restores 1 at once.
    pub fn update(&mut self, pointer_moved: bool, pinned: bool, dt_s: f32) -> f32 {
        if pointer_moved || pinned {
            self.idle_s = 0.0;
        } else if dt_s.is_finite() {
            self.idle_s = (self.idle_s + dt_s.max(0.0)).min(Self::DELAY_S + Self::FADE_S);
        }
        self.opacity()
    }

    /// Opacity as of the last `update`.
    pub fn opacity(&self) -> f32 {
        ((Self::DELAY_S + Self::FADE_S - self.idle_s) / Self::FADE_S).clamp(0.0, 1.0)
    }

    /// Seconds until the opacity next changes: 0 while fading, `None` once hidden. For `request_repaint_after`.
    pub fn repaint_after(&self) -> Option<f32> {
        (self.opacity() > 0.0).then(|| (Self::DELAY_S - self.idle_s).max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_visible_then_fades_then_hides() {
        let mut a = AutoHide::new();
        assert_eq!(a.update(false, false, 0.0), 1.0);
        assert_eq!(a.update(false, false, 2.4), 1.0);
        assert!(a.repaint_after().is_some_and(|s| (s - 0.1).abs() < 1e-4));
        let mid = a.update(false, false, 0.25);
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        assert_eq!(a.repaint_after(), Some(0.0));
        assert_eq!(a.update(false, false, 1.0), 0.0);
        assert_eq!(a.repaint_after(), None);
    }

    #[test]
    fn movement_restores_and_restarts_the_delay() {
        let mut a = AutoHide::new();
        a.update(false, false, 100.0);
        assert_eq!(a.update(true, false, 0.016), 1.0);
        assert_eq!(a.update(false, false, 2.0), 1.0);
        assert_eq!(a.update(false, false, 2.0), 0.0);
    }

    #[test]
    fn pinned_never_fades() {
        let mut a = AutoHide::new();
        for _ in 0..10 {
            assert_eq!(a.update(false, true, 5.0), 1.0);
        }
        assert_eq!(a.update(false, false, 1.0), 1.0);
    }

    #[test]
    fn bad_time_steps_are_ignored() {
        let mut a = AutoHide::new();
        for dt in [f32::NAN, f32::INFINITY, -5.0] {
            assert_eq!(a.update(false, false, dt), 1.0);
        }
    }
}
