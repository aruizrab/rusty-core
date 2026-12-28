//! Groups of phones, and the phones that they stand for.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use rusty_core_node::Time;
use rusty_core_radio::{Mobility, Route};
use rusty_core_types::{Snssai, Supi};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    Authentication, Device, GroupTraffic, Movement, Name, Phone, Scenario, Subscription,
    timeline::{Member, StepsByWho},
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
    /// The gNBs that its phones connect to, in turn: keys of [`Scenario::gnbs`]. Phones with
    /// [`mobility`](Self::mobility) can use each of them instead.
    pub gnbs: Vec<Name>,
    /// What the core knows about its phones.
    pub subscription: Subscription,
    /// How its phones and the core authenticate each other.
    #[serde(skip_serializing_if = "Authentication::is_default")]
    pub authentication: Authentication,
    /// The only slice in their subscription. If absent, they may use every slice of the
    /// network.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slice: Option<Snssai>,
    /// The slices that its phones ask for, up to 8. If absent, they ask for none, and the core
    /// gives them the default one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requested_slices: Vec<Snssai>,
    /// How long after it starts to register each phone opens a data session, or later once it is
    /// registered. That is each time that it registers. If absent, it does not.
    #[serde(
        serialize_with = "optional_nanos",
        skip_serializing_if = "Option::is_none"
    )]
    pub open_session_after: Option<Duration>,
    /// What kind of device its phones are. This is only a label, because `traffic` says what
    /// they send.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
    /// What each phone sends once it opens its data session. If absent, nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traffic: Option<GroupTraffic>,
    /// How its phones move. If absent, they are nowhere, and always hear their gNB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mobility: Option<Mobility>,
}

/// How long before the end of the run the phones stop sending traffic. This is our choice,
/// and much longer than a packet needs in both directions.
pub(crate) const LAST_ANSWERS: Duration = Duration::from_secs(1);

impl Group {
    /// The identity of the phone with this position, from 0.
    pub(crate) fn supi(&self, index: u32) -> Supi {
        let supi = self.first_supi.plus(index);
        supi.expect("a valid scenario has enough identities")
    }

    /// How the phone with this position moves, from `start` on.
    fn movement(
        &self,
        seed: u64,
        index: u32,
        start: Duration,
        gnbs: &Arc<[Name]>,
    ) -> Option<Box<Movement>> {
        let mobility = self.mobility.clone()?;
        let key = random_bits("movement", seed, self.supi(index));
        Some(Box::new(Movement {
            route: Route::new(mobility, key, Time::ZERO.after(start)),
            gnbs: Arc::clone(gnbs),
        }))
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
        let steps = StepsByWho::new(self);
        for (group_name, group) in &self.groups {
            let all: Arc<[Name]> = group.gnbs.as_slice().into();
            let gnbs = group.gnbs.iter().cycle();
            phones.extend((0..group.count).zip(gnbs).map(|(index, gnb)| {
                let name = group_name.of_phone(index);
                // Somebody can still tell a phone to register for which there is no such step.
                let start = group.mobility.as_ref().and_then(|_| {
                    let member = Member::of(group_name, group, index, &name);
                    steps.first_registration(&member)
                });
                let phone = Phone {
                    supi: group.supi(index),
                    gnb: gnb.clone(),
                    subscription: group.subscription,
                    authentication: group.authentication,
                    slice: group.slice,
                    requested_slices: group.requested_slices.clone(),
                    movement: group.movement(
                        self.seed,
                        index,
                        start.unwrap_or(Duration::MAX),
                        &all,
                    ),
                };
                (name, phone)
            }));
        }
        phones
    }

    /// How many phones it has, with those of the groups. This takes no time, however many there
    /// are.
    #[must_use]
    pub fn phone_count(&self) -> u64 {
        let in_groups = self.groups.values().map(|group| u64::from(group.count));
        self.phones.len() as u64 + in_groups.sum::<u64>()
    }

    /// The identity of the phone with this name, also if it is in a group, and what the core knows
    /// about it.
    #[must_use]
    pub fn subscriber(&self, phone: &Name) -> Option<(Supi, Subscription)> {
        if let Some(phone) = self.phones.get(phone) {
            return Some((phone.supi, phone.subscription));
        }
        let (group, number) = phone.as_phone_of_group()?;
        let group = self.groups.get(&group)?;
        let index = number.checked_sub(1).filter(|index| *index < group.count)?;
        Some((group.supi(index), group.subscription))
    }
}

impl Name {
    /// What the phone with this position, from 0, in the group with this name is called.
    pub(crate) fn of_phone(&self, index: u32) -> Self {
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
pub(crate) fn random_time(purpose: &str, seed: u64, supi: Supi, limit: Duration) -> Duration {
    let nanos = random_below(purpose, seed, supi, limit.as_nanos());
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// Whether a phone sends real packets, if this share of the phones does. A phone that does
/// also does with every larger share.
pub(crate) fn is_real(seed: u64, supi: Supi, percent: u8) -> bool {
    random_below("real packets", seed, supi, 100) < percent.into()
}

/// A number from zero up to `limit`, but not `limit` itself unless that is zero.
fn random_below(purpose: &str, seed: u64, supi: Supi, limit: u128) -> u128 {
    (u128::from(random_bits(purpose, seed, supi)) * limit) >> 64
}

fn random_bits(purpose: &str, seed: u64, supi: Supi) -> u64 {
    let hash = Sha256::digest(format!("rusty-core random time/{purpose}/{seed}/{supi}"));
    u64::from_be_bytes(std::array::from_fn(|i| hash[i]))
}

#[expect(clippy::ref_option, reason = "serde passes a reference to the field")]
fn optional_nanos<S: serde::Serializer>(
    value: &Option<Duration>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(|value| value.as_nanos()).serialize(serializer)
}
