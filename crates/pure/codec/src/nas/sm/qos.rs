//! Which flow a packet belongs to, and how that flow is treated
//! (TS 24.501 §9.11.4.12 and §9.11.4.13).

use alloc::{collections::BTreeSet, vec::Vec};
use core::net::Ipv4Addr;

use oxirush_nas::nas_5gs as wire;
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use super::{
    EncodeError, Fault, SmCause,
    elements::{rate_from_kbps, rate_to_kbps},
};
use crate::{
    session::{BitRate, FiveQi, FlowRates, PacketsOf, SessionType},
    traffic::Ipv4Header,
};

/// The rule operation "create new `QoS` rule", the only one in a new session.
const CREATE: u8 = 1;
/// The rule operation "delete existing `QoS` rule".
const DELETE: u8 = 2;
/// The bit that marks the default rule.
const DEFAULT: u8 = 0x10;
/// Packet filters that one rule can have.
const MAX_FILTERS: usize = 15;
/// The component "match-all", which stands alone in its filter.
const MATCH_ALL: [u8; 1] = [1];

/// Says which packets belong to a flow (TS 24.501 §9.11.4.13).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QosRule {
    /// Number of the rule, not 0.
    pub id: u8,
    /// Whether it is the default rule, of which a session has one.
    pub default: bool,
    /// Which packets it is about, 1 to 15 filters. A session of unstructured data has
    /// none, because they look at the headers of packets.
    pub filters: Vec<PacketFilter>,
    /// The order in which rules are tried, the lowest first. 80 is reserved.
    pub precedence: u8,
    /// The flow, not 0.
    pub flow: Qfi,
}

/// Says which packets a rule is about.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PacketFilter {
    /// Number of the filter, from 0 to 15, which no other one of the rule has.
    pub id: u8,
    /// Which way the packets go.
    pub direction: Direction,
    /// What they look like.
    pub matches: Matches,
}

/// Which way packets go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    /// To the phone.
    Downlink = 1,
    /// From the phone.
    Uplink = 2,
    /// Both ways.
    Both = 3,
}

/// What packets look like.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Matches {
    /// Any packet.
    All,
    /// The components of the filter, as they are encoded (table 9.11.4.13.1), 1 to
    /// 255 octets. They are checked but not taken apart.
    Components(Vec<u8>),
}

impl Matches {
    /// Whether a phone sends such a packet by this filter. Each kind of component can be there only
    /// once, and all of them have to fit (table 9.11.4.13.1). Those that are not listed here are for
    /// IPv6, Ethernet and encrypted packets.
    #[must_use]
    pub fn fit_from_phone(&self, packet: &Ipv4Header) -> bool {
        let mut components = match self {
            Self::All => return true,
            Self::Components(components) => &components[..],
        };
        let is_near = |address: Ipv4Addr, value: &[u8; 8]| {
            let [a, b, c, d, mask @ ..] = *value;
            let mask = Ipv4Addr::from(mask);
            address & mask == Ipv4Addr::new(a, b, c, d) & mask
        };
        let port = |port: Option<u16>, low: &[u8; 2], high: &[u8; 2]| {
            let range = u16::from_be_bytes(*low)..=u16::from_be_bytes(*high);
            port.is_some_and(|port| range.contains(&port))
        };
        let (from, to) = (packet.ports).map_or((None, None), |(from, to)| (Some(from), Some(to)));
        while let Some((kind, value)) = components.split_first() {
            let (fits, length) = match (kind, value) {
                (0x10, value) => match value.first_chunk() {
                    Some(remote) => (is_near(packet.destination, remote), 8),
                    None => return false,
                },
                (0x11, value) => match value.first_chunk() {
                    Some(local) => (is_near(packet.source, local), 8),
                    None => return false,
                },
                (0x30, [protocol, ..]) => (*protocol == packet.protocol, 1),
                (0x40, [a, b, ..]) => (port(from, &[*a, *b], &[*a, *b]), 2),
                (0x41, [a, b, c, d, ..]) => (port(from, &[*a, *b], &[*c, *d]), 4),
                (0x50, [a, b, ..]) => (port(to, &[*a, *b], &[*a, *b]), 2),
                (0x51, [a, b, c, d, ..]) => (port(to, &[*a, *b], &[*c, *d]), 4),
                (0x70, [class, mask, ..]) => ((packet.traffic_class ^ class) & mask == 0, 2),
                _ => return false,
            };
            if !fits {
                return false;
            }
            components = value.get(length..).unwrap_or_default();
        }
        true
    }
}

impl From<PacketsOf> for Matches {
    fn from(packets: PacketsOf) -> Self {
        let PacketsOf {
            protocol,
            remote,
            remote_port,
            phone_port,
        } = packets;
        let mut components = Vec::new();
        if let Some(remote) = remote {
            components.push(0x10);
            components.extend(remote.octets());
            components.extend([0xFF; 4]);
        }
        components.extend(protocol.into_iter().flat_map(|protocol| [0x30, protocol]));
        for (kind, port) in [(0x40, phone_port), (0x50, remote_port)] {
            if let Some(port) = port {
                components.push(kind);
                components.extend(port.to_be_bytes());
            }
        }
        if components.is_empty() {
            Self::All
        } else {
            Self::Components(components)
        }
    }
}

fn fault(cause: wire::GsmCauseValue) -> Fault {
    match SmCause::from_code_for_phone(cause.into()) {
        SmCause::SyntacticalPacketFilterError => Fault::PacketFilter,
        _ => Fault::Qos,
    }
}

/// Checks the rules of a new session as a phone does (§6.4.1.3).
///
/// That no packet can match a filter is not checked.
fn check_rules(rules: &[QosRule], session_type: SessionType) -> Result<(), Fault> {
    let unstructured = session_type == SessionType::Unstructured;
    let wrong_filters = |rule: &QosRule| {
        if unstructured {
            // Any other rule is wrong whatever its filters are, see below.
            rule.default && !rule.filters.is_empty()
        } else {
            rule.filters.is_empty()
        }
    };
    if rules.iter().any(wrong_filters) {
        return Err(Fault::Qos);
    }
    let mut numbers = BTreeSet::new();
    let mut precedences = BTreeSet::new();
    let different =
        (rules.iter()).all(|rule| numbers.insert(rule.id) && precedences.insert(rule.precedence));
    let defaults = rules.iter().filter(|rule| rule.default).count();
    if !different || defaults != 1 || (unstructured && rules.len() > 1) {
        return Err(Fault::QosSemantics);
    }
    Ok(())
}

/// Reads what happens to rules, one after the other.
fn read_rules(rules: &wire::QosRules) -> impl Iterator<Item = Result<RuleChange, Fault>> {
    // This looks into the components, and so knows which are valid.
    let wrong = rules.parse_rules().into_iter().find_map(Result::err);
    let wrong = wrong.map(|error| Err(fault(error.error.gsm_cause())));
    let mut octets = &rules.value[..];
    let read = core::iter::from_fn(move || {
        (!octets.is_empty()).then(|| read_rule(&mut octets).ok_or(Fault::Qos)?)
    });
    wrong.into_iter().chain(read)
}

/// Reads the rules of a new session.
pub(super) fn rules_from_wire(
    rules: &wire::QosRules,
    session_type: SessionType,
) -> Result<Vec<QosRule>, Fault> {
    let created = read_rules(rules).map(|change| match change? {
        RuleChange::Create(rule) => Ok(rule),
        // They change rules, of which a new session has none.
        RuleChange::Delete(_) => Err(Fault::QosSemantics),
    });
    let mut rules = match created.collect::<Result<Vec<_>, _>>() {
        // The same for the other changes, which are not implemented.
        Err(Fault::RuleChange) => return Err(Fault::QosSemantics),
        rules => rules?,
    };
    check_rules(&rules, session_type)?;
    // Each phone keeps them. Most have one rule with one filter, and a vector makes room for four.
    for rule in &mut rules {
        rule.filters.shrink_to_fit();
    }
    rules.shrink_to_fit();
    Ok(rules)
}

/// Takes one rule. `None` if it ends too early.
fn read_rule(from: &mut &[u8]) -> Option<Result<RuleChange, Fault>> {
    let ([id, length @ ..], rest) = from.split_first_chunk::<3>()?;
    let (rule, rest) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
    *from = rest;

    let (start, mut rest) = rule.split_first()?;
    if start >> 5 == DELETE {
        let is_whole = *id != 0 && start.trailing_zeros() >= 4 && rest.is_empty();
        return Some(if is_whole {
            Ok(RuleChange::Delete(*id))
        } else {
            Err(Fault::Qos)
        });
    }
    // 0 and 7 are reserved.
    if (3..=6).contains(&(start >> 5)) {
        return Some(Err(Fault::RuleChange));
    }
    let mut filters = Vec::new();
    for _ in 0..start & 0x0F {
        let ([start, length], after) = rest.split_first_chunk::<2>()?;
        let (components, after) = after.split_at_checked((*length).into())?;
        rest = after;
        let direction = match start >> 4 & 0x03 {
            1 => Direction::Downlink,
            2 => Direction::Uplink,
            3 => Direction::Both,
            _ => return Some(Err(Fault::PacketFilter)),
        };
        filters.push(PacketFilter {
            id: start & 0x0F,
            direction,
            matches: if components == MATCH_ALL {
                Matches::All
            } else {
                Matches::Components(components.to_vec())
            },
        });
    }
    let [precedence, flow, ..] = *rest else {
        return None;
    };
    // Bits 7 and 8 have no meaning for a phone.
    let flow = Qfi::new(flow & 0x3F).ok()?;
    if start >> 5 != CREATE || *id == 0 || flow.get() == 0 {
        return Some(Err(Fault::Qos));
    }
    Some(Ok(RuleChange::Create(QosRule {
        id: *id,
        default: start & DEFAULT != 0,
        filters,
        precedence,
        flow,
    })))
}

/// Writes the rules of a new session.
pub(super) fn rules_to_wire(
    rules: &[QosRule],
    session_type: SessionType,
) -> Result<wire::QosRules, EncodeError> {
    let mut octets = Vec::new();
    for rule in rules {
        write_rule(rule, &mut octets)?;
    }
    let wire = wire::QosRules::new(octets);
    // The components came as octets, and may not be what they should be. This also
    // checks that the rules go together.
    if rules_from_wire(&wire, session_type).as_deref() != Ok(rules) {
        return Err(EncodeError::Invalid("qos_rules"));
    }
    Ok(wire)
}

/// Writes a rule as a new one.
fn write_rule(rule: &QosRule, to: &mut Vec<u8>) -> Result<(), EncodeError> {
    let invalid = EncodeError::Invalid("qos_rules");
    if rule.id == 0 || rule.flow.get() == 0 || rule.filters.len() > MAX_FILTERS {
        return Err(invalid);
    }
    let count = u8::try_from(rule.filters.len()).map_err(|_| invalid)?;
    let default = if rule.default { DEFAULT } else { 0 };
    let mut body = [CREATE << 5 | default | count].to_vec();
    for filter in &rule.filters {
        let components = match &filter.matches {
            Matches::All => &MATCH_ALL[..],
            Matches::Components(components) => components,
        };
        if filter.id > 15 {
            return Err(invalid);
        }
        body.push((filter.direction as u8) << 4 | filter.id);
        body.push(u8::try_from(components.len()).map_err(|_| invalid)?);
        body.extend_from_slice(components);
    }
    body.extend([rule.precedence, rule.flow.get()]);
    to.push(rule.id);
    let length = u16::try_from(body.len()).map_err(|_| invalid)?;
    to.extend(length.to_be_bytes());
    to.append(&mut body);
    Ok(())
}

/// What happens to a rule when a session changes (TS 24.501 §9.11.4.13).
///
/// To change the filters, the precedence or the flow of a rule that stays is not implemented.
/// A rule can be created again instead.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RuleChange {
    /// The session gets this rule. It replaces one with the same number (§6.3.2.4 a, case 7).
    Create(QosRule),
    /// The rule with this number is gone.
    Delete(u8),
}

/// Reads what a command changes.
pub(super) fn rule_changes_from_wire(rules: &wire::QosRules) -> Result<Vec<RuleChange>, Fault> {
    read_rules(rules).collect()
}

/// Writes changes. Without any, the element is left out.
pub(super) fn rule_changes_to_wire(
    changes: &[RuleChange],
) -> Result<Option<wire::QosRules>, EncodeError> {
    if changes.is_empty() {
        return Ok(None);
    }
    let mut octets = Vec::new();
    for change in changes {
        match change {
            RuleChange::Create(rule) => write_rule(rule, &mut octets)?,
            RuleChange::Delete(id) => octets.extend([*id, 0, 1, DELETE << 5]),
        }
    }
    let wire = wire::QosRules::new(octets);
    // This refuses rule 0, and components that are not what they should be.
    if rule_changes_from_wire(&wire).as_deref() != Ok(changes) {
        return Err(EncodeError::Invalid("rules"));
    }
    Ok(Some(wire))
}

/// Changes rules as a phone does (§6.3.2.4). The error is why it does not.
///
/// In some cases the phone should accept the change and ask to delete a rule. It cannot ask for a
/// change yet (issue #158), so it refuses: in case 5 of a, two rules with the same precedence, and in
/// case 10, a second rule for a session of unstructured data.
pub(super) fn change_rules(
    changes: &[RuleChange],
    rules: &[QosRule],
    session_type: SessionType,
) -> Result<Vec<QosRule>, NotChanged> {
    let semantic = SmCause::SemanticQosError;
    let refused = NotChanged::Refused(semantic);
    let mut rules = rules.to_vec();
    for change in changes {
        let id = match change {
            RuleChange::Create(rule) => rule.id,
            RuleChange::Delete(id) => *id,
        };
        let place = rules.iter().position(|rule| rule.id == id);
        let is_default = rules.iter().any(|rule| rule.id == id && rule.default);
        match change {
            RuleChange::Create(new) => {
                // Case 7, and case 3: there is always a default rule already.
                if is_default || new.default {
                    return Err(refused);
                }
                if new.filters.is_empty() {
                    // Case 1 of b.
                    return Err(NotChanged::Refused(SmCause::SyntacticalQosError));
                }
                // Case 18.
                let takes_all = new.filters.iter().any(|it| it.matches == Matches::All);
                if takes_all || session_type == SessionType::Unstructured {
                    return Err(refused);
                }
                let mut others = rules.iter().filter(|rule| rule.id != id);
                if let Some(same) = others.find(|rule| rule.precedence == new.precedence) {
                    return Err(if same.default {
                        NotChanged::Released(semantic)
                    } else {
                        refused
                    });
                }
                match place.and_then(|place| rules.get_mut(place)) {
                    Some(old) => old.clone_from(new),
                    None => rules.push(new.clone()),
                }
            }
            // Case 4.
            RuleChange::Delete(_) if is_default => return Err(NotChanged::Released(semantic)),
            // Case 11 says that it is no error if there is none.
            RuleChange::Delete(_) => rules.retain(|rule| rule.id != id),
        }
    }
    rules.shrink_to_fit();
    Ok(rules)
}

/// Says how a flow is treated (TS 24.501 §9.11.4.12). A session needs none for a
/// flow whose number is its 5QI.
///
/// The averaging window and the number of a 4G bearer are not implemented and dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlowDescription {
    /// The flow, not 0.
    pub flow: Qfi,
    /// How its traffic is treated.
    pub five_qi: FiveQi,
    /// What it may send, if it has a guaranteed rate: always for a 5QI that needs one
    /// ([`FiveQi::has_guaranteed_rate`]), and never for one that has none
    /// ([`FiveQi::has_no_guaranteed_rate`]). For any other, this makes the difference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rates: Option<FlowRates>,
}

/// The parameters of a description, as far as they are given (table 9.11.4.12.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlowParameters {
    /// How the traffic is treated.
    pub five_qi: Option<FiveQi>,
    /// See [`FlowRates::guaranteed_downlink`].
    pub guaranteed_downlink: Option<BitRate>,
    /// See [`FlowRates::guaranteed_uplink`].
    pub guaranteed_uplink: Option<BitRate>,
    /// See [`FlowRates::maximum_downlink`].
    pub maximum_downlink: Option<BitRate>,
    /// See [`FlowRates::maximum_uplink`].
    pub maximum_uplink: Option<BitRate>,
}

impl FlowParameters {
    /// Reads those that are implemented. If one is there twice, the first counts.
    fn from_wire(parameters: &[wire::QosFlowParameter]) -> Result<Self, Fault> {
        use wire::QosFlowParameter as Wire;
        let mut read = Self::default();
        for parameter in parameters {
            let (place, rate) = match parameter {
                Wire::FiveQi(number) => {
                    let number = FiveQi::new(*number).ok_or(Fault::Qos)?;
                    read.five_qi.get_or_insert(number);
                    continue;
                }
                Wire::GfbrDl(rate) => (&mut read.guaranteed_downlink, rate),
                Wire::GfbrUl(rate) => (&mut read.guaranteed_uplink, rate),
                Wire::MfbrDl(rate) => (&mut read.maximum_downlink, rate),
                Wire::MfbrUl(rate) => (&mut read.maximum_uplink, rate),
                _ => continue,
            };
            place.get_or_insert(rate_from_kbps(rate.kbps()));
        }
        Ok(read)
    }

    fn to_wire(self) -> Result<Vec<wire::QosFlowParameter>, EncodeError> {
        use wire::QosFlowParameter as Wire;
        let mut parameters = Vec::new();
        parameters.extend(self.five_qi.map(|number| Wire::FiveQi(number.get())));
        let rates: [(_, fn(_) -> _); 4] = [
            (self.guaranteed_uplink, Wire::GfbrUl),
            (self.guaranteed_downlink, Wire::GfbrDl),
            (self.maximum_uplink, Wire::MfbrUl),
            (self.maximum_downlink, Wire::MfbrDl),
        ];
        for (rate, parameter) in rates {
            let Some(rate) = rate else {
                continue;
            };
            let rate =
                rate_to_kbps(rate).and_then(|kbps| wire::QosFlowBitRate::from_kbps(kbps).ok());
            parameters.push(parameter(rate.ok_or(EncodeError::Invalid("flows"))?));
        }
        if parameters.is_empty() {
            // It would be wrong to give none. This one only counts for guaranteed rates, and two
            // seconds are the default (§6.2.5.1.1.4).
            parameters.push(Wire::AveragingWindow(2000));
        }
        Ok(parameters)
    }

    /// These, and the earlier ones where they say nothing.
    fn or(self, earlier: Self) -> Self {
        Self {
            five_qi: self.five_qi.or(earlier.five_qi),
            guaranteed_downlink: self.guaranteed_downlink.or(earlier.guaranteed_downlink),
            guaranteed_uplink: self.guaranteed_uplink.or(earlier.guaranteed_uplink),
            maximum_downlink: self.maximum_downlink.or(earlier.maximum_downlink),
            maximum_uplink: self.maximum_uplink.or(earlier.maximum_uplink),
        }
    }

    /// The description of a flow that has these parameters, or `None` if it lacks a rate.
    ///
    /// It does if its 5QI needs all four of them and one is missing (§6.3.2.4 b, case 8, and
    /// §6.4.1.3 b, case 5). If its 5QI is not in the table of TS 23.501, it has a guaranteed rate
    /// with all four and none without any (TS 24.501 §9.11.4.12). For one with some, no clause says
    /// what it is. We say that it lacks the others.
    fn describe(self, flow: Qfi) -> Result<Option<FlowDescription>, Fault> {
        // It has to be there only if it differs from the flow (§6.2.5.1.1.4).
        let five_qi = (self.five_qi.or_else(|| FiveQi::new(flow.get()))).ok_or(Fault::Qos)?;
        let description = |rates| FlowDescription {
            flow,
            five_qi,
            rates,
        };
        if five_qi.has_no_guaranteed_rate() {
            return Ok(Some(description(None)));
        }
        let rates = match self {
            Self {
                five_qi: _,
                guaranteed_downlink: Some(guaranteed_downlink),
                guaranteed_uplink: Some(guaranteed_uplink),
                maximum_downlink: Some(maximum_downlink),
                maximum_uplink: Some(maximum_uplink),
            } => FlowRates {
                guaranteed_downlink,
                guaranteed_uplink,
                maximum_downlink,
                maximum_uplink,
            },
            Self {
                five_qi: _,
                guaranteed_downlink: None,
                guaranteed_uplink: None,
                maximum_downlink: None,
                maximum_uplink: None,
            } if !five_qi.has_guaranteed_rate() => return Ok(Some(description(None))),
            _ => return Ok(None),
        };
        // §9.11.4.12.
        if rates.maximum_downlink.get() == 0 && rates.maximum_uplink.get() == 0 {
            return Err(Fault::Qos);
        }
        Ok(Some(description(Some(rates))))
    }
}

impl From<FlowDescription> for FlowParameters {
    fn from(description: FlowDescription) -> Self {
        let rates = description.rates;
        Self {
            five_qi: Some(description.five_qi),
            guaranteed_downlink: rates.map(|rates| rates.guaranteed_downlink),
            guaranteed_uplink: rates.map(|rates| rates.guaranteed_uplink),
            maximum_downlink: rates.map(|rates| rates.maximum_downlink),
            maximum_uplink: rates.map(|rates| rates.maximum_uplink),
        }
    }
}

/// Reads the descriptions of a new session. A later one of the same flow replaces the
/// earlier one, as when a session changes (§6.3.2.3). For a new session, §6.4.1.3 does
/// not say what happens.
pub(super) fn flows_from_wire(
    flows: &wire::QosFlowDescriptions,
) -> Result<Vec<FlowDescription>, Fault> {
    let mut read: Vec<FlowDescription> = Vec::new();
    for description in flows.parse_descriptions() {
        let description = read_flow(&description.map_err(|error| fault(error.gsm_cause()))?)?;
        read.retain(|earlier| earlier.flow != description.flow);
        read.push(description);
    }
    // As for the rules.
    read.shrink_to_fit();
    Ok(read)
}

fn read_flow(description: &wire::QosFlowDescription) -> Result<FlowDescription, Fault> {
    match description.op_code {
        wire::QosFlowOpCode::Create => {}
        wire::QosFlowOpCode::Modify | wire::QosFlowOpCode::Delete => {
            return Err(Fault::QosSemantics);
        }
        _ => return Err(Fault::Qos),
    }
    let flow = read_flow_id(description)?;
    let parameters = FlowParameters::from_wire(&description.params)?;
    parameters.describe(flow)?.ok_or(Fault::Qos)
}

/// Reads which flow it is about. 0 is reserved.
fn read_flow_id(description: &wire::QosFlowDescription) -> Result<Qfi, Fault> {
    (Qfi::new(description.qfi).ok())
        .filter(|flow| flow.get() != 0)
        .ok_or(Fault::Qos)
}

/// Checks that the rules and the descriptions go together (§6.4.1.3).
///
/// The number of a flow without a description is its 5QI, which must not stand for a
/// guaranteed rate, as nothing says the rate. A session of unstructured data has only
/// the flow of its default rule.
pub(super) fn check_flows(
    rules: &[QosRule],
    flows: &[FlowDescription],
    session_type: SessionType,
) -> Result<(), Fault> {
    let lacks_rate = |flow: Qfi| {
        FiveQi::new(flow.get()).is_some_and(FiveQi::has_guaranteed_rate)
            && flows.iter().all(|description| description.flow != flow)
    };
    if rules.iter().any(|rule| lacks_rate(rule.flow)) {
        return Err(Fault::Qos);
    }
    let unused = |description: &FlowDescription| {
        (rules.iter()).all(|rule| !rule.default || rule.flow != description.flow)
    };
    if session_type == SessionType::Unstructured && flows.iter().any(unused) {
        return Err(Fault::QosSemantics);
    }
    Ok(())
}

/// Writes descriptions. Without any, the element is left out.
pub(super) fn flows_to_wire(
    rules: &[QosRule],
    flows: &[FlowDescription],
    session_type: SessionType,
) -> Result<Option<wire::QosFlowDescriptions>, EncodeError> {
    let invalid = EncodeError::Invalid("flows");
    check_flows(rules, flows, session_type).map_err(|_| invalid)?;
    if flows.is_empty() {
        return Ok(None);
    }
    let descriptions: Vec<_> = flows
        .iter()
        .map(|description| to_operation(wire::QosFlowOpCode::Create, *description))
        .collect::<Result<_, _>>()?;
    let wire = wire::QosFlowDescriptions::from_descriptions(&descriptions).map_err(|_| invalid)?;
    // This refuses two descriptions of one flow, and rates that are missing or not for its 5QI.
    if flows_from_wire(&wire).as_deref() != Ok(flows) {
        return Err(invalid);
    }
    Ok(Some(wire))
}

/// Writes a description that replaces all that was said about the flow before.
fn to_operation(
    operation: wire::QosFlowOpCode,
    description: FlowDescription,
) -> Result<wire::QosFlowDescription, EncodeError> {
    let parameters = FlowParameters::from(description).to_wire()?;
    let flow = description.flow.get();
    Ok(wire::QosFlowDescription::new(
        flow, operation, true, parameters,
    ))
}

/// What happens to the description of a flow when a session changes
/// (TS 24.501 §9.11.4.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlowChange {
    /// The flow gets a description, also if it has one already (§6.3.2.4 a, case 12).
    Create(FlowDescription),
    /// The description of the flow is replaced. The flow must have one.
    Modify(FlowDescription),
    /// These parameters replace the earlier ones of the flow, which keeps the others. The flow
    /// must have a description. None stands for those that are not implemented, such as the number of
    /// a 4G bearer. A deviation: rates that a flow got while its 5QI has no guaranteed rate are
    /// forgotten, so a later 5QI that needs them has to come with them.
    Extend(Qfi, FlowParameters),
    /// The flow has no description any more, so that its number is its 5QI.
    Delete(Qfi),
    /// The flow gets a description, or another one, with these parameters, which lacks a rate that
    /// its 5QI needs (§6.3.2.4 b, case 8). No network should send that. It is written as a new one.
    Incomplete(Qfi, FlowParameters),
}

/// Why a phone does not follow a command to change a session (TS 24.501 §6.3.2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotChanged {
    /// It refuses the command with this cause, and the session stays as it was.
    Refused(SmCause),
    /// It releases the session with this cause.
    Released(SmCause),
}

/// Reads what a command changes.
pub(super) fn changes_from_wire(
    flows: &wire::QosFlowDescriptions,
) -> Result<Vec<FlowChange>, Fault> {
    let mut changes = Vec::new();
    for description in flows.parse_descriptions() {
        let description = description.map_err(|error| fault(error.gsm_cause()))?;
        let flow = read_flow_id(&description)?;
        let parameters = FlowParameters::from_wire(&description.params)?;
        let described = |change: fn(_) -> _| {
            let description = parameters.describe(flow)?;
            Ok(description.map_or(FlowChange::Incomplete(flow, parameters), change))
        };
        changes.push(match description.op_code {
            wire::QosFlowOpCode::Create => described(FlowChange::Create)?,
            wire::QosFlowOpCode::Modify if description.e_flag => described(FlowChange::Modify)?,
            wire::QosFlowOpCode::Modify => FlowChange::Extend(flow, parameters),
            wire::QosFlowOpCode::Delete => FlowChange::Delete(flow),
            _ => return Err(Fault::Qos),
        });
    }
    Ok(changes)
}

/// Writes changes. Without any, the element is left out.
pub(super) fn changes_to_wire(
    changes: &[FlowChange],
) -> Result<Option<wire::QosFlowDescriptions>, EncodeError> {
    let invalid = EncodeError::Invalid("flows");
    if changes.is_empty() {
        return Ok(None);
    }
    let operations: Vec<_> = (changes.iter())
        .map(|change| match *change {
            FlowChange::Create(new) => to_operation(wire::QosFlowOpCode::Create, new),
            FlowChange::Modify(new) => to_operation(wire::QosFlowOpCode::Modify, new),
            FlowChange::Extend(flow, parameters) => {
                let operation = wire::QosFlowOpCode::Modify;
                let parameters = parameters.to_wire()?;
                Ok(wire::QosFlowDescription::new(
                    flow.get(),
                    operation,
                    false,
                    parameters,
                ))
            }
            FlowChange::Delete(flow) => {
                let operation = wire::QosFlowOpCode::Delete;
                Ok(wire::QosFlowDescription::new(
                    flow.get(),
                    operation,
                    false,
                    Vec::new(),
                ))
            }
            FlowChange::Incomplete(flow, parameters) => {
                let operation = wire::QosFlowOpCode::Create;
                let parameters = parameters.to_wire()?;
                Ok(wire::QosFlowDescription::new(
                    flow.get(),
                    operation,
                    true,
                    parameters,
                ))
            }
        })
        .collect::<Result<_, _>>()?;
    let wire = wire::QosFlowDescriptions::from_descriptions(&operations).map_err(|_| invalid)?;
    // This refuses flow 0, and rates that are missing or not for a 5QI.
    if changes_from_wire(&wire).as_deref() != Ok(changes) {
        return Err(invalid);
    }
    Ok(Some(wire))
}

/// Changes descriptions as a phone does (§6.3.2.4). The error is why it does not.
///
/// In two cases the phone should accept the change and ask to delete a flow. It cannot ask for a
/// change yet (issue #158), so it refuses: in case 16 of a, a session of unstructured data with a
/// flow besides the default one, and in case 8 of b, a flow that lacks a rate, if it is not that of
/// the default rule and the command also has a valid description.
///
/// Each change has to leave a flow with all that it needs. No clause says whether a later one of the
/// same command may bring what is missing.
pub(super) fn change_flows(
    changes: &[FlowChange],
    rules: &[QosRule],
    flows: &[FlowDescription],
    session_type: SessionType,
) -> Result<Vec<FlowDescription>, NotChanged> {
    let refused = |fault: Fault| NotChanged::Refused(fault.qos_cause());
    // Case 8 of b.
    let lacks_rate = |flow: Qfi| {
        let cause = SmCause::SyntacticalQosError;
        if rules.iter().any(|rule| rule.default && rule.flow == flow) {
            NotChanged::Released(cause)
        } else {
            NotChanged::Refused(cause)
        }
    };
    let mut flows = flows.to_vec();
    for change in changes {
        let place = |flow: Qfi| flows.iter().position(|earlier| earlier.flow == flow);
        match *change {
            FlowChange::Create(new) => match place(new.flow) {
                Some(place) => replace(&mut flows, place, new),
                None => flows.push(new),
            },
            // Case 13.
            FlowChange::Modify(new) => {
                let place = place(new.flow).ok_or(refused(Fault::QosSemantics))?;
                replace(&mut flows, place, new);
            }
            FlowChange::Extend(flow, parameters) => {
                let earlier = flows.iter_mut().find(|earlier| earlier.flow == flow);
                let earlier = earlier.ok_or(refused(Fault::QosSemantics))?;
                let parameters = parameters.or((*earlier).into());
                let described = parameters.describe(flow).map_err(refused)?;
                *earlier = described.ok_or(lacks_rate(flow))?;
            }
            // Case 14 says that it is no error if there is none.
            FlowChange::Delete(flow) => flows.retain(|earlier| earlier.flow != flow),
            FlowChange::Incomplete(flow, _) => return Err(lacks_rate(flow)),
        }
    }
    check_flows(rules, &flows, session_type).map_err(refused)?;
    Ok(flows)
}

fn replace(flows: &mut [FlowDescription], place: usize, new: FlowDescription) {
    if let Some(description) = flows.get_mut(place) {
        *description = new;
    }
}
