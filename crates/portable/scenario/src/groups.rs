//! Groups of phones, and the phones that they stand for.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use rusty_core_node::Time;
use rusty_core_radio::{Mobility, Position, Route};
use rusty_core_types::{
    Gather as _, Supi,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};

use crate::{
    ContractMix, Contracts, FirstRenewal, GroupHabits, Movement, Name, Phone, Portion, Profile,
    ProfileName, Scenario, Subscription, What, chance,
};

/// Phones that belong together.
///
/// They are numbered from 1. The phone with number 7 in the group `sensors` is called
/// `sensors-7`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Group {
    /// How many phones it has.
    pub count: u32,
    /// Permanent identity of its first phone. Each other one is one higher than the one
    /// before.
    pub first_supi: Supi,
    /// The gNBs that its phones connect to, in turn: keys of [`Scenario::gnbs`]. Phones that are
    /// somewhere can use each of them instead.
    pub gnbs: Vec<Name>,
    /// Whether this is one phone that the file lists. It is like a group if it has a place or does
    /// something by itself, but its name is that of the phone, without a number.
    pub is_listed: bool,
    /// Of 100 phones, how many can use two gNBs at once. It is the chance of each.
    pub two_gnbs_percent: u8,
    /// Its phones by what they are and do, at least one portion. Each has a name if there are
    /// several, and they are in the order of these names.
    pub portions: Vec<Portion>,
    /// Which contracts its phones have, if the group says that and not their profiles.
    pub contract: Option<ContractMix>,
    /// Which text brought it into the run, if its phones share the contracts of a profile with others that
    /// came with it: 0 for the scenario itself. It is not a part of the hash.
    pub(crate) added_at: u64,
}

/// A phone, and what it got from its group and the seed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Member<'a> {
    /// What the phone is called.
    pub name: Name,
    /// Its permanent identity.
    pub supi: Supi,
    /// Its group, if it is in one.
    pub group: Option<&'a Name>,
    /// Its profile, if it has one.
    pub profile: Option<&'a ProfileName>,
    /// The preset of which this is made, if it is.
    pub preset: Option<&'a ProfileName>,
    /// Its contract, if it has one.
    pub contract: Option<Name>,
    /// What the seed decided for it once and for the whole run, by the key in the file. The place
    /// of a phone that stays there is its `position`, in centimeters. Numbers of its traffic have the way
    /// to them, such as `traffic/video/downlink/rate`: nanoseconds, octets or bits per second.
    pub values: BTreeMap<Cow<'static, str>, Value>,
}

/// If the group says itself what its phones are, the hash has that without a portion around it.
impl Serialize for Group {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Written<'a> {
            count: u32,
            first_supi: Supi,
            gnbs: &'a [Name],
            #[serde(skip_serializing_if = "Option::is_none")]
            contract: Option<&'a ContractMix>,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            is_listed: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            two_gnbs_percent: Option<u8>,
            #[serde(flatten)]
            phones: Phones<'a>,
        }

        #[derive(Serialize)]
        #[serde(untagged)]
        enum Phones<'a> {
            Alike(&'a Profile),
            Mixed { portions: &'a [Portion] },
        }

        Written {
            count: self.count,
            first_supi: self.first_supi,
            gnbs: &self.gnbs,
            contract: self.contract.as_ref(),
            is_listed: self.is_listed,
            two_gnbs_percent: (self.two_gnbs_percent > 0).then_some(self.two_gnbs_percent),
            phones: match self.portions.as_slice() {
                [
                    Portion {
                        name: None,
                        profile,
                        ..
                    },
                ] => Phones::Alike(profile),
                portions => Phones::Mixed { portions },
            },
        }
        .serialize(serializer)
    }
}

/// When the phones stop sending traffic in a run that ends then.
#[must_use]
pub const fn traffic_end(stop: Duration) -> Duration {
    stop.saturating_sub(LAST_ANSWERS)
}

/// How long before the end of the run the phones stop sending traffic. This is our choice,
/// and much longer than a packet needs in both directions.
const LAST_ANSWERS: Duration = Duration::from_secs(1);

impl Group {
    /// Its phones by their numbers, if the group has this name.
    fn members<'a>(
        &'a self,
        name: &'a Name,
        seed: u64,
        contracts: &Arc<Contracts>,
    ) -> impl Iterator<Item = Member<'a>> + use<'a> {
        let contracts = Arc::clone(contracts);
        let mix = self.mix(seed);
        (0..self.count).filter_map(move |index| {
            let portion = self.portions.get(mix.portion(index))?;
            Some(Member {
                name: self.name_of(name, index),
                supi: self.supi(index),
                group: (!self.is_listed).then_some(name),
                profile: portion.name.as_ref(),
                preset: portion.preset.as_ref(),
                contract: contracts.of(name, index).cloned(),
                values: self.drawn(&portion.profile, seed, index),
            })
        })
    }

    /// What the phone with this position, from 0, is called if the group has this name.
    fn name_of(&self, name: &Name, index: u32) -> Name {
        if self.is_listed {
            name.clone()
        } else {
            name.of_member(index)
        }
    }

    /// The identity of the phone with this position, from 0.
    ///
    /// # Panics
    ///
    /// If the identities end before it, which no phone of a valid group does.
    #[must_use]
    pub fn supi(&self, index: u32) -> Supi {
        let supi = self.first_supi.plus(index);
        supi.expect("a valid scenario has enough identities")
    }

    /// Where the phone with this position is and goes.
    fn route(&self, profile: &Profile, seed: u64, index: u32) -> Option<Route> {
        let mobility = profile.mobility.clone()?;
        let key = chance::bits("movement", seed, &self.supi(index));
        Some(Route::new(mobility, key, Time::ZERO))
    }

    /// What the seed decides once for the phone with this position, by the key in the file.
    fn drawn(
        &self,
        profile: &Profile,
        seed: u64,
        index: u32,
    ) -> BTreeMap<Cow<'static, str>, Value> {
        let mut values = profile.drawn(seed, self.supi(index));
        if let Some(Mobility::Still(_)) = profile.mobility
            && let Some(mut route) = self.route(profile, seed, index)
        {
            let Position { x, y } = route.position(Time::ZERO);
            values.insert("position".into(), json!({ "x": x, "y": y }));
        }
        if (1..100).contains(&self.two_gnbs_percent) {
            values.insert("two_gnbs".into(), self.can_use_two(seed, index).into());
        }
        values
    }

    /// Whether the phone with this position can use two gNBs at once.
    fn can_use_two(&self, seed: u64, index: u32) -> bool {
        let bits = chance::bits("two gNBs", seed, &self.supi(index));
        chance::is_in_share(self.two_gnbs_percent, bits)
    }

    /// How the phone with this position moves.
    fn movement(
        &self,
        profile: &Profile,
        seed: u64,
        index: u32,
        gnbs: &Arc<[Name]>,
    ) -> Option<Box<Movement>> {
        Some(Box::new(Movement {
            route: self.route(profile, seed, index)?,
            gnbs: Arc::clone(gnbs),
            can_use_two: self.can_use_two(seed, index),
        }))
    }
}

/// The profile and the contract of a phone.
type Kind<'a> = (Option<&'a ProfileName>, Option<&'a Name>);

impl Group {
    /// Each profile with each contract that at least one phone of this group, which has this name, has.
    fn kinds<'a>(&'a self, name: &Name, seed: u64, contracts: &'a Contracts) -> BTreeSet<Kind<'a>> {
        if contracts.names().is_empty() {
            let there = self.counts().filter(|(_, count)| *count > 0);
            return there
                .map(|(portion, _)| (portion.name.as_ref(), None))
                .gather();
        }
        let mix = self.mix(seed);
        let kinds = (0..self.count).map(|index| {
            let portion = self.portions.get(mix.portion(index));
            let profile = portion.and_then(|portion| portion.name.as_ref());
            (profile, contracts.of(name, index))
        });
        kinds.gather()
    }
}

impl Scenario {
    /// When the phones stop sending traffic, so that what they asked for still arrives.
    #[must_use]
    pub fn traffic_end(&self) -> Duration {
        traffic_end(self.stop.at)
    }

    /// All phones: those that the file lists and those of the groups.
    ///
    /// # Panics
    ///
    /// Never for a scenario that comes unchanged from [`Scenario::parse`].
    #[must_use]
    pub fn every_phone(&self) -> BTreeMap<Name, Phone> {
        let mut phones = self.phones.clone();
        let contracts = self.group_contracts();
        for (group_name, group) in &self.groups {
            let all: Arc<[Name]> = group.gnbs.as_slice().into();
            let mix = group.mix(self.seed);
            let gnbs = group.gnbs.iter().cycle();
            phones.extend((0..group.count).zip(gnbs).filter_map(|(index, gnb)| {
                let Portion { profile, .. } = group.portions.get(mix.portion(index))?;
                let phone = Phone {
                    supi: group.supi(index),
                    gnb: gnb.clone(),
                    subscription: profile.subscription,
                    authentication: profile.authentication,
                    slice: profile.slice,
                    requested_slices: profile.requested_slices.clone(),
                    contract: contracts.of(group_name, index).cloned(),
                    movement: group.movement(profile, self.seed, index, &all),
                };
                Some((group.name_of(group_name, index), phone))
            }));
        }
        phones
    }

    /// The phones that misbehave by themselves at times, because their habits say so.
    pub fn misbehaving_phones(&self) -> impl Iterator<Item = Supi> {
        let misbehaves = |portion: &Portion| {
            let habits = portion.profile.habits.as_ref();
            habits.is_some_and(GroupHabits::misbehave)
        };
        let groups = self.groups.values();
        let groups = groups.filter(move |group| group.portions.iter().any(misbehaves));
        groups.flat_map(move |group| {
            let mix = group.mix(self.seed);
            let is_one = move |index: &u32| {
                let portion = group.portions.get(mix.portion(*index));
                portion.is_some_and(misbehaves)
            };
            (0..group.count)
                .filter(is_one)
                .map(|index| group.supi(index))
        })
    }

    /// All phones, one after the other: those that the file lists, and then those of each group by
    /// their numbers.
    ///
    /// # Panics
    ///
    /// Never for a scenario that comes unchanged from [`Scenario::parse`].
    pub fn members(&self) -> impl Iterator<Item = Member<'_>> {
        let plain = self.phones.iter().map(|(name, phone)| Member {
            name: name.clone(),
            supi: phone.supi,
            group: None,
            profile: None,
            preset: None,
            contract: None,
            values: BTreeMap::new(),
        });
        let (single, groups): (Vec<_>, Vec<_>) =
            self.groups.iter().partition(|(_, group)| group.is_listed);
        let single = single.into_iter();
        let contracts = Arc::new(self.group_contracts());
        let single = single.flat_map(|(name, group)| group.members(name, self.seed, &contracts));
        let mut listed: Vec<_> = plain.chain(single).collect();
        listed.sort_by(|one, other| one.name.cmp(&other.name));
        let groups = groups.into_iter();
        let in_groups =
            groups.flat_map(move |(name, group)| group.members(name, self.seed, &contracts));
        let all = listed.into_iter().chain(in_groups);
        all.map(|phone| self.with_first_renewal(phone))
    }

    /// Adds when its data begins anew for the first time, if the seed decided that.
    fn with_first_renewal<'a>(&self, mut phone: Member<'a>) -> Member<'a> {
        if let Some(contract) = &phone.contract
            && let Some(data) = self.contracts.get(contract).and_then(|it| it.data)
            && data.first_renewal == Some(FirstRenewal::Random)
            && let Some(time) = data.first_renewal_of(self.seed, phone.supi, contract)
        {
            let nanos = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
            phone.values.insert("first_renewal".into(), nanos.into());
        }
        phone
    }

    /// Those of [`Self::members`] that were not there yet in `before`, from which this scenario
    /// [grew](crate::OpenScenario::add).
    pub fn members_since(&self, before: &Self) -> impl Iterator<Item = Member<'_>> {
        self.members().filter(|member| {
            let name = member.group.unwrap_or(&member.name);
            !before.phones.contains_key(name) && !before.groups.contains_key(name)
        })
    }

    /// The steps that choose phones by their profile or contract, although nobody has what they ask
    /// for.
    pub(crate) fn for_nobody(&self) -> impl Iterator<Item = &Name> {
        let contracts = self.group_contracts();
        let of_groups = self
            .groups
            .iter()
            .map(|(name, group)| (name, group.kinds(name, self.seed, &contracts)));
        let of_groups: BTreeMap<_, _> = of_groups.gather();
        let of_all: BTreeSet<_> = of_groups.values().flatten().copied().gather();
        let mut mixes = BTreeMap::new();
        let mut found = Vec::new();
        for (name, step) in &self.timeline {
            let What::Phones { who, .. } = &step.what else {
                continue;
            };
            if who.profiles.is_empty() && who.contracts.is_empty() {
                continue;
            }
            let fits = |&(profile, contract): &Kind<'_>| {
                fn is_in<T: PartialEq>(all: &[T], own: Option<&T>) -> bool {
                    all.is_empty() || own.is_some_and(|own| all.contains(own))
                }
                is_in(&who.profiles, profile) && is_in(&who.contracts, contract)
            };
            let mut has_it = |of: &Name| {
                if self.phones.contains_key(of) {
                    return fits(&(None, None));
                }
                if let Some(there) = of_groups.get(of) {
                    return there.iter().any(fits);
                }
                let Some((name, number)) = of.as_phone_of_group() else {
                    return false;
                };
                let Some(group) = self.groups.get(&name) else {
                    return false;
                };
                let index = number.saturating_sub(1);
                let contract = contracts.of(&name, index);
                let mix = mixes.entry(name).or_insert_with(|| group.mix(self.seed));
                let portion = group.portions.get(mix.portion(index));
                fits(&(portion.and_then(|portion| portion.name.as_ref()), contract))
            };
            let is_for_somebody = if who.of.is_empty() {
                of_all.iter().any(fits)
            } else {
                who.of.iter().any(&mut has_it)
            };
            if !is_for_somebody {
                found.push(name);
            }
        }
        found.into_iter()
    }

    /// How many phones it has, with those of the groups. This takes no time, however many there
    /// are.
    #[must_use]
    pub fn phone_count(&self) -> u64 {
        let in_groups = self.groups.values().map(|group| u64::from(group.count));
        self.phones.len() as u64 + in_groups.sum::<u64>()
    }

    /// The permanent identities of the phones whose devices the register does not allow.
    pub fn with_prohibited_devices(&self) -> impl Iterator<Item = Supi> {
        let eir = self.network.eir.iter();
        eir.flat_map(|eir| &eir.prohibited).flat_map(|name| {
            let phone = self.phones.get(name).map(|phone| phone.supi);
            let group = self.groups.get(name).into_iter();
            let group = group.flat_map(|group| (0..group.count).map(|index| group.supi(index)));
            phone.into_iter().chain(group)
        })
    }

    /// The identity of the phone with this name, also if it is in a group, and what the core knows
    /// about it.
    #[must_use]
    pub fn subscriber(&self, phone: &Name) -> Option<(Supi, Subscription)> {
        if let Some(phone) = self.phones.get(phone) {
            return Some((phone.supi, phone.subscription));
        }
        let listed = self.groups.get(phone).filter(|group| group.is_listed);
        let (group, number) = if let Some(group) = listed {
            (group, 1)
        } else {
            let (group, number) = phone.as_phone_of_group()?;
            let group = self.groups.get(&group).filter(|group| !group.is_listed);
            (group?, number)
        };
        let index = number.checked_sub(1).filter(|index| *index < group.count)?;
        let portion = group.portions.get(group.mix(self.seed).portion(index))?;
        Some((group.supi(index), portion.profile.subscription))
    }
}

impl Name {
    /// What the phone or gNB with this position, from 0, in the group with this name is called.
    pub(crate) fn of_member(&self, index: u32) -> Self {
        Self(format!("{}-{}", self.0, index + 1))
    }

    /// The name of the group and the number of the phone in it, from 1, if this can be the name of
    /// a phone in a group.
    #[must_use]
    pub fn as_phone_of_group(&self) -> Option<(Self, u32)> {
        let (group, number) = self.0.rsplit_once('-')?;
        if group.is_empty() || number.starts_with('0') {
            return None;
        }
        Some((Self(group.to_owned()), number.parse().ok()?))
    }
}
