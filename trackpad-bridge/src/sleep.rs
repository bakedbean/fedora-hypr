//! Notices that the computer slept: the wall clock moves on, the monotonic one doesn't.

use std::time::Duration;

const SLACK: Duration = Duration::from_secs(5);

pub struct SleepWatch {
    wall: Duration,
    uptime: Duration,
}

impl SleepWatch {
    pub fn new(wall: Duration, uptime: Duration) -> Self {
        Self { wall, uptime }
    }

    /// Whether it slept since the last call. Compares one interval at a time, so clock drift
    /// never adds up to a sleep and a clock set back hides at most one.
    pub fn slept(&mut self, wall: Duration, uptime: Duration) -> bool {
        let passed = wall.saturating_sub(self.wall);
        let awake = uptime.saturating_sub(self.uptime);
        *self = Self::new(wall, uptime);
        passed > awake + SLACK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn notices_sleep() {
        let mut watch = SleepWatch::new(100 * S, 10 * S);
        assert!(!watch.slept(102 * S, 12 * S));
        assert!(watch.slept(164 * S, 14 * S));
        assert!(!watch.slept(166 * S, 16 * S));
    }

    #[test]
    fn slow_clock_drift_is_not_sleep() {
        let mut watch = SleepWatch::new(Duration::ZERO, Duration::ZERO);
        for i in 1..1000 {
            assert!(!watch.slept(i * (2 * S + S / 100), i * 2 * S));
        }
    }

    #[test]
    fn clock_set_back_does_not_hide_the_next_sleep() {
        let mut watch = SleepWatch::new(5000 * S, 10 * S);
        assert!(!watch.slept(1400 * S, 12 * S));
        assert!(watch.slept(1462 * S, 14 * S));
    }
}
