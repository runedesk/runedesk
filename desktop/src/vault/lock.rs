//! When saved secrets may be read.

use std::time::{Duration, Instant};

/// Proof of who is at the keyboard. Only the operating system's prompt and a
/// passkey create one outside tests.
#[derive(Debug)]
pub struct Verified(());

impl Verified {
    /// Call only after a successful operating-system prompt.
    pub(crate) fn by_os() -> Self {
        Self(())
    }

    /// Call only after checking what the passkey signed.
    pub(super) fn by_passkey() -> Self {
        Self(())
    }
}

/// Whether RuneDesk is locked, as the window sees it. The library thread keeps its
/// own copy and refuses secrets while it is. Time is passed in so tests control it.
#[derive(Debug)]
pub struct Lock {
    locked: bool,
    last_input: Instant,
    timeout: Option<Duration>,
}

impl Lock {
    pub fn new(auto_lock_minutes: u32, now: Instant) -> Self {
        let mut lock = Self { locked: false, last_input: now, timeout: None };
        lock.set_timeout(auto_lock_minutes);
        lock
    }

    /// Applies at once, measured from the last input. Zero turns it off.
    pub fn set_timeout(&mut self, minutes: u32) {
        self.timeout = (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60));
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn lock(&mut self) {
        self.locked = true;
    }

    pub fn unlock(&mut self, _: &Verified, now: Instant) {
        self.locked = false;
        self.last_input = now;
    }

    /// Opens it without proof, once every secret it kept is gone.
    pub fn start_over(&mut self, now: Instant) {
        self.locked = false;
        self.last_input = now;
    }

    /// Key presses and pointer movement only. Traffic and repaints do not count.
    pub fn note_input(&mut self, now: Instant) {
        if !self.locked {
            self.last_input = now;
        }
    }

    /// When the lock is due, so the caller can wake up for it.
    pub fn deadline(&self) -> Option<Instant> {
        if self.locked { None } else { Some(self.last_input + self.timeout?) }
    }

    /// Locks if the deadline has passed. Returns whether it locked just now.
    pub fn poll(&mut self, now: Instant) -> bool {
        let due = self.deadline().is_some_and(|deadline| now >= deadline);
        if due {
            self.lock();
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn locks_after_inactivity_and_input_postpones_it() {
        let start = Instant::now();
        let mut lock = Lock::new(15, start);
        assert!(!lock.poll(start + 14 * MINUTE));
        lock.note_input(start + 14 * MINUTE);
        assert!(!lock.poll(start + 28 * MINUTE));
        assert!(lock.poll(start + 29 * MINUTE));
        assert!(lock.is_locked());
        assert!(!lock.poll(start + 60 * MINUTE), "locks once");
    }

    #[test]
    fn zero_disables_it_and_changes_apply_from_the_last_input() {
        let start = Instant::now();
        let mut lock = Lock::new(0, start);
        assert_eq!(lock.deadline(), None);
        assert!(!lock.poll(start + 600 * MINUTE));
        lock.set_timeout(5);
        assert!(lock.poll(start + 600 * MINUTE));
    }

    #[test]
    fn input_does_not_unlock() {
        let start = Instant::now();
        let mut lock = Lock::new(1, start);
        lock.lock();
        lock.note_input(start + MINUTE);
        assert!(lock.is_locked());
        lock.unlock(&Verified::by_os(), start + 2 * MINUTE);
        assert_eq!(lock.deadline(), Some(start + 3 * MINUTE));
    }
}
