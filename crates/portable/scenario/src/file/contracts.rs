//! The section `contracts` as written, and who has which contract.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_types::{ServiceArea, Tac};
use schemars::JsonSchema;
use serde::Deserialize;

use super::data::DataFile;
use super::profiles::{MixFile, PortionFile};
use super::timeline::RatesFile;
use super::values::TacText;
use super::{File, GroupFile, Problems, present, without_default};
use crate::{Contract, ContractMix, Contracts, Name, Rates, ServedAreas, spanned::Spanned};

/// The section `contracts`.
pub(super) type ContractFiles = BTreeMap<Name, Spanned<ContractFile>>;

/// What the network lets a phone do. As soon as a file has contracts, phones, gNBs and UPFs keep to
/// all rates, also to the usual ones of phones without a contract.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Contract")]
pub(super) struct ContractFile {
    /// The most that each data session may use. If absent, 50 Mbit/s up and 100 Mbit/s down.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    session_rate: Option<Spanned<RatesFile>>,
    /// The most that all data sessions of a phone may use together. If absent, 1 Gbit/s in each
    /// direction.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    phone_rate: Option<Spanned<RatesFile>>,
    /// How much data it includes, and what comes then. If absent, nothing is counted.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "DataFile", transform = without_default)]
    pub(super) data: Option<Spanned<DataFile>>,
    /// The tracking areas where the phone is not served: it is registered there, but cannot use data. 1 to 16.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<TacText>", length(min = 1, max = 16), extend("uniqueItems" = true), transform = without_default)]
    not_served_in: Option<Areas>,
    /// The only tracking areas where the phone is served. 1 to 16. Does not go with `not_served_in`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<TacText>", length(min = 1, max = 16), extend("uniqueItems" = true), transform = without_default)]
    served_only_in: Option<Areas>,
}

/// Tracking areas as written.
type Areas = Spanned<Vec<Spanned<Tac>>>;

impl ContractFile {
    pub(super) fn into_contract(self) -> Contract {
        let rates = |rates: Option<Spanned<RatesFile>>| {
            rates.map_or_default(|rates| Rates::new(rates.value.into_rates()))
        };
        let areas = |areas: Areas| areas.value.into_iter().map(|area| area.value).collect();
        let not_served_in = (self.not_served_in).map(|it| ServedAreas::NotServedIn(areas(it)));
        let served_only_in = (self.served_only_in).map(|it| ServedAreas::ServedOnlyIn(areas(it)));
        Contract {
            session_rate: rates(self.session_rate),
            phone_rate: rates(self.phone_rate),
            data: self.data.map(|data| data.value.into_data()),
            areas: not_served_in.or(served_only_in),
        }
    }
}

pub(super) fn into_mix(mix: Option<&Spanned<MixFile<Name>>>) -> Option<ContractMix> {
    let mix = mix?;
    let weights = mix.value.weights(mix.referenced);
    // The same mix has the same hash, however it is written.
    let common = weights.iter().map(|(.., part)| *part).fold(0, divisor);
    let weights = weights.into_iter();
    let weights = weights.map(|(name, _, part)| (name.clone(), part / common.max(1)));
    Some(ContractMix(weights.collect()))
}

/// The greatest number that divides both.
const fn divisor(mut one: u32, mut other: u32) -> u32 {
    while other > 0 {
        (one, other) = (other, one % other);
    }
    one
}

fn no_contract(name: &Name) -> String {
    format!("there is no contract named {name}")
}

/// How many of the phones with a mix can have one of some contracts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Having {
    Nobody,
    Some,
    All,
}

/// How many of those with this mix can have one of these contracts, which are sorted.
pub(super) fn having(mix: Option<&Spanned<MixFile<Name>>>, contracts: &[Name]) -> Having {
    let Some(mix) = mix else {
        return Having::Nobody;
    };
    let names = mix.value.names(mix.referenced).into_iter();
    let mut names = names.map(|(_, name)| name);
    let first = names.next().is_some_and(|name| contracts.contains(name));
    if names.all(|name| contracts.contains(name) == first) {
        return if first { Having::All } else { Having::Nobody };
    }
    Having::Some
}

/// Reports areas where no gNB is, those that are there twice, and too few or too many.
fn check_areas(listed: &Areas, known: &BTreeSet<Tac>, problems: &mut Problems) {
    if listed.value.is_empty() || listed.value.len() > ServiceArea::MAX_AREAS {
        let message = format!(
            "this needs 1 to {} tracking areas, because a phone cannot be told more",
            ServiceArea::MAX_AREAS
        );
        problems.add(listed.referenced, message);
        return;
    }
    let areas = listed.value.iter();
    for area in areas.clone().filter(|area| !known.contains(&area.value)) {
        let message = format!("no gNB is in tracking area {}", area.value);
        problems.add(area.referenced, message);
    }
    problems.repeats(
        areas.map(|area| (area.referenced, area.value)).collect(),
        |area, place| format!("tracking area {area} is already {place}"),
    );
}

impl File {
    /// The tracking areas of all gNBs.
    fn areas(&self) -> BTreeSet<Tac> {
        let gnbs = self.gnbs.values();
        gnbs.map(|gnb| gnb.tracking_area.value).collect()
    }

    /// Reports what is wrong in the contracts themselves and in profiles. Groups are
    /// checked on their own.
    pub(super) fn check_contracts(&self, problems: &mut Problems) {
        if self.contracts.len() > Contracts::MOST
            && let Some(last) = self.contracts.values().last()
        {
            let message = format!("a scenario has at most {} contracts", Contracts::MOST);
            problems.add(last.referenced, message);
        }
        let areas = self.areas();
        for contract in self.contracts.values() {
            let ContractFile {
                session_rate,
                phone_rate,
                data,
                not_served_in,
                served_only_in,
            } = &contract.value;
            self.check_who_counts(&contract.value, problems);
            if let Some(data) = data {
                data.value.check(problems);
            }
            if let (Some(_), Some(only)) = (not_served_in, served_only_in) {
                let message = "a contract has either `not_served_in` or `served_only_in`, not both";
                problems.add(only.referenced, message.to_owned());
            }
            for listed in [not_served_in, served_only_in].into_iter().flatten() {
                check_areas(listed, &areas, problems);
            }
            for (key, rate) in [("session_rate", session_rate), ("phone_rate", phone_rate)] {
                if let Some(rate) = rate
                    && rate.value.is_empty()
                {
                    let message = format!("`{key}` needs `uplink`, `downlink` or both");
                    problems.add(rate.referenced, message);
                }
            }
        }
        for profile in self.profiles.values() {
            self.check_contract_mix(profile.value.contract.as_ref(), problems);
            check_only_slice(&profile.value, problems);
        }
    }

    /// Reports a mix that does not say who gets which contract, or names one that does not exist.
    pub(super) fn check_contract_mix(
        &self,
        mix: Option<&Spanned<MixFile<Name>>>,
        problems: &mut Problems,
    ) {
        let Some(mix) = mix else { return };
        let names = mix.value.check(mix.referenced, "contract", problems);
        for (at, name) in names {
            if !self.contracts.contains_key(name) {
                problems.add(at, no_contract(name));
            }
        }
    }

    /// Reports phones of a group with a contract from one place and their only slice from another.
    pub(super) fn check_contract_of_group(&self, group: &GroupFile, problems: &mut Problems) {
        if let Some(mix) = &group.own.contract
            && group.is_listed
            && !matches!(mix.value, MixFile::One(_))
        {
            let message = "a single phone has one contract, so write only its name";
            problems.add(mix.referenced, message.to_owned());
            return;
        }
        self.check_contract_mix(group.own.contract.as_ref(), problems);
        if group.own.contract.is_some() && group.own.slice.is_some() {
            check_only_slice(&group.own, problems);
            return;
        }
        for portion in group.portions(&self.profiles) {
            let own = portion.keys.contract.is_some() && portion.keys.slice.is_some();
            if own || portion.contract().is_none() || portion.only_slice().is_none() {
                // If the profile has both, that has been reported already.
                continue;
            }
            let places = [&group.own.contract]
                .into_iter()
                .flatten()
                .map(|contract| contract.referenced)
                .chain(group.own.slice.as_ref().map(|slice| slice.referenced));
            for at in places {
                problems.add(at, both_say_slices());
            }
            break;
        }
    }

    /// Says which contracts of a mix are for nobody, because too few phones share it.
    fn say_empty_shares(&self, hints: &mut Problems) {
        let mut of_profiles = BTreeMap::new();
        let mut mixes = Vec::new();
        for group in self.groups.values() {
            if let Some(mix) = &group.own.contract {
                mixes.push((mix, group.count.value));
                continue;
            }
            for portion in group.portions(&self.profiles) {
                if let (Some(profile), Some(mix)) = (portion.name, portion.contract()) {
                    let (_, count) = of_profiles.entry(profile).or_insert((mix, 0_u32));
                    *count = count.saturating_add(portion.count);
                }
            }
        }
        mixes.extend(of_profiles.into_values());
        for (mix, all) in mixes.into_iter().filter(|(_, all)| *all > 0) {
            for part in mix.value.parts(mix.referenced, all) {
                if part.count == 0 {
                    let message = format!(
                        "no phone gets the contract {}, because this mix is for only {all}",
                        part.name
                    );
                    hints.add(part.at, message);
                }
            }
        }
    }

    /// What is not wrong in contracts, but probably not what somebody wants.
    pub(super) fn contract_hints(&self, hints: &mut Problems) {
        self.say_empty_shares(hints);
        let portions = self.groups.values();
        let portions = portions.flat_map(|group| group.portions(&self.profiles));
        let of_groups = portions.filter_map(|portion: PortionFile<'_>| portion.contract());
        let of_groups = of_groups.flat_map(|mix| mix.value.names(mix.referenced));
        let used: BTreeSet<_> = of_groups.map(|(_, name)| name).collect();
        let areas = self.areas();
        for (name, contract) in &self.contracts {
            if !used.contains(name) {
                let message = format!("nobody has the contract {name}");
                hints.add(contract.referenced, message);
            }
            let written = &contract.value;
            let contract = written.clone().into_contract();
            if let Some(data) = &written.data {
                data.value.add_hints(&contract, hints);
            }
            if let Some(served) = &contract.areas
                && !areas.iter().any(|area| served.serves(*area))
                && let Some(at) = written.not_served_in.as_ref()
            {
                let message =
                    "these are the areas of all gNBs, so nobody with this contract is ever served";
                hints.add(at.referenced, message.to_owned());
            }
            let Some(rates) = &written.phone_rate else {
                continue;
            };
            let phone_rate = contract.phone_rate;
            let session = contract.session_rate.or(Contract::USUAL_SESSION_RATE);
            let session = [session.0, session.1];
            let directions = ["uplink", "downlink"].into_iter().zip(session);
            let phone = [phone_rate.uplink, phone_rate.downlink];
            let too_high = directions
                .zip(phone)
                .filter(|((_, session), phone)| phone.is_some_and(|phone| phone > *session));
            let too_high: Vec<_> = too_high
                .map(|((direction, _), _)| format!("`{direction}`"))
                .collect();
            if !too_high.is_empty() {
                let message = format!(
                    "`phone_rate` of the contract {name} has a higher {} than one data session may \
                     use, so a phone with one session never gets that much. Maybe `session_rate` has to be \
                     higher too",
                    too_high.join(" and ")
                );
                hints.add(rates.referenced, message);
            }
        }
    }
}

fn both_say_slices() -> String {
    "a phone with a contract cannot have `slice` yet, because contracts will say themselves which slices it may use"
        .to_owned()
}

/// Reports a group or profile that has both a contract and an only slice.
fn check_only_slice(keys: &super::profiles::ProfileFile, problems: &mut Problems) {
    if let (Some(_), Some(slice)) = (&keys.contract, &keys.slice) {
        problems.add(slice.referenced, both_say_slices());
    }
}
