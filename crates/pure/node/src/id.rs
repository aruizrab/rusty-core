use core::fmt;

use serde::{Deserialize, Serialize};

use crate::Time;

/// Identifies a node within a run, for example `3.17`: number 17 of group 3.
///
/// The identifier selects the node's random stream. So derive it from what the
/// node is, such as the population it belongs to and its number there, and never
/// from the order in which nodes happen to be created. Then a new node leaves
/// the random numbers of all others as they were.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(u64);

impl NodeId {
    /// Node `index` of `group`.
    #[must_use]
    pub const fn new(group: u32, index: u32) -> Self {
        Self((group as u64) << 32 | index as u64)
    }

    /// The group, such as a population of phones or a kind of function.
    #[must_use]
    pub const fn group(self) -> u32 {
        (self.0 >> 32) as u32
    }

    /// The number within the group.
    #[must_use]
    pub const fn index(self) -> u32 {
        (self.0 & 0xffff_ffff) as u32
    }

    /// Both parts as one number, different for every node.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.group(), self.index())
    }
}

/// Identifies one event within a run, see [`RunEvent`](crate::RunEvent).
///
/// What happens later has a higher number. Numbers can be missing from the
/// stream, because some are taken for things that turn out not to be events.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct EventId(u64);

impl EventId {
    /// The event with this number, which may never happen.
    #[must_use]
    pub const fn from_u64(number: u64) -> Self {
        Self(number)
    }

    /// The number of the event.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns this identifier and moves on to the next one.
    ///
    /// Only runtimes need this. They keep one counter for the whole run.
    #[must_use]
    pub const fn take_next(&mut self) -> Self {
        let id = *self;
        self.0 += 1;
        id
    }
}

/// Identifies a timer, to cancel it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TimerId {
    pub(crate) at: Time,
    pub(crate) event: EventId,
}

impl TimerId {
    /// When the timer expires.
    #[must_use]
    pub const fn at(self) -> Time {
        self.at
    }

    /// The event of setting the timer.
    #[must_use]
    pub const fn event(self) -> EventId {
        self.event
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn node_id_keeps_both_parts() {
        let id = NodeId::new(3, u32::MAX);
        assert_eq!((id.group(), id.index()), (3, u32::MAX));
        assert_ne!(id, NodeId::new(4, u32::MAX));
        assert_eq!(NodeId::new(3, 17).to_string(), "3.17");
    }
}
