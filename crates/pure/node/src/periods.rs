use core::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Time;

/// Moments that come again and again, such as the beginnings of the months of a contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Periods {
    every: Option<Duration>,
    next: Option<Time>,
}

impl Periods {
    /// The first period ends after `first`, or if absent, after `every`. Without `every`, no other one
    /// follows.
    #[must_use]
    pub fn new(every: Option<Duration>, first: Option<Duration>, now: Time) -> Self {
        let next = first.or(every).map(|first| now.after(first));
        Self { every, next }
    }

    /// How long until the next one begins, if any does.
    #[must_use]
    pub fn until_next(&self, now: Time) -> Option<Duration> {
        self.next.map(|next| next.since(now))
    }

    /// Whether another one has begun since the last call. If several have, for example while a node was
    /// off, that is one time.
    pub fn has_begun(&mut self, now: Time) -> bool {
        let Some(due) = self.next.filter(|&due| due <= now) else {
            return false;
        };
        let nanos = |time: Duration| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        let every = self.every.map(nanos).filter(|&every| every > 0);
        self.next = every.map(|every| {
            let into_period = nanos(now.since(due)) % every;
            now.after(Duration::from_nanos(every - into_period))
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    #[test]
    fn they_follow_each_other() {
        let mut periods = Periods::new(Some(seconds(10)), Some(seconds(3)), Time::ZERO);
        assert!(!periods.has_begun(Time::from_nanos(2_999_999_999)));
        assert_eq!(periods.until_next(Time::ZERO), Some(seconds(3)));
        assert!(periods.has_begun(Time::ZERO.after(seconds(3))));
        assert!(!periods.has_begun(Time::ZERO.after(seconds(12))));
        // Two have begun, and the third one keeps its time.
        let late = Time::ZERO.after(seconds(25));
        assert!(periods.has_begun(late));
        assert!(!periods.has_begun(late));
        assert_eq!(periods.until_next(late), Some(seconds(8)));
    }

    #[test]
    fn there_may_be_one_or_none() {
        let mut one = Periods::new(None, Some(seconds(3)), Time::ZERO);
        assert!(one.has_begun(Time::ZERO.after(seconds(4))));
        assert_eq!(one.until_next(Time::ZERO), None);
        let mut none = Periods::new(None, None, Time::ZERO);
        assert!(!none.has_begun(Time::MAX));
        let start = Time::ZERO.after(seconds(5));
        let usual = Periods::new(Some(seconds(10)), None, start);
        assert_eq!(usual.until_next(start), Some(seconds(10)));
    }
}
