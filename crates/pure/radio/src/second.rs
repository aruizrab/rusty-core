use alloc::vec::Vec;
use core::{cmp::Reverse, time::Duration};

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::{A3Event, A3Monitor, Level};

/// When a phone tells its gNB how it hears cells that could be its second one too, or the second one
/// that it has.
///
/// All of them work like event A3 with another level to compare with, which the inequalities of TS
/// 38.331 §5.5.4.3 to §5.5.4.5 allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecondCellEvents {
    /// Without a second cell, the phone names those that it hears better than this (event A4, TS 38.331
    /// §5.5.4.5).
    pub add_above: Level,
    /// The phone hears its second cell worse than this (event A2, TS 38.331 §5.5.4.3).
    pub drop_below: Level,
    /// The phone hears another cell better than its second one by more than this. It is the inequality
    /// of event A3 (TS 38.331 §5.5.4.4) with the second cell as the serving one.
    pub swap_offset: Level,
    /// How much further it has to go in each case, in hundredths of a dB.
    pub hysteresis: u16,
    /// How long that has to last.
    pub time_to_trigger: Duration,
}

impl SecondCellEvents {
    const fn better_by(&self, offset: Level) -> A3Event {
        A3Event {
            offset,
            hysteresis: self.hysteresis,
            time_to_trigger: self.time_to_trigger,
        }
    }
}

/// What a phone remembers about these events.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecondCellMonitor {
    /// The second cell at the last measurement.
    second: Option<u32>,
    /// The other cells, compared with the second one or with the limit.
    others: A3Monitor,
    /// The limit for the second cell, compared with that.
    limit: A3Monitor,
}

/// What a phone hears of cells that could be its second one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecondCellReport {
    /// The numbers of those that are good enough, the best one first.
    pub others: Vec<u32>,
    /// Whether the present second one is too weak.
    pub is_weak: bool,
}

impl SecondCellMonitor {
    /// Takes the result of one measurement: the number and level of each cell except for the first
    /// one of the phone. `second` is the number of its second one.
    ///
    /// Call it at regular intervals, as [`A3Monitor::measured`].
    pub fn measured(
        &mut self,
        events: &SecondCellEvents,
        now: Time,
        second: Option<u32>,
        cells: &[(u32, Level)],
    ) -> SecondCellReport {
        if self.second != second {
            *self = Self {
                second,
                ..Self::default()
            };
        }
        let limit = events.better_by(Level::default());
        let present = cells.iter().find(|(number, _)| Some(*number) == second);
        let (event, level) = match present {
            Some((_, level)) => (events.better_by(events.swap_offset), *level),
            None => (limit, events.add_above),
        };
        let others = cells.iter().filter(|(number, _)| Some(*number) != second);
        self.others.measured(&event, now, level, others.copied());
        if present.is_some() {
            let least = core::iter::once((0, events.drop_below));
            self.limit.measured(&limit, now, level, least);
        }

        let triggered: Vec<_> = self.others.triggered().collect();
        let others = cells.iter();
        // One that is too weak itself would have to go at once.
        let others = others
            .filter(|(number, level)| triggered.contains(number) && *level > events.drop_below);
        let mut others: Vec<_> = others.collect();
        others.sort_by_key(|(_, level)| Reverse(*level));
        SecondCellReport {
            others: others.into_iter().map(|(number, _)| *number).collect(),
            is_weak: self.limit.triggered().next().is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{vec, vec::Vec};

    const EVENTS: SecondCellEvents = SecondCellEvents {
        add_above: Level::from_hundredths(-10_000),
        drop_below: Level::from_hundredths(-11_000),
        swap_offset: Level::from_hundredths(300),
        hysteresis: 100,
        time_to_trigger: Duration::from_millis(200),
    };

    /// Measures cells 1, 2 and so on every 100 ms, with these levels in dBm. Returns what the phone says
    /// at each time.
    fn heard<const N: usize>(second: Option<u32>, levels: &[[i32; N]]) -> Vec<(Vec<u32>, bool)> {
        let mut monitor = SecondCellMonitor::default();
        let reports = levels.iter().zip(0..).map(|(levels, turn)| {
            let levels = levels.iter().map(|dbm| Level::from_hundredths(dbm * 100));
            let cells: Vec<_> = (1..).zip(levels).collect();
            let now = Time::from_nanos(turn * 100_000_000);
            let report = monitor.measured(&EVENTS, now, second, &cells);
            (report.others, report.is_weak)
        });
        reports.collect()
    }

    #[test]
    fn a_cell_has_to_be_good_for_a_while_to_be_the_second_one() {
        // With the hysteresis, it needs more than -99 dBm, and less than -101 dBm to end that.
        let same = |dbm| [[dbm]; 4];
        assert_eq!(heard(None, &same(-99))[3], (vec![], false));
        let good = heard(None, &same(-98));
        assert_eq!(good[1], (vec![], false));
        assert_eq!(good[2], (vec![1], false));
        let levels = [[-98], [-98], [-98], [-101], [-102], [-102], [-102]];
        let gets_worse = heard(None, &levels);
        assert_eq!(gets_worse[5], (vec![1], false));
        assert_eq!(gets_worse[6], (vec![], false));
    }

    #[test]
    fn the_best_cell_comes_first() {
        let heard = heard(None, &[[-95, -80, -120, -90]; 3]);
        assert_eq!(heard[2], (vec![2, 4, 1], false));
    }

    #[test]
    fn another_cell_has_to_be_better_than_the_second_one() {
        assert_eq!(heard(Some(1), &[[-90, -86]; 3])[2], (vec![], false));
        assert_eq!(heard(Some(1), &[[-90, -85]; 3])[2], (vec![2], false));
        // Also if both are too weak to be added.
        assert_eq!(heard(Some(1), &[[-109, -104]; 3])[2], (vec![2], false));
    }

    #[test]
    fn the_second_cell_can_get_too_weak() {
        assert_eq!(heard(Some(1), &[[-111]; 3])[2], (vec![], false));
        assert_eq!(heard(Some(1), &[[-112]; 3])[1], (vec![], false));
        assert_eq!(heard(Some(1), &[[-112]; 3])[2], (vec![], true));
        // Another one that is too weak as well does not help.
        assert_eq!(heard(Some(1), &[[-120, -112]; 3])[2], (vec![], true));
        assert_eq!(heard(Some(1), &[[-120, -105]; 3])[2], (vec![2], true));
    }

    #[test]
    fn another_second_cell_begins_anew() {
        let mut monitor = SecondCellMonitor::default();
        let cells = [-9000, -8000].map(Level::from_hundredths);
        let cells = [(1, cells[0]), (2, cells[1])];
        let mut measured = |millis: u64, second| {
            let now = Time::from_nanos(millis * 1_000_000);
            monitor.measured(&EVENTS, now, second, &cells).others
        };
        assert_eq!(measured(0, None), []);
        assert_eq!(measured(200, None), [2, 1]);
        assert_eq!(measured(300, Some(1)), []);
        assert_eq!(measured(500, Some(1)), [2]);
        assert_eq!(measured(600, Some(2)), []);
        assert_eq!(measured(900, Some(2)), []);
    }
}
