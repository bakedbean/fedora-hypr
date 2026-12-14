//! Time-based tweens. Everything that moves is a value eased from `from` to
//! `to` over `dur`; asking for a new target starts from wherever it is now.

use std::time::Instant;

pub fn ease_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

#[derive(Clone, Copy, Debug)]
pub struct Tween {
    from: f64,
    to: f64,
    t0: Instant,
    dur: f64,
}

impl Tween {
    pub fn new(v: f64) -> Tween {
        Tween {
            from: v,
            to: v,
            t0: Instant::now(),
            dur: 0.0,
        }
    }

    fn progress(&self, now: Instant) -> f64 {
        if self.dur <= 0.0 {
            return 1.0;
        }
        (now.saturating_duration_since(self.t0).as_secs_f64() / self.dur).min(1.0)
    }

    pub fn value(&self, now: Instant) -> f64 {
        self.from + (self.to - self.from) * ease_out(self.progress(now))
    }

    /// Head for `to` over `dur` seconds, starting from the current value.
    pub fn set(&mut self, to: f64, dur: f64, now: Instant) {
        if (to - self.to).abs() < 1e-9 {
            return;
        }
        self.from = self.value(now);
        self.to = to;
        self.t0 = now;
        self.dur = dur;
    }

    pub fn done(&self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn tween_runs_and_retargets_smoothly() {
        let t0 = Instant::now();
        let mut t = Tween::new(0.0);
        t.set(1.0, 0.2, t0);
        assert_eq!(t.value(t0), 0.0);
        let mid = t.value(t0 + Duration::from_millis(100));
        assert!(mid > 0.5 && mid < 1.0);
        assert!(t.done(t0 + Duration::from_millis(200)));
        assert_eq!(t.value(t0 + Duration::from_secs(1)), 1.0);
        // retarget halfway: continues from where it is
        t.set(0.0, 0.2, t0 + Duration::from_millis(100));
        assert!((t.value(t0 + Duration::from_millis(100)) - mid).abs() < 1e-9);
    }
}
