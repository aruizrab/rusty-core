//! What the network lets a phone do, and which phones have which contract.

use std::time::Duration;

use rusty_core_codec::session::{ArpPriority, BitRate, FiveQi, FlowRates, PriorityLevel};
use rusty_core_types::{
    Gather as _, Snssai, Supi,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
};
use serde::{Deserialize, Serialize};

use crate::{
    Mix, Name, ProfileName, Scenario, as_nanos, as_nanos_if_there, chance, profile::rounded,
};

/// What the network lets a phone do. What is absent is as for a phone without a contract.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Contract {
    /// The most of each data session.
    #[serde(skip_serializing_if = "Rates::is_absent")]
    pub session_rate: Rates,
    /// The most of all data sessions of a phone together.
    #[serde(skip_serializing_if = "Rates::is_absent")]
    pub phone_rate: Rates,
    /// The most of all data sessions of a phone in one slice together, with their flows with a guaranteed rate.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub slice_rate: BTreeMap<Snssai, Rates>,
    /// How the ordinary flow of each data session is treated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_qi: Option<FiveQi>,
    /// When it is the turn of that flow in a full cell, if it is not what its 5QI says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_priority: Option<PriorityLevel>,
    /// Who gets in first when there is no room, for its data sessions and for flows that don't say it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_priority: Option<ArpPriority>,
    /// How much data it includes. If absent, nothing is counted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<IncludedData>,
    /// Flows of their own for some streams of the phone, by name. No stream is in two of them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub flows: BTreeMap<Name, Flow>,
}

/// How much data a phone may use, all its data sessions together, and what comes then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct IncludedData {
    /// How many octets it may use in each period, in both directions together.
    pub included: u64,
    /// How many of them are gone when the run starts. At most all.
    #[serde(skip_serializing_if = "is_zero")]
    pub used_before: u64,
    /// After this time, a new period begins with the full amount. If absent, none does.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub renews_every: Option<Duration>,
    /// When that happens first. If absent, after one period.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_renewal: Option<FirstRenewal>,
    /// What happens when all of it is used up.
    pub then: Then,
}

/// When the first new period begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstRenewal {
    /// This long after the start of the run.
    At(#[serde(serialize_with = "as_nanos")] Duration),
    /// At a time within one period, drawn by each phone.
    Random,
}

/// What happens to a phone that has used up its data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// All its traffic is dropped.
    Stop,
    /// It gets slower or less important. What is absent stays as before.
    SlowDown {
        /// The most of each data session.
        #[serde(skip_serializing_if = "Rates::is_absent")]
        session_rate: Rates,
        /// The most of all data sessions of the phone together.
        #[serde(skip_serializing_if = "Rates::is_absent")]
        phone_rate: Rates,
        /// How the ordinary flow of each data session is treated.
        #[serde(skip_serializing_if = "Option::is_none")]
        five_qi: Option<FiveQi>,
        /// When it is the turn of that flow in a full cell.
        #[serde(skip_serializing_if = "Option::is_none")]
        serving_priority: Option<PriorityLevel>,
    },
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference to the field"
)]
const fn is_zero(octets: &u64) -> bool {
    *octets == 0
}

impl IncludedData {
    /// When the first new period of this phone begins after the start of the run, if one does. `contract` is the name
    /// of its contract.
    #[must_use]
    pub fn first_renewal_of(&self, seed: u64, supi: Supi, contract: &Name) -> Option<Duration> {
        let every = self.renews_every?;
        Some(match self.first_renewal {
            None => every,
            Some(FirstRenewal::At(time)) => time,
            Some(FirstRenewal::Random) => {
                let purpose = format!("contract/{contract}/first_renewal");
                chance::time(&purpose, seed, &supi, every)
            }
        })
    }
}

/// A part of a data session that is treated in another way than the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Flow {
    /// The [streams](crate::GroupTraffic::streams) that it carries. It is in each data session that one of
    /// them uses.
    pub streams: BTreeSet<Name>,
    /// How it is treated.
    pub five_qi: FiveQi,
    /// When it is its turn in a full cell, if it is not what its 5QI says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serving_priority: Option<PriorityLevel>,
    /// Whether it gets in first when there is no room, if it is not what the contract says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_priority: Option<ArpPriority>,
    /// What it may use, exactly if its 5QI has a guaranteed rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rates: Option<FlowRates>,
}

/// The most in each direction, if there is something to say about it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Rates {
    /// The most that may be sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<BitRate>,
    /// The most that may be received.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<BitRate>,
}

impl Contract {
    /// What a data session may send and receive if nothing says it: 50 and 100 Mbit/s. This is our
    /// choice.
    pub const USUAL_SESSION_RATE: (BitRate, BitRate) =
        match (BitRate::new(50_000_000), BitRate::new(100_000_000)) {
            (Some(uplink), Some(downlink)) => (uplink, downlink),
            _ => panic!("valid rates"),
        };

    /// The same for all data sessions of a phone together: 1 Gbit/s each. This is our choice, more than what one of
    /// them may use.
    pub const USUAL_PHONE_RATE: (BitRate, BitRate) = match BitRate::new(1_000_000_000) {
        Some(rate) => (rate, rate),
        None => panic!("a valid rate"),
    };
}

impl Rates {
    pub(crate) const fn new((uplink, downlink): (Option<BitRate>, Option<BitRate>)) -> Self {
        Self { uplink, downlink }
    }

    /// What it says, uplink first, and the usual rates for the rest.
    #[must_use]
    pub fn or(self, usual: (BitRate, BitRate)) -> (BitRate, BitRate) {
        (
            self.uplink.unwrap_or(usual.0),
            self.downlink.unwrap_or(usual.1),
        )
    }

    const fn is_absent(&self) -> bool {
        self.uplink.is_none() && self.downlink.is_none()
    }
}

/// Contracts, each with the part of the phones that have it. They are sorted by their names, and the
/// parts count relative to their sum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ContractMix(pub(crate) Vec<(Name, u32)>);

/// Which phones of the groups have which contract.
#[derive(Debug, Clone, Default)]
pub struct Contracts {
    /// The first one stands for no contract.
    names: Vec<Option<Name>>,
    by_group: BTreeMap<Name, Mix>,
}

impl Contracts {
    /// The most that a file can have. This is our choice, so that one octet for each phone is enough.
    pub(crate) const MOST: usize = 200;

    /// The contract of the phone with this position, from 0, in this group.
    #[must_use]
    pub fn of(&self, group: &Name, index: u32) -> Option<&Name> {
        let place = self.by_group.get(group)?.portion(index);
        self.names.get(place)?.as_ref()
    }

    /// For each group in which somebody has a contract, the place of that of each phone in
    /// [`Contracts::names`].
    pub fn mixes(&self) -> impl Iterator<Item = (&Name, &Mix)> {
        self.by_group.iter()
    }

    /// All contracts, after one entry for none.
    #[must_use]
    pub fn names(&self) -> &[Option<Name>] {
        &self.names
    }
}

/// Who shares the parts of one mix among those that came into the run together.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Sharers<'a> {
    /// The phones of this group.
    Group(&'a Name),
    /// All with this profile.
    Profile(&'a ProfileName),
}

impl Scenario {
    /// Which phones of the groups have which contract.
    ///
    /// Each phone gets a number from the seed and its identity, and the contracts take the phones in the
    /// order of these numbers, so each has exactly as many as it should. If a profile has the mix,
    /// its phones in all groups share it. Phones that are added to a run share it only with others that
    /// are added at the same time, so nobody gets another contract because of them.
    #[must_use]
    pub fn group_contracts(&self) -> Contracts {
        if self.contracts.is_empty() {
            return Contracts::default();
        }
        let mut sharers: BTreeMap<(u64, Sharers<'_>), (&ContractMix, Vec<_>)> = BTreeMap::new();
        for (name, group) in &self.groups {
            let profiles = group.mix(self.seed);
            for index in 0..group.count {
                let (key, mix) = if let Some(mix) = &group.contract {
                    ((group.added_at, Sharers::Group(name)), mix)
                } else {
                    let portion = group.portions.get(profiles.portion(index));
                    let Some((profile, mix)) = portion.and_then(|portion| {
                        Some((portion.name.as_ref()?, portion.profile.contract.as_ref()?))
                    }) else {
                        continue;
                    };
                    ((group.added_at, Sharers::Profile(profile)), mix)
                };
                let phone = (rank(self.seed, group.supi(index)), name, index);
                match sharers.entry(key) {
                    Entry::Vacant(free) => {
                        free.insert((mix, vec![phone]));
                    }
                    Entry::Occupied(all) => all.into_mut().1.push(phone),
                }
            }
        }

        let places: BTreeMap<_, u8> = self.contracts.keys().zip(1..).gather();
        let mut found: BTreeMap<&Name, Vec<u8>> = BTreeMap::new();
        for (ContractMix(mix), mut phones) in sharers.into_values() {
            phones.sort_unstable();
            let all = u32::try_from(phones.len()).unwrap_or(u32::MAX);
            let whole = mix.iter().map(|(_, part)| *part).sum::<u32>().max(1);
            let mut phones = phones.into_iter();
            let (mut part_until, mut before) = (0, 0);
            for (contract, part) in mix {
                part_until += part;
                let until = rounded(all, part_until, whole);
                let own = usize::try_from(until - before).unwrap_or(usize::MAX);
                before = until;
                let place = places.get(contract).copied().unwrap_or_default();
                for (_, name, index) in phones.by_ref().take(own) {
                    let Some(group) = self.groups.get(name) else {
                        continue;
                    };
                    let count = usize::try_from(group.count).unwrap_or(usize::MAX);
                    let places = found.entry(name).or_insert_with(|| vec![0; count]);
                    let phone = usize::try_from(index)
                        .ok()
                        .and_then(|at| places.get_mut(at));
                    if let Some(phone) = phone {
                        *phone = place;
                    }
                }
            }
        }
        let found = found.into_iter();
        Contracts {
            names: std::iter::once(None)
                .chain(self.contracts.keys().cloned().map(Some))
                .collect(),
            by_group: found
                .map(|(name, places)| (name.clone(), Mix(places)))
                .gather(),
        }
    }
}

/// The number of a phone that decides about its contract. It has nothing to do with the one that
/// decides about its profile, so that no profile gets the better contracts.
fn rank(seed: u64, supi: Supi) -> u64 {
    chance::bits("contract", seed, &supi)
}
