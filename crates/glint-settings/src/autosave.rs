use crate::save_to;
use glint_core::{Result, Settings};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_secs(1);

/// Debounced saver, so dragging a slider does not hammer the disk.
#[derive(Debug)]
pub struct Autosave {
    path: PathBuf,
    dirty_since: Option<Instant>,
}

impl Autosave {
    /// A clean autosaver writing to `path`.
    pub fn new(path: PathBuf) -> Self {
        Self { path, dirty_since: None }
    }

    /// Note a change, restarting the delay.
    pub fn mark_dirty(&mut self) {
        self.dirty_since = Some(Instant::now());
    }

    /// True while a change is waiting to be written.
    pub fn is_dirty(&self) -> bool {
        self.dirty_since.is_some()
    }

    /// Save once the settings have been unchanged for 1 s; true if it wrote. A failed save is retried 1 s later.
    pub fn tick(&mut self, settings: &Settings, now: Instant) -> Result<bool> {
        match self.dirty_since {
            Some(since) if now.saturating_duration_since(since) >= DELAY => {
                self.dirty_since = Some(now);
                self.flush(settings)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Save now if anything is waiting; call on exit.
    pub fn flush(&mut self, settings: &Settings) -> Result<()> {
        if self.is_dirty() {
            save_to(settings, &self.path)?;
            self.dirty_since = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load_from, testutil::TempDir};
    use std::fs;

    #[test]
    fn tick_waits_for_a_quiet_second() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        let s = Settings { show_info: true, ..Settings::default() };
        let mut auto = Autosave::new(path.clone());
        assert!(!auto.tick(&s, Instant::now() + DELAY * 10).unwrap());

        let before = Instant::now();
        auto.mark_dirty();
        let after = Instant::now();
        assert!(!auto.tick(&s, before + Duration::from_millis(999)).unwrap());
        assert!(!path.exists());
        assert!(auto.tick(&s, after + DELAY).unwrap());
        assert_eq!(load_from(&path), s);
        assert!(!auto.tick(&s, after + DELAY * 5).unwrap());
    }

    #[test]
    fn marking_again_restarts_the_delay() {
        let dir = TempDir::new();
        let mut auto = Autosave::new(dir.path().join("settings.json"));
        auto.mark_dirty();
        let first = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        auto.mark_dirty();
        assert!(!auto.tick(&Settings::default(), first + DELAY).unwrap());
        assert!(auto.tick(&Settings::default(), Instant::now() + DELAY).unwrap());
    }

    #[test]
    fn flush_writes_only_when_dirty() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        let mut auto = Autosave::new(path.clone());
        auto.flush(&Settings::default()).unwrap();
        assert!(!path.exists());
        auto.mark_dirty();
        auto.flush(&Settings::default()).unwrap();
        assert!(path.exists());
        assert!(!auto.is_dirty());
    }

    #[test]
    fn failed_save_stays_dirty_and_backs_off() {
        let dir = TempDir::new();
        let blocker = dir.path().join("not_a_dir");
        fs::write(&blocker, b"").unwrap();
        let path = blocker.join("settings.json");
        let mut auto = Autosave::new(path.clone());
        auto.mark_dirty();
        let t = Instant::now() + DELAY;
        assert!(auto.tick(&Settings::default(), t).is_err());
        assert!(!auto.tick(&Settings::default(), t + DELAY / 2).unwrap());
        fs::remove_file(&blocker).unwrap();
        assert!(auto.tick(&Settings::default(), t + DELAY).unwrap());
        assert!(path.exists());
    }
}
