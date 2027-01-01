//! Overload control (TS 29.500 §6.4.3 and TS 29.244 §6.2.4).

use core::time::Duration;

use rusty_core_node::{NodeId, Time};
use rusty_core_types::collections::BTreeMap;
use serde::{Deserialize, Serialize};

/// How many percent less others should ask for, one after the other while a function has too much to do. Each time, half
/// as much can come as before, as far as whole numbers allow it. Our choice.
pub const REDUCTIONS: [u8; 6] = [50, 75, 88, 94, 97, 99];

/// How long a function waits before it asks others for less or more, unless its configuration names another value. Our
/// choice.
pub const TELL_OTHERS: Duration = Duration::from_secs(1);

/// How long others believe it if they hear nothing new, or twice the time between two steps if that is longer. Our choice: much longer than [`TELL_OTHERS`], and short enough
/// that nobody holds back for long if the function has recovered but nobody asks it any more.
pub const VALIDITY: Duration = Duration::from_secs(10);

/// What a function with too much to do adds to its answers (TS 29.500 §6.4.3.4). It is about all that the function
/// offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverloadControl {
    /// When the function changed it. Newer information replaces older.
    pub timestamp: Time,
    /// How many percent of the requests others should hold back. 0 says that it is over.
    pub reduction: u8,
    /// How long that holds, from when it arrives.
    pub validity: Duration,
}

/// What a function tells others about how much it has to do.
///
/// It needs no timer, because only answers carry it: what has changed since the last one is worked out for the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnOverload {
    /// How long it waits before it asks for less or more. `None` if it says nothing.
    every: Option<Duration>,
    is_overloaded: bool,
    /// How many of [`REDUCTIONS`] it has gone through.
    steps: usize,
    /// When that last changed or was confirmed, unless everybody has forgotten it.
    changed: Option<Time>,
}

impl OwnOverload {
    /// Of a function that has room.
    #[must_use]
    pub const fn new(every: Option<Duration>) -> Self {
        Self {
            every,
            is_overloaded: false,
            steps: 0,
            changed: None,
        }
    }

    /// The function gets more than it can handle, or not any more.
    pub fn set(&mut self, is_overloaded: bool, now: Time) {
        self.catch_up(now);
        self.is_overloaded = is_overloaded;
        if is_overloaded && self.steps == 0 {
            self.steps = 1;
            self.changed = Some(now);
        }
    }

    /// What an answer says about it now, if there is anything to say.
    #[must_use]
    pub fn tell(&self, now: Time) -> Option<OverloadControl> {
        let mut current = *self;
        current.catch_up(now);
        let timestamp = current.changed?;
        let last = current.steps.checked_sub(1);
        let reduction = last.and_then(|last| REDUCTIONS.get(last).copied());
        Some(OverloadControl {
            timestamp,
            reduction: reduction.unwrap_or_default(),
            validity: validity(self.every?),
        })
    }

    fn catch_up(&mut self, now: Time) {
        let Some(every) = self.every.filter(|every| !every.is_zero()) else {
            self.changed = None;
            return;
        };
        while let Some(changed) = self.changed {
            let next = changed.after(every);
            if self.is_overloaded {
                if next > now {
                    return;
                }
                if self.steps >= REDUCTIONS.len() {
                    // Nothing changes but the time, which others need to know that it goes on.
                    let every = u64::try_from(every.as_nanos()).unwrap_or(u64::MAX);
                    let since = (now.as_nanos() - changed.as_nanos()) % every;
                    self.changed = Some(Time::from_nanos(now.as_nanos() - since));
                    return;
                }
                self.steps += 1;
            } else if self.steps > 0 {
                if next > now {
                    return;
                }
                self.steps -= 1;
            } else {
                if changed.after(validity(every)) <= now {
                    self.changed = None;
                }
                return;
            }
            self.changed = Some(next);
        }
    }
}

/// Until the next step, nothing new comes.
fn validity(every: Duration) -> Duration {
    VALIDITY.max(every.saturating_mul(2))
}

/// What others told a function about how much they have to do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerOverload {
    /// The newest of each, and when it stops to hold.
    told: BTreeMap<NodeId, (OverloadControl, Time)>,
}

impl PeerOverload {
    /// Learns what came with an answer (TS 29.500 §6.4.3.4.2).
    pub fn learn(&mut self, from: NodeId, told: Option<OverloadControl>, now: Time) {
        let Some(told) = told else {
            // That does not mean that it is over (§6.4.3.4.3).
            return;
        };
        // Once it holds no longer, an older time can follow: on N4, it is a number that starts over.
        let known = self.told.get(&from).filter(|(_, end)| *end > now);
        if known.is_none_or(|(known, _)| known.timestamp < told.timestamp) {
            self.told.insert(from, (told, now.after(told.validity)));
        }
    }

    /// This one restarted, so what it said holds no longer.
    pub fn forget(&mut self, function: NodeId) {
        self.told.remove(&function);
    }

    /// How many percent of what needs all of these functions to hold back: as much as the one that asks for the most.
    #[must_use]
    pub fn highest(&self, functions: impl IntoIterator<Item = NodeId>, now: Time) -> u8 {
        let reductions = functions.into_iter().map(|to| self.reduction(to, now));
        reductions.max().unwrap_or_default()
    }

    /// How many percent of the requests to this function to hold back.
    fn reduction(&self, to: NodeId, now: Time) -> u8 {
        let known = self.told.get(&to).filter(|(_, end)| *end > now);
        known.map_or(0, |(told, _)| told.reduction.min(100))
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    const fn at(millis: u64) -> Time {
        Time::from_nanos(millis * 1_000_000)
    }

    fn told(overload: &OwnOverload, millis: u64) -> Option<(Time, u8)> {
        let told = overload.tell(at(millis))?;
        Some((told.timestamp, told.reduction))
    }

    /// Otherwise others would forget it between two steps.
    #[test]
    fn it_holds_until_the_next_step() {
        for (every, holds) in [(1, 10), (60, 120)] {
            let mut overload = OwnOverload::new(Some(Duration::from_secs(every)));
            overload.set(true, at(0));
            let told = overload.tell(at(0)).unwrap();
            assert_eq!(told.validity, Duration::from_secs(holds));
        }
    }

    #[test]
    fn asks_for_less_and_less_and_then_for_more() {
        let mut overload = OwnOverload::new(Some(TELL_OTHERS));
        assert_eq!(told(&overload, 0), None);
        overload.set(true, at(500));
        assert_eq!(told(&overload, 500), Some((at(500), 50)));
        assert_eq!(told(&overload, 1499), Some((at(500), 50)));
        let reductions = (1..8).map(|second| told(&overload, 500 + second * 1000));
        let reductions: Vec<_> = reductions.map(|told| told.unwrap().1).collect();
        assert_eq!(reductions, [75, 88, 94, 97, 99, 99, 99]);
        // It still says that it goes on, also after a long time.
        assert_eq!(told(&overload, 7500), Some((at(7500), 99)));
        assert_eq!(told(&overload, 90_700), Some((at(90_500), 99)));

        overload.set(false, at(90_800));
        assert_eq!(told(&overload, 91_400), Some((at(90_500), 99)));
        assert_eq!(told(&overload, 91_500), Some((at(91_500), 97)));
        // If it is full again, it goes on from there.
        overload.set(true, at(91_600));
        assert_eq!(told(&overload, 92_500), Some((at(92_500), 99)));
        overload.set(false, at(92_600));
        // Nobody asked for a while.
        assert_eq!(told(&overload, 98_600), Some((at(98_500), 0)));
        assert_eq!(told(&overload, 108_499), Some((at(98_500), 0)));
        assert_eq!(told(&overload, 108_500), None);
        overload.set(true, at(200_000));
        assert_eq!(told(&overload, 200_000), Some((at(200_000), 50)));
    }

    #[test]
    fn says_nothing_if_it_must_not() {
        let mut overload = OwnOverload::new(None);
        overload.set(true, at(1));
        assert_eq!(told(&overload, 5000), None);
    }

    #[test]
    fn the_newest_counts_until_it_expires() {
        let (smf, udm) = (NodeId::new(0, 1), NodeId::new(0, 2));
        let news = |timestamp, reduction| {
            Some(OverloadControl {
                timestamp,
                reduction,
                validity: VALIDITY,
            })
        };
        let mut peers = PeerOverload::default();
        assert_eq!(peers.reduction(smf, at(0)), 0);
        peers.learn(smf, news(at(1000), 50), at(1100));
        peers.learn(smf, None, at(1200));
        // One that was overtaken, and the same again, which does not hold for longer.
        peers.learn(smf, news(at(900), 75), at(1300));
        peers.learn(smf, news(at(1000), 50), at(5000));
        assert_eq!(peers.reduction(smf, at(11_099)), 50);
        assert_eq!(peers.reduction(smf, at(11_100)), 0);
        assert_eq!(peers.reduction(udm, at(2000)), 0);
        assert_eq!(peers.highest([udm, smf], at(2000)), 50);
        peers.learn(smf, news(at(2000), 0), at(2100));
        assert_eq!(peers.reduction(smf, at(2100)), 0);
    }
}
