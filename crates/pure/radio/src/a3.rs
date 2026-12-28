use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_node::Time;
use rusty_core_types::SmallMap;
use serde::{Deserialize, Serialize};

use crate::Level;

/// When a neighbor counts as better than the serving cell: event A3 of TS 38.331 §5.5.4.4, without
/// offsets for single cells or frequencies.
///
/// It takes the levels as they are. Whoever wants the filter of §5.5.3.2 applies it before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct A3Event {
    /// How much stronger the neighbor has to be.
    pub offset: Level,
    /// How much further it has to go beyond the offset, in either direction. In hundredths of a
    /// dB.
    pub hysteresis: u16,
    /// How long it has to stay like that.
    pub time_to_trigger: Duration,
}

impl A3Event {
    /// Inequality A3-1.
    fn enters(&self, serving: Level, neighbor: Level) -> bool {
        self.difference(serving, neighbor) > i64::from(self.hysteresis)
    }

    /// Inequality A3-2.
    fn leaves(&self, serving: Level, neighbor: Level) -> bool {
        self.difference(serving, neighbor) < -i64::from(self.hysteresis)
    }

    /// By how much the neighbor exceeds the serving cell and the offset.
    fn difference(&self, serving: Level, neighbor: Level) -> i64 {
        let [serving, neighbor, offset] =
            [serving, neighbor, self.offset].map(|level| i64::from(level.hundredths()));
        neighbor - serving - offset
    }
}

/// What a phone remembers about the event for each neighbor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct A3Monitor {
    /// Only cells that triggered the event, or for which the time to trigger runs.
    neighbors: SmallMap<u32, State>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    /// Better since this moment, but not for long enough.
    Entering(Time),
    /// The event is triggered.
    Triggered,
    /// The event is triggered, and the cell is worse again since this moment.
    Leaving(Time),
}

/// What a measurement changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum A3Change {
    /// The cell with this number triggered the event.
    Entered(u32),
    /// It no longer does.
    Left(u32),
}

impl A3Monitor {
    /// Takes the result of one measurement: the level of the serving cell, and those of the
    /// neighbors with their numbers. A neighbor that is missing was not heard, and is forgotten.
    ///
    /// Call it at regular intervals. The time to trigger passes only when a measurement comes
    /// after it, and all measurements in between agree (TS 38.331 §5.5.4.1).
    ///
    /// After a handover, start with a new monitor.
    pub fn measured(
        &mut self,
        event: &A3Event,
        now: Time,
        serving: Level,
        neighbors: impl Iterator<Item = (u32, Level)> + Clone,
    ) -> Vec<A3Change> {
        let mut changes = Vec::new();
        let gone: Vec<u32> = self
            .neighbors
            .keys()
            .copied()
            .filter(|known| neighbors.clone().all(|(number, _)| number != *known))
            .collect();
        for number in gone {
            if !matches!(self.neighbors.remove(&number), Some(State::Entering(_))) {
                changes.push(A3Change::Left(number));
            }
        }

        for (number, level) in neighbors {
            // Most cells are far away and never become a neighbor to remember.
            if self.neighbors.is_empty() && !event.enters(serving, level) {
                continue;
            }
            let old = self.neighbors.get(&number).copied();
            let waited = |since: Time| now.since(since) >= event.time_to_trigger;
            let new = match old {
                None | Some(State::Entering(_)) => {
                    let since = match old {
                        Some(State::Entering(since)) => since,
                        _ => now,
                    };
                    if !event.enters(serving, level) {
                        None
                    } else if waited(since) {
                        changes.push(A3Change::Entered(number));
                        Some(State::Triggered)
                    } else {
                        Some(State::Entering(since))
                    }
                }
                Some(State::Triggered | State::Leaving(_)) => {
                    let since = match old {
                        Some(State::Leaving(since)) => since,
                        _ => now,
                    };
                    if !event.leaves(serving, level) {
                        Some(State::Triggered)
                    } else if waited(since) {
                        changes.push(A3Change::Left(number));
                        None
                    } else {
                        Some(State::Leaving(since))
                    }
                }
            };
            if new != old {
                match new {
                    Some(state) => self.neighbors.insert(number, state),
                    None => self.neighbors.remove(&number),
                };
            }
        }
        changes
    }

    /// The neighbors that triggered the event and have not left it yet, in the order of their
    /// numbers.
    pub fn triggered(&self) -> impl Iterator<Item = u32> {
        let neighbors = self.neighbors.iter();
        let triggered =
            neighbors.filter(|(_, state)| matches!(state, State::Triggered | State::Leaving(_)));
        triggered.map(|(number, _)| *number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    const EVENT: A3Event = A3Event {
        offset: Level::from_hundredths(300),
        hysteresis: 100,
        time_to_trigger: Duration::from_millis(160),
    };
    const SERVING: Level = Level::from_hundredths(-9000);

    /// Measures every 80 ms, and tells what changed when.
    fn changes(event: &A3Event, neighbor: &[i32]) -> Vec<(usize, A3Change)> {
        let mut monitor = A3Monitor::default();
        let mut found = Vec::new();
        for (i, level) in neighbor.iter().enumerate() {
            let now = Time::from_nanos(80_000_000 * i as u64);
            let neighbors = [(7, Level::from_hundredths(-9000 + level))];
            let changes = monitor.measured(event, now, SERVING, neighbors.iter().copied());
            found.extend(changes.into_iter().map(|change| (i, change)));
        }
        found
    }

    #[test]
    fn a_neighbor_has_to_stay_better_by_offset_and_hysteresis() {
        assert_eq!(changes(&EVENT, &[400; 9]), []);
        assert_eq!(changes(&EVENT, &[401; 9]), [(2, A3Change::Entered(7))]);
        assert_eq!(
            changes(&EVENT, &[401, 401, 400, 401, 401, 401]),
            [(5, A3Change::Entered(7))]
        );
    }

    #[test]
    fn a_neighbor_leaves_once_it_stays_worse_by_offset_and_hysteresis() {
        let entered = (2, A3Change::Entered(7));
        assert_eq!(
            changes(&EVENT, &[401, 401, 401, 200, 200, 200, 200]),
            [entered]
        );
        assert_eq!(
            changes(&EVENT, &[401, 401, 401, 199, 199, 200, 199, 199, 199]),
            [entered, (8, A3Change::Left(7))]
        );
    }

    #[test]
    fn without_time_to_trigger_one_measurement_is_enough() {
        let event = A3Event {
            time_to_trigger: Duration::ZERO,
            ..EVENT
        };
        assert_eq!(
            changes(&event, &[0, 500, 0]),
            [(1, A3Change::Entered(7)), (2, A3Change::Left(7))]
        );
    }

    #[test]
    fn a_neighbor_that_is_not_heard_is_forgotten() {
        let mut monitor = A3Monitor::default();
        let strong = Level::from_hundredths(-8000);
        let mut measured = |millis: u64, neighbors: &[(u32, Level)]| {
            let now = Time::from_nanos(millis * 1_000_000);
            monitor.measured(&EVENT, now, SERVING, neighbors.iter().copied())
        };
        assert_eq!(measured(0, &[(1, strong), (2, strong)]), []);
        assert_eq!(measured(100, &[(1, strong)]), []);
        assert_eq!(
            measured(200, &[(1, strong), (2, strong)]),
            [A3Change::Entered(1)]
        );
        assert_eq!(measured(300, &[(2, strong)]), [A3Change::Left(1)]);
        assert_eq!(measured(400, &[(2, strong)]), vec![A3Change::Entered(2)]);
        assert_eq!(monitor.triggered().collect::<Vec<_>>(), [2]);
    }
}
