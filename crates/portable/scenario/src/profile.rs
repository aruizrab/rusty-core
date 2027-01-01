//! What a phone is and does by itself, and which phones of a group have which profile.

use std::borrow::Cow;
use std::time::Duration;

use rusty_core_radio::Mobility;
use rusty_core_types::{Snssai, Supi, collections::BTreeMap};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Authentication, ContractMix, Group, GroupHabits, GroupTraffic, ProfileName, Source,
    Subscription, chance,
};

/// What phones are and do by themselves. Those of a group share it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Profile {
    /// What the core knows about them.
    pub subscription: Subscription,
    /// How they and the core authenticate each other.
    #[serde(skip_serializing_if = "Authentication::is_default")]
    pub authentication: Authentication,
    /// The only slice in their subscription. If absent, they may use every slice of the
    /// network.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slice: Option<Snssai>,
    /// The slices that they ask for, up to 8. If absent, they ask for none, and the core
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
    /// What each phone sends once it opens its data session. If absent, nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traffic: Option<GroupTraffic>,
    /// What they do one after the other instead, and when. If absent, always the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub habits: Option<GroupHabits>,
    /// How they move. If absent, they are nowhere, and always hear their gNB. Either all
    /// phones of a group have this or none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mobility: Option<Mobility>,
    /// Which contracts these phones have, in all groups together. Only a profile with a name has this, and
    /// only if [`Group::contract`] is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract: Option<ContractMix>,
}

impl Profile {
    /// What the seed decides once for this phone, by the key in the file.
    pub(crate) fn drawn(&self, seed: u64, supi: Supi) -> BTreeMap<Cow<'static, str>, Value> {
        let mut values = BTreeMap::new();
        for (source, traffic) in self.all_traffic() {
            if (1..100).contains(&traffic.real_percent) {
                let is_real = chance::sends_real_packets(traffic.real_percent, seed, &supi);
                values.insert("real_packets".into(), is_real.into());
            }
            let drawn = traffic.drawn(source, seed, supi);
            values.extend(drawn.map(|(key, value)| (key.into(), value.into())));
        }
        if let Some(habits) = &self.habits {
            values.extend(
                habits
                    .drawn(seed, supi)
                    .map(|(key, value)| (key.into(), value)),
            );
        }
        values
    }

    /// Everything that these phones can send by themselves, and where it comes from.
    pub fn all_traffic(&self) -> impl Iterator<Item = (Source<'_>, &GroupTraffic)> {
        let own = self.traffic.iter().map(|traffic| (Source::Own, traffic));
        let behaviors = self.habits.iter().flat_map(|habits| &habits.behaviors);
        own.chain(behaviors.filter_map(|(name, behavior)| {
            Some((Source::Behavior(name.as_str()), behavior.traffic.as_ref()?))
        }))
    }
}

/// The phones of a group that have the same profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Portion {
    /// What the profile is called, unless the group itself says what its phones are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<ProfileName>,
    /// The preset of which this profile is made. The hash leaves it out, because the values are
    /// in it.
    #[serde(skip)]
    pub preset: Option<ProfileName>,
    /// How many phones there are in this portion and all before it.
    pub until: u32,
    /// What these phones are and do.
    pub profile: Profile,
}

/// Which phone of a group belongs to which of its portions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mix(
    /// The place of the portion for each phone. Empty if there is only one.
    pub(crate) Vec<u8>,
);

impl Mix {
    /// The most portions that a group can have. More would have less than 1% each.
    pub(crate) const MOST: usize = 100;

    /// The place in [`Group::portions`] of the one to which the phone with this position belongs.
    /// Positions count from 0.
    #[must_use]
    pub fn portion(&self, index: u32) -> usize {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        self.0.get(index).copied().unwrap_or_default().into()
    }
}

impl Group {
    /// Which phones have which profile.
    ///
    /// Each phone gets a number from the seed and its identity. The portions take the phones in the order
    /// of these numbers, so each has exactly as many as it should.
    #[must_use]
    pub fn mix(&self, seed: u64) -> Mix {
        if self.portions.len() < 2 {
            return Mix::default();
        }
        let ranked = (0..self.count).map(|index| (rank(seed, self.supi(index)), index));
        let mut ranked: Vec<_> = ranked.collect();
        ranked.sort_unstable();
        let mut mix = vec![0; ranked.len()];
        let mut ranked = ranked.into_iter();
        let mut before = 0;
        for (portion, place) in self.portions.iter().zip(0..) {
            let own = portion.until.saturating_sub(before);
            before = portion.until;
            let own = usize::try_from(own).unwrap_or(usize::MAX);
            for (_, index) in ranked.by_ref().take(own) {
                let phone = usize::try_from(index).ok().and_then(|at| mix.get_mut(at));
                if let Some(phone) = phone {
                    *phone = place;
                }
            }
        }
        Mix(mix)
    }

    /// How many phones each of its portions has.
    pub fn counts(&self) -> impl Iterator<Item = (&Portion, u32)> {
        let before = self.portions.iter().map(|portion| portion.until);
        let before = std::iter::once(0).chain(before);
        let both = self.portions.iter().zip(before);
        both.map(|(portion, before)| (portion, portion.until.saturating_sub(before)))
    }

    /// Whether its phones are somewhere, so that they can hear one gNB better than another.
    #[must_use]
    pub fn has_place(&self) -> bool {
        let mut portions = self.portions.iter();
        portions.any(|portion| portion.profile.mobility.is_some())
    }
}

/// The number of a phone that decides about its profile. It stays the same in any mix.
fn rank(seed: u64, supi: Supi) -> u64 {
    chance::bits("profile", seed, &supi)
}

/// How many of `count` phones the portions have that make up `part` of `whole`, rounded to
/// the nearest number.
pub(crate) fn rounded(count: u32, part: u32, whole: u32) -> u32 {
    let (count, part, whole) = (u64::from(count), u64::from(part), u64::from(whole));
    let rounded = (2 * count * part + whole).checked_div(2 * whole);
    rounded.map_or(0, |rounded| u32::try_from(rounded).unwrap_or(u32::MAX))
}

#[expect(clippy::ref_option, reason = "serde passes a reference to the field")]
fn optional_nanos<S: serde::Serializer>(
    value: &Option<Duration>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(|value| value.as_nanos()).serialize(serializer)
}
