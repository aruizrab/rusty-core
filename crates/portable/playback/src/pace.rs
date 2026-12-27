//! Keeps a run at the speed of a clock that somebody else reads.

use std::time::Duration;

use rusty_core_node::Time;

/// How many seconds of a run pass in one second. Above zero, and finite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speed(f64);

impl Speed {
    /// As fast as real time.
    pub const REAL_TIME: Self = Self(1.0);

    /// `None` if a run cannot have this speed.
    #[must_use]
    pub fn new(speed: f64) -> Option<Self> {
        (speed.is_finite() && speed > 0.0).then_some(Self(speed))
    }

    /// Seconds of the run in one second.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }
}

/// Says up to when a run should have played.
///
/// Start another one after each pause and to change the speed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    from: Time,
    speed: Speed,
}

impl Pace {
    /// The run is at `from` and starts to play now.
    #[must_use]
    pub const fn new(from: Time, speed: Speed) -> Self {
        Self { from, speed }
    }

    /// Where the run should be, this long after it started to play.
    #[must_use]
    pub fn due(&self, elapsed: Duration) -> Time {
        self.from
            .after(duration(elapsed.as_secs_f64() * self.speed.0))
    }

    /// How long after it started to play the run should be at `time`.
    #[must_use]
    pub fn until(&self, time: Time) -> Duration {
        duration(time.since(self.from).as_secs_f64() / self.speed.0)
    }
}

/// The longest duration if there is none of so many seconds.
fn duration(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_speed_is_positive_and_finite() {
        for wrong in [0.0, -0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(Speed::new(wrong), None, "{wrong}");
        }
        assert_eq!(Speed::new(1.0), Some(Speed::REAL_TIME));
    }

    #[test]
    fn follows_the_clock_at_its_speed() {
        let from = Time::ZERO.after(5 * SECOND);
        for (speed, after_a_second) in [
            (1.0, SECOND),
            (4.0, 4 * SECOND),
            (0.25, Duration::from_millis(250)),
        ] {
            let pace = Pace::new(from, Speed::new(speed).unwrap());
            assert_eq!(pace.due(Duration::ZERO), from);
            let due = pace.due(SECOND);
            assert_eq!(due, from.after(after_a_second));
            assert_eq!(pace.until(due), SECOND);
            assert_eq!(pace.until(Time::ZERO), Duration::ZERO, "it is past that");
        }
    }

    #[test]
    fn extreme_speeds_do_not_overflow() {
        let fast = Pace::new(Time::ZERO, Speed::new(f64::MAX).unwrap());
        assert_eq!(fast.due(SECOND), Time::MAX);
        let slow = Pace::new(Time::ZERO, Speed::new(f64::MIN_POSITIVE).unwrap());
        assert_eq!(slow.due(SECOND), Time::ZERO);
        assert_eq!(slow.until(Time::MAX), Duration::MAX);
        let slowest = Pace::new(Time::ZERO, Speed::new(5e-324).unwrap());
        assert_eq!(slowest.until(Time::ZERO), Duration::ZERO, "it is there");
        assert_eq!(slowest.until(Time::from_nanos(1)), Duration::MAX);
    }
}
