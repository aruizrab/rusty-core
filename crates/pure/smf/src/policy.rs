//! Which session a phone gets: what it asks for, compared with its subscription and with
//! what the operator configured.

use alloc::vec::Vec;
use core::fmt;

use rusty_core_codec::{
    nas::sm::{EstablishmentReject, EstablishmentRequest, IntegrityRate, SmCause, SscModes},
    pfcp,
    sbi::{
        npcf::{self, FlowRule, SessionRule},
        nsmf,
        nudm::{self, Allowed, DefaultQos, SessionData},
    },
    session::{
        Ambr, CheckedRate, CheckedRates, Protection, SecurityPolicy, SessionType, SscMode,
        TrafficProtection,
    },
};
use rusty_core_node::NodeId;
use rusty_core_types::{
    Dnn, GnbId, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{
    AddressRange,
    flows::{Flows, Numbers},
    ways::{Choices, Ways, reach},
};

/// A UPF that connects phones to a data network, the anchor of their sessions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    /// The UPF, one of those of the configuration.
    pub upf: NodeId,
    /// The gNBs that it reaches. All if absent.
    pub gnbs: Option<BTreeSet<GnbId>>,
    /// Its share of the sessions, compared with the others. One with 0 is a spare, which only gets
    /// sessions if no other can.
    pub weight: u16,
    /// Addresses for the phones that use it. Networks with different names may share some,
    /// because the UPF keeps them apart (TS 23.501 §5.6.12). So if two such networks reach each
    /// other, give them different ones: the SMF cannot know that.
    pub addresses: AddressRange,
}

/// What an operator decides about a data network in a slice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataNetwork {
    /// The UPFs that are connected to it. If the SMF has no reason to choose another one, it takes
    /// the first.
    pub anchors: Vec<Anchor>,
    /// What decides between them.
    pub choice: UpfChoice,
    /// How the first flow of a session is treated if the subscription does not say it. Its
    /// 5QI must not stand for a guaranteed rate. TS 23.501 §5.7.2.7 allows one here, but
    /// this SMF has them only for flows of their own.
    pub default_qos: DefaultQos,
    /// The most that a session may use if the subscription does not say it. The phone can
    /// only be told a rate of whole kbit/s (TS 24.501 §9.11.4.14).
    pub ambr: Ambr,
    /// How the radio has to protect the packets. It counts for each session as long as that lasts
    /// (TS 23.501 §5.10.3). The clause has a policy in the subscription go first, but this SMF does not
    /// read one.
    pub protection: TrafficProtection,
}

/// How the SMF chooses among the UPFs that reach a phone. The choice is up to the operator (TS 23.501
/// §6.3.3.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpfChoice {
    /// The nearest one: with the fewest other UPFs on the way, and of those the one that reaches the
    /// fewest gNBs. Equally near ones share the sessions by weight.
    #[default]
    Nearest,
    /// All share the sessions by weight, however near they are.
    Weighted,
}

/// Why a session got its UPF: what left only this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpfReason {
    /// No other one of the slice and data network has a way to the gNB.
    OnlyOneInReach,
    /// The SMF cannot use the others now.
    OnlyOneWorking,
    /// The others have no address left.
    OnlyOneWithAddresses,
    /// The others, or those on the way there, have too much to do and asked for fewer sessions.
    OnlyOneNotFull,
    /// The others are spares.
    OnlyOneNotSpare,
    /// It is the nearest.
    Nearest,
    /// With this one, it has the fewest sessions of the slice and data network for its weight, or as
    /// few as the others and comes first. Those that another one took for it count too.
    FewestSessions,
}

/// Why there is no UPF for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoUpf {
    /// None of the slice and data network has a way to the gNB.
    OutOfReach,
    /// The SMF cannot use any of those that do.
    NotWorking,
    /// Those that it can use have no address left.
    NoAddresses,
    /// Those that it can use, or those on the way there, have too much to do and asked for fewer sessions.
    Full,
}

/// The sessions of a data network that count for one of its UPFs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Share {
    /// Those that it has.
    pub(crate) open: usize,
    /// How many of them another one would have, if it had not been full.
    pub(crate) for_others: usize,
    /// Those that others have because this one was full.
    pub(crate) elsewhere: usize,
}

/// The UPF for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Choice<'a> {
    pub(crate) anchor: &'a Anchor,
    pub(crate) reason: UpfReason,
    /// The one that would have it, if it was not full.
    pub(crate) instead_of: Option<NodeId>,
}

impl DataNetwork {
    /// The UPF for a session, by what is usual: whether it has a way to the gNB of the phone and works, how near it is
    /// and how much it has to do (TS 23.501 §6.3.3.3). `sessions` says how many it has already, and each needs an
    /// address. One that has too much to do does not get this one, and neither does one behind it. But another way
    /// there is taken, if that is as short or the distance does not matter.
    ///
    /// What such a one does not get still counts as if it had it. Otherwise it would soon have the fewest sessions, and
    /// get all that come as soon as it can take one again.
    pub(crate) fn anchor_for(
        &self,
        ways: &Choices,
        sessions: impl Fn(NodeId) -> Share,
    ) -> Result<Choice<'_>, NoUpf> {
        let open = |upf| sessions(upf).open;
        let usual = |upf| {
            let share = sessions(upf);
            (share.open + share.elsewhere).saturating_sub(share.for_others)
        };
        let (anchor, reason) = self.pick(ways, &ways.working, open, usual)?;
        let usual = Choice {
            anchor,
            reason,
            instead_of: None,
        };
        let Some(with_room) = &ways.with_room else {
            return Ok(usual);
        };
        let hops = with_room.hops(anchor.upf);
        let is_possible = match self.choice {
            UpfChoice::Nearest => hops == ways.working.hops(anchor.upf),
            UpfChoice::Weighted => hops.is_some(),
        };
        if is_possible {
            return Ok(usual);
        }
        // All that are left share these equally, also one that was full before.
        let all = |upf| {
            let share = sessions(upf);
            share.open + share.elsewhere
        };
        let first = anchor.upf;
        let (anchor, reason) = self.pick(ways, with_room, open, all)?;
        Ok(Choice {
            anchor,
            reason,
            // It can be the same one, by a longer way.
            instead_of: (anchor.upf != first).then_some(first),
        })
    }

    /// The same for the one with the smallest `load`, if each has this many `open` sessions and can only be reached by
    /// the ways `with_room`.
    fn pick(
        &self,
        ways: &Choices,
        with_room: &Ways,
        open: impl Fn(NodeId) -> usize,
        load: impl Fn(NodeId) -> usize,
    ) -> Result<(&Anchor, UpfReason), NoUpf> {
        let all = ways.all.as_ref().unwrap_or(&ways.working);
        let in_reach = (self.anchors.iter()).filter(|anchor| all.hops(anchor.upf).is_some());
        let mut left: Vec<&Anchor> = in_reach.collect();
        if left.is_empty() {
            return Err(NoUpf::OutOfReach);
        }
        let mut reason = UpfReason::OnlyOneInReach;
        let mut keep = |left: &mut Vec<&Anchor>, why, is_kept: &dyn Fn(&Anchor) -> bool| {
            let before = left.len();
            left.retain(|anchor| is_kept(anchor));
            if left.len() < before {
                reason = why;
            }
        };

        keep(&mut left, UpfReason::OnlyOneWorking, &|it| {
            ways.working.hops(it.upf).is_some()
        });
        if left.is_empty() {
            return Err(NoUpf::NotWorking);
        }
        keep(&mut left, UpfReason::OnlyOneWithAddresses, &|it| {
            (open(it.upf) as u64) < it.addresses.len()
        });
        if !left.is_empty() && left.iter().all(|it| with_room.hops(it.upf).is_none()) {
            return Err(NoUpf::Full);
        }
        keep(&mut left, UpfReason::OnlyOneNotFull, &|it| {
            with_room.hops(it.upf).is_some()
        });
        let are_spares = left.iter().all(|anchor| anchor.weight == 0);
        if !are_spares {
            keep(&mut left, UpfReason::OnlyOneNotSpare, &|it| it.weight > 0);
        }
        if self.choice == UpfChoice::Nearest {
            let distance = |it: &Anchor| (with_room.hops(it.upf), reach(it.gnbs.as_ref()));
            let nearest = left.iter().map(|anchor| distance(anchor)).min();
            keep(&mut left, UpfReason::Nearest, &|it| {
                Some(distance(it)) == nearest
            });
        }
        if left.len() > 1 {
            reason = UpfReason::FewestSessions;
        }
        // Spares share the sessions equally.
        let weight = |anchor: &Anchor| u64::from(anchor.weight.max(1));
        // With the new session. The largest number of sessions is below 2^32, one for each address.
        let load = |anchor: &Anchor| load(anchor.upf) as u64 + 1;
        let chosen = left.into_iter().min_by(|one, other| {
            // The loads for each unit of weight, without a fraction.
            (load(one) * weight(other)).cmp(&(load(other) * weight(one)))
        });
        Ok((chosen.ok_or(NoUpf::NoAddresses)?, reason))
    }

    /// Whether no UPF can take a new session now, but soon one can. `soon` finds the ways with the UPFs that restarted.
    pub(crate) fn has_to_wait(
        &self,
        ways: &Choices,
        soon: impl FnOnce() -> Choices,
        sessions: impl Fn(NodeId) -> Share,
    ) -> bool {
        self.anchor_for(ways, &sessions).is_err() && self.anchor_for(&soon(), &sessions).is_ok()
    }
}

/// Two slices, or two UPFs of one, have the same data network, and addresses in common there. A
/// packet for such an address could be for two phones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedAddresses {
    /// The name of the network.
    pub dnn: Dnn,
    /// The slices, in order. If it is twice the same one, two UPFs have the addresses.
    pub slices: [Snssai; 2],
}

impl fmt::Display for SharedAddresses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            dnn,
            slices: [one, other],
        } = self;
        let dnn = dnn.as_str();
        if one == other {
            return write!(
                f,
                "two UPFs have the same addresses for the slice {one} in the data network `{dnn}`"
            );
        }
        write!(
            f,
            "the slices {one} and {other} have the same addresses in the data network `{dnn}`"
        )
    }
}

impl core::error::Error for SharedAddresses {}

/// Checks that each address of a data network belongs to one slice and one UPF.
pub(crate) fn check_addresses(
    networks: &BTreeMap<Snssai, BTreeMap<Dnn, DataNetwork>>,
) -> Result<(), SharedAddresses> {
    let mut by_name: BTreeMap<&Dnn, Vec<(AddressRange, Snssai)>> = BTreeMap::new();
    for (&slice, of_slice) in networks {
        for (dnn, network) in of_slice {
            let ranges = network.anchors.iter().map(|it| (it.addresses, slice));
            by_name.entry(dnn).or_default().extend(ranges);
        }
    }
    for (dnn, mut ranges) in by_name {
        // If any two overlap, then also two that are next to each other in this order.
        ranges.sort_by_key(|(range, _)| range.first());
        for pair in ranges.windows(2) {
            if let &[(one, slice), (other, other_slice)] = pair
                && one.overlaps(other)
            {
                return Err(SharedAddresses {
                    dnn: dnn.clone(),
                    slices: [slice.min(other_slice), slice.max(other_slice)],
                });
            }
        }
    }
    Ok(())
}

/// What a phone wants, as far as it says that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Wish {
    session_type: Option<SessionType>,
    ssc_mode: Option<SscMode>,
    rates: CheckedRates,
}

impl From<EstablishmentRequest> for Wish {
    fn from(request: EstablishmentRequest) -> Self {
        Self {
            session_type: request.session_type,
            ssc_mode: request.ssc_mode,
            rates: CheckedRates {
                uplink: checked_rate(request.integrity_rates.uplink),
                downlink: checked_rate(request.integrity_rates.downlink),
            },
        }
    }
}

/// A gNB cannot be told that a phone checks nothing at all, so it gets the least.
const fn checked_rate(rate: IntegrityRate) -> CheckedRate {
    match rate {
        IntegrityRate::Kbps64 | IntegrityRate::Null => CheckedRate::Kbps64,
        IntegrityRate::Full => CheckedRate::Full,
    }
}

/// What a phone gets: always an IPv4 session with SSC mode 1, the only one that the SMF
/// has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Terms {
    /// Why that is not the type that the phone asked for.
    pub(crate) cause: Option<SmCause>,
    pub(crate) qos: DefaultQos,
    pub(crate) ambr: Ambr,
    pub(crate) security: SecurityPolicy,
    /// Besides the ordinary one.
    pub(crate) flows: Flows,
}

/// Everything that the PCF decided about a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Decision {
    pub(crate) session: SessionRule,
    pub(crate) flows: Vec<FlowRule>,
}

impl Terms {
    /// The same session after the PCF decided about it. The flows get [their
    /// numbers](Flows::choose) with regard to those `before`. `None` if the SMF cannot do that. For
    /// example, the ordinary flow cannot have a guaranteed rate.
    pub(crate) fn with(&self, decision: Decision, before: &Self, told: Numbers) -> Option<Self> {
        let SessionRule { ambr, default_qos } = decision.session;
        let flows = Flows::choose(decision.flows, [&self.flows, &before.flows], told)?;
        (!default_qos.five_qi.has_guaranteed_rate()).then_some(Self {
            cause: self.cause,
            qos: default_qos,
            ambr,
            security: self.security,
            flows,
        })
    }
}

/// Why a phone does not get a session, for the AMF and for the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) error: nsmf::Error,
    pub(crate) reject: EstablishmentReject,
}

impl Refusal {
    pub(crate) const fn new(error: nsmf::Error, cause: SmCause) -> Self {
        let reject = EstablishmentReject::new(cause);
        Self { error, reject }
    }

    /// The PCF refused to say what the phone may have (TS 29.524 §5.2.2.2). The SMF has no
    /// policy of its own for sessions that the PCF does not want.
    pub(crate) const fn by_pcf(error: npcf::Error) -> Self {
        match error {
            npcf::Error::UserUnknown | npcf::Error::PolicyContextDenied => Self::new(
                nsmf::Error::SubscriptionDenied,
                SmCause::UserAuthenticationOrAuthorizationFailed,
            ),
            npcf::Error::ErrorInitialParameters => Self::new(
                nsmf::Error::SystemFailure,
                SmCause::RequestRejectedUnspecified,
            ),
            // TS 29.524 names no cause for the first. The others are not answers to this question.
            npcf::Error::LateOverlappingRequest
            | npcf::Error::RulePermanentError
            | npcf::Error::PolicyAssociationNotFound
            | npcf::Error::ResourceContextNotFound => Self::unusable_policy(),
        }
    }

    /// The PCF wants something that the SMF cannot do.
    pub(crate) const fn unusable_policy() -> Self {
        Self::new(nsmf::Error::SystemFailure, SmCause::NetworkFailure)
    }

    /// The UDM refused to say what the phone may have (TS 29.524 §5.3.3.2).
    pub(crate) const fn by_udm(error: nudm::Error) -> Self {
        match error {
            nudm::Error::UserNotFound => Self::new(
                nsmf::Error::SubscriptionDenied,
                SmCause::UserAuthenticationOrAuthorizationFailed,
            ),
            nudm::Error::DataNotFound => Self::new(
                nsmf::Error::DnnDenied,
                SmCause::RequestedServiceOptionNotSubscribed,
            ),
            // Not answers to this question, or not the fault of the phone.
            nudm::Error::DnnNotAllowed
            | nudm::Error::ContextNotFound
            | nudm::Error::InvalidGuami
            | nudm::Error::UnsupportedProtectionScheme
            | nudm::Error::InvalidPublicKeyId
            | nudm::Error::InvalidSchemeOutput
            | nudm::Error::SystemFailure => {
                Self::new(nsmf::Error::SystemFailure, SmCause::NetworkFailure)
            }
        }
    }
}

/// What the phone learns if the UPF refuses its session (TS 29.524 §5.4.2).
pub(crate) const fn refusal_by_upf(cause: pfcp::Cause) -> SmCause {
    match cause {
        pfcp::Cause::PfcpEntityInCongestion | pfcp::Cause::NoResourcesAvailable => {
            SmCause::InsufficientResources
        }
        _ => SmCause::RequestRejectedUnspecified,
    }
}

/// Compares a wish with the subscription and the configuration (TS 23.502 §4.3.2.2.1,
/// step 4).
pub(crate) fn decide(
    wish: Wish,
    subscription: &SessionData,
    network: &DataNetwork,
) -> Result<Terms, Refusal> {
    let cause = check_type(wish.session_type, &subscription.types)?;
    check_mode(wish.ssc_mode, &subscription.ssc_modes)?;
    let qos = subscription.default_qos.unwrap_or(network.default_qos);
    // A subscription must not have a guaranteed rate (TS 23.501 §5.7.2.7). For the
    // configuration, that is a limit of this SMF.
    if qos.five_qi.has_guaranteed_rate() {
        let error = nsmf::Error::SystemFailure;
        return Err(Refusal::new(error, SmCause::NetworkFailure));
    }
    let ambr = subscription.ambr.unwrap_or(network.ambr);
    let wanted = network.protection;
    let is_checked = wanted.integrity != Protection::NotNeeded;
    Ok(Terms {
        cause,
        qos,
        ambr,
        security: SecurityPolicy {
            wanted,
            rates: is_checked.then_some(wish.rates),
        },
        flows: Flows::default(),
    })
}

/// Whether the phone can have an IPv4 session. If so, returns what to tell it about that
/// type (TS 24.501 §6.4.1.3 and §6.4.1.4.1).
///
/// The SMF has no IPv6, so where the subscription only has that, the two together support
/// neither. That is #28, and not #51, with which the phone would ask for IPv6 in vain.
///
/// A subscription to `IPv4v6` is one to IPv4 and to IPv6 too.
fn check_type(
    wish: Option<SessionType>,
    subscribed: &Allowed<SessionType>,
) -> Result<Option<SmCause>, Refusal> {
    let has = |session_type| {
        subscribed.contains(&session_type) || subscribed.contains(&SessionType::Ipv4v6)
    };
    let (ipv4, ipv6) = (has(SessionType::Ipv4), has(SessionType::Ipv6));
    let wanted = wish.unwrap_or(subscribed.default);
    let (is_subscribed, cause) = match wanted {
        // A phone that does not say what it wants does not miss anything.
        _ if ipv4 && wish.is_none() => return Ok(None),
        SessionType::Ipv4 if ipv4 => return Ok(None),
        SessionType::Ipv4v6 if ipv4 => return Ok(Some(SmCause::OnlyIpv4Allowed)),
        SessionType::Ipv6 if ipv4 => (ipv6, SmCause::OnlyIpv4Allowed),
        SessionType::Ipv6 | SessionType::Ipv4v6 => (ipv6, SmCause::UnknownPduSessionType),
        SessionType::Ipv4 | SessionType::Ethernet | SessionType::Unstructured => {
            (subscribed.contains(&wanted), SmCause::UnknownPduSessionType)
        }
    };
    let error = if is_subscribed {
        nsmf::Error::PduTypeNotSupported
    } else {
        nsmf::Error::PduTypeDenied
    };
    Err(Refusal::new(error, cause))
}

/// Whether the phone can have SSC mode 1. If not, tells it which modes it could have
/// (TS 24.501 §6.4.1.4.1).
fn check_mode(wish: Option<SscMode>, subscribed: &Allowed<SscMode>) -> Result<(), Refusal> {
    let mode_1 = subscribed.contains(&SscMode::Mode1);
    let wanted = wish.unwrap_or(SscMode::Mode1);
    if mode_1 && wanted == SscMode::Mode1 {
        return Ok(());
    }
    let error = if subscribed.contains(&wanted) {
        nsmf::Error::SscNotSupported
    } else {
        nsmf::Error::SscDenied
    };
    let mut refusal = Refusal::new(error, SmCause::NotSupportedSscMode);
    refusal.reject.allowed_ssc_modes = mode_1.then_some(SscModes {
        mode_1,
        mode_2: false,
        mode_3: false,
    });
    Err(refusal)
}

#[cfg(test)]
mod tests {
    use core::net::Ipv4Addr;

    use rusty_core_codec::session::{Arp, ArpPriority, BitRate, FiveQi};

    use super::{SessionType::*, *};
    use crate::Waypoint;

    fn allowed<T: Copy>(values: &[T]) -> Allowed<T> {
        Allowed {
            default: values[0],
            other: Vec::from(&values[1..]),
        }
    }

    /// TS 24.501 §6.4.1.3 and §6.4.1.4.1.
    #[test]
    fn a_phone_gets_ipv4_or_learns_what_it_can_have() {
        use SmCause::{OnlyIpv4Allowed as Only4, UnknownPduSessionType as Unknown};
        use nsmf::Error::{PduTypeDenied as Denied, PduTypeNotSupported as NotSupported};
        let cases: &[(Option<SessionType>, &[SessionType], _)] = &[
            (Some(Ipv4), &[Ipv4], Ok(None)),
            (Some(Ipv4), &[Ethernet, Ipv4], Ok(None)),
            (Some(Ipv4), &[Ipv4v6], Ok(None)),
            (None, &[Ipv4], Ok(None)),
            (None, &[Ipv4v6], Ok(None)),
            (None, &[Ipv6, Ipv4], Ok(None)),
            (None, &[Ipv6], Err((NotSupported, Unknown))),
            (Some(Ipv4v6), &[Ipv4v6], Ok(Some(Only4))),
            (Some(Ipv4v6), &[Ipv4], Ok(Some(Only4))),
            (Some(Ipv4), &[Ipv6], Err((Denied, Unknown))),
            (Some(Ipv4), &[Ethernet], Err((Denied, Unknown))),
            (Some(Ipv6), &[Ipv4], Err((Denied, Only4))),
            (Some(Ipv6), &[Ipv4v6], Err((NotSupported, Only4))),
            (Some(Ipv6), &[Ipv6], Err((NotSupported, Unknown))),
            (Some(Ipv6), &[Ethernet], Err((Denied, Unknown))),
            (Some(Ipv4v6), &[Ipv6], Err((NotSupported, Unknown))),
            (Some(Ipv4v6), &[Ethernet], Err((Denied, Unknown))),
            (Some(Ethernet), &[Ipv4], Err((Denied, Unknown))),
            (
                Some(Ethernet),
                &[Ipv4, Ethernet],
                Err((NotSupported, Unknown)),
            ),
            (None, &[Unstructured], Err((NotSupported, Unknown))),
        ];
        for (wish, subscribed, expected) in cases {
            let result = check_type(*wish, &allowed(subscribed));
            let result = result.map_err(|refusal| (refusal.error, refusal.reject.cause));
            assert_eq!(result, *expected, "{wish:?} with {subscribed:?}");
        }
    }

    /// TS 24.501 §6.4.1.4.1.
    #[test]
    fn a_phone_that_wants_another_mode_learns_which_ones_it_can_have() {
        use SscMode::{Mode1, Mode2};
        use nsmf::Error::{SscDenied as Denied, SscNotSupported as NotSupported};
        let cases: &[(Option<SscMode>, &[SscMode], _)] = &[
            (Some(Mode1), &[Mode1], Ok(())),
            (None, &[Mode2, Mode1], Ok(())),
            (None, &[Mode2], Err((Denied, false))),
            (Some(Mode2), &[Mode1], Err((Denied, true))),
            (Some(Mode2), &[Mode1, Mode2], Err((NotSupported, true))),
            (Some(Mode1), &[Mode2], Err((Denied, false))),
        ];
        for (wish, subscribed, expected) in cases {
            let result = check_mode(*wish, &allowed(subscribed));
            let result = result.map_err(|refusal| {
                assert_eq!(refusal.reject.cause, SmCause::NotSupportedSscMode);
                let modes = refusal.reject.allowed_ssc_modes;
                (refusal.error, modes.is_some_and(|modes| modes.mode_1))
            });
            assert_eq!(result, *expected, "{wish:?} with {subscribed:?}");
        }
    }

    /// TS 23.501 §5.7.2.7 for the subscription, and a limit of this SMF for the
    /// configuration.
    #[test]
    fn the_first_flow_has_no_guaranteed_rate() {
        let qos = |five_qi| DefaultQos {
            priority: None,
            five_qi: FiveQi::new(five_qi).unwrap(),
            arp: Arp {
                priority: ArpPriority::new(1).unwrap(),
                may_preempt: false,
                preemptable: false,
            },
        };
        let rate = BitRate::MAX;
        let address = Ipv4Addr::LOCALHOST;
        let network = |five_qi| DataNetwork {
            anchors: Vec::from([Anchor {
                upf: NodeId::new(1, 0),
                gnbs: None,
                weight: 1,
                addresses: AddressRange::new(address, address).unwrap(),
            }]),
            choice: UpfChoice::Nearest,
            default_qos: qos(five_qi),
            ambr: Ambr {
                downlink: rate,
                uplink: rate,
            },
            protection: TrafficProtection::default(),
        };
        let wish = Wish {
            session_type: None,
            ssc_mode: None,
            rates: CheckedRates::default(),
        };
        for (subscribed, local, is_allowed) in [
            (Some(9), 1, true),
            (Some(1), 9, false),
            (None, 9, true),
            (None, 1, false),
        ] {
            let subscription = SessionData {
                types: allowed(&[Ipv4]),
                ssc_modes: allowed(&[SscMode::Mode1]),
                default_qos: subscribed.map(qos),
                ambr: None,
            };
            let result = decide(wish, &subscription, &network(local));
            assert_eq!(result.is_ok(), is_allowed, "{subscribed:?}, {local}");
        }
    }

    /// How many addresses an anchor has here.
    const ADDRESSES: u16 = 1000;

    /// An anchor with this number that reaches these gNBs, or all, and has this weight.
    fn anchor(number: u8, gnbs: Option<&[u32]>, weight: u16) -> Anchor {
        let address = Ipv4Addr::new(10, number, 0, 1);
        let last = Ipv4Addr::from_bits(address.to_bits() + u32::from(ADDRESSES) - 1);
        let id = |&gnb: &u32| GnbId::new(gnb, 24).unwrap();
        Anchor {
            upf: NodeId::new(5, u32::from(number)),
            gnbs: gnbs.map(|gnbs| gnbs.iter().map(id).collect()),
            weight,
            addresses: AddressRange::new(address, last).unwrap(),
        }
    }

    fn network(choice: UpfChoice, anchors: &[Anchor]) -> DataNetwork {
        let rate = BitRate::MAX;
        DataNetwork {
            protection: TrafficProtection::default(),
            anchors: anchors.to_vec(),
            choice,
            default_qos: DefaultQos {
                priority: None,
                five_qi: FiveQi::new(9).unwrap(),
                arp: Arp {
                    priority: ArpPriority::new(1).unwrap(),
                    may_preempt: false,
                    preemptable: false,
                },
            },
            ambr: Ambr {
                downlink: rate,
                uplink: rate,
            },
        }
    }

    /// The number of the UPF for a session at this gNB, if these do not work and each has as many
    /// sessions as it says.
    fn chosen(
        network: &DataNetwork,
        gnb: Option<u32>,
        down: &[u32],
        sessions: &[usize],
    ) -> Result<(u32, UpfReason), NoUpf> {
        let gnb = gnb.map(|gnb| GnbId::new(gnb, 24).unwrap());
        let sessions = |upf: NodeId| {
            let open = sessions.get(upf.index() as usize - 1);
            Share {
                open: open.copied().unwrap_or_default(),
                ..Share::default()
            }
        };
        let anchor = network.anchor_for(&choices(network, gnb, down, &[]), sessions);
        anchor.map(|choice| (choice.anchor.upf.index(), choice.reason))
    }

    /// The ways without these UPFs, and without those that are full.
    fn choices(network: &DataNetwork, gnb: Option<GnbId>, down: &[u32], full: &[u32]) -> Choices {
        choices_through(network, &[], gnb, (down, full))
    }

    fn choices_through(
        network: &DataNetwork,
        waypoints: &[Waypoint],
        gnb: Option<GnbId>,
        (down, full): (&[u32], &[u32]),
    ) -> Choices {
        let ways = |without: &[&[u32]]| {
            let is_usable = |upf: NodeId| !without.iter().any(|list| list.contains(&upf.index()));
            let at = (Snssai::new(1, None), gnb);
            Ways::new(&network.anchors, waypoints, at, is_usable)
        };
        Choices {
            all: Some(ways(&[])),
            working: ways(&[down]),
            with_room: (!full.is_empty()).then(|| ways(&[down, full])),
        }
    }

    /// A UPF on the way counts too. 3 and 4 are at the data network, behind 1 and 2 at the gNB. 2 also reaches 3 through 5.
    #[test]
    fn a_full_upf_on_the_way_gets_no_session() {
        let waypoint = |number, gnbs: &[u32], upfs: &[u32]| Waypoint {
            upf: NodeId::new(5, number),
            gnbs: Some(gnbs.iter().map(|&id| GnbId::new(id, 24).unwrap()).collect()),
            slices: None,
            upfs: upfs.iter().map(|&upf| NodeId::new(5, upf)).collect(),
        };
        let waypoints = [
            waypoint(1, &[1], &[3]),
            waypoint(2, &[1], &[4, 5]),
            waypoint(3, &[], &[1, 5]),
            waypoint(4, &[], &[2]),
            waypoint(5, &[], &[2, 3]),
        ];
        let anchors = [anchor(3, Some(&[]), 9), anchor(4, Some(&[]), 1)];
        let one = (3, UpfReason::FewestSessions);
        let other = (4, UpfReason::OnlyOneNotFull);
        for (choice, full, expected) in [
            (UpfChoice::Nearest, &[5][..], Ok((one, None, &[1][..]))),
            // The other way is longer than that to another UPF.
            (
                UpfChoice::Nearest,
                &[1],
                Ok(((4, UpfReason::Nearest), Some(3), &[2])),
            ),
            (
                UpfChoice::Nearest,
                &[1, 4],
                Ok(((3, UpfReason::OnlyOneNotFull), None, &[5, 2])),
            ),
            (UpfChoice::Weighted, &[1], Ok((one, None, &[5, 2]))),
            (UpfChoice::Weighted, &[1, 5], Ok((other, Some(3), &[2]))),
            (UpfChoice::Nearest, &[1, 2], Err(NoUpf::Full)),
        ] {
            let network = network(choice, &anchors);
            let gnb = GnbId::new(1, 24).ok();
            let ways = choices_through(&network, &waypoints, gnb, (&[], full));
            // If what it took for others counted, 3 would have more for its weight.
            let sessions = |upf: NodeId| match upf.index() {
                3 => share((10, 10, 0)),
                _ => Share::default(),
            };
            let found = network.anchor_for(&ways, sessions).map(|choice| {
                let upf = choice.anchor.upf;
                let before = ways.open().before(upf);
                let before: Vec<_> = before.into_iter().map(NodeId::index).collect();
                let instead_of = choice.instead_of.map(NodeId::index);
                ((upf.index(), choice.reason), instead_of, before)
            });
            let expected = expected.map(|(found, full, before)| (found, full, before.to_vec()));
            assert_eq!(found, expected, "{choice:?} with {full:?}");
        }
    }

    /// A UPF that has too much to do gets nothing while another one can take it, be it farther away or a spare.
    #[test]
    fn a_full_upf_gets_no_session() {
        let anchors = [
            anchor(1, Some(&[1]), 1),
            anchor(2, None, 1),
            anchor(3, None, 0),
        ];
        let network = network(UpfChoice::Nearest, &anchors);
        for (gnb, full, expected) in [
            (1, &[][..], Ok((1, UpfReason::Nearest))),
            (1, &[2], Ok((1, UpfReason::Nearest))),
            (1, &[1], Ok((2, UpfReason::OnlyOneNotSpare))),
            (1, &[1, 2], Ok((3, UpfReason::OnlyOneNotFull))),
            (1, &[1, 2, 3], Err(NoUpf::Full)),
            (2, &[2, 3], Err(NoUpf::Full)),
        ] {
            let gnb = Some(GnbId::new(gnb, 24).unwrap());
            let found =
                network.anchor_for(&choices(&network, gnb, &[], full), |_| Share::default());
            let found = found.map(|choice| (choice.anchor.upf.index(), choice.reason));
            assert_eq!(found, expected, "at gNB {gnb:?} with {full:?}");
        }
    }

    /// What a full UPF did not get counts as its own, so that it does not get everything afterwards.
    #[test]
    fn a_full_upf_has_nothing_to_catch_up() {
        let network = network(
            UpfChoice::Weighted,
            &[
                anchor(1, None, 2),
                anchor(2, None, 1),
                anchor(3, None, 1),
                anchor(4, None, 0),
            ],
        );
        let mut shares = [Share::default(); 4];
        let open = |shares: &mut [Share; 4], full: &[u32]| {
            let sessions = |upf: NodeId| shares[upf.index() as usize - 1];
            let ways = choices(&network, None, &[], full);
            let choice = network.anchor_for(&ways, sessions).unwrap();
            let (upf, instead_of) = (choice.anchor.upf.index(), choice.instead_of);
            shares[upf as usize - 1].open += 1;
            if let Some(full) = instead_of {
                shares[upf as usize - 1].for_others += 1;
                shares[full.index() as usize - 1].elsewhere += 1;
            }
            (upf, instead_of.map(NodeId::index))
        };
        let taken: Vec<_> = (0..8).map(|_| open(&mut shares, &[1])).collect();
        // The others share half of the sessions equally, besides their own. The spare is not needed.
        assert_eq!(shares.map(|share| share.open), [0, 4, 4, 0]);
        assert_eq!(shares.map(|share| share.for_others), [0, 2, 2, 0]);
        assert_eq!(taken[..3], [(2, Some(1)), (3, Some(1)), (2, None)]);
        // Once it has room again, it gets half of the new ones, not all.
        for _ in 0..8 {
            assert_eq!(open(&mut shares, &[]).1, None);
        }
        assert_eq!(shares.map(|share| share.open), [4, 6, 6, 0]);
        // If all but the spare are full, it takes all.
        assert_eq!(open(&mut shares, &[1, 2, 3]).0, 4);

        // One that was full before does not catch up either with what comes from the next one.
        shares[1..3].copy_from_slice(&[(10, 0, 4), (14, 0, 0)].map(share));
        shares[0] = Share::default();
        let taken = [(); 4].map(|()| open(&mut shares, &[1]));
        assert_eq!(taken.map(|(upf, _)| upf), [2, 3, 2, 3]);
        assert!(taken.iter().all(|(_, instead_of)| *instead_of == Some(1)));
    }

    /// What counts is the addresses that it has given away itself.
    #[test]
    fn sessions_elsewhere_need_no_addresses() {
        let network = network(
            UpfChoice::Weighted,
            &[anchor(1, None, 1), anchor(2, None, 1)],
        );
        let most = usize::from(ADDRESSES);
        let choose = |first: (usize, usize, usize), second: (usize, usize, usize)| {
            let shares = [first, second].map(share);
            let sessions = |upf: NodeId| shares[upf.index() as usize - 1];
            let choice = network.anchor_for(&choices(&network, None, &[], &[]), sessions);
            choice.unwrap().anchor.upf.index()
        };
        assert_eq!(choose((1, 0, most), (most, 0, 0)), 1);
        assert_eq!(choose((most, most, 0), (most - 1, 0, 0)), 2);
    }

    fn share((open, for_others, elsewhere): (usize, usize, usize)) -> Share {
        Share {
            open,
            for_others,
            elsewhere,
        }
    }

    /// The nearest UPF is the one with the fewest gNBs.
    #[test]
    fn a_session_gets_the_nearest_upf_that_reaches_its_gnb() {
        let anchors = [
            anchor(1, Some(&[1, 2, 3]), 1),
            anchor(2, Some(&[1]), 1),
            anchor(3, Some(&[2]), 1),
            anchor(4, Some(&[2]), 1),
        ];
        let four = network(UpfChoice::Nearest, &anchors);
        for (gnb, down, expected) in [
            (Some(1), &[][..], Ok((2, UpfReason::Nearest))),
            (Some(2), &[], Ok((3, UpfReason::FewestSessions))),
            (Some(3), &[], Ok((1, UpfReason::OnlyOneInReach))),
            (Some(4), &[], Err(NoUpf::OutOfReach)),
            (None, &[], Err(NoUpf::OutOfReach)),
            (Some(1), &[2], Ok((1, UpfReason::OnlyOneWorking))),
            (Some(2), &[3], Ok((4, UpfReason::Nearest))),
            (Some(1), &[1, 2], Err(NoUpf::NotWorking)),
            (Some(3), &[1], Err(NoUpf::NotWorking)),
            // Whether another one works that does not reach the gNB makes no difference.
            (Some(3), &[2], Ok((1, UpfReason::OnlyOneInReach))),
        ] {
            let found = chosen(&four, gnb, down, &[]);
            assert_eq!(found, expected, "at gNB {gnb:?} without {down:?}");
        }
        let anchors = [anchor(1, None, 1), anchor(2, Some(&[1]), 1)];
        let everywhere = network(UpfChoice::Nearest, &anchors);
        for (gnb, expected) in [
            (None, Ok((1, UpfReason::OnlyOneInReach))),
            (Some(1), Ok((2, UpfReason::Nearest))),
            (Some(2), Ok((1, UpfReason::OnlyOneInReach))),
        ] {
            assert_eq!(chosen(&everywhere, gnb, &[], &[]), expected, "{gnb:?}");
        }
    }

    #[test]
    fn upfs_share_sessions_by_weight() {
        let share = |weights: [u16; 3], down: &[u32], count| {
            let anchors = [1, 2, 3].map(|number| {
                let weight = weights[usize::from(number) - 1];
                anchor(number, None, weight)
            });
            let network = network(UpfChoice::Nearest, &anchors);
            let mut sessions = [0; 3];
            let mut order = Vec::new();
            for _ in 0..count {
                let (upf, _) = chosen(&network, None, down, &sessions).unwrap();
                sessions[upf as usize - 1] += 1;
                order.push(upf);
            }
            (sessions, order)
        };
        assert_eq!(share([1, 1, 1], &[], 6).1, [1, 2, 3, 1, 2, 3]);
        assert_eq!(share([7, 7, 7], &[], 6).1, [1, 2, 3, 1, 2, 3]);
        assert_eq!(share([3, 1, 2], &[], 600).0, [300, 100, 200]);
        assert_eq!(share([1, 65535, 1], &[], 100).0, [0, 100, 0]);
        assert_eq!(share([0, 1, 0], &[], 10).0, [0, 10, 0]);
        // Spares share what is left for them.
        assert_eq!(share([0, 1, 0], &[2], 10).0, [5, 0, 5]);
    }

    #[test]
    fn a_spare_only_helps_out() {
        let anchors = [
            anchor(1, None, 1),
            anchor(2, None, 0),
            anchor(3, Some(&[1]), 0),
        ];
        let nearest = network(UpfChoice::Nearest, &anchors);
        for (gnb, down, expected) in [
            // Also if it is nearer.
            (1, &[][..], (1, UpfReason::OnlyOneNotSpare)),
            (1, &[1], (3, UpfReason::Nearest)),
            (1, &[1, 3], (2, UpfReason::OnlyOneWorking)),
            (2, &[], (1, UpfReason::OnlyOneNotSpare)),
        ] {
            let found = chosen(&nearest, Some(gnb), down, &[100]);
            assert_eq!(found, Ok(expected), "at gNB {gnb} without {down:?}");
        }
    }

    #[test]
    fn a_session_only_waits_for_a_upf_that_can_take_it() {
        let anchors = [anchor(1, Some(&[1]), 1), anchor(2, None, 1)];
        let two = network(UpfChoice::Nearest, &anchors);
        let full = usize::from(ADDRESSES);
        for (gnb, works, returns, sessions, busy, expected) in [
            (1, &[1][..], &[2][..], [0, 0], &[][..], false),
            // It has no address left.
            (1, &[1], &[2], [full, 0], &[], true),
            (1, &[1], &[2], [full, full], &[], false),
            // It has too much to do.
            (1, &[1], &[2], [0, 0], &[1], true),
            (1, &[1], &[2], [0, 0], &[1, 2], false),
            (1, &[], &[1], [0, 0], &[], true),
            (1, &[], &[], [0, 0], &[], false),
            // The one that comes back does not reach the gNB.
            (2, &[], &[1], [0, 0], &[], false),
        ] {
            let gnb = GnbId::new(gnb, 24).ok();
            let without = |up: &[&[u32]]| {
                let all = [1, 2];
                let down = all
                    .into_iter()
                    .filter(|upf| !up.iter().any(|it| it.contains(upf)));
                choices(&two, gnb, &down.collect::<Vec<_>>(), busy)
            };
            let sessions = |upf: NodeId| Share {
                open: sessions[upf.index() as usize - 1],
                ..Share::default()
            };
            let waits =
                two.has_to_wait(&without(&[works]), || without(&[works, returns]), sessions);
            assert_eq!(waits, expected, "{gnb:?} {works:?} {returns:?}");
        }
    }

    /// Others get its sessions, also farther ones and spares.
    #[test]
    fn a_upf_without_addresses_gets_no_sessions() {
        let anchors = [
            anchor(1, Some(&[1]), 1),
            anchor(2, None, 1),
            anchor(3, Some(&[1]), 0),
        ];
        let three = network(UpfChoice::Nearest, &anchors);
        let (all, less) = (usize::from(ADDRESSES), usize::from(ADDRESSES) - 1);
        for (sessions, expected) in [
            ([less, 0, 0], Ok((1, UpfReason::Nearest))),
            ([all, 0, 0], Ok((2, UpfReason::OnlyOneNotSpare))),
            ([all, all, 0], Ok((3, UpfReason::OnlyOneWithAddresses))),
            ([all, all, all], Err(NoUpf::NoAddresses)),
        ] {
            let found = chosen(&three, Some(1), &[], &sessions);
            assert_eq!(found, expected, "{sessions:?}");
        }
        let found = chosen(&three, Some(1), &[1, 2], &[0, 0, all]);
        assert_eq!(found, Err(NoUpf::NoAddresses));
    }

    #[test]
    fn weights_can_count_more_than_nearness() {
        let anchors = [
            anchor(1, None, 2),
            anchor(2, Some(&[1]), 1),
            anchor(3, Some(&[2]), 1),
        ];
        let weighted = network(UpfChoice::Weighted, &anchors);
        let why = UpfReason::FewestSessions;
        for (sessions, expected) in [([0, 0], 1), ([1, 0], 1), ([2, 0], 2), ([2, 1], 1)] {
            let found = chosen(&weighted, Some(1), &[], &sessions);
            assert_eq!(found, Ok((expected, why)), "{sessions:?}");
        }
        let alone = chosen(&weighted, Some(3), &[], &[5]);
        assert_eq!(alone, Ok((1, UpfReason::OnlyOneInReach)));
    }
}
