//! Settings that steps change for a while, also several at the same time.

use std::collections::BTreeSet;

use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_scenario::{PolicyChange, What, Withdrawal};
use rusty_core_types::{Snssai, Tac};
use serde::{Deserialize, Serialize};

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

/// What to tell the function that has the setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tell {
    Nssf(nssf::Command),
    Pcf(pcf::Command),
}

impl Changes {
    /// The step begins. `None` if it changes no setting.
    pub(crate) fn begin(&mut self, step: u32, what: &What) -> Option<Tell> {
        match what {
            What::WithdrawSlice(Withdrawal {
                slice,
                tracking_areas,
                ..
            }) => {
                let (slice, areas) = (*slice, tracking_areas.clone());
                self.withdrawals.push((step, slice, areas.clone()));
                Some(Tell::Nssf(nssf::Command::Withdraw { slice, areas }))
            }
            What::ChangePolicy(PolicyChange {
                slice,
                uplink,
                downlink,
                five_qi,
                ..
            }) => {
                let change = pcf::Change {
                    uplink: *uplink,
                    downlink: *downlink,
                    five_qi: *five_qi,
                };
                self.policies.push((step, *slice, change));
                Some(Tell::Pcf(pcf::Command::Change {
                    slice: *slice,
                    change: self.policy(*slice),
                }))
            }
            _ => None,
        }
    }

    /// The step ends. `None` if this changes nothing, because newer ones count.
    pub(crate) fn end(&mut self, step: u32) -> Option<Tell> {
        let mut withdrawals = self.withdrawals.iter();
        if let Some(place) = withdrawals.position(|(other, ..)| *other == step) {
            let (_, slice, areas) = self.withdrawals.remove(place);
            return Some(Tell::Nssf(nssf::Command::Restore {
                slice,
                areas: self.comes_back(slice, areas)?,
            }));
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
        Some(Tell::Pcf(if change == pcf::Change::default() {
            pcf::Command::Revert { slice }
        } else {
            pcf::Command::Change { slice, change }
        }))
    }

    /// Where a slice comes back that is not away there any more, or `None` if it is still away in
    /// all of these areas.
    fn comes_back(
        &self,
        slice: Snssai,
        areas: Option<BTreeSet<Tac>>,
    ) -> Option<Option<BTreeSet<Tac>>> {
        let others = self.withdrawals.iter();
        let others = others.filter(|(_, other, _)| *other == slice);
        let others: Option<Vec<_>> = others.map(|(.., areas)| areas.as_ref()).collect();
        // Otherwise, another one takes it away everywhere.
        let others = others?;
        let Some(mut areas) = areas else {
            return Some(None);
        };
        areas.retain(|area| !others.iter().any(|other| other.contains(area)));
        (!areas.is_empty()).then_some(Some(areas))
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
    use rusty_core_scenario::Scenario;

    use super::*;

    /// The steps of a scenario with these in its timeline, each with its number.
    fn steps(scenario: &str, timeline: &str) -> Vec<What> {
        let (start, rest) = scenario.split_once("timeline:").unwrap();
        let (_, end) = rest.split_once("capture:").unwrap();
        let scenario = format!("{start}timeline:\n{timeline}\ncapture:{end}");
        let scenario = Scenario::parse(&scenario).unwrap();
        scenario
            .timeline
            .into_values()
            .map(|step| step.what)
            .collect()
    }

    fn withdrawals(areas: [Option<&[u8]>; 2]) -> Vec<What> {
        let step = |(name, areas): (&str, Option<&[u8]>)| {
            let areas = areas.map(|areas| {
                let areas = areas.iter().map(|area| format!("\"{area:06}\""));
                format!(
                    ", tracking_areas: [{}]",
                    areas.collect::<Vec<_>>().join(", ")
                )
            });
            let areas = areas.unwrap_or_default();
            format!("  {name}: {{at: 1s, who: nssf, do: withdraw_slice, slice: \"2\"{areas}}}\n")
        };
        let timeline = ["a", "b"].into_iter().zip(areas).map(step);
        steps(
            include_str!("../../../../scenarios/slice-outages.yaml"),
            &timeline.collect::<String>(),
        )
    }

    fn areas(areas: &[u32]) -> BTreeSet<Tac> {
        areas.iter().map(|area| Tac::new(*area).unwrap()).collect()
    }

    /// Where the slice comes back when these end, in the order `ends`.
    fn restored(both: [Option<&[u8]>; 2], ends: [u32; 2]) -> [Option<Option<BTreeSet<Tac>>>; 2] {
        let mut changes = Changes::default();
        for (step, number) in withdrawals(both).iter().zip(0..) {
            assert!(matches!(
                changes.begin(number, step),
                Some(Tell::Nssf(nssf::Command::Withdraw { .. }))
            ));
        }
        ends.map(|step| match changes.end(step)? {
            Tell::Nssf(nssf::Command::Restore { areas, .. }) => Some(areas),
            other => panic!("{other:?}"),
        })
    }

    #[test]
    fn a_slice_comes_back_once_nothing_takes_it_away() {
        assert_eq!(restored([None, None], [0, 1]), [None, Some(None)]);
        assert_eq!(restored([None, None], [1, 0]), [None, Some(None)]);
        assert_eq!(
            restored([None, Some(&[1])], [0, 1]),
            [Some(None), Some(Some(areas(&[1])))]
        );
        assert_eq!(restored([None, Some(&[1])], [1, 0]), [None, Some(None)]);
        assert_eq!(
            restored([Some(&[1, 2]), Some(&[2])], [0, 1]),
            [Some(Some(areas(&[1]))), Some(Some(areas(&[2])))]
        );
    }

    #[test]
    fn the_newest_policy_counts() {
        let steps = steps(
            include_str!("../../../../scenarios/policy-changes.yaml"),
            "  a: {at: 1s, who: pcf, do: change_policy, slice: \"1\", uplink: 1Mbps, downlink: 1Mbps}
  b: {at: 2s, who: pcf, do: change_policy, slice: \"1\", uplink: 2Mbps}",
        );
        let change = |tell: Option<Tell>| match tell {
            Some(Tell::Pcf(pcf::Command::Change { change, .. })) => change,
            other => panic!("{other:?}"),
        };
        let mut changes = Changes::default();
        let first = change(changes.begin(0, &steps[0]));
        let both = change(changes.begin(1, &steps[1]));
        assert_ne!(first.uplink, both.uplink);
        assert_eq!(first.downlink, both.downlink);
        let without_b = changes.clone().end(1);
        assert_eq!(change(without_b), first);
        let second = change(changes.end(0));
        assert_eq!(second.uplink, both.uplink);
        assert_eq!(second.downlink, None);
        assert!(matches!(
            changes.end(1),
            Some(Tell::Pcf(pcf::Command::Revert { .. }))
        ));
        assert_eq!(changes.end(1), None);

        // The older one ends first, and the newer one says everything.
        changes.begin(1, &steps[1]);
        changes.begin(0, &steps[0]);
        assert_eq!(changes.end(1), None);
    }
}
