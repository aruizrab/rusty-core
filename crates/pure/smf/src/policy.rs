//! Which session a phone gets: what it asks for, compared with its subscription and with
//! what the operator configured.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use core::fmt;

use rusty_core_codec::{
    nas::sm::{EstablishmentReject, EstablishmentRequest, SmCause, SscModes},
    pfcp,
    sbi::{
        npcf::{self, SessionRule},
        nsmf,
        nudm::{self, Allowed, DefaultQos, SessionData},
    },
    session::{Ambr, SessionType, SscMode},
};
use rusty_core_node::NodeId;
use rusty_core_types::{Dnn, GnbId, Snssai};
use serde::{Deserialize, Serialize};

use crate::AddressRange;

/// A UPF that connects phones to a data network, the anchor of their sessions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    /// The UPF, one of those of the configuration.
    pub upf: NodeId,
    /// The gNBs that it reaches. All if absent.
    pub gnbs: Option<BTreeSet<GnbId>>,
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
    /// How the first flow of a session is treated if the subscription does not say it. Its
    /// 5QI must not stand for a guaranteed rate. TS 23.501 §5.7.2.7 allows one here, but
    /// this SMF has no guaranteed rates yet.
    pub default_qos: DefaultQos,
    /// The most that a session may use if the subscription does not say it. The phone can
    /// only be told a rate of whole kbit/s (TS 24.501 §9.11.4.14).
    pub ambr: Ambr,
}

impl DataNetwork {
    /// The UPF for a session of a phone at this gNB. It has to reach the gNB. Among several, the one
    /// that reaches the fewest is taken for the nearest. One that cannot be used now is only taken
    /// if no other can. The choice is up to us (TS 23.501 §6.3.3.3).
    pub(crate) fn anchor_for(
        &self,
        gnb: Option<GnbId>,
        is_usable: impl Fn(NodeId) -> bool,
    ) -> Option<&Anchor> {
        let anchors = self.anchors.iter().filter(|anchor| match &anchor.gnbs {
            None => true,
            Some(gnbs) => gnb.is_some_and(|gnb| gnbs.contains(&gnb)),
        });
        anchors.min_by_key(|anchor| {
            let reached = anchor.gnbs.as_ref().map_or(usize::MAX, BTreeSet::len);
            (!is_usable(anchor.upf), reached)
        })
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
}

impl From<EstablishmentRequest> for Wish {
    fn from(request: EstablishmentRequest) -> Self {
        Self {
            session_type: request.session_type,
            ssc_mode: request.ssc_mode,
        }
    }
}

/// What a phone gets: always an IPv4 session with SSC mode 1, the only one that the SMF
/// has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Terms {
    /// Why that is not the type that the phone asked for.
    pub(crate) cause: Option<SmCause>,
    pub(crate) qos: DefaultQos,
    pub(crate) ambr: Ambr,
}

impl Terms {
    /// The same session after the PCF decided about it. `None` if the SMF cannot do that,
    /// because it has no guaranteed rates.
    pub(crate) fn with(self, decision: SessionRule) -> Option<Self> {
        let SessionRule { ambr, default_qos } = decision;
        (!default_qos.five_qi.has_guaranteed_rate()).then_some(Self {
            cause: self.cause,
            qos: default_qos,
            ambr,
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
    Ok(Terms { cause, qos, ambr })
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
                addresses: AddressRange::new(address, address).unwrap(),
            }]),
            default_qos: qos(five_qi),
            ambr: Ambr {
                downlink: rate,
                uplink: rate,
            },
        };
        let wish = Wish {
            session_type: None,
            ssc_mode: None,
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

    /// The nearest UPF is the one with the fewest gNBs, and of equal ones the first.
    #[test]
    fn a_session_gets_the_nearest_upf_that_reaches_its_gnb() {
        let address = |last| Ipv4Addr::new(10, 0, 0, last);
        let id = |value| GnbId::new(value, 24).unwrap();
        let anchor = |number: u8, gnbs: Option<&[u32]>| Anchor {
            upf: NodeId::new(5, u32::from(number)),
            gnbs: gnbs.map(|gnbs| gnbs.iter().map(|&gnb| id(gnb)).collect()),
            addresses: AddressRange::new(address(number), address(number)).unwrap(),
        };
        let network = |anchors| {
            let rate = BitRate::MAX;
            DataNetwork {
                anchors,
                default_qos: DefaultQos {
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
        };
        let chosen_without = |down: &[u32], network: &DataNetwork, gnb: Option<u32>| {
            let anchor = network.anchor_for(gnb.map(id), |upf| !down.contains(&upf.index()));
            anchor.map(|anchor| anchor.upf.index())
        };
        let chosen = |network: &DataNetwork, gnb| chosen_without(&[], network, gnb);

        let three = network(Vec::from([
            anchor(1, Some(&[1, 2, 3])),
            anchor(2, Some(&[1])),
            anchor(3, Some(&[2])),
            anchor(4, Some(&[2])),
        ]));
        for (gnb, expected) in [
            (Some(1), Some(2)),
            (Some(2), Some(3)),
            (Some(3), Some(1)),
            (Some(4), None),
            (None, None),
        ] {
            assert_eq!(chosen(&three, gnb), expected, "at gNB {gnb:?}");
        }
        let everywhere = network(Vec::from([anchor(1, None), anchor(2, Some(&[1]))]));
        assert_eq!(chosen(&everywhere, None), Some(1));
        assert_eq!(chosen(&everywhere, Some(1)), Some(2));
        assert_eq!(chosen(&everywhere, Some(2)), Some(1));

        assert_eq!(chosen_without(&[2], &three, Some(1)), Some(1));
        assert_eq!(chosen_without(&[3], &three, Some(2)), Some(4));
        assert_eq!(chosen_without(&[1, 2], &three, Some(1)), Some(2));
        assert_eq!(chosen_without(&[1], &three, Some(3)), Some(1));
    }
}
