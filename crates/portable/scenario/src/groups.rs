//! Groups of phones, and the phones and steps that they stand for.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_types::{Snssai, Supi};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    Action, Name, OpenSession, Phone, Scenario, SessionType, Step, Subscription, as_nanos,
    file::DEFAULT_SESSION,
};

/// Phones that have the same configuration.
///
/// They are numbered from 1. The phone with number 7 in the group `sensors` is called
/// `sensors-7`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Group {
    /// How many phones it has.
    pub count: u32,
    /// Permanent identity of its first phone. Each other one is one higher than the one
    /// before.
    pub first_supi: Supi,
    /// The gNBs that its phones connect to, in turn: keys of [`Scenario::gnbs`].
    pub gnbs: Vec<Name>,
    /// What the core knows about its phones.
    pub subscription: Subscription,
    /// The only slice in their subscription. If absent, they may use every slice of the
    /// network.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slice: Option<Snssai>,
    /// When its phones register.
    pub arrival: Arrival,
    /// How long after its registration each phone opens a data session. If absent, it does
    /// not.
    #[serde(
        serialize_with = "optional_nanos",
        skip_serializing_if = "Option::is_none"
    )]
    pub open_session_after: Option<Duration>,
}

/// When the phones of a group register.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Arrival {
    /// Virtual time from which they arrive.
    #[serde(serialize_with = "as_nanos")]
    pub start: Duration,
    /// How they are spread from then on.
    pub pattern: ArrivalPattern,
}

/// How the arrivals of a group are spread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrivalPattern {
    /// All phones at once.
    Together,
    /// One phone after the other, always with this time in between.
    Steady(#[serde(serialize_with = "as_nanos")] Duration),
    /// Each phone at a random time before this much has passed.
    Random(#[serde(serialize_with = "as_nanos")] Duration),
}

impl Group {
    /// The identity of the phone with this position, from 0.
    fn supi(&self, index: u32) -> Supi {
        let supi = self.first_supi.plus(index);
        supi.expect("a valid scenario has enough identities")
    }

    /// When the phone with this position registers.
    fn arrival(&self, seed: u64, index: u32) -> Duration {
        let Arrival { start, pattern } = self.arrival;
        start
            + match pattern {
                ArrivalPattern::Together => Duration::ZERO,
                ArrivalPattern::Steady(every) => every * index,
                ArrivalPattern::Random(within) => {
                    random_time("arrival", seed, self.supi(index), within)
                }
            }
    }
}

impl Scenario {
    /// All phones: those that the file lists and those of the groups.
    ///
    /// # Panics
    ///
    /// Never for a scenario that comes unchanged from [`Scenario::parse`].
    #[must_use]
    pub fn every_phone(&self) -> BTreeMap<Name, Phone> {
        let mut phones = self.phones.clone();
        for (group_name, group) in &self.groups {
            let gnbs = group.gnbs.iter().cycle();
            phones.extend((0..group.count).zip(gnbs).map(|(index, gnb)| {
                let phone = Phone {
                    supi: group.supi(index),
                    gnb: gnb.clone(),
                    subscription: group.subscription,
                    slice: group.slice,
                };
                (group_name.of_phone(index), phone)
            }));
        }
        phones
    }

    /// Everything that happens, in order: the timeline and what the groups do.
    ///
    /// The step of a phone in a group depends only on the seed, its group and its own
    /// identity.
    ///
    /// # Panics
    ///
    /// Never for a scenario that comes unchanged from [`Scenario::parse`].
    #[must_use]
    pub fn every_step(&self) -> Vec<Step> {
        let mut steps = self.timeline.clone();
        for (group_name, group) in &self.groups {
            for index in 0..group.count {
                let phone = group_name.of_phone(index);
                let at = group.arrival(self.seed, index);
                steps.push(Step {
                    at,
                    phone: phone.clone(),
                    action: Action::Register,
                });
                if let Some(wait) = group.open_session_after {
                    let open = OpenSession {
                        session: DEFAULT_SESSION,
                        session_type: SessionType::default(),
                        dnn: None,
                    };
                    steps.push(Step {
                        at: at + wait,
                        phone,
                        action: Action::OpenSession(open),
                    });
                }
            }
        }
        // This keeps the order of steps at the same time.
        steps.sort_by_key(|step| step.at);
        steps
    }
}

impl Name {
    /// What the phone with this position, from 0, in the group with this name is called.
    fn of_phone(&self, index: u32) -> Self {
        Self(format!("{}-{}", self.0, index + 1))
    }

    /// The name of the group and the number of the phone in it, if this can be the name of
    /// a phone in a group.
    pub(crate) fn as_phone_of_group(&self) -> Option<(Self, u32)> {
        let (group, number) = self.0.rsplit_once('-')?;
        if group.is_empty() || number.starts_with('0') {
            return None;
        }
        Some((Self(group.to_owned()), number.parse().ok()?))
    }
}

/// A time from zero up to `limit`, but not `limit` itself unless that is zero. `purpose`
/// separates the random times of a phone.
///
/// It comes from a hash and not from the random stream of a node, because it has to stay the
/// same whatever else is in the scenario.
fn random_time(purpose: &str, seed: u64, supi: Supi, limit: Duration) -> Duration {
    let hash = Sha256::digest(format!("rusty-core random time/{purpose}/{seed}/{supi}"));
    let random = u64::from_be_bytes(std::array::from_fn(|i| hash[i]));
    let nanos = (u128::from(random) * limit.as_nanos()) >> 64;
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

#[expect(clippy::ref_option, reason = "serde passes a reference to the field")]
fn optional_nanos<S: serde::Serializer>(
    value: &Option<Duration>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(|value| value.as_nanos()).serialize(serializer)
}
