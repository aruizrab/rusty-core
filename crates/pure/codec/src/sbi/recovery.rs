use core::{cmp::Ordering, time::Duration};

use rusty_core_node::{NodeId, Time};
use rusty_core_types::collections::BTreeMap;
use serde::{Deserialize, Serialize};

/// When a function started, counted from the start of the run. A later one than before says that
/// the function restarted, and lost what it knew (TS 23.527 §6.3.2 and §6.4.2).
///
/// Some messages have an attribute for it, `recoveryTime`. The others stand for a request with
/// `recoverytime` in the header `3gpp-Sbi-Binding` (TS 29.500 §5.2.3.2.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecoveryTime(pub Duration);

impl RecoveryTime {
    /// Of a function that is there from the start of the run.
    pub const ZERO: Self = Self(Duration::ZERO);

    /// Of a function that starts now.
    #[must_use]
    pub const fn at(now: Time) -> Self {
        Self(now.since(Time::ZERO))
    }

    /// A number from which a function can count its requests up, so that it does not use those of
    /// its former life again. Otherwise it could take a late answer for the answer to something
    /// else. It is one for each nanosecond, and no function sends more than that.
    #[must_use]
    pub fn first_number(self) -> u64 {
        u64::try_from(self.0.as_nanos()).unwrap_or(u64::MAX)
    }
}

/// When other functions started, as far as they said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Peers(BTreeMap<NodeId, RecoveryTime>);

/// From which life of a function a message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Life {
    /// The one that is known, or the first one that is heard of.
    Current,
    /// A new one. What the function knew before is lost.
    New,
    /// One that is over. The message was on its way for a long time.
    Former,
}

impl Peers {
    /// Compares what a message says with what is known about its sender, and remembers it.
    pub fn heard(&mut self, peer: NodeId, started: RecoveryTime) -> Life {
        let known = self.0.entry(peer).or_insert(started);
        match started.cmp(known) {
            Ordering::Less => Life::Former,
            Ordering::Equal => Life::Current,
            Ordering::Greater => {
                *known = started;
                Life::New
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_start_is_a_new_life() {
        let at = |seconds| RecoveryTime(Duration::from_secs(seconds));
        let (one, other) = (NodeId::new(1, 0), NodeId::new(1, 1));
        let mut peers = Peers::default();
        assert_eq!(peers.heard(one, at(3)), Life::Current);
        assert_eq!(peers.heard(one, at(3)), Life::Current);
        assert_eq!(peers.heard(one, at(5)), Life::New);
        assert_eq!(peers.heard(one, at(5)), Life::Current);
        assert_eq!(peers.heard(one, at(3)), Life::Former);
        assert_eq!(peers.heard(one, at(5)), Life::Current);
        assert_eq!(peers.heard(other, at(4)), Life::Current);
    }

    #[test]
    fn the_numbers_of_a_later_life_are_higher() {
        let first = |nanos| RecoveryTime(Duration::from_nanos(nanos)).first_number();
        assert_eq!(first(0), 0);
        assert!(first(2_000_000_000) > first(1_000_000_000) + 999_999_999);
        assert_eq!(RecoveryTime(Duration::MAX).first_number(), u64::MAX);
    }
}
