//! Slideshow controller and crossfade timing. Pure logic: the app passes in the elapsed time.

const MIN_INTERVAL_S: f32 = 0.5;
const MAX_INTERVAL_S: f32 = 3600.0;
const DEFAULT_INTERVAL_S: f32 = 4.0;

/// Decides which image a slideshow shows next, and when.
#[derive(Clone, Debug)]
pub struct Slideshow {
    interval_s: f32,
    shuffle: bool,
    looping: bool,
    running: bool,
    paused: bool,
    elapsed_s: f32,
    len: usize,
    current: usize,
    /// Shuffle only: images still to come this cycle, next one last.
    queue: Vec<usize>,
    /// Shuffle only: the following cycle, drawn as soon as `queue` runs dry so `peek_next` can see it.
    next_cycle: Vec<usize>,
    rng: SplitMix64,
}

impl Slideshow {
    /// A stopped slideshow. The interval is clamped to 0.5..=3600 seconds.
    pub fn new(interval_s: f32, shuffle: bool, looping: bool) -> Self {
        Self {
            interval_s: clamp_interval(interval_s),
            shuffle,
            looping,
            running: false,
            paused: false,
            elapsed_s: 0.0,
            len: 0,
            current: 0,
            queue: Vec::new(),
            next_cycle: Vec::new(),
            rng: SplitMix64(0),
        }
    }

    /// Change the options, also mid-run. Cheap when nothing changed.
    pub fn configure(&mut self, interval_s: f32, shuffle: bool, looping: bool) {
        self.interval_s = clamp_interval(interval_s);
        self.elapsed_s = self.elapsed_s.min(self.interval_s);
        self.looping = looping;
        if self.shuffle != shuffle {
            self.shuffle = shuffle;
            if self.running {
                self.begin_cycle();
            }
        }
    }

    /// Run over `len` images, starting from `current` already on screen. Does nothing but stop when `len` is 0.
    pub fn start(&mut self, len: usize, current: usize) {
        self.stop();
        if len == 0 {
            return;
        }
        self.running = true;
        self.len = len;
        self.current = current.min(len - 1);
        self.rng = SplitMix64((self.current as u64).rotate_left(32) ^ len as u64);
        self.begin_cycle();
    }

    /// End the slideshow.
    pub fn stop(&mut self) {
        self.running = false;
        self.paused = false;
        self.elapsed_s = 0.0;
        self.queue.clear();
        self.next_cycle.clear();
    }

    /// True from `start` until `stop` or the end of the list, including while paused.
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// True when running with the timer frozen.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Freeze or resume the timer. Ignored when stopped.
    pub fn toggle_pause(&mut self) {
        self.paused = self.running && !self.paused;
    }

    /// Advance the timer. Returns the index to show once the interval has elapsed and `ready` is true;
    /// stops at the end of the list when not looping.
    pub fn tick(&mut self, dt_s: f32, ready: bool) -> Option<usize> {
        if !self.running || self.paused {
            return None;
        }
        self.elapsed_s = (self.elapsed_s + dt_s.max(0.0)).min(self.interval_s);
        if self.elapsed_s < self.interval_s {
            return None;
        }
        let Some(next) = self.peek_next() else {
            if !self.looping {
                self.stop();
            }
            return None;
        };
        if !ready {
            return None;
        }
        if self.shuffle {
            if self.queue.is_empty() {
                std::mem::swap(&mut self.queue, &mut self.next_cycle);
            }
            self.queue.pop();
        }
        self.current = next;
        self.elapsed_s = 0.0;
        self.prepare_next_cycle();
        Some(next)
    }

    /// The index `tick` will return next, so it can be preloaded.
    pub fn peek_next(&self) -> Option<usize> {
        if !self.running || self.len <= 1 {
            None
        } else if self.shuffle {
            self.queue.last().or(self.next_cycle.last().filter(|_| self.looping)).copied()
        } else if self.current + 1 < self.len {
            Some(self.current + 1)
        } else {
            self.looping.then_some(0)
        }
    }

    /// The user moved to `index`: continue from there with a fresh interval.
    pub fn manual_nav(&mut self, index: usize) {
        if !self.running {
            return;
        }
        self.current = index.min(self.len.saturating_sub(1));
        self.elapsed_s = 0.0;
        self.drop_current_from_queue();
    }

    /// The folder now holds `len` images. A shuffle keeps track of what was already shown.
    pub fn set_len(&mut self, len: usize) {
        if !self.running || len == self.len {
            return;
        }
        if len == 0 {
            self.stop();
            return;
        }
        let old = std::mem::replace(&mut self.len, len);
        self.current = self.current.min(len - 1);
        if self.shuffle {
            if len > old {
                self.queue.extend(old..len);
                self.rng.shuffle(&mut self.queue);
            } else {
                self.queue.retain(|&i| i < len);
            }
            self.next_cycle.clear();
            self.drop_current_from_queue();
        }
    }

    /// Fraction of the current interval that has passed, 0..=1.
    pub fn progress(&self) -> f32 {
        (self.elapsed_s / self.interval_s).clamp(0.0, 1.0)
    }

    /// Seconds until the next `tick` can matter, for scheduling a repaint. Always finite; a full interval
    /// when nothing is pending (stopped, paused, or a single looping image).
    pub fn time_to_next_s(&self) -> f32 {
        let idle = !self.running || self.paused || (self.looping && self.len <= 1);
        if idle {
            self.interval_s
        } else {
            (self.interval_s - self.elapsed_s).max(0.0)
        }
    }

    fn begin_cycle(&mut self) {
        self.queue.clear();
        self.next_cycle.clear();
        if self.shuffle {
            let current = self.current;
            self.queue.extend((0..self.len).filter(|&i| i != current));
            self.rng.shuffle(&mut self.queue);
            self.prepare_next_cycle();
        }
    }

    fn drop_current_from_queue(&mut self) {
        if let Some(at) = self.queue.iter().position(|&i| i == self.current) {
            self.queue.remove(at);
        }
        self.prepare_next_cycle();
    }

    /// Once the queue is empty, make sure a following cycle exists that does not open with the current image.
    fn prepare_next_cycle(&mut self) {
        if !self.shuffle || self.len <= 1 || !self.queue.is_empty() {
            return;
        }
        if self.next_cycle.is_empty() {
            self.next_cycle.extend(0..self.len);
            self.rng.shuffle(&mut self.next_cycle);
        }
        let last = self.next_cycle.len() - 1;
        if last > 0 && self.next_cycle[last] == self.current {
            let other = self.rng.below(last);
            self.next_cycle.swap(last, other);
        }
    }
}

fn clamp_interval(s: f32) -> f32 {
    if s.is_nan() {
        DEFAULT_INTERVAL_S
    } else {
        s.clamp(MIN_INTERVAL_S, MAX_INTERVAL_S)
    }
}

#[derive(Clone, Debug)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n`; 0 when `n` is 0.
    fn below(&mut self, n: usize) -> usize {
        ((u128::from(self.next()) * n as u128) >> 64) as usize
    }

    fn shuffle(&mut self, items: &mut [usize]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

/// Timing for fading the incoming image over the outgoing one.
#[derive(Clone, Debug)]
pub struct Crossfade {
    duration_s: f32,
    elapsed_s: f32,
    active: bool,
}

impl Crossfade {
    /// An idle crossfade. A zero, negative or non-finite duration disables fading.
    pub fn new(duration_s: f32) -> Self {
        let duration_s = if duration_s.is_finite() { duration_s.max(0.0) } else { 0.0 };
        Self { duration_s, elapsed_s: 0.0, active: false }
    }

    /// Begin fading from alpha 0.
    pub fn start(&mut self) {
        self.elapsed_s = 0.0;
        self.active = self.duration_s > 0.0;
    }

    /// Advance and return the smoothstep-eased alpha of the incoming image; 1.0 when idle.
    pub fn tick(&mut self, dt_s: f32) -> f32 {
        if !self.active {
            return 1.0;
        }
        self.elapsed_s += dt_s.max(0.0);
        if self.elapsed_s >= self.duration_s {
            self.active = false;
            return 1.0;
        }
        let t = self.elapsed_s / self.duration_s;
        t * t * (3.0 - 2.0 * t)
    }

    /// True while a fade is in progress.
    pub fn is_active(&self) -> bool {
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(shuffle: bool, looping: bool, len: usize, current: usize) -> Slideshow {
        let mut s = Slideshow::new(1.0, shuffle, looping);
        s.start(len, current);
        s
    }

    /// Advance one full interval, checking that `peek_next` told the truth.
    fn step(s: &mut Slideshow) -> Option<usize> {
        let peeked = s.peek_next();
        let got = s.tick(1.0, true);
        assert_eq!(got, peeked);
        got
    }

    fn sorted(mut v: Vec<usize>) -> Vec<usize> {
        v.sort_unstable();
        v
    }

    #[test]
    fn sequential_stops_at_end() {
        let mut s = running(false, false, 3, 0);
        assert_eq!(step(&mut s), Some(1));
        assert_eq!(step(&mut s), Some(2));
        assert!(s.is_running());
        assert_eq!(s.tick(0.5, true), None);
        assert!(s.is_running(), "last image gets its full interval");
        assert_eq!(s.tick(0.5, false), None);
        assert!(!s.is_running());
    }

    #[test]
    fn sequential_wraps_when_looping() {
        let mut s = running(false, true, 3, 1);
        let got: Vec<_> = (0..5).filter_map(|_| step(&mut s)).collect();
        assert_eq!(got, [2, 0, 1, 2, 0]);
    }

    #[test]
    fn waits_for_ready() {
        let mut s = running(false, true, 3, 0);
        assert_eq!(s.tick(5.0, false), None);
        assert_eq!(s.progress(), 1.0);
        assert_eq!(s.time_to_next_s(), 0.0);
        assert_eq!(s.tick(0.0, true), Some(1));
        assert_eq!(s.progress(), 0.0);
        assert_eq!(s.tick(0.5, true), None, "overshoot must not carry over");
    }

    #[test]
    fn shuffle_covers_every_cycle_without_immediate_repeat() {
        for len in 2..12 {
            for start in 0..len {
                let mut s = running(true, true, len, start);
                let mut shown = vec![start];
                while shown.len() < len * 20 {
                    shown.push(step(&mut s).unwrap());
                }
                assert!(shown.windows(2).all(|w| w[0] != w[1]));
                for cycle in shown.chunks(len) {
                    assert_eq!(sorted(cycle.to_vec()), (0..len).collect::<Vec<_>>());
                }
            }
        }
    }

    #[test]
    fn shuffle_shuffles_and_stops_when_not_looping() {
        let mut s = running(true, false, 50, 7);
        let mut shown = vec![7];
        while let Some(i) = step(&mut s) {
            shown.push(i);
        }
        assert!(!s.is_running());
        assert!(shown.windows(2).filter(|w| w[0] + 1 == w[1]).count() < 10);
        assert_eq!(sorted(shown), (0..50).collect::<Vec<_>>());
    }

    #[test]
    fn shuffle_manual_nav_keeps_cycle_complete() {
        let mut s = running(true, false, 10, 0);
        let mut shown = vec![0, step(&mut s).unwrap()];
        let ahead = (0..10).find(|i| !shown.contains(i) && Some(*i) != s.peek_next()).unwrap();
        s.manual_nav(ahead);
        shown.push(ahead);
        s.manual_nav(0);
        while let Some(i) = step(&mut s) {
            shown.push(i);
        }
        assert_eq!(sorted(shown), (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn shuffle_manual_nav_at_cycle_end_never_repeats() {
        for target in 0..5 {
            let mut s = running(true, true, 5, 0);
            for _ in 0..4 {
                step(&mut s);
            }
            s.manual_nav(target);
            assert_ne!(step(&mut s), Some(target));
        }
    }

    #[test]
    fn pause_freezes_timer() {
        let mut s = running(false, true, 3, 0);
        s.tick(0.5, true);
        s.toggle_pause();
        assert!(s.is_paused() && s.is_running());
        assert_eq!(s.tick(10.0, true), None);
        assert_eq!(s.progress(), 0.5);
        s.toggle_pause();
        assert_eq!(s.tick(0.5, true), Some(1));

        s.stop();
        s.toggle_pause();
        assert!(!s.is_paused());
    }

    #[test]
    fn manual_nav_restarts_timer() {
        let mut s = running(false, true, 10, 0);
        s.tick(0.75, true);
        assert_eq!(s.time_to_next_s(), 0.25);
        s.manual_nav(6);
        assert_eq!(s.progress(), 0.0);
        assert_eq!(s.tick(0.75, true), None);
        assert_eq!(s.tick(0.25, true), Some(7));
        s.manual_nav(999);
        assert_eq!(s.peek_next(), Some(0));
    }

    #[test]
    fn tiny_lists_never_advance() {
        for shuffle in [false, true] {
            let mut s = running(shuffle, true, 1, 0);
            assert_eq!(s.tick(100.0, true), None);
            assert!(s.is_running());
            assert!(s.time_to_next_s() > 0.0);

            let mut s = running(shuffle, true, 0, 3);
            assert!(!s.is_running());
            assert_eq!(s.tick(100.0, true), None);
            s.manual_nav(2);
            assert_eq!(s.peek_next(), None);
        }
    }

    #[test]
    fn set_len_keeps_indices_valid() {
        let mut s = running(false, true, 10, 9);
        s.set_len(4);
        assert_eq!(s.peek_next(), Some(0));

        let mut s = running(true, true, 10, 9);
        s.set_len(4);
        assert!((0..40).all(|_| step(&mut s).unwrap() < 4));
        s.set_len(1);
        assert_eq!(step(&mut s), None);
        s.set_len(6);
        let mut seen: Vec<_> = (0..12).filter_map(|_| step(&mut s)).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen, (0..6).collect::<Vec<_>>());
        s.set_len(0);
        assert!(!s.is_running());
    }

    #[test]
    fn configure_mid_run() {
        let mut s = running(false, false, 5, 4);
        assert_eq!(s.peek_next(), None);
        s.configure(1.0, true, false);
        let shown: Vec<_> = std::iter::from_fn(|| step(&mut s)).collect();
        assert_eq!(sorted(shown), [0, 1, 2, 3]);
    }

    #[test]
    fn interval_is_clamped() {
        for (given, want) in [(0.0, 0.5), (-3.0, 0.5), (1e9, 3600.0), (f32::INFINITY, 3600.0), (f32::NAN, 4.0)] {
            assert_eq!(Slideshow::new(given, false, true).time_to_next_s(), want);
        }
        let mut s = running(false, true, 3, 0);
        assert_eq!(s.tick(f32::NAN, true), None);
        assert_eq!(s.tick(-1.0, true), None);
        assert_eq!(s.progress(), 0.0);
    }

    #[test]
    fn crossfade_eases_from_zero_to_one() {
        let mut c = Crossfade::new(1.0);
        assert!(!c.is_active());
        assert_eq!(c.tick(0.1), 1.0);
        c.start();
        assert_eq!(c.tick(0.0), 0.0);
        let mut last = 0.0;
        for i in 1..=8 {
            let a = c.tick(0.125);
            assert!(a > last && a <= 1.0);
            if i == 4 {
                assert_eq!(a, 0.5);
            }
            last = a;
        }
        assert_eq!(last, 1.0);
        assert!(!c.is_active());
    }

    #[test]
    fn crossfade_without_duration_is_instant() {
        for d in [0.0, -1.0, f32::NAN] {
            let mut c = Crossfade::new(d);
            c.start();
            assert!(!c.is_active());
            assert_eq!(c.tick(0.0), 1.0);
        }
    }
}
