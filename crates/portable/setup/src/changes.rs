//! Settings that steps change for a while, also several at the same time.

use std::collections::BTreeSet;

use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_types::{Snssai, Tac};
use serde::{Deserialize, Serialize};

use crate::Message;

/// The changes that count now. It is saved with the run.
///
/// Of several that change the same thing, the newest counts. When one ends, the setting becomes
/// what the others say.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Changes {
    /// The oldest first, with the numbers of their steps.
    withdrawals: Vec<(u32, Snssai, Option<BTreeSet<Tac>>)>,
    policies: Vec<(u32, Snssai, pcf::Change)>,
}

/// What a step sets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Setting {
    /// The slice is away in these areas, or everywhere.
    Away(Snssai, Option<BTreeSet<Tac>>),
    Policy(Snssai, pcf::Change),
}

impl Changes {
    /// The step begins, or repeats. The answer is what to tell the function that has the setting.
    pub(crate) fn begin(&mut self, step: u32, setting: &Setting) -> Message {
        match setting {
            Setting::Away(slice, areas) => {
                self.withdrawals.retain(|(other, ..)| *other != step);
                self.withdrawals.push((step, *slice, areas.clone()));
                let (slice, areas) = (*slice, areas.clone());
                nssf::Command::Withdraw { slice, areas }.into()
            }
            Setting::Policy(slice, change) => {
                self.policies.retain(|(other, ..)| *other != step);
                self.policies.push((step, *slice, *change));
                let (slice, change) = (*slice, self.policy(*slice));
                pcf::Command::Change { slice, change }.into()
            }
        }
    }

    /// The step ends. `None` if this changes nothing, because newer ones count.
    pub(crate) fn end(&mut self, step: u32) -> Option<Message> {
        let mut withdrawals = self.withdrawals.iter();
        if let Some(place) = withdrawals.position(|(other, ..)| *other == step) {
            let (_, slice, areas) = self.withdrawals.remove(place);
            let command = self.restore(slice, areas)?;
            return Some(command.into());
        }
        let mut policies = self.policies.iter();
        let place = policies.position(|(other, ..)| *other == step)?;
        let (_, slice, _) = *self.policies.get(place)?;
        let before = self.policy(slice);
        self.policies.remove(place);
        let change = self.policy(slice);
        if change == before {
            return None;
        }
        let command = if change == pcf::Change::default() {
            pcf::Command::Revert { slice }
        } else {
            pcf::Command::Change { slice, change }
        };
        Some(command.into())
    }

    /// Brings a slice back where no other step takes it away. `None` if that is nowhere.
    fn restore(&self, slice: Snssai, areas: Option<BTreeSet<Tac>>) -> Option<nssf::Command> {
        let others = self.withdrawals.iter();
        let others = others.filter(|(_, other, _)| *other == slice);
        let others: Option<Vec<_>> = others.map(|(.., areas)| areas.as_ref()).collect();
        // Otherwise, another one takes it away everywhere.
        let others = others?;
        let Some(mut areas) = areas else {
            return Some(nssf::Command::Restore { slice, areas: None });
        };
        areas.retain(|area| !others.iter().any(|other| other.contains(area)));
        let areas = (!areas.is_empty()).then_some(areas)?;
        Some(nssf::Command::Restore {
            slice,
            areas: Some(areas),
        })
    }

    /// What is different for a slice now.
    fn policy(&self, slice: Snssai) -> pcf::Change {
        let changes = self.policies.iter();
        let changes = changes.filter(|(_, other, _)| *other == slice);
        changes.fold(pcf::Change::default(), |before, (.., new)| pcf::Change {
            uplink: new.uplink.or(before.uplink),
            downlink: new.downlink.or(before.downlink),
            five_qi: new.five_qi.or(before.five_qi),
        })
    }
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::session::BitRate;

    use super::*;

    fn areas(areas: &[u32]) -> BTreeSet<Tac> {
        areas.iter().map(|area| Tac::new(*area).unwrap()).collect()
    }

    /// Two steps take a slice away, and end in the order `ends`. The areas are those in which it
    /// comes back each time, or everywhere if that is `Some(&[])`.
    fn check(both: [Option<&[u32]>; 2], ends: [u32; 2], back: [Option<&[u32]>; 2]) {
        let slice = "2".parse().unwrap();
        let mut changes = Changes::default();
        for (areas, number) in both.into_iter().zip(0..) {
            let areas = areas.map(self::areas);
            let told = changes.begin(number, &Setting::Away(slice, areas.clone()));
            assert_eq!(told, nssf::Command::Withdraw { slice, areas }.into());
        }
        for (step, back) in ends.into_iter().zip(back) {
            let command = back.map(|back| {
                let areas = (!back.is_empty()).then(|| areas(back));
                nssf::Command::Restore { slice, areas }.into()
            });
            assert_eq!(changes.end(step), command, "{both:?} {ends:?}");
        }
    }

    #[test]
    fn a_slice_comes_back_once_nothing_takes_it_away() {
        const EVERYWHERE: Option<&[u32]> = Some(&[]);
        check([None, None], [0, 1], [None, EVERYWHERE]);
        check([None, None], [1, 0], [None, EVERYWHERE]);
        check([None, Some(&[1])], [0, 1], [EVERYWHERE, Some(&[1])]);
        check([None, Some(&[1])], [1, 0], [None, EVERYWHERE]);
        check(
            [Some(&[1, 2]), Some(&[2])],
            [0, 1],
            [Some(&[1]), Some(&[2])],
        );
    }

    #[test]
    fn the_newest_policy_counts() {
        let slice = "1".parse().unwrap();
        let rate = |kilobits| BitRate::new(kilobits * 1000).unwrap();
        let policy = |uplink: Option<u64>, downlink: Option<u64>| pcf::Change {
            uplink: uplink.map(rate),
            downlink: downlink.map(rate),
            five_qi: None,
        };
        let change = |change| Message::from(pcf::Command::Change { slice, change });
        let a = Setting::Policy(slice, policy(Some(1), Some(1)));
        let b = Setting::Policy(slice, policy(Some(2), None));

        let mut changes = Changes::default();
        assert_eq!(changes.begin(0, &a), change(policy(Some(1), Some(1))));
        assert_eq!(changes.begin(1, &b), change(policy(Some(2), Some(1))));
        // What b did not say stays, and a counts again without b.
        let mut without_b = changes.clone();
        assert_eq!(without_b.end(1), Some(change(policy(Some(1), Some(1)))));
        assert_eq!(changes.end(0), Some(change(policy(Some(2), None))));
        assert_eq!(changes.end(1), Some(pcf::Command::Revert { slice }.into()));
        assert_eq!(changes.end(1), None);

        // The older one ends first, and the newer one says everything that it did.
        changes.begin(1, &b);
        changes.begin(0, &a);
        assert_eq!(changes.end(1), None);
    }
}
