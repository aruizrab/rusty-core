//! Which streams of phones have flows of their own, after their contracts and the steps that hold.
//!
//! The PCF only knows packets and data sessions. So the names of streams end here: each has a port of its
//! own at the phone, see [`packets_of`].

use rusty_core_codec::{
    load::packets_of,
    sbi::{npcf::FlowRule, nudm::DefaultQos},
    session::{Arp, ArpPriority},
};
use rusty_core_pcf::{FlowsOfKind, FlowsOfPhones, FlowsOfSessions};
use rusty_core_scenario::{Flow, Name, Scenario, What};
use rusty_core_types::{
    Gather as _, PduSessionId, Snssai, Supi,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::user_plane::USUAL_ARP;

/// The phones that can have such flows, by what decides about them: the number of a kind is its place.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PhoneKinds(Vec<PhoneKind>);

/// What phones have in common that get the same flows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PhoneKind {
    /// The flows of their contract.
    contract: BTreeMap<Name, Flow>,
    /// Who gets in first, for flows that don't say it.
    admission_priority: Option<ArpPriority>,
    /// Their streams, in the order of their names, and the data session of each.
    streams: Vec<(Name, PduSessionId)>,
}

/// Flows that a step gives, maybe only in one slice.
pub(crate) type FlowsOfStep = (Option<Snssai>, BTreeMap<Name, Flow>);

impl PhoneKinds {
    /// The kinds of a scenario, and which phones are of which. There are none if nobody gets such a flow.
    pub(crate) fn new(scenario: &Scenario) -> (Self, BTreeMap<Supi, u32>) {
        let mut steps = scenario.timeline.values();
        let is_changed = steps.any(|step| matches!(step.what, What::ChangeFlows(_)));
        let mut contracts = scenario.contracts.values();
        if !is_changed && contracts.all(|contract| contract.flows.is_empty()) {
            return Default::default();
        }
        let of_groups = scenario.group_contracts();
        let (mut kinds, mut phones) = (Vec::new(), BTreeMap::new());
        for (name, group) in &scenario.groups {
            let mix = group.mix(scenario.seed);
            // Many phones have the same profile and contract.
            let mut found = BTreeMap::new();
            for index in 0..group.count {
                let (portion, contract) = (mix.portion(index), of_groups.of(name, index));
                let kind = *found.entry((portion, contract)).or_insert_with(|| {
                    let portion = group.portions.get(portion)?;
                    let streams = portion.profile.traffic.as_ref()?.streams.iter();
                    let contract = contract.and_then(|name| scenario.contracts.get(name));
                    let kind = PhoneKind {
                        contract: contract.map_or_default(|contract| contract.flows.clone()),
                        admission_priority: contract
                            .and_then(|contract| contract.admission_priority),
                        streams: streams
                            .map(|(name, it)| (name.clone(), it.session))
                            .gather(),
                    };
                    let known = kinds.iter().position(|known| *known == kind);
                    let place = known.unwrap_or_else(|| {
                        kinds.push(kind);
                        kinds.len() - 1
                    });
                    u32::try_from(place).ok()
                });
                phones.extend(kind.map(|kind| (group.supi(index), kind)));
            }
        }
        (Self(kinds), phones)
    }

    /// What all kinds have while these steps hold, of which the newest is the last.
    pub(crate) fn flows<'a>(
        &self,
        steps: impl Iterator<Item = &'a FlowsOfStep>,
    ) -> BTreeMap<u32, FlowsOfKind> {
        let steps: Vec<_> = steps.collect();
        let slices: BTreeSet<_> = steps.iter().filter_map(|(slice, _)| *slice).gather();
        let kinds = self.0.iter().map(|kind| FlowsOfKind {
            usual: kind.flows(None, &steps),
            in_slices: (slices.iter())
                .map(|slice| (*slice, kind.flows(Some(*slice), &steps)))
                .gather(),
        });
        (0..).zip(kinds).gather()
    }
}

impl PhoneKind {
    /// What counts in this slice, or in all that no step names.
    fn flows(&self, slice: Option<Snssai>, steps: &[&FlowsOfStep]) -> FlowsOfSessions {
        // The newest is the last.
        let mut flows: Vec<_> = self.contract.iter().collect();
        for (only, more) in steps {
            if only.is_none() || *only == slice {
                flows.retain(|(name, _)| !more.contains_key(*name));
                flows.extend(more);
            }
        }
        let mut carried: BTreeMap<_, BTreeMap<&Name, FlowRule>> = BTreeMap::new();
        for ((stream, session), number) in self.streams.iter().zip(0..) {
            let mut newest = flows.iter().rev();
            let Some((name, flow)) = newest.find(|(_, flow)| flow.streams.contains(stream)) else {
                continue;
            };
            let of_session = carried.entry(*session).or_default();
            let rule = of_session.entry(name).or_insert_with(|| FlowRule {
                id: name.as_str().into(),
                packets: Vec::new(),
                qos: DefaultQos {
                    five_qi: flow.five_qi,
                    // An operator chooses who may do what (TS 23.501 §5.7.2.2). Here, all may take the
                    // place of less important ones, and all can lose theirs.
                    arp: Arp {
                        priority: (flow.admission_priority)
                            .or(self.admission_priority)
                            .unwrap_or(USUAL_ARP.priority),
                        may_preempt: true,
                        preemptable: true,
                    },
                    priority: flow.serving_priority,
                },
                rates: flow.rates,
                notifies: flow.rates.is_some(),
            });
            rule.packets.push(packets_of(number));
        }
        let sessions = carried.into_iter();
        let sessions = sessions.map(|(session, rules)| (session, rules.into_values().collect()));
        sessions.collect()
    }
}

/// What the PCF knows at the start.
pub(crate) fn at_start(scenario: &Scenario) -> FlowsOfPhones {
    let (kinds, phones) = PhoneKinds::new(scenario);
    FlowsOfPhones {
        kinds: kinds.flows([].iter()),
        phones,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\", \"2\"], pcf: {}}
gnbs: {a: {id: 000001/24, tracking_area: \"000001\"}}
phones: {}
contracts:
  basic: {}
  caller: {flows: {call: {streams: [c, a], five_qi: 5}, game: {streams: [b], five_qi: 80}}}
profiles:
  all:
    open_session_after: 1s
    traffic: {a: {every: 1s, uplink: {size: 1kB}}, b: {every: 1s, uplink: {size: 1kB}},
      c: {every: 1s, uplink: {size: 1kB}, session: 2}}
  only-b: {open_session_after: 1s, traffic: {b: {every: 1s, uplink: {size: 1kB}}}}
  quiet: {}
groups:
  one: {first_supi: imsi-999700000000001, count: 2, gnbs: [a], profile: all, contract: caller}
  other: {first_supi: imsi-999700000000011, count: 1, gnbs: [a], profile: only-b, contract: caller}
  plain: {first_supi: imsi-999700000000021, count: 1, gnbs: [a], profile: only-b, contract: basic}
  quiet: {first_supi: imsi-999700000000031, count: 1, gnbs: [a], profile: quiet, contract: caller}
capture: {interfaces: []}
stop: {at: 1min}
timeline:
  on: {at: 1s, who: one, do: register}
  open: {at: 5s, who: one, do: open_session, session: 2}
";

    /// The flows of a kind, as text: the session, the name and 5QI of each, and its streams.
    fn text(flows: &FlowsOfSessions) -> String {
        let flows = flows.iter().flat_map(|(session, rules)| {
            rules.iter().map(move |rule| {
                let port = |packets: &rusty_core_codec::session::PacketsOf| {
                    let stream = packets
                        .phone_port
                        .and_then(rusty_core_codec::load::stream_of);
                    stream.expect("the port of a stream").to_string()
                };
                let streams: Vec<_> = rule.packets.iter().map(port).collect();
                let five_qi = rule.qos.five_qi.get();
                format!("{session}:{}/{five_qi}[{}]", rule.id, streams.join(","))
            })
        });
        flows.collect::<Vec<_>>().join(" ")
    }

    fn step(slice: Option<&str>, flows: &[(&str, &str, u8)]) -> FlowsOfStep {
        // Only a file can make a flow.
        let flows = flows.iter().map(|(name, streams, five_qi)| {
            format!("{name}: {{streams: [{streams}], five_qi: {five_qi}}}")
        });
        let flows: Vec<_> = flows.collect();
        let step = format!(
            "  s: {{at: 1s, who: pcf, do: change_policy, flows: {{{}}}}}\n",
            flows.join(", ")
        );
        let scenario = Scenario::parse(&format!("{YAML}{step}")).unwrap();
        let What::ChangeFlows(change) = &scenario.timeline["s"].what else {
            panic!("{scenario:?}");
        };
        let slice = slice.map(|slice| slice.parse().unwrap());
        (slice, change.flows.clone())
    }

    #[test]
    fn phones_with_the_same_streams_and_contract_are_of_one_kind() {
        let (kinds, phones) = PhoneKinds::new(&Scenario::parse(YAML).unwrap());
        let phones: Vec<_> = phones.into_values().collect();
        assert_eq!(phones, [0, 0, 1, 2]);
        let flows = kinds.flows([].iter());
        let texts: Vec<_> = flows.values().map(|kind| text(&kind.usual)).collect();
        // A flow is in each session that one of its streams uses.
        assert_eq!(
            texts,
            ["1:call/5[0] 1:game/80[1] 2:call/5[2]", "1:game/80[0]", ""]
        );
    }

    #[test]
    fn nobody_is_of_a_kind_without_flows() {
        let start = YAML.find("  caller:").unwrap();
        let end = YAML.find("profiles:").unwrap();
        let without = format!("{}  caller: {{}}\n{}", &YAML[..start], &YAML[end..]);
        let found = PhoneKinds::new(&Scenario::parse(&without).unwrap());
        assert_eq!(found, Default::default());
    }

    #[test]
    fn the_newest_flow_of_a_stream_counts() {
        let (kinds, _) = PhoneKinds::new(&Scenario::parse(YAML).unwrap());
        let now = |steps: &[FlowsOfStep]| {
            let flows = kinds.flows(steps.iter());
            let of = |kind: &FlowsOfKind| {
                let slices = kind.in_slices.values().map(text);
                [text(&kind.usual)].into_iter().chain(slices).collect()
            };
            let texts: Vec<Vec<String>> = [0, 2].iter().map(|kind| of(&flows[kind])).collect();
            texts
        };
        // One with a known name replaces that one as a whole.
        let replaces = step(None, &[("game", "a", 7)]);
        assert_eq!(
            now(std::slice::from_ref(&replaces)),
            [["1:game/7[0] 2:call/5[2]"], [""]]
        );
        // One with another name takes a stream away from the others.
        let adds = step(None, &[("new", "b", 6)]);
        let both = [["1:game/7[0] 1:new/6[1] 2:call/5[2]"], ["1:new/6[0]"]];
        assert_eq!(now(&[replaces.clone(), adds.clone()]), both);
        assert_eq!(now(&[adds, replaces]), both);
        // Only in one slice, where it comes on top of what the others say.
        let first = step(None, &[("new", "b", 6)]);
        let in_slice = step(Some("2"), &[("last", "a, b", 8)]);
        assert_eq!(
            now(&[first, in_slice]),
            [
                [
                    "1:call/5[0] 1:new/6[1] 2:call/5[2]",
                    "1:last/8[0,1] 2:call/5[2]"
                ],
                ["1:new/6[0]", "1:last/8[0]"]
            ]
        );
    }
}
