//! The section `contracts` as written, and who has which contract.

use std::fmt;

use rusty_core_codec::session::{BitRate, FlowRates, SliceRates};
use rusty_core_types::{
    Gather as _, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::Location;

use super::data::DataFile;
use super::flows::{FlowFile, FlowFiles, into_flows};
use super::profiles::{MixFile, PortionFile};
use super::timeline::RatesFile;
use super::values::{AdmissionPriority, FiveQiNumber, ServingPriority};
use super::{File, GroupFile, Problems, SliceText, present, without_default};
use crate::{Contract, ContractMix, Contracts, Name, Rates, spanned::Spanned};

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
    /// The most that all data sessions of a phone in one slice may use together, by slice. Unlike the other two, it
    /// includes flows with a guaranteed rate. At most eight slices. If absent, there is no such limit.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "crate::file::SchemaMap<SliceText, RatesFile>", extend("minProperties" = 1, "maxProperties" = 8), transform = without_default)]
    slice_rate: Option<Spanned<SliceRateFiles>>,
    /// The number that says how the ordinary flow of each data session is treated (5QI, TS 23.501 table
    /// 5.7.4-1). If absent, 9, for traffic without special needs.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FiveQiNumber", transform = without_default)]
    five_qi: Option<Spanned<FiveQiNumber>>,
    /// When it is the turn of this flow in a full cell. The lowest number goes first. If absent, what the
    /// 5QI says, which is 90 for 9.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ServingPriority", transform = without_default)]
    serving_priority: Option<Spanned<ServingPriority>>,
    /// Whose flows with a guaranteed rate get in first when a cell has no room for all of them. The lowest
    /// number gets in first, also in the place of others. If absent, 8. A flow can have its own.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "AdmissionPriority", transform = without_default)]
    admission_priority: Option<Spanned<AdmissionPriority>>,
    /// How much data it includes, and what comes then. If absent, nothing is counted.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "DataFile", transform = without_default)]
    pub(super) data: Option<Spanned<DataFile>>,
    /// Flows of their own for some streams of the phone, by name. If absent, everything is in the
    /// ordinary flow of its data session. Needs `pcf` in `network`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "crate::file::SchemaMap<Name, FlowFile>", extend("minProperties" = 1), transform = without_default)]
    pub(super) flows: Option<Spanned<FlowFiles>>,
}

/// Rates by slice, as often as they are written.
#[derive(Clone)]
struct SliceRateFiles(Vec<(Spanned<Snssai>, Spanned<RatesFile>)>);

impl<'de> Deserialize<'de> for SliceRateFiles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BySlice;

        impl<'de> Visitor<'de> for BySlice {
            type Value = SliceRateFiles;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("rates by slice, such as {\"1\": {downlink: 5Mbps}}")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut all = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    all.push(entry);
                }
                Ok(SliceRateFiles(all))
            }
        }

        deserializer.deserialize_map(BySlice)
    }
}

impl ContractFile {
    /// Whether a phone with it can send and get nothing any more once its data is used up.
    pub(super) fn stops(&self) -> bool {
        self.data.as_ref().is_some_and(|data| data.value.stops())
    }

    pub(super) fn into_contract(self) -> Contract {
        let rates = |rates: Option<Spanned<RatesFile>>| {
            rates.map_or_default(|rates| Rates::new(rates.value.into_rates()))
        };
        Contract {
            session_rate: rates(self.session_rate),
            phone_rate: rates(self.phone_rate),
            slice_rate: self.slice_rate.map_or_default(|all| {
                let all = all.value.0.into_iter();
                all.map(|(slice, rate)| (slice.value, Rates::new(rate.value.into_rates())))
                    .gather()
            }),
            five_qi: self.five_qi.map(|number| number.value.0),
            serving_priority: self.serving_priority.map(|it| it.value.0),
            admission_priority: self.admission_priority.map(|it| it.value.0),
            data: self.data.map(|data| data.value.into_data()),
            flows: self.flows.map_or_default(|flows| into_flows(flows.value)),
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

impl File {
    /// Reports what is wrong in the contracts themselves and in profiles. Groups are
    /// checked on their own.
    pub(super) fn check_contracts(&self, problems: &mut Problems) {
        if self.contracts.len() > Contracts::MOST
            && let Some(last) = self.contracts.values().last()
        {
            let message = format!("a scenario has at most {} contracts", Contracts::MOST);
            problems.add(last.referenced, message);
        }
        for contract in self.contracts.values() {
            let ContractFile {
                session_rate,
                phone_rate,
                data,
                ..
            } = &contract.value;
            self.check_who_counts(&contract.value, problems);
            if let Some(data) = data {
                data.value.check(problems);
            }
            for (key, rate) in [("session_rate", session_rate), ("phone_rate", phone_rate)] {
                if let Some(rate) = rate
                    && rate.value.is_empty()
                {
                    let message = format!("`{key}` needs `uplink`, `downlink` or both");
                    problems.add(rate.referenced, message);
                }
            }
            self.check_slice_rate(&contract.value, problems);
        }
        for profile in self.profiles.values() {
            self.check_contract_mix(profile.value.contract.as_ref(), problems);
            check_only_slice(&profile.value, problems);
        }
    }

    fn check_slice_rate(&self, contract: &ContractFile, problems: &mut Problems) {
        let Some(rates) = &contract.slice_rate else {
            return;
        };
        let SliceRateFiles(all) = &rates.value;
        if all.is_empty() {
            let message = "`slice_rate` needs at least one slice".to_owned();
            problems.add(rates.referenced, message);
        }
        if all.len() > SliceRates::MOST {
            let message = format!(
                "`slice_rate` has {} slices, but a gNB takes the rates of at most {} (TS 38.413 §9.3.1.231)",
                all.len(),
                SliceRates::MOST
            );
            problems.add(rates.referenced, message);
        }
        for (slice, rate) in all {
            if !self
                .network
                .slices
                .value
                .iter()
                .any(|it| it.value == slice.value)
            {
                let message = format!("the network has no slice {}", slice.value);
                problems.add(slice.referenced, message);
            }
            if rate.value.is_empty() {
                let message = format!(
                    "the rate of slice {} needs `uplink`, `downlink` or both",
                    slice.value
                );
                problems.add(rate.referenced, message);
            }
        }
        let slices = all.iter().map(|(slice, _)| (slice.referenced, slice.value));
        problems.repeats(slices.collect(), |slice, place| {
            format!("the rate of slice {slice} is already {place}")
        });
        // A flow that is let in in no slice.
        let slices = self.slices_of_network();
        for (name, flow) in contract.flows.iter().flat_map(|flows| &flows.value) {
            let rates = flow.value.rates();
            if rates.is_some_and(|rates| has_no_room(contract, &slices, &[rates])) {
                let message = format!(
                    "the flow {name} is guaranteed more than `slice_rate` allows in any slice, so nobody can get it"
                );
                problems.add(flow.referenced, message);
            }
        }
    }

    fn slices_of_network(&self) -> BTreeSet<Snssai> {
        let slices = self.network.slices.value.iter();
        slices.map(|slice| slice.value).gather()
    }

    /// The slices that phones with a contract can get: those that they ask for, and the first one of the network, which
    /// is their default one. All if nobody has it.
    fn slices_with(&self, contract: &Name) -> BTreeSet<Snssai> {
        let mut slices = BTreeSet::new();
        for group in self.groups.values() {
            for portion in group.portions(&self.profiles) {
                let mix = portion.contract();
                let mut names = mix
                    .into_iter()
                    .flat_map(|mix| mix.value.names(mix.referenced));
                if names.any(|(_, name)| name == contract) {
                    slices.extend(self.network.slices.value.first().map(|slice| slice.value));
                    slices.extend(portion.requested_slices());
                }
            }
        }
        if slices.is_empty() {
            slices = self.slices_of_network();
        }
        slices
    }

    /// Says which guaranteed rates the `slice_rate` of a contract has no room for, unless that is wrong anyway.
    fn slice_rate_hints(&self, name: &Name, contract: &ContractFile, hints: &mut Problems) {
        let Some(rates) = &contract.slice_rate else {
            return;
        };
        let slices = self.slices_with(name);
        let flows = contract.flows.iter().flat_map(|flows| flows.value.values());
        let flows: Vec<_> = flows.filter_map(|flow| flow.value.guaranteed()).collect();
        let alone = flows
            .iter()
            .filter(|(_, rates)| has_no_room(contract, &slices, &[*rates]));
        let alone: Vec<_> = alone.map(|(at, _)| *at).collect();
        let all: Vec<_> = flows.iter().map(|(_, rates)| *rates).collect();
        if alone.is_empty() && has_no_room(contract, &slices, &all) {
            let message = "the flows of this contract are guaranteed more together than `slice_rate` allows in any \
                           slice, so the first gNB of a phone never keeps to all of them in one slice";
            hints.add(rates.referenced, message.to_owned());
        }
        for at in alone {
            let message = "`slice_rate` never allows that much in the slices that phones with this contract get, so \
                           the first gNB of a phone never guarantees that";
            hints.add(at, message.to_owned());
        }
        let sent = self.streams_by_contract();
        for step in self.timeline.values() {
            let slices = step
                .slice()
                .map_or_else(|| slices.clone(), |slice| [slice].into());
            let flows = step.flows().into_iter();
            let flows = flows.flat_map(|flows| flows.value.values());
            // Those that a phone with this contract gets.
            let flows = flows.filter(|flow| {
                let mut streams = flow.value.streams();
                streams.any(|stream| sent.contains(&(name.clone(), stream.clone())))
            });
            for (at, rates) in flows.filter_map(|flow| flow.value.guaranteed()) {
                if has_no_room(contract, &slices, &[rates]) {
                    let message = format!(
                        "the `slice_rate` of the contract {name} never allows that much here, so the first gNB of a \
                         phone with it never guarantees that"
                    );
                    hints.add(at, message);
                }
            }
        }
    }

    /// Whether a phone can have a highest rate in a slice.
    pub(super) fn has_slice_rates(&self) -> bool {
        let mut contracts = self.contracts.values();
        contracts.any(|contract| contract.value.slice_rate.is_some())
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
        let used = self.used_contracts();
        for (name, contract) in &self.contracts {
            if !used.contains(name) {
                let message = format!("nobody has the contract {name}");
                hints.add(contract.referenced, message);
            }
            self.slice_rate_hints(name, &contract.value, hints);
            let written = &contract.value;
            let contract = written.clone().into_contract();
            if let Some(data) = &written.data {
                data.value.add_hints(&contract, hints);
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

    /// The first place that says who goes first in a full cell.
    pub(super) fn serving_priority(&self) -> Option<Location> {
        let contracts = self.contracts.values();
        let contracts = contracts.flat_map(|contract| {
            let ContractFile {
                serving_priority,
                data,
                ..
            } = &contract.value;
            let after_data = data.as_ref().and_then(|data| data.value.serving_priority());
            [serving_priority.as_ref(), after_data]
                .into_iter()
                .flatten()
        });
        let flows = self.flows().flat_map(|flows| flows.value.values());
        let flows = flows.filter_map(|flow| flow.value.serving_priority.as_ref());
        let steps = self.timeline.values();
        let steps = steps.filter_map(|step| step.serving_priority());
        let mut all = contracts.chain(flows).chain(steps);
        all.next().map(|priority| priority.referenced)
    }

    /// The first place that says who gets in first when a cell is full, and whether there is anything that a cell
    /// can refuse.
    pub(super) fn admission_priority(&self) -> Option<(Location, bool)> {
        let contracts = self.contracts.values();
        let contracts = contracts.filter_map(|contract| contract.value.admission_priority.as_ref());
        let flows = || self.flows().flat_map(|flows| flows.value.values());
        let of_flows = flows().filter_map(|flow| flow.value.admission_priority.as_ref());
        let place = contracts.chain(of_flows).next()?.referenced;
        Some((place, flows().any(|flow| flow.value.is_guaranteed())))
    }

    /// The contracts that somebody can have.
    pub(super) fn used_contracts(&self) -> BTreeSet<&Name> {
        let portions = self.groups.values();
        let portions = portions.flat_map(|group| group.portions(&self.profiles));
        let of_groups = portions.filter_map(|portion: PortionFile<'_>| portion.contract());
        let of_groups = of_groups.flat_map(|mix| mix.value.names(mix.referenced));
        of_groups.map(|(_, name)| name).gather()
    }
}

fn both_say_slices() -> String {
    "a phone with a contract cannot have `slice` yet, because contracts will say themselves which slices it may use"
        .to_owned()
}

/// Whether all of these together are guaranteed more than the `slice_rate` of a contract allows, in each of these
/// slices.
fn has_no_room(contract: &ContractFile, slices: &BTreeSet<Snssai>, flows: &[FlowRates]) -> bool {
    let Some(SliceRateFiles(all)) = contract.slice_rate.as_ref().map(|rates| &rates.value) else {
        return false;
    };
    let sum = |rate: fn(&FlowRates) -> BitRate| {
        let rates = flows.iter().map(|flow| rate(flow).get());
        rates.fold(0, u64::saturating_add)
    };
    let uplink = sum(|flow| flow.guaranteed_uplink);
    let downlink = sum(|flow| flow.guaranteed_downlink);
    let is_too_much = |slice: &Snssai| {
        let rate = all.iter().find(|(other, _)| other.value == *slice);
        let most = rate.map_or((None, None), |(_, rate)| rate.value.clone().into_rates());
        most.0.is_some_and(|most| uplink > most.get())
            || most.1.is_some_and(|most| downlink > most.get())
    };
    !slices.is_empty() && slices.iter().all(is_too_much)
}

/// Reports a group or profile that has both a contract and an only slice.
fn check_only_slice(keys: &super::profiles::ProfileFile, problems: &mut Problems) {
    if let (Some(_), Some(slice)) = (&keys.contract, &keys.slice) {
        problems.add(slice.referenced, both_say_slices());
    }
}
