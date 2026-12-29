use crate::Animation;

/// Playback clock for an [`Animation`]; holds timing only, never pixels.
#[derive(Clone, Debug)]
pub struct Player {
    /// End time of each frame within one play, in ms.
    ends: Vec<f64>,
    index: usize,
    /// Position within the current play, in ms.
    pos: f64,
    plays_done: u32,
    loop_count: Option<u32>,
    playing: bool,
}

impl Player {
    /// Copies the delays of `anim` and starts playing at frame 0.
    pub fn new(anim: &Animation) -> Self {
        let ends: Vec<f64> = anim
            .frames
            .iter()
            .scan(0.0, |end, f| {
                *end += f64::from(f.delay_ms.max(1));
                Some(*end)
            })
            .collect();
        let playing = ends.len() > 1;
        Self { ends, index: 0, pos: 0.0, plays_done: 0, loop_count: anim.loop_count, playing }
    }

    /// Moves the clock on by `dt_ms`, skipping frames if needed; true if the visible frame changed.
    pub fn advance(&mut self, dt_ms: f64) -> bool {
        let total = self.ends.last().copied().unwrap_or(0.0);
        if !self.playing || total <= 0.0 || !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        let before = self.index;
        self.pos += dt_ms;
        if self.pos >= total {
            self.plays_done = self.plays_done.saturating_add((self.pos / total) as u32);
            self.pos %= total;
            if self.is_finished() {
                self.playing = false;
                self.seek(self.ends.len() - 1);
                return self.index != before;
            }
        }
        self.index = self.ends.partition_point(|&end| end <= self.pos).min(self.ends.len() - 1);
        self.index != before
    }

    /// Index of the visible frame.
    pub fn frame_index(&self) -> usize {
        self.index
    }

    /// Milliseconds until the next frame is due; infinite when paused or finished.
    pub fn time_until_next_ms(&self) -> f64 {
        match self.ends.get(self.index) {
            Some(end) if self.playing => (end - self.pos).max(0.0),
            _ => f64::INFINITY,
        }
    }

    /// False when paused, finished, or there is nothing to animate.
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Pauses or resumes. Resuming a finished animation replays it from frame 0.
    pub fn set_playing(&mut self, playing: bool) {
        if playing && self.is_finished() {
            self.restart();
        } else {
            self.playing = playing && self.ends.len() > 1;
        }
    }

    /// Moves by `delta` frames, wrapping around, and pauses.
    pub fn step(&mut self, delta: i32) {
        self.playing = false;
        if self.is_finished() {
            self.plays_done = 0;
        }
        if !self.ends.is_empty() {
            let len = self.ends.len() as i64;
            self.seek((self.index as i64 + i64::from(delta)).rem_euclid(len) as usize);
        }
    }

    /// Plays from frame 0 with a fresh loop count.
    pub fn restart(&mut self) {
        self.plays_done = 0;
        self.seek(0);
        self.playing = self.ends.len() > 1;
    }

    fn is_finished(&self) -> bool {
        self.loop_count.is_some_and(|n| self.plays_done >= n.max(1))
    }

    fn seek(&mut self, index: usize) {
        self.index = index;
        self.pos = index.checked_sub(1).and_then(|i| self.ends.get(i)).copied().unwrap_or(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Frame;
    use glint_core::ImageData;

    /// Frames last 100, 50 and 200 ms: 350 ms per play.
    fn player(loop_count: Option<u32>) -> Player {
        with_delays(&[100, 50, 200], loop_count)
    }

    fn with_delays(delays: &[u32], loop_count: Option<u32>) -> Player {
        let frames = delays.iter().map(|&delay_ms| Frame { image: ImageData::new(1, 1), delay_ms }).collect();
        Player::new(&Animation { width: 1, height: 1, frames, loop_count })
    }

    #[test]
    fn advances_on_time() {
        let mut p = player(None);
        assert!(p.is_playing());
        assert_eq!((p.frame_index(), p.time_until_next_ms()), (0, 100.0));
        assert!(!p.advance(99.0));
        assert_eq!(p.time_until_next_ms(), 1.0);
        assert!(p.advance(1.0));
        assert_eq!((p.frame_index(), p.time_until_next_ms()), (1, 50.0));
        assert!(p.advance(60.0));
        assert_eq!((p.frame_index(), p.time_until_next_ms()), (2, 190.0));
        assert!(p.advance(190.0));
        assert_eq!(p.frame_index(), 0);
    }

    #[test]
    fn large_dt_skips_frames_and_plays() {
        let mut p = player(None);
        assert!(p.advance(350.0 * 1e9 + 120.0));
        assert_eq!((p.frame_index(), p.time_until_next_ms()), (1, 30.0));
        assert!(!p.advance(350.0));
        assert!(p.is_playing());
    }

    #[test]
    fn stops_on_last_frame_when_loops_run_out() {
        let mut p = player(Some(2));
        p.advance(350.0);
        assert_eq!((p.frame_index(), p.is_playing()), (0, true));
        assert!(p.advance(10_000.0));
        assert_eq!((p.frame_index(), p.is_playing()), (2, false));
        assert_eq!(p.time_until_next_ms(), f64::INFINITY);
        assert!(!p.advance(1000.0));

        let mut p = player(Some(1));
        p.advance(200.0);
        assert!(!p.advance(200.0));
        assert_eq!((p.frame_index(), p.is_playing()), (2, false));
    }

    #[test]
    fn resuming_after_the_end_replays() {
        let mut p = player(Some(1));
        p.advance(1000.0);
        p.set_playing(true);
        assert_eq!((p.frame_index(), p.is_playing(), p.time_until_next_ms()), (0, true, 100.0));
        p.advance(1000.0);
        assert!(!p.is_playing());
    }

    #[test]
    fn step_wraps_and_pauses() {
        let mut p = player(None);
        p.step(-1);
        assert_eq!((p.frame_index(), p.is_playing()), (2, false));
        assert_eq!(p.time_until_next_ms(), f64::INFINITY);
        p.step(2);
        assert_eq!(p.frame_index(), 1);
        p.step(i32::MIN);
        p.step(i32::MAX);
        assert_eq!(p.frame_index(), 0);
        p.step(1);
        p.set_playing(true);
        assert_eq!(p.time_until_next_ms(), 50.0);
    }

    #[test]
    fn stepping_after_the_end_then_resuming_continues_from_there() {
        let mut p = player(Some(1));
        p.advance(1000.0);
        p.step(-1);
        p.set_playing(true);
        assert_eq!((p.frame_index(), p.time_until_next_ms()), (1, 50.0));
    }

    #[test]
    fn pause_keeps_position() {
        let mut p = player(None);
        p.advance(30.0);
        p.set_playing(false);
        assert!(!p.advance(500.0));
        assert_eq!(p.time_until_next_ms(), f64::INFINITY);
        p.set_playing(true);
        assert_eq!(p.time_until_next_ms(), 70.0);
        p.advance(100.0);
        p.restart();
        assert_eq!((p.frame_index(), p.time_until_next_ms()), (0, 100.0));
    }

    #[test]
    fn degenerate_input() {
        for delays in [&[][..], &[100]] {
            let mut p = with_delays(delays, None);
            p.set_playing(true);
            assert!(!p.advance(1000.0));
            p.step(3);
            p.restart();
            assert_eq!((p.frame_index(), p.is_playing()), (0, false));
            assert_eq!(p.time_until_next_ms(), f64::INFINITY);
        }
        let mut p = with_delays(&[0, 0], Some(0));
        assert!(!p.advance(f64::NAN) && !p.advance(f64::INFINITY) && !p.advance(-5.0));
        assert!(p.advance(1.0));
        p.advance(1.0);
        assert!(!p.is_playing());
    }
}
