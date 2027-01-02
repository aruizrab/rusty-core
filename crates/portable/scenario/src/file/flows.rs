//! Flows of their own for some streams, as written in contracts and in `change_policy`.

use rusty_core_codec::session::{FiveQi, FlowRates};
use rusty_core_types::{
    Gather as _, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Location;

use super::timeline::RatesFile;
use super::values::{AdmissionPriority, ServingPriority};
use super::{File, Problems, present, without_default};
use crate::{Flow, Name, spanned::Spanned};

/// Flows by name.
pub(super) type FlowFiles = BTreeMap<Name, Spanned<FlowFile>>;

/// The most streams of a data session that can be in flows of their own. A phone has room for 16
/// packet filters (TS 24.501 §6.4.1.3), and the ordinary flow has one.
const MOST_STREAMS: usize = 15;

/// A part of a data session that is treated in another way than the rest: some streams of the phone's
/// `traffic`. It is there as long as the data session.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Flow")]
pub(super) struct FlowFile {
    /// The names of the streams that it carries. It is in each data session that one of them uses, and
    /// a phone without any of them does not get it.
    #[schemars(with = "Vec<Name>", length(min = 1), extend("uniqueItems" = true))]
    streams: Spanned<Vec<Spanned<Name>>>,
    /// The number that says how it is treated (5QI, TS 23.501 table 5.7.4-1), such as 1 for calls.
    #[schemars(with = "KnownFiveQi")]
    five_qi: Spanned<KnownFiveQi>,
    /// When it is its turn in a full cell. The lowest number goes first. If absent, what the 5QI says. What keeps
    /// to a guaranteed rate goes before all that has none.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ServingPriority", transform = without_default)]
    pub(super) serving_priority: Option<Spanned<ServingPriority>>,
    /// Whether it gets in first when a cell has no room for all guaranteed rates. The lowest number gets in first,
    /// also in the place of others. If absent, that of the contract. Only for a 5QI with a guaranteed rate.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "AdmissionPriority", transform = without_default)]
    pub(super) admission_priority: Option<Spanned<AdmissionPriority>>,
    /// What it gets even if there is not enough for all, in both directions. Only for a 5QI with a
    /// guaranteed rate, which needs it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    guaranteed: Option<Spanned<RatesFile>>,
    /// The most that it may use, in both directions. Only for a 5QI with a guaranteed rate, which
    /// needs it. Other flows share the rate of their data session.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    highest: Option<Spanned<RatesFile>>,
}

/// One of the numbers in TS 23.501 table 5.7.4-1.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "u8")]
#[schemars(!try_from)]
struct KnownFiveQi(#[schemars(with = "u8", extend("enum" = known()))] FiveQi);

fn known() -> Vec<u8> {
    let all = (1..=254).filter_map(FiveQi::new);
    let known = all.filter(|it| it.has_guaranteed_rate() || it.has_no_guaranteed_rate());
    known.map(FiveQi::get).collect()
}

impl TryFrom<u8> for KnownFiveQi {
    type Error = String;

    fn try_from(number: u8) -> Result<Self, String> {
        let known = known();
        let found = FiveQi::new(number).filter(|it| known.contains(&it.get()));
        found.map(Self).ok_or_else(|| {
            let known: Vec<_> = known.iter().map(u8::to_string).collect();
            format!("no 5QI {number}, expected one of {}", known.join(", "))
        })
    }
}

impl FlowFile {
    /// `None` if something is missing, which has been reported then.
    pub(super) fn rates(&self) -> Option<FlowRates> {
        let both = |rates: &Option<Spanned<RatesFile>>| {
            let (uplink, downlink) = rates.as_ref()?.value.clone().into_rates();
            uplink.zip(downlink)
        };
        let (guaranteed, highest) = (both(&self.guaranteed)?, both(&self.highest)?);
        Some(FlowRates {
            guaranteed_uplink: guaranteed.0,
            guaranteed_downlink: guaranteed.1,
            maximum_uplink: highest.0,
            maximum_downlink: highest.1,
        })
    }

    pub(super) const fn is_guaranteed(&self) -> bool {
        self.guaranteed.is_some()
    }

    /// The names of the streams that it carries.
    pub(super) fn streams(&self) -> impl Iterator<Item = &Name> {
        self.streams.value.iter().map(|stream| &stream.value)
    }

    /// Its rates, and where the guaranteed ones are.
    pub(super) fn guaranteed(&self) -> Option<(Location, FlowRates)> {
        Some((self.guaranteed.as_ref()?.referenced, self.rates()?))
    }

    pub(super) fn into_flow(self) -> Flow {
        Flow {
            five_qi: self.five_qi.value.0,
            serving_priority: self.serving_priority.as_ref().map(|it| it.value.0),
            admission_priority: self.admission_priority.as_ref().map(|it| it.value.0),
            rates: self.rates(),
            streams: self.streams.value.into_iter().map(|it| it.value).gather(),
        }
    }

    fn check(&self, problems: &mut Problems) {
        let KnownFiveQi(five_qi) = self.five_qi.value;
        let number = five_qi.get();
        for (key, rates) in [("guaranteed", &self.guaranteed), ("highest", &self.highest)] {
            let is_needed = five_qi.has_guaranteed_rate();
            let (at, message) = match rates {
                Some(rates) if !is_needed => {
                    let message =
                        format!("5QI {number} has no guaranteed rate, so leave out `{key}`");
                    (rates.referenced, message)
                }
                Some(rates) if !rates.value.has_both() => (
                    rates.referenced,
                    format!("`{key}` needs `uplink` and `downlink`"),
                ),
                None if is_needed => {
                    let message =
                        format!("5QI {number} has a guaranteed rate, so it needs `{key}`");
                    (self.five_qi.referenced, message)
                }
                _ => continue,
            };
            problems.add(at, message);
        }
        if let Some(priority) = &self.admission_priority
            && !five_qi.has_guaranteed_rate()
        {
            let message = format!(
                "5QI {number} has no guaranteed rate, so it always gets in. Leave out `admission_priority`"
            );
            problems.add(priority.referenced, message);
        }
        if let (Some(rates), Some(highest)) = (self.rates(), &self.highest)
            && (rates.maximum_uplink < rates.guaranteed_uplink
                || rates.maximum_downlink < rates.guaranteed_downlink)
        {
            let message = "`highest` is less than `guaranteed`".to_owned();
            problems.add(highest.referenced, message);
        }
        if self.streams.value.is_empty() {
            let message = "a flow needs at least one stream".to_owned();
            problems.add(self.streams.referenced, message);
        }
    }
}

pub(super) fn into_flows(flows: FlowFiles) -> BTreeMap<Name, Flow> {
    let flows = flows.into_iter();
    flows
        .map(|(name, flow)| (name, flow.value.into_flow()))
        .gather()
}

impl File {
    /// All guaranteed rates.
    pub(super) fn guaranteed(&self) -> impl Iterator<Item = (Location, FlowRates)> {
        let flows = self.flows().flat_map(|flows| flows.value.values());
        flows.filter_map(|flow| flow.value.guaranteed())
    }

    /// All flows, by where they are written together.
    pub(super) fn flows(&self) -> impl Iterator<Item = &Spanned<FlowFiles>> {
        let contracts = self.contracts.values();
        let contracts = contracts.filter_map(|contract| contract.value.flows.as_ref());
        let steps = self.timeline.values().filter_map(|step| step.flows());
        contracts.chain(steps)
    }

    /// Whether a flow has a rate of its own.
    pub(super) fn has_flows_with_rates(&self) -> bool {
        let mut flows = self.flows().flat_map(|flows| flows.value.values());
        flows.any(|flow| flow.value.highest.is_some())
    }

    pub(super) fn check_flows(&self, problems: &mut Problems) {
        let mut all = self.flows().peekable();
        if all.peek().is_none() {
            return;
        }
        let profiles = self.profiles.values().map(|profile| &profile.value);
        let groups = self.groups.values().map(|group| &group.own);
        let sent: Vec<_> = profiles
            .chain(groups)
            .filter_map(|keys| Some((keys.traffic_place()?, keys.streams()?)))
            .collect();
        let known: BTreeSet<_> = sent.iter().flat_map(|(_, streams)| streams.keys()).gather();
        let mut used = BTreeSet::new();
        let mut added = None;
        for flows in all {
            if problems.has_known() && !problems.is_known(flows.referenced) {
                added = Some(flows.referenced);
            }
            if self.network.pcf.is_none() {
                let message = if problems.has_known() {
                    "`flows` need a `pcf`, but the run has none, and that cannot change"
                } else {
                    "`flows` need the function that decides about them, so add `pcf: {}` to `network`"
                };
                problems.add(flows.referenced, message.to_owned());
            }
            if flows.value.is_empty() {
                let message = "`flows` holds at least one flow".to_owned();
                problems.add(flows.referenced, message);
            }
            let mut streams = Vec::new();
            for flow in flows.value.values() {
                flow.value.check(problems);
                let own = flow.value.streams.value.iter();
                streams.extend(own.map(|stream| (stream.referenced, &stream.value)));
            }
            for (at, stream) in &streams {
                if !known.contains(stream) {
                    problems.add(*at, format!("no `traffic` has a stream named {stream}"));
                }
            }
            used.extend(streams.iter().map(|(_, stream)| *stream));
            problems.repeats(streams, |stream, place| {
                format!("a stream is in one flow only, and {stream} is already {place}")
            });
        }
        for (at, streams) in &sent {
            let mut by_session = BTreeMap::<_, usize>::new();
            for (_, stream) in streams.iter().filter(|(name, _)| used.contains(name)) {
                *by_session.entry(stream.session).or_default() += 1;
            }
            if by_session.values().any(|count| *count > MOST_STREAMS) {
                let message = format!(
                    "at most {MOST_STREAMS} streams of a data session can be in `flows`, and those of all \
                     contracts and steps count together"
                );
                // What the run has already is only wrong because of what is added.
                let added = added.filter(|_| problems.is_known(*at));
                problems.add(added.unwrap_or(*at), message);
            }
        }
    }

    /// Which streams the phones with each contract send.
    pub(super) fn streams_by_contract(&self) -> BTreeSet<(Name, Name)> {
        let mut found = BTreeSet::new();
        for group in self.groups.values() {
            for portion in group.portions(&self.profiles) {
                let Some((mix, streams)) = portion.contract().zip(portion.keys.streams()) else {
                    continue;
                };
                for (_, contract) in mix.value.names(mix.referenced) {
                    let streams = streams.keys().cloned();
                    found.extend(streams.map(|stream| (contract.clone(), stream)));
                }
            }
        }
        found
    }

    /// Reports flows of contracts and steps that nobody can get.
    pub(super) fn flow_hints(&self, hints: &mut Problems) {
        let found = self.streams_by_contract();
        let used = self.used_contracts();
        for (contract, keys) in self
            .contracts
            .iter()
            .filter(|(name, _)| used.contains(name))
        {
            for (name, flow) in keys.value.flows.iter().flat_map(|flows| &flows.value) {
                let mut streams = flow.value.streams.value.iter();
                if !streams.any(|it| found.contains(&(contract.clone(), it.value.clone()))) {
                    let message = format!(
                        "nobody gets the flow {name}, because no phone with the contract {contract} has \
                         one of its streams"
                    );
                    hints.add(flow.referenced, message);
                }
            }
        }
        self.step_flow_hints(hints);
    }

    /// Reports flows of steps that nobody can get. Nobody knows here which slice a phone chooses that may use
    /// several.
    fn step_flow_hints(&self, hints: &mut Problems) {
        let mut found = BTreeSet::new();
        let mut steps = self
            .timeline
            .values()
            .filter(|step| step.flows().is_some())
            .peekable();
        if steps.peek().is_none() {
            return;
        }
        for group in self.groups.values() {
            for portion in group.portions(&self.profiles) {
                let streams = portion.keys.streams().into_iter().flatten();
                found.extend(streams.map(|(stream, _)| (stream, portion.only_slice())));
            }
        }
        for step in steps {
            let slice = step.slice();
            let is_of_slice =
                |own: Option<Snssai>| own.is_none() || slice.is_none() || own == slice;
            for (name, flow) in step.flows().into_iter().flat_map(|flows| &flows.value) {
                let streams: BTreeSet<_> =
                    flow.value.streams.value.iter().map(|it| &it.value).gather();
                let mut chosen = found.iter().filter(|(_, own)| is_of_slice(*own));
                if !chosen.any(|(stream, _)| streams.contains(stream)) {
                    let slice = slice.map(|slice| format!(" in slice {slice}"));
                    let message = format!(
                        "nobody gets the flow {name}, because no phone{} has one of its streams",
                        slice.unwrap_or_default()
                    );
                    hints.add(flow.referenced, message);
                }
            }
        }
    }
}
