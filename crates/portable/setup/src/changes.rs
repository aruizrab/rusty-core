//! Settings that steps change for a while, also several at the same time.

use std::collections::BTreeSet;

use rusty_core_codec::sbi::npcf::SteeringRule;
use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_types::{Gather as _, Snssai, Tac};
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
    phone_rates: Vec<(u32, pcf::Limit)>,
    splits: Vec<(u32, Snssai, Box<SteeringRule>)>,
}

/// What a step sets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Setting {
    /// The slice is away in these areas, or everywhere.
    Away(Snssai, Option<BTreeSet<Tac>>),
    Policy(Snssai, pcf::Change),
    /// What all data sessions of a phone may use together.
    PhoneRate(pcf::Limit),
    /// Some packets of the slice leave the network elsewhere.
    Split(Snssai, Box<SteeringRule>),
}

/// What the PCF has only once, so that a step replaces what another one says.
#[derive(PartialEq, Eq)]
pub(crate) enum OfPcf {
    Policy(Snssai),
    PhoneRate,
    Split(Snssai),
}

impl Setting {
    /// `None` if it is not one of the PCF.
    pub(crate) const fn of_pcf(&self) -> Option<OfPcf> {
        match self {
            Self::Away(..) => None,
            Self::Policy(slice, _) => Some(OfPcf::Policy(*slice)),
            Self::PhoneRate(_) => Some(OfPcf::PhoneRate),
            Self::Split(slice, _) => Some(OfPcf::Split(*slice)),
        }
    }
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
            Setting::PhoneRate(limit) => {
                self.phone_rates.retain(|(other, _)| *other != step);
                self.phone_rates.push((step, *limit));
                pcf::Command::LimitPhones(self.phone_rate()).into()
            }
            Setting::Split(slice, rule) => {
                self.splits.retain(|(other, ..)| *other != step);
                self.splits.push((step, *slice, rule.clone()));
                let (slice, rule) = (*slice, rule.clone());
                pcf::Command::Split { slice, rule }.into()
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
        let mut phone_rates = self.phone_rates.iter();
        if let Some(place) = phone_rates.position(|(other, _)| *other == step) {
            let before = self.phone_rate();
            self.phone_rates.remove(place);
            let limit = self.phone_rate();
            let command = if limit == pcf::Limit::default() {
                pcf::Command::EndLimit
            } else {
                pcf::Command::LimitPhones(limit)
            };
            return (limit != before).then(|| command.into());
        }
        let mut splits = self.splits.iter();
        if let Some(place) = splits.position(|(other, ..)| *other == step) {
            let (_, slice, rule) = self.splits.remove(place);
            return self.join(place, slice, &rule).map(Message::from);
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
        // Without a list, another one takes it away everywhere.
        let away: BTreeSet<Tac> = others?.into_iter().flatten().copied().gather();
        let (areas, except) = match areas {
            None => (None, away),
            Some(areas) => {
                let back: BTreeSet<Tac> = areas.difference(&away).copied().gather();
                (Some((!back.is_empty()).then_some(back)?), BTreeSet::new())
            }
        };
        Some(nssf::Command::Restore {
            slice,
            areas,
            except,
        })
    }

    /// What the PCF has to know after a split of a slice ended that was at this place in the list.
    fn join(&self, place: usize, slice: Snssai, rule: &SteeringRule) -> Option<pcf::Command> {
        let mut others = self.splits.iter().enumerate().rev();
        match others.find(|(_, (_, other, _))| *other == slice) {
            None => Some(pcf::Command::Join { slice }),
            Some((other, (.., before))) if other < place && **before != *rule => {
                let rule = before.clone();
                Some(pcf::Command::Split { slice, rule })
            }
            Some(_) => None,
        }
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

    /// What phones may use now.
    fn phone_rate(&self) -> pcf::Limit {
        let limits = self.phone_rates.iter();
        limits.fold(pcf::Limit::default(), |before, (_, new)| pcf::Limit {
            uplink: new.uplink.or(before.uplink),
            downlink: new.downlink.or(before.downlink),
        })
    }
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::{sbi::npcf::Dnai, session::BitRate};

    use super::*;

    fn areas(areas: &[u32]) -> BTreeSet<Tac> {
        areas.iter().map(|area| Tac::new(*area).unwrap()).collect()
    }

    /// Where the slice is away, for the NSSF: whether everywhere, and else in which areas.
    fn obey(state: &mut (bool, BTreeSet<Tac>), message: Message) {
        match message {
            Message::NssfCommand(nssf::Command::Withdraw { areas, .. }) => match areas {
                Some(areas) => state.1.extend(areas),
                None => state.0 = true,
            },
            Message::NssfCommand(nssf::Command::Restore { areas, except, .. }) => match areas {
                Some(areas) => state.1.retain(|area| !areas.contains(area)),
                None => *state = (false, except),
            },
            other => panic!("{other:?}"),
        }
    }

    /// Three steps take a slice away in all kinds of areas, and end in every order.
    #[test]
    fn a_slice_is_away_exactly_while_a_step_takes_it_away() {
        const ORDERS: [[u32; 3]; 6] = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        let slice = "2".parse().unwrap();
        let kinds = [None, Some(&[1][..]), Some(&[2]), Some(&[1, 2])].map(|kind| kind.map(areas));
        for number in 0..kinds.len().pow(3) {
            let steps = [number % 4, number / 4 % 4, number / 16].map(|kind| kinds[kind].clone());
            for order in ORDERS {
                let mut changes = Changes::default();
                let mut state = (false, BTreeSet::new());
                for (step, areas) in (0..).zip(&steps) {
                    let setting = Setting::Away(slice, areas.clone());
                    obey(&mut state, changes.begin(step, &setting));
                }
                for (ended, step) in (1..).zip(order) {
                    let before = state.clone();
                    let told = changes.end(step);
                    let is_told = told.is_some();
                    if let Some(message) = told {
                        obey(&mut state, message);
                    }
                    let is_away = |(everywhere, areas): &(bool, BTreeSet<Tac>), area| {
                        *everywhere || areas.contains(&Tac::new(area).unwrap())
                    };
                    for area in [1, 2, 3] {
                        let area_id = Tac::new(area).unwrap();
                        let still = order[ended..].iter().any(|step| {
                            let areas = &steps[*step as usize];
                            areas.as_ref().is_none_or(|areas| areas.contains(&area_id))
                        });
                        assert_eq!(is_away(&state, area), still, "{steps:?} {order:?} {ended}");
                    }
                    // It says something exactly if something comes back.
                    let is_different =
                        (1..4).any(|area| is_away(&before, area) != is_away(&state, area));
                    assert_eq!(is_told, is_different, "{steps:?} {order:?} {ended}");
                }
            }
        }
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

    #[test]
    fn the_newest_split_counts() {
        let rule = |place: &str| {
            Box::new(SteeringRule {
                flows: vec!["permit out ip from 192.0.2.1 to assigned".to_owned()],
                place: Dnai(place.to_owned()),
            })
        };
        let [one, two]: [Snssai; 2] = ["1", "2"].map(|slice| slice.parse().unwrap());
        let split = |slice, place| {
            let rule = rule(place);
            Message::from(pcf::Command::Split { slice, rule })
        };
        let join = |slice| Message::from(pcf::Command::Join { slice });
        let set = |slice, place| Setting::Split(slice, rule(place));

        let mut changes = Changes::default();
        assert_eq!(changes.begin(0, &set(one, "a")), split(one, "a"));
        assert_eq!(changes.begin(1, &set(one, "b")), split(one, "b"));
        // Another slice has its own.
        assert_eq!(changes.begin(2, &set(two, "c")), split(two, "c"));

        let mut newest_first = changes.clone();
        assert_eq!(newest_first.end(1), Some(split(one, "a")));
        assert_eq!(newest_first.end(0), Some(join(one)));
        assert_eq!(newest_first.end(2), Some(join(two)));
        assert_eq!(newest_first.end(2), None);

        assert_eq!(changes.end(0), None);
        assert_eq!(changes.end(1), Some(join(one)));

        // Nothing changes if both say the same.
        changes.begin(0, &set(one, "a"));
        changes.begin(1, &set(one, "a"));
        assert_eq!(changes.end(1), None);
        assert_eq!(changes.end(0), Some(join(one)));
    }

    #[test]
    fn the_newest_rate_of_phones_counts() {
        let rate = |uplink: Option<u64>, downlink: Option<u64>| pcf::Limit {
            uplink: uplink.and_then(|kilobits| BitRate::new(kilobits * 1000)),
            downlink: downlink.and_then(|kilobits| BitRate::new(kilobits * 1000)),
        };
        let limit =
            |uplink, downlink| Message::from(pcf::Command::LimitPhones(rate(uplink, downlink)));
        let a = Setting::PhoneRate(rate(Some(1), Some(1)));
        let b = Setting::PhoneRate(rate(Some(2), None));

        let mut changes = Changes::default();
        assert_eq!(changes.begin(0, &a), limit(Some(1), Some(1)));
        assert_eq!(changes.begin(1, &b), limit(Some(2), Some(1)));
        let mut without_b = changes.clone();
        assert_eq!(without_b.end(1), Some(limit(Some(1), Some(1))));
        assert_eq!(changes.end(0), Some(limit(Some(2), None)));
        assert_eq!(changes.end(1), Some(pcf::Command::EndLimit.into()));
        assert_eq!(changes.end(1), None);
    }
}
