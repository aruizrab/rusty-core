//! The flows of a session besides the ordinary one, which are for some of its packets only (TS
//! 23.501 §5.7.1).
//!
//! The PCF says for which packets, with a rule for each flow. The SMF gives each rule a flow of its own,
//! also if two want the same quality. TS 29.513 §6.4 leaves that to the operator, and so the traffic
//! of each rule can be told apart everywhere.

use alloc::{boxed::Box, vec::Vec};
use core::{iter, net::Ipv4Addr};

use rusty_core_codec::{
    nas::sm::{self as nas, FlowChange, FlowDescription, PacketFilter, QosRule, RuleChange},
    ngap::QosFlow,
    pfcp::{
        CreatePdr, CreateQer, LocalTunnel, PdrId, QerId, RemovePdr, RemoveQer, SdfFilter,
        SessionModificationRequest, Tunnel, UpdatePdr, UpdateQer,
    },
    sbi::npcf::{FlowRule, Monitoring},
    session::{Ambr, FlowRates, PacketsOf},
};
use rusty_core_types::{Dnn, Qfi, SmallMap};
use serde::{Deserialize, Serialize};

use crate::{
    OwnFlow,
    rules::{self, FLOW, MARK, SESSION},
};

/// The most packet filters that all these flows of a session can have. The phone has room for 16 if it
/// does not say more (TS 24.501 §6.4.1.3), and the ordinary flow has one. A phone that says more gets no
/// more here.
const MOST_FILTERS: usize = 15;

/// Flows, and the rules that they come from. Few sessions have any, so it is small without.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Flows(Option<Box<SmallMap<Qfi, FlowRule>>>);

/// Numbers of flows, as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Numbers(u64);

impl Numbers {
    /// Those of a list.
    pub(crate) fn of(flows: impl IntoIterator<Item = Qfi>) -> Self {
        Self(flows.into_iter().fold(0, |all, flow| all | 1 << flow.get()))
    }

    pub(crate) const fn has(self, flow: Qfi) -> bool {
        self.0 >> flow.get() & 1 == 1
    }

    /// These and those.
    pub(crate) const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// These without those.
    pub(crate) const fn except(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Those that are in both.
    pub(crate) const fn common(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// One by one.
    pub(crate) fn iter(self) -> impl Iterator<Item = Qfi> {
        all().filter(move |flow| self.has(*flow))
    }

    /// These without those, one by one.
    fn without(self, other: Self) -> impl Iterator<Item = Qfi> {
        self.except(other).iter()
    }
}

/// The numbers that flows can have besides the ordinary one, which has 1.
fn all() -> impl Iterator<Item = Qfi> {
    (2..=63).filter_map(|number| Qfi::new(number).ok())
}

impl Flows {
    /// Gives each rule a flow: that of `known`, if one of these has the rule already and for the same
    /// packets, or else one that is in none of them and that nobody was `told` of. So while a session
    /// changes, the UPF can take both the old and the new packets. `None` if the SMF cannot do what a
    /// rule says.
    pub(crate) fn choose(rules: Vec<FlowRule>, known: [&Self; 2], told: Numbers) -> Option<Self> {
        let mut chosen = SmallMap::new();
        let mut new = Vec::new();
        let filters: usize = rules.iter().map(|rule| rule.packets.len()).sum();
        if filters > MOST_FILTERS {
            return None;
        }
        for rule in rules {
            let is_double = |other: &FlowRule| other.id == rule.id;
            if !is_possible(&rule) || chosen.values().chain(&new).any(is_double) {
                return None;
            }
            let mut flows = known.into_iter().flat_map(Self::iter);
            let flow = flows.find(|(flow, known)| {
                (&known.id, &known.packets) == (&rule.id, &rule.packets)
                    && !chosen.contains_key(flow)
            });
            match flow {
                Some((flow, _)) => {
                    chosen.insert(flow, rule);
                }
                None => new.push(rule),
            }
        }
        for rule in new {
            let taken = known.iter().fold(told, |taken, it| taken.and(it.numbers()));
            let is_free = |flow: &Qfi| !chosen.contains_key(flow);
            let unknown = all().find(|flow| is_free(flow) && !taken.has(*flow));
            let flow = unknown.or_else(|| all().find(is_free))?;
            chosen.insert(flow, rule);
        }
        Some(Self::from(chosen))
    }

    fn from(flows: SmallMap<Qfi, FlowRule>) -> Self {
        Self((!flows.is_empty()).then(|| Box::new(flows)))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (Qfi, &FlowRule)> {
        let flows = self.0.iter().flat_map(|flows| flows.iter());
        flows.map(|(flow, rule)| (*flow, rule))
    }

    /// The same, but some keep the quality and the rates that they have in `before`.
    pub(crate) fn keeping(&self, flows: Numbers, before: &Self) -> Self {
        let rules = self.iter().map(|(flow, rule)| {
            let earlier = before.get(flow).filter(|_| flows.has(flow));
            let rule = earlier.map_or_else(
                || rule.clone(),
                |earlier| FlowRule {
                    qos: earlier.qos,
                    rates: earlier.rates,
                    notifies: earlier.notifies,
                    ..rule.clone()
                },
            );
            (flow, rule)
        });
        Self::from(rules.collect())
    }

    /// The same without some.
    pub(crate) fn except(&self, flows: Numbers) -> Self {
        let left = self.iter().filter(|(flow, _)| !flows.has(*flow));
        Self::from(left.map(|(flow, rule)| (flow, rule.clone())).collect())
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    pub(crate) fn get(&self, flow: Qfi) -> Option<&FlowRule> {
        self.0.as_ref()?.get(&flow)
    }

    pub(crate) fn numbers(&self) -> Numbers {
        Numbers::of(self.iter().map(|(flow, _)| flow))
    }

    /// What the SMF reports.
    pub(crate) fn report(&self) -> Vec<OwnFlow> {
        let flows = self.iter().map(|(flow, rule)| OwnFlow {
            name: rule.id.clone(),
            flow,
            five_qi: rule.qos.five_qi,
            priority: rule.qos.priority,
            rates: rule.rates,
        });
        flows.collect()
    }

    /// What the gNB is told.
    pub(crate) fn for_gnb(&self) -> impl Iterator<Item = QosFlow> {
        self.iter().map(|(flow, rule)| QosFlow {
            id: flow,
            five_qi: rule.qos.five_qi,
            priority: rule.qos.priority,
            rates: rule.rates,
            notifies: rule.notifies,
            arp: rule.qos.arp,
        })
    }

    /// What the phone is told of new flows.
    pub(crate) fn for_phone(&self) -> impl Iterator<Item = (QosRule, FlowDescription)> {
        self.iter().map(|(flow, rule)| {
            let filter = |(id, packets): (u8, &PacketsOf)| PacketFilter {
                id,
                direction: nas::Direction::Both,
                matches: (*packets).into(),
            };
            let qos_rule = QosRule {
                id: flow.get(),
                default: false,
                filters: (0..).zip(&rule.packets).map(filter).collect(),
                // Lower than that of the ordinary flow, so it comes first.
                precedence: flow.get(),
                flow,
            };
            let description = FlowDescription {
                flow,
                five_qi: rule.qos.five_qi,
                rates: rule.rates,
            };
            (qos_rule, description)
        })
    }

    /// What a phone is told that knows some flows already. Those that are not here any more end first,
    /// because another rule may be about the same packets then. The rest replaces what it knew.
    pub(crate) fn changes_for_phone(&self, told: Numbers) -> (Vec<RuleChange>, Vec<FlowChange>) {
        let gone: Vec<_> = self.gone(told).collect();
        let mut rules: Vec<_> = (gone.iter())
            .map(|flow| RuleChange::Delete(flow.get()))
            .collect();
        let mut flows: Vec<_> = gone.into_iter().map(FlowChange::Delete).collect();
        for (rule, description) in self.for_phone() {
            rules.push(RuleChange::Create(rule));
            flows.push(FlowChange::Create(description));
        }
        (rules, flows)
    }

    /// The flows that somebody was told of and that are not here any more.
    pub(crate) fn gone(&self, told: Numbers) -> impl Iterator<Item = Qfi> {
        told.without(self.numbers())
    }
}

/// Whether the SMF can do what a rule says: a 5QI that needs rates has them, and any other has none.
/// All packets belong to the ordinary flow already.
fn is_possible(rule: &FlowRule) -> bool {
    let five_qi = rule.qos.five_qi;
    let fits = match rule.rates {
        None => !five_qi.has_guaranteed_rate(),
        Some(FlowRates {
            maximum_downlink,
            maximum_uplink,
            ..
        }) => {
            // The phone would refuse it otherwise (TS 24.501 §9.11.4.12).
            let is_open = maximum_downlink.get() > 0 || maximum_uplink.get() > 0;
            !five_qi.has_no_guaranteed_rate() && is_open
        }
    };
    let filters = &rule.packets;
    let selects = !filters.is_empty() && !filters.contains(&PacketsOf::default());
    fits && selects
}

/// The flows for which the UPF has rules. Each direction changes when that loses no packets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AtUpf {
    /// Those whose packets it takes from the phone.
    uplink: Flows,
    /// Those that it uses for packets to the phone, all of which are in `uplink` too.
    downlink: Flows,
}

impl AtUpf {
    /// It uses these in both directions.
    pub(crate) fn both(flows: &Flows) -> Self {
        Self {
            uplink: flows.clone(),
            downlink: flows.clone(),
        }
    }

    /// While the phone and the gNB change from some flows to others, nobody knows which of them they
    /// use. So the UPF takes packets in all of them (TS 23.502 §4.3.3.2, step 2a), and sends packets
    /// only in those that stay.
    pub(crate) fn between(before: &Flows, after: &Flows) -> Self {
        let get = |flows: &Flows, flow| Some((flow, flows.get(flow)?.clone()));
        let numbers = before.numbers().and(after.numbers());
        let either = |flow| get(before, flow).or_else(|| get(after, flow));
        let stays = |flow| get(before, flow).filter(|_| after.get(flow).is_some());
        let each = || all().filter(|flow| numbers.has(*flow));
        Self {
            uplink: Flows::from(each().filter_map(either).collect()),
            downlink: Flows::from(each().filter_map(stays).collect()),
        }
    }

    /// These, and packets from the phone also in the flows of `known` that somebody was `told` of.
    pub(crate) fn keeping(mut self, known: &Self, told: Numbers) -> Self {
        let has = self.uplink.numbers();
        let is_left = |flow: Qfi| told.has(flow) && !has.has(flow);
        let mut left = known
            .uplink
            .iter()
            .filter(|(flow, _)| is_left(*flow))
            .peekable();
        if left.peek().is_some() {
            let own = self.uplink.iter().chain(left);
            self.uplink = Flows::from(own.map(|(flow, rule)| (flow, rule.clone())).collect());
        }
        self
    }

    /// Its rules for the packets of these flows.
    pub(crate) fn pdrs(&self) -> Vec<PdrId> {
        let uplink = self.uplink.iter().map(|(flow, _)| pdrs_of(flow).0);
        let downlink = self.downlink.iter().map(|(flow, _)| pdrs_of(flow).1);
        uplink.chain(downlink).collect()
    }

    /// Its rules with a gate, so that each packet has to pass one of them. Flows with a guaranteed rate do
    /// not have that of the session.
    pub(crate) fn gates(&self) -> Vec<QerId> {
        let of_flows = self.uplink.iter().map(|(flow, _)| qer_of(flow));
        iter::once(rules::limit_of(self.has_any()))
            .chain(of_flows)
            .collect()
    }

    pub(crate) const fn has_any(&self) -> bool {
        !self.uplink.is_empty()
    }
}

/// What the rules of the UPF for a flow need to know of its session.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    pub(crate) address: Ipv4Addr,
    pub(crate) dnn: &'a Dnn,
    pub(crate) tunnel: LocalTunnel,
    /// How the UPF counts what the session uses, if at all.
    pub(crate) monitoring: Option<Monitoring>,
    /// Whether it lets packets pass.
    pub(crate) is_open: bool,
}

/// The rules of the UPF for packets of a flow, from the phone and to it.
const fn pdrs_of(flow: Qfi) -> (PdrId, PdrId) {
    // From 4 to 127, so none of a session itself has them.
    let number = flow.get() as u16 * 2;
    (PdrId(number), PdrId(number + 1))
}

const fn qer_of(flow: Qfi) -> QerId {
    QerId(flow.get() as u32)
}

impl Place<'_> {
    fn pdr_for(self, (flow, rule): (Qfi, &FlowRule), is_uplink: bool) -> CreatePdr {
        let filter = |packets: &PacketsOf| SdfFilter {
            flow_description: Some(packets.description()),
            traffic_class: None,
            security_parameter_index: None,
            flow_label: None,
            id: None,
        };
        let filters = rule.packets.iter().map(filter).collect();
        // Flows with a guaranteed rate do not count for the rate of the session (TS 23.501 §5.7.2.6).
        let session = rule.rates.is_none().then_some(SESSION);
        let (uplink, downlink) = pdrs_of(flow);
        let pdr = if is_uplink {
            rules::from_phone(uplink, (self.address, self.tunnel), flow)
        } else {
            rules::to_phone(downlink, self.address, self.dnn)
        };
        let mut pdr = CreatePdr {
            precedence: flow.get().into(),
            qers: [qer_of(flow)].into_iter().chain(session).collect(),
            urrs: self.monitoring.map(rules::urr).into_iter().collect(),
            ..pdr
        };
        pdr.detection.filters = filters;
        pdr
    }

    /// The rules for the flows of a new session.
    pub(crate) fn create(self, flows: &Flows) -> (Vec<CreatePdr>, Vec<CreateQer>) {
        let pdrs = flows
            .iter()
            .flat_map(|flow| [true, false].map(|is_uplink| self.pdr_for(flow, is_uplink)));
        (
            pdrs.collect(),
            flows.iter().map(|flow| self.limits(flow)).collect(),
        )
    }

    /// How the UPF comes to use other flows. `ambr` is the rate of the session now.
    fn change(self, before: &AtUpf, after: &AtUpf, ambr: Ambr) -> SessionModificationRequest {
        let mut request = SessionModificationRequest::default();
        let (had, has) = (before.has_any(), after.has_any());
        if had != has {
            // One rule both limits a session without other flows and marks its packets. With other
            // flows, the limit is for all of them, but not the mark.
            for qer in rules::limits(ambr, had, self.is_open) {
                request.remove_qers.push(RemoveQer { id: qer.id });
            }
            let limits = rules::limits(ambr, has, self.is_open);
            let qers: Vec<_> = limits.iter().map(|qer| qer.id).collect();
            request.create_qers = limits;
            request.update_pdrs = rules::ordinary_pdrs()
                .map(|id| UpdatePdr {
                    id,
                    outer_header_removal: None,
                    precedence: None,
                    detection: None,
                    far: None,
                    urrs: Vec::new(),
                    qers: qers.clone(),
                    activate: Vec::new(),
                    deactivate: Vec::new(),
                })
                .into();
        }
        for flow in all() {
            let (old, new) = (before.uplink.get(flow), after.uplink.get(flow));
            let is_new = !matches!((old, new), (Some(old), Some(new)) if is_alike(old, new));
            if is_new {
                let old = old.map(|_| RemoveQer { id: qer_of(flow) });
                request.remove_qers.extend(old);
                let new = new.map(|rule| self.limits((flow, rule)));
                request.create_qers.extend(new);
            } else if let (Some(old), Some(new)) = (old, new)
                && old.rates != new.rates
            {
                let CreateQer {
                    id,
                    maximum,
                    guaranteed,
                    ..
                } = self.limits((flow, new));
                request.update_qers.push(UpdateQer {
                    maximum,
                    guaranteed,
                    ..rules::same(id)
                });
            }
            let (uplink, downlink) = pdrs_of(flow);
            let directions = [
                (uplink, &before.uplink, &after.uplink, true),
                (downlink, &before.downlink, &after.downlink, false),
            ];
            for (id, before, after, is_uplink) in directions {
                let (old, new) = (before.get(flow), after.get(flow));
                if old.is_some() == new.is_some() && !is_new {
                    continue;
                }
                request.remove_pdrs.extend(old.map(|_| RemovePdr { id }));
                let new = new.map(|rule| self.pdr_for((flow, rule), is_uplink));
                request.create_pdrs.extend(new);
            }
        }
        request
    }

    /// Marks the packets of a flow, and limits them if it has rates of its own.
    fn limits(self, (flow, rule): (Qfi, &FlowRule)) -> CreateQer {
        let rates = rule.rates;
        let both = |uplink, downlink| rules::bit_rates(Ambr { uplink, downlink });
        CreateQer {
            maximum: rates.map(|rates| both(rates.maximum_uplink, rates.maximum_downlink)),
            guaranteed: rates.map(|rates| both(rates.guaranteed_uplink, rates.guaranteed_downlink)),
            ..rules::mark(qer_of(flow), flow, self.is_open)
        }
    }
}

/// What the UPF has to know to use other flows for a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OtherFlows {
    pub(crate) before: AtUpf,
    pub(crate) after: AtUpf,
    pub(crate) address: Ipv4Addr,
    pub(crate) dnn: Dnn,
    /// Where packets from the phone arrive.
    pub(crate) tunnel: Tunnel,
    /// The rate of the session.
    pub(crate) ambr: Ambr,
    /// How the UPF counts what the session uses, if at all.
    pub(crate) monitoring: Option<Monitoring>,
    /// Whether it lets packets pass.
    pub(crate) is_open: bool,
}

impl From<OtherFlows> for SessionModificationRequest {
    fn from(change: OtherFlows) -> Self {
        let place = Place {
            address: change.address,
            dnn: &change.dnn,
            tunnel: LocalTunnel::Given(change.tunnel),
            monitoring: change.monitoring,
            is_open: change.is_open,
        };
        place.change(&change.before, &change.after, change.ambr)
    }
}

/// Whether the UPF needs no other rules for one than for the other, but at most other rates.
fn is_alike(one: &FlowRule, other: &FlowRule) -> bool {
    one.packets == other.packets && one.rates.is_some() == other.rates.is_some()
}

const _: () = assert!(FLOW.get() == 1 && MARK.0 > 63 && SESSION.0 > 63);
