//! Which flow a packet belongs to, and how that flow is treated
//! (TS 24.501 §9.11.4.12 and §9.11.4.13).

use alloc::{collections::BTreeSet, vec::Vec};

use oxirush_nas::nas_5gs as wire;
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use super::{EncodeError, Fault, SmCause};
use crate::session::{FiveQi, SessionType};

/// The rule operation "create new `QoS` rule", the only one in a new session.
const CREATE: u8 = 1;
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

/// Reads the rules of a new session.
pub(super) fn rules_from_wire(
    rules: &wire::QosRules,
    session_type: SessionType,
) -> Result<Vec<QosRule>, Fault> {
    // This looks into the components, and so knows which are valid.
    for rule in rules.parse_rules() {
        rule.map_err(|error| fault(error.error.gsm_cause()))?;
    }
    let mut octets = &rules.value[..];
    let mut rules = Vec::new();
    while !octets.is_empty() {
        rules.push(read_rule(&mut octets).ok_or(Fault::Qos)??);
    }
    check_rules(&rules, session_type)?;
    Ok(rules)
}

/// Takes one rule. `None` if it ends too early.
fn read_rule(from: &mut &[u8]) -> Option<Result<QosRule, Fault>> {
    let ([id, length @ ..], rest) = from.split_first_chunk::<3>()?;
    let (rule, rest) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
    *from = rest;

    let (start, mut rest) = rule.split_first()?;
    // 0 and 7 are reserved. The others change rules, of which a new session has none.
    if (2..=6).contains(&(start >> 5)) {
        return Some(Err(Fault::QosSemantics));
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
    Some(Ok(QosRule {
        id: *id,
        default: start & DEFAULT != 0,
        filters,
        precedence,
        flow,
    }))
}

/// Writes the rules of a new session.
pub(super) fn rules_to_wire(
    rules: &[QosRule],
    session_type: SessionType,
) -> Result<wire::QosRules, EncodeError> {
    let invalid = EncodeError::Invalid("qos_rules");
    let mut octets = Vec::new();
    for rule in rules {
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
        octets.push(rule.id);
        octets.extend(
            u16::try_from(body.len())
                .map_err(|_| invalid)?
                .to_be_bytes(),
        );
        octets.append(&mut body);
    }
    let wire = wire::QosRules::new(octets);
    // The components came as octets, and may not be what they should be. This also
    // checks that the rules go together.
    if rules_from_wire(&wire, session_type).as_deref() != Ok(rules) {
        return Err(invalid);
    }
    Ok(wire)
}

/// Says how a flow is treated (TS 24.501 §9.11.4.12). A session needs none for a
/// flow whose number is its 5QI.
///
/// Flows with a guaranteed rate are not implemented. A description that has one, or a
/// 5QI that needs one, is refused in both directions, although it can be correct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlowDescription {
    /// The flow, not 0.
    pub flow: Qfi,
    /// How its traffic is treated.
    pub five_qi: FiveQi,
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
    Ok(read)
}

fn read_flow(description: &wire::QosFlowDescription) -> Result<FlowDescription, Fault> {
    use wire::QosFlowParameter::{FiveQi as Number, GfbrDl, GfbrUl, MfbrDl, MfbrUl};
    match description.op_code {
        wire::QosFlowOpCode::Create => {}
        wire::QosFlowOpCode::Modify | wire::QosFlowOpCode::Delete => {
            return Err(Fault::QosSemantics);
        }
        _ => return Err(Fault::Qos),
    }
    let mut number = None;
    for parameter in &description.params {
        match parameter {
            Number(five_qi) => number = number.or(Some(*five_qi)),
            GfbrUl(_) | GfbrDl(_) | MfbrUl(_) | MfbrDl(_) => return Err(Fault::Qos),
            _ => {}
        }
    }
    let flow = Qfi::new(description.qfi).map_err(|_| Fault::Qos)?;
    // It has to be there only if it differs from the flow (§6.2.5.1.1.4). 0 is reserved
    // for both, so this also refuses flow 0.
    let five_qi = FiveQi::new(number.unwrap_or(flow.get()))
        .filter(|five_qi| flow.get() != 0 && !five_qi.has_guaranteed_rate())
        .ok_or(Fault::Qos)?;
    Ok(FlowDescription { flow, five_qi })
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
        .map(|description| {
            wire::QosFlowDescription::new(
                description.flow.get(),
                wire::QosFlowOpCode::Create,
                true,
                [wire::QosFlowParameter::FiveQi(description.five_qi.get())].to_vec(),
            )
        })
        .collect();
    let wire = wire::QosFlowDescriptions::from_descriptions(&descriptions).map_err(|_| invalid)?;
    // This refuses two descriptions of one flow, and flows with a guaranteed rate.
    if flows_from_wire(&wire).as_deref() != Ok(flows) {
        return Err(invalid);
    }
    Ok(Some(wire))
}
