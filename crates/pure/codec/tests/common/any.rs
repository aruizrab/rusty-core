//! Any message that these crates can express.

use std::{
    net::{Ipv4Addr, Ipv6Addr},
    num::{NonZeroU8, NonZeroU16},
};

use proptest::{
    collection::vec,
    option::{of, weighted},
    prelude::*,
    sample::select,
};
use rusty_core_codec::{
    eap,
    nas::{self, sm},
    ngap, rrc,
    sbi::Challenge,
    session::{
        Ambr, Arp, ArpPriority, BitRate, CheckedRate, CheckedRates, FiveQi, FlowRates,
        PriorityLevel, Protected, Protection, SecurityPolicy, SessionType, SliceRate, SliceRates,
        SscMode, TrafficProtection,
    },
    xnap,
};
use rusty_core_types::{
    AmfId, ConcealedMsin, Dnn, GnbId, Guami, Guti, Imei, Imeisv, Mcc, Mnc, Msin, PduSessionId,
    Plmn, ProtectionScheme, Qfi, RoutingIndicator, STmsi, SchemeOutput, Sd, Snssai, Suci, Tac, Tai,
    Teid, Tmsi, collections::BTreeSet,
};

fn plmn() -> impl Strategy<Value = Plmn> {
    (vec(0..10_u8, 3), vec(0..10_u8, 2..=3)).prop_map(|(mcc, mnc)| Plmn {
        mcc: Mcc::from_digits(mcc).unwrap(),
        mnc: Mnc::from_digits(mnc).unwrap(),
    })
}

/// Any octets behind a header of EAP.
fn eap_packet() -> impl Strategy<Value = eap::Packet> {
    (any::<[u8; 2]>(), vec(any::<u8>(), 0..=1496)).prop_map(|([code, id], content)| {
        let len = u16::try_from(4 + content.len()).unwrap().to_be_bytes();
        let octets = [&[code, id], &len[..], &content].concat();
        octets.try_into().unwrap()
    })
}

fn abba() -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 2..=255)
}

fn authentication_challenge() -> impl Strategy<Value = nas::AuthenticationChallenge> {
    prop_oneof![
        any::<[[u8; 16]; 2]>().prop_map(|[rand, autn]| {
            nas::AuthenticationChallenge::FiveGAka(Challenge { rand, autn })
        }),
        eap_packet().prop_map(nas::AuthenticationChallenge::Eap),
    ]
}

fn tac() -> impl Strategy<Value = Tac> {
    (0..1_u32 << 24).prop_map(|code| Tac::new(code).unwrap())
}

fn tai() -> impl Strategy<Value = Tai> {
    (plmn(), tac()).prop_map(|(plmn, tac)| Tai { plmn, tac })
}

/// Areas of one network in half of the cases.
fn tais() -> impl Strategy<Value = Vec<Tai>> {
    let one_network = (plmn(), vec(tac(), 1..=16)).prop_map(|(plmn, codes)| {
        let areas = codes.into_iter().map(|tac| Tai { plmn, tac });
        areas.collect()
    });
    prop_oneof![one_network, vec(tai(), 1..=16)]
}

fn guami() -> impl Strategy<Value = Guami> {
    (plmn(), any::<u8>(), 0..1_u16 << 10, 0..1_u8 << 6).prop_map(|(plmn, region, set, pointer)| {
        let amf = AmfId::new(region, set, pointer).unwrap();
        Guami { plmn, amf }
    })
}

fn guti() -> impl Strategy<Value = Guti> {
    (guami(), any::<u32>()).prop_map(|(guami, tmsi)| Guti {
        guami,
        tmsi: Tmsi(tmsi),
    })
}

fn s_tmsi() -> impl Strategy<Value = STmsi> {
    guti().prop_map(Guti::s_tmsi)
}

fn gnb_id() -> impl Strategy<Value = GnbId> {
    (any::<u32>(), 22..=32_u8)
        .prop_map(|(value, bits)| GnbId::new(value >> (32 - bits), bits).unwrap())
}

fn slice() -> impl Strategy<Value = Snssai> {
    (any::<u8>(), of(0..1_u32 << 24))
        .prop_map(|(sst, sd)| Snssai::new(sst, sd.map(|sd| Sd::new(sd).unwrap())))
}

/// Refused slices, and whether they are in an extended list, which has one reason more.
fn refused_slices() -> impl Strategy<Value = (Vec<nas::RefusedSlice>, bool)> {
    let reason = select(&[
        nas::SliceRefusal::NotInNetwork,
        nas::SliceRefusal::NotInArea,
        nas::SliceRefusal::NotAuthenticated,
    ]);
    let full = of(back_off()).prop_map(|back_off| nas::SliceRefusal::TooManyPhones { back_off });
    let refused = |(slice, reason)| nas::RefusedSlice { slice, reason };
    prop_oneof![
        (
            vec((slice(), reason.clone()).prop_map(refused), 0..=8),
            Just(false)
        ),
        (
            vec(
                (slice(), prop_oneof![reason, full]).prop_map(refused),
                1..=8
            ),
            Just(true)
        ),
    ]
}

fn slices(max: usize) -> impl Strategy<Value = Vec<Snssai>> {
    vec(slice(), 1..=max)
}

fn session() -> impl Strategy<Value = PduSessionId> {
    (1..=15_u8).prop_map(|id| PduSessionId::new(id).unwrap())
}

fn dnn() -> impl Strategy<Value = Dnn> {
    let label = "[A-Za-z0-9]([A-Za-z0-9-]{0,10}[A-Za-z0-9])?";
    vec(label, 1..=5).prop_map(|labels| labels.join(".").parse().unwrap())
}

fn flow(lowest: u8) -> impl Strategy<Value = Qfi> {
    (lowest..64).prop_map(|id| Qfi::new(id).unwrap())
}

fn five_qi() -> impl Strategy<Value = FiveQi> {
    (1..255_u8).prop_map(|number| FiveQi::new(number).unwrap())
}

fn session_type() -> impl Strategy<Value = SessionType> {
    use SessionType::{Ethernet, Ipv4, Ipv4v6, Ipv6, Unstructured};
    select(&[Ipv4, Ipv6, Ipv4v6, Ethernet, Unstructured])
}

fn ambr(rate: impl Strategy<Value = u64> + Clone) -> impl Strategy<Value = Ambr> {
    let rate = rate.prop_map(|rate| BitRate::new(rate).unwrap());
    (rate.clone(), rate).prop_map(|(downlink, uplink)| Ambr { downlink, uplink })
}

/// Any rate that NGAP can say, short and long ones.
fn ngap_ambr() -> impl Strategy<Value = Ambr> {
    ambr(ngap_rate())
}

/// For one slice at least, as many as fit.
fn slice_rates() -> impl Strategy<Value = Option<SliceRates>> {
    let rate = (slice(), ngap_ambr()).prop_map(|(slice, most)| SliceRate { slice, most });
    vec(rate, 0..=8).prop_map(SliceRates::new)
}

fn ngap_rate() -> impl Strategy<Value = u64> + Clone {
    (0..42_u32, 0..=BitRate::MAX.get()).prop_map(|(shift, rate)| rate >> shift)
}

fn flow_rates(rate: impl Strategy<Value = u64> + Clone) -> impl Strategy<Value = FlowRates> {
    (ambr(rate.clone()), ambr(rate)).prop_map(|(guaranteed, maximum)| FlowRates {
        guaranteed_downlink: guaranteed.downlink,
        guaranteed_uplink: guaranteed.uplink,
        maximum_downlink: maximum.downlink,
        maximum_uplink: maximum.uplink,
    })
}

fn suci() -> impl Strategy<Value = Suci> {
    let null = vec(0..10_u8, 1..=9)
        .prop_map(|digits| SchemeOutput::Null(Msin::from_digits(digits).unwrap()));
    // The shortest output of each scheme. For the profiles that is a public key, a
    // tag of 8 octets (TS 33.501 §C.3.4) and 1 to 5 octets, which hold the MSIN.
    // Key 255 is reserved (TS 24.501 §9.11.3.4).
    let schemes = select(&[(1_u8, 41), (2, 42), (12, 1), (15, 1)]);
    let concealed = (schemes, 1..255_u8, vec(any::<u8>(), 46)).prop_map(
        |((scheme, shortest), key, mut output)| {
            output.truncate(shortest + usize::from(key % 5));
            let key = NonZeroU8::new(key).unwrap();
            let scheme = ProtectionScheme::new(scheme).unwrap();
            SchemeOutput::Concealed(ConcealedMsin::new(scheme, key, output).unwrap())
        },
    );
    let routing =
        vec(0..10_u8, 1..=4).prop_map(|digits| RoutingIndicator::from_digits(digits).unwrap());
    (plmn(), routing, prop_oneof![null, concealed])
        .prop_map(|(home, routing, output)| Suci::new(home, routing, output).unwrap())
}

fn name() -> impl Strategy<Value = ngap::NodeName> {
    "[A-Za-z0-9 '()+,./:=?-]{1,150}".prop_map(|name| name.as_str().try_into().unwrap())
}

fn plmn_support() -> impl Strategy<Value = ngap::PlmnSupport> {
    (plmn(), slices(20)).prop_map(|(plmn, slices)| ngap::PlmnSupport { plmn, slices })
}

fn supported_ta() -> impl Strategy<Value = ngap::SupportedTa> {
    (tac(), vec(plmn_support(), 1..=12)).prop_map(|(tac, plmns)| ngap::SupportedTa { tac, plmns })
}

fn location() -> impl Strategy<Value = ngap::UserLocation> {
    (plmn(), gnb_id(), any::<u16>(), tai(), any::<Option<u32>>()).prop_map(
        |(cell_plmn, gnb, cell, tai, time_stamp)| {
            // The gNB identity leaves 4 to 14 of the 36 bits.
            let cell = cell % (1 << (36 - gnb.bits()));
            ngap::UserLocation {
                cell_plmn,
                cell: ngap::CellIdentity::new(gnb, cell).unwrap(),
                tai,
                time_stamp,
            }
        },
    )
}

pub(crate) fn cause() -> impl Strategy<Value = ngap::Cause> {
    use ngap::Cause;
    prop_oneof![
        select(ngap::CauseRadioNetwork::ALL).prop_map(Cause::RadioNetwork),
        select(ngap::CauseTransport::ALL).prop_map(Cause::Transport),
        select(ngap::CauseNas::ALL).prop_map(Cause::Nas),
        select(ngap::CauseProtocol::ALL).prop_map(Cause::Protocol),
        select(ngap::CauseMisc::ALL).prop_map(Cause::Misc),
    ]
}

fn criticality() -> impl Strategy<Value = ngap::Criticality> + Clone {
    use ngap::Criticality::{Ignore, Notify, Reject};
    select(&[Reject, Ignore, Notify])
}

fn diagnostics() -> impl Strategy<Value = ngap::CriticalityDiagnostics> {
    use ngap::TriggeringMessage::{Initiating, SuccessfulOutcome, UnsuccessfulOutcome};
    let message = select(&[Initiating, SuccessfulOutcome, UnsuccessfulOutcome]);
    let element = (criticality(), any::<u16>(), select(ngap::IeError::ALL)).prop_map(
        |(criticality, id, error)| ngap::IeDiagnostics {
            criticality,
            id,
            error,
        },
    );
    let elements = prop_oneof![4 => vec(element.clone(), 0..5), 1 => vec(element, 0..=256)];
    (
        any::<Option<u8>>(),
        of(message),
        of(criticality()),
        elements,
    )
        .prop_map(
            |(procedure_code, triggering_message, procedure_criticality, elements)| {
                ngap::CriticalityDiagnostics {
                    procedure_code,
                    triggering_message,
                    procedure_criticality,
                    elements,
                }
            },
        )
}

/// Any number that both sides of N2 can give a phone.
fn ue_ids() -> impl Strategy<Value = (ngap::AmfUeNgapId, ngap::RanUeNgapId)> {
    let bits = 0..=40_u32;
    (any::<u64>(), bits, any::<u32>(), 0..32_u32).prop_map(|(amf, amf_bits, ran, shift)| {
        let amf = amf & ((1 << amf_bits) - 1);
        (amf.try_into().unwrap(), (ran >> shift).into())
    })
}

fn ngap_capabilities() -> impl Strategy<Value = ngap::UeSecurityCapabilities> {
    any::<[u16; 4]>().prop_map(|[a, b, c, d]| ngap::UeSecurityCapabilities {
        nr_encryption: a,
        nr_integrity: b,
        eutra_encryption: c,
        eutra_integrity: d,
    })
}

/// From what the next gNB makes its key.
fn next_key() -> impl Strategy<Value = ngap::SecurityContext> {
    (0..8_u8, any::<[u8; 32]>()).prop_map(|(count, key)| ngap::SecurityContext {
        chaining_count: count.try_into().unwrap(),
        next_hop: ngap::KGnb::from_bytes(key),
    })
}

/// Mostly short, sometimes so long that its length takes more octets.
fn nas_octets() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        8 => vec(any::<u8>(), 1..200),
        1 => vec(any::<u8>(), 200..20_000),
        1 => vec(any::<u8>(), 65_000..=65_535),
    ]
}

fn tunnel() -> impl Strategy<Value = ngap::Tunnel> {
    let address = prop_oneof![
        any::<Ipv4Addr>().prop_map(ngap::TunnelAddress::V4),
        any::<Ipv6Addr>().prop_map(ngap::TunnelAddress::V6),
        any::<(Ipv4Addr, Ipv6Addr)>().prop_map(|(v4, v6)| ngap::TunnelAddress::Both(v4, v6)),
    ];
    (address, any::<u32>()).prop_map(|(address, teid)| ngap::Tunnel {
        address,
        teid: Teid(teid),
    })
}

fn protection() -> impl Strategy<Value = Protection> {
    select(&[
        Protection::Required,
        Protection::Preferred,
        Protection::NotNeeded,
    ])
}

fn security_policy() -> impl Strategy<Value = SecurityPolicy> {
    let rate = || select(&[CheckedRate::Kbps64, CheckedRate::Full]);
    let rates = (rate(), rate()).prop_map(|(uplink, downlink)| CheckedRates { uplink, downlink });
    (protection(), protection(), of(rates)).prop_map(|(integrity, ciphering, rates)| {
        SecurityPolicy {
            wanted: TrafficProtection {
                integrity,
                ciphering,
            },
            rates,
        }
    })
}

fn protected() -> impl Strategy<Value = Protected> {
    (any::<bool>(), any::<bool>()).prop_map(|(integrity, ciphering)| Protected {
        integrity,
        ciphering,
    })
}

pub(crate) fn setup_request_transfer() -> impl Strategy<Value = ngap::SetupRequestTransfer> {
    let arp = (1..=15_u8, any::<[bool; 2]>()).prop_map(|(level, [may_preempt, preemptable])| Arp {
        priority: ArpPriority::new(level).unwrap(),
        may_preempt,
        preemptable,
    });
    let priority = of((1..=127_u8).prop_map(|level| PriorityLevel::new(level).unwrap()));
    let flow = (
        flow(0),
        five_qi(),
        priority,
        of((flow_rates(ngap_rate()), any::<bool>())),
        arp,
    )
        .prop_map(|(id, five_qi, priority, rates, arp)| ngap::QosFlow {
            priority,
            id,
            five_qi,
            rates: rates
                .map(|it| it.0)
                .filter(|_| !five_qi.has_no_guaranteed_rate()),
            notifies: rates.is_some_and(|it| it.1) && !five_qi.has_no_guaranteed_rate(),
            arp,
        });
    (
        of(ngap_ambr()),
        tunnel(),
        session_type(),
        of(security_policy()),
        vec(flow, 1..=64),
    )
        .prop_map(
            |(ambr, uplink, session_type, security, flows)| ngap::SetupRequestTransfer {
                security,
                ambr,
                uplink,
                session_type,
                flows,
            },
        )
}

pub(crate) fn setup_response_transfer() -> impl Strategy<Value = ngap::SetupResponseTransfer> {
    let failed = vec((flow(0), cause()), 0..=64);
    (tunnel(), of(protected()), vec(flow(0), 1..=64), failed).prop_map(
        |(downlink, protected, flows, failed_flows)| ngap::SetupResponseTransfer {
            protected,
            downlink,
            flows,
            failed_flows,
        },
    )
}

pub(crate) fn modify_request_transfer() -> impl Strategy<Value = ngap::ModifyRequestTransfer> {
    let flows = prop_oneof![
        1 => Just(Vec::new()),
        3 => setup_request_transfer().prop_map(|transfer| transfer.flows),
    ];
    let released = vec((flow(0), cause()), 0..=64);
    (of(ngap_ambr()), flows, released).prop_map(|(ambr, flows, released)| {
        ngap::ModifyRequestTransfer {
            ambr,
            flows,
            released,
        }
    })
}

pub(crate) fn modify_response_transfer() -> impl Strategy<Value = ngap::ModifyResponseTransfer> {
    let failed = vec((flow(0), cause()), 0..=64);
    (vec(flow(0), 0..=64), failed).prop_map(|(flows, failed_flows)| ngap::ModifyResponseTransfer {
        flows,
        failed_flows,
    })
}

pub(crate) fn notify_transfer() -> impl Strategy<Value = ngap::NotifyTransfer> {
    let kept = vec((flow(0), any::<bool>()), 0..=64);
    let released = vec((flow(0), cause()), 0..=64);
    (kept, released).prop_map(|(kept, released)| ngap::NotifyTransfer { kept, released })
}

pub(crate) fn modify_indication_transfer() -> impl Strategy<Value = ngap::ModifyIndicationTransfer>
{
    (tunnel(), vec(flow(0), 1..=64))
        .prop_map(|(downlink, flows)| ngap::ModifyIndicationTransfer { downlink, flows })
}

pub(crate) fn modify_confirm_transfer() -> impl Strategy<Value = ngap::ModifyConfirmTransfer> {
    let failed = vec((flow(0), cause()), 0..=64);
    (vec(flow(0), 1..=64), tunnel(), failed).prop_map(|(flows, uplink, failed_flows)| {
        ngap::ModifyConfirmTransfer {
            flows,
            uplink,
            failed_flows,
        }
    })
}

pub(crate) fn setup_failure_transfer() -> impl Strategy<Value = ngap::SetupFailureTransfer> {
    (cause(), of(diagnostics()))
        .prop_map(|(cause, diagnostics)| ngap::SetupFailureTransfer { cause, diagnostics })
}

fn moved_flows() -> impl Strategy<Value = Vec<ngap::FlowToMove>> {
    let flow = (flow(0), any::<bool>());
    vec(
        flow.prop_map(|(id, is_forwarded)| ngap::FlowToMove { id, is_forwarded }),
        1..=64,
    )
}

fn bearer() -> impl Strategy<Value = ngap::BearerId> {
    (1..=32_u8).prop_map(|id| id.try_into().unwrap())
}

fn bearer_forwarding() -> impl Strategy<Value = Vec<ngap::BearerForwarding>> {
    let one = (bearer(), of(tunnel()), of(tunnel()));
    let one = one.prop_map(|(id, downlink, uplink)| ngap::BearerForwarding {
        id,
        downlink,
        uplink,
    });
    vec(one, 0..=32)
}

pub(crate) fn handover_command_transfer() -> impl Strategy<Value = ngap::HandoverCommandTransfer> {
    (of(tunnel()), vec(flow(0), 0..=64), bearer_forwarding()).prop_map(
        |(forwarding, flows, bearers)| ngap::HandoverCommandTransfer {
            forwarding,
            flows,
            bearers,
        },
    )
}

pub(crate) fn handover_accepted_transfer() -> impl Strategy<Value = ngap::HandoverAcceptedTransfer>
{
    let failed = vec((flow(0), cause()), 0..=64);
    let bearers = bearer_forwarding();
    let tunnels = (tunnel(), of(tunnel()));
    (tunnels, of(protected()), moved_flows(), failed, bearers).prop_map(
        |((downlink, forwarding), protected, flows, failed_flows, bearers)| {
            ngap::HandoverAcceptedTransfer {
                protected,
                downlink,
                forwarding,
                flows,
                failed_flows,
                bearers,
            }
        },
    )
}

pub(crate) fn source_container() -> impl Strategy<Value = ngap::SourceContainer> {
    let cell = || {
        location().prop_map(|there| ngap::GlobalCell {
            plmn: there.cell_plmn,
            cell: there.cell,
        })
    };
    let bearer = (bearer(), vec(flow(0), 1..=64));
    let bearer = bearer.prop_map(|(id, flows)| ngap::BearerToMove { id, flows });
    let to_move = (session(), moved_flows(), vec(bearer, 0..=32));
    let to_move = to_move.prop_map(|(session, flows, bearers)| ngap::SessionToMove {
        session,
        flows,
        bearers,
    });
    let visited =
        (cell(), select(ngap::CellSize::ALL), 0..=4095_u16).prop_map(|(cell, size, seconds)| {
            ngap::VisitedCell {
                cell,
                size,
                seconds,
            }
        });
    (
        vec(any::<u8>(), 0..200),
        vec(to_move, 0..=16),
        cell(),
        vec(visited, 1..=16),
    )
        .prop_map(|(rrc, sessions, target, history)| ngap::SourceContainer {
            rrc: rrc.into(),
            sessions,
            target,
            history,
        })
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
fn handover_message() -> impl Strategy<Value = ngap::Message> {
    let kind = || select(ngap::HandoverType::ALL);
    let container = || vec(any::<u8>(), 0..200).prop_map(ngap::Transfer);
    let gnb = (plmn(), gnb_id()).prop_map(|(plmn, gnb)| ngap::GlobalGnbId { plmn, gnb });
    let target = (gnb, tai()).prop_map(|(gnb, tai)| ngap::HandoverTarget { gnb, tai });
    let taken = (session(), slice(), container()).prop_map(|(session, slice, transfer)| {
        ngap::SessionToTakeOver {
            session,
            slice,
            transfer,
        }
    });
    let nas = of(nas_octets().prop_map(ngap::NasPdu));
    prop_oneof![
        (
            (ue_ids(), kind(), cause(), target),
            any::<bool>(),
            session_items(),
            container()
        )
            .prop_map(
                |(
                    ((amf_ue_id, ran_ue_id), handover_type, cause, target),
                    direct,
                    sessions,
                    container,
                )| {
                    ngap::HandoverRequired {
                        amf_ue_id,
                        ran_ue_id,
                        handover_type,
                        cause: Some(cause),
                        target,
                        has_direct_path: direct,
                        sessions,
                        container,
                    }
                    .into()
                }
            ),
        (
            (ue_ids(), kind()),
            of(session_items()),
            of(session_items()),
            container(),
            of(diagnostics())
        )
            .prop_map(
                |(
                    ((amf_ue_id, ran_ue_id), handover_type),
                    moving,
                    released,
                    container,
                    diagnostics,
                )| {
                    ngap::HandoverCommand {
                        amf_ue_id,
                        ran_ue_id,
                        handover_type,
                        moving,
                        released,
                        container,
                        diagnostics,
                    }
                    .into()
                }
            ),
        (
            (ue_ids(), kind(), cause(), ngap_ambr(), ngap_capabilities()),
            (next_key(), any::<bool>(), nas),
            vec(taken, 1..=16),
            slices(8),
            container(),
            (guami(), resting(), slice_rates())
        )
            .prop_map(
                |(
                    ((amf_ue_id, _), handover_type, cause, ue_ambr, security_capabilities),
                    (security_context, has_new_key, nas),
                    sessions,
                    allowed_slices,
                    container,
                    (guami, (assistance, reports), slice_rates),
                )| {
                    ngap::HandoverRequest {
                        amf_ue_id,
                        handover_type,
                        cause: Some(cause),
                        ue_ambr,
                        security_capabilities,
                        security_context,
                        has_new_key,
                        nas,
                        sessions,
                        allowed_slices,
                        container,
                        guami,
                        assistance,
                        reports,
                        slice_rates,
                    }
                    .into()
                }
            ),
        (
            ue_ids(),
            session_items(),
            of(session_items()),
            container(),
            of(diagnostics())
        )
            .prop_map(
                |((amf_ue_id, ran_ue_id), admitted, failed, container, diagnostics)| {
                    ngap::HandoverRequestAcknowledge {
                        amf_ue_id,
                        ran_ue_id,
                        admitted: Some(admitted),
                        failed,
                        container,
                        diagnostics,
                    }
                    .into()
                }
            ),
    ]
}

/// What follows the preparation of a handover, and what refuses it.
fn handover_step() -> impl Strategy<Value = ngap::Message> {
    let status = || Just(super::samples::bearer_status());
    prop_oneof![
        (ue_ids(), cause(), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), cause, diagnostics)| {
                ngap::HandoverPreparationFailure {
                    amf_ue_id,
                    ran_ue_id,
                    cause: Some(cause),
                    diagnostics,
                }
                .into()
            }
        ),
        (ue_ids(), cause(), of(diagnostics())).prop_map(|((amf_ue_id, _), cause, diagnostics)| {
            ngap::HandoverFailure {
                amf_ue_id,
                cause: Some(cause),
                diagnostics,
            }
            .into()
        }),
        (ue_ids(), location()).prop_map(|((amf_ue_id, ran_ue_id), location)| {
            ngap::HandoverNotify {
                amf_ue_id,
                ran_ue_id,
                location: Some(location),
            }
            .into()
        }),
        (ue_ids(), status()).prop_map(|((amf_ue_id, ran_ue_id), status)| {
            ngap::UplinkRanStatusTransfer {
                amf_ue_id,
                ran_ue_id,
                status,
            }
            .into()
        }),
        (ue_ids(), status()).prop_map(|((amf_ue_id, ran_ue_id), status)| {
            ngap::DownlinkRanStatusTransfer {
                amf_ue_id,
                ran_ue_id,
                status,
            }
            .into()
        }),
        (ue_ids(), cause()).prop_map(|((amf_ue_id, ran_ue_id), cause)| {
            ngap::HandoverCancel {
                amf_ue_id,
                ran_ue_id,
                cause: Some(cause),
            }
            .into()
        }),
        (ue_ids(), of(diagnostics())).prop_map(|((amf_ue_id, ran_ue_id), diagnostics)| {
            ngap::HandoverCancelAcknowledge {
                amf_ue_id,
                ran_ue_id,
                diagnostics,
            }
            .into()
        }),
    ]
}

fn path_switch() -> impl Strategy<Value = ngap::Message> {
    prop_oneof![
        (
            ue_ids(),
            location(),
            ngap_capabilities(),
            session_items(),
            of(session_items())
        )
            .prop_map(
                |((amf_ue_id, ran_ue_id), location, capabilities, sessions, failed)| {
                    ngap::PathSwitchRequest {
                        ran_ue_id,
                        amf_ue_id,
                        location: Some(location),
                        security_capabilities: Some(capabilities),
                        sessions,
                        failed,
                    }
                    .into()
                }
            ),
        (
            (ue_ids(), of(ngap_capabilities()), next_key(), any::<bool>()),
            session_items(),
            of(session_items()),
            slices(8),
            of(diagnostics()),
            resting()
        )
            .prop_map(
                |(
                    ((amf_ue_id, ran_ue_id), security_capabilities, security_context, has_new_key),
                    switched,
                    released,
                    allowed_slices,
                    diagnostics,
                    (assistance, reports),
                )| {
                    ngap::PathSwitchRequestAcknowledge {
                        amf_ue_id,
                        ran_ue_id,
                        security_capabilities,
                        security_context,
                        has_new_key,
                        switched: Some(switched),
                        released,
                        allowed_slices,
                        diagnostics,
                        assistance,
                        reports,
                    }
                    .into()
                }
            ),
        (ue_ids(), session_items(), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), released, diagnostics)| {
                ngap::PathSwitchRequestFailure {
                    amf_ue_id,
                    ran_ue_id,
                    released: Some(released),
                    diagnostics,
                }
                .into()
            }
        ),
    ]
}

/// Any octets, because the AMF does not read them.
fn session_items() -> impl Strategy<Value = Vec<ngap::SessionItem>> {
    let item =
        (session(), vec(any::<u8>(), 0..200)).prop_map(|(session, transfer)| ngap::SessionItem {
            session,
            transfer: transfer.into(),
        });
    vec(item, 1..=16)
}

fn session_change() -> impl Strategy<Value = ngap::Message> {
    let to_modify = (
        session(),
        of(vec(any::<u8>(), 1..200).prop_map(ngap::NasPdu)),
        vec(any::<u8>(), 0..200),
    )
        .prop_map(|(session, nas, transfer)| ngap::SessionToModify {
            session,
            nas,
            transfer: transfer.into(),
        });
    prop_oneof![
        (ue_ids(), vec(to_modify, 1..=16)).prop_map(|((amf_ue_id, ran_ue_id), sessions)| {
            ngap::PduSessionResourceModifyRequest {
                amf_ue_id,
                ran_ue_id,
                sessions,
            }
            .into()
        }),
        (
            ue_ids(),
            of(session_items()),
            of(session_items()),
            of(location()),
            of(diagnostics())
        )
            .prop_map(
                |((amf_ue_id, ran_ue_id), modified, failed, location, diagnostics)| {
                    ngap::PduSessionResourceModifyResponse {
                        amf_ue_id,
                        ran_ue_id,
                        modified,
                        failed,
                        location,
                        diagnostics,
                    }
                    .into()
                }
            ),
        (ue_ids(), session_items(), of(location())).prop_map(
            |((amf_ue_id, ran_ue_id), sessions, location)| {
                ngap::PduSessionResourceModifyIndication {
                    amf_ue_id,
                    ran_ue_id,
                    sessions,
                    location,
                }
                .into()
            }
        ),
        (
            ue_ids(),
            of(session_items()),
            of(session_items()),
            of(diagnostics())
        )
            .prop_map(|((amf_ue_id, ran_ue_id), modified, failed, diagnostics)| {
                ngap::PduSessionResourceModifyConfirm {
                    amf_ue_id,
                    ran_ue_id,
                    modified,
                    failed,
                    diagnostics,
                }
                .into()
            }),
    ]
}

fn rrc_state() -> impl Strategy<Value = ngap::RrcState> {
    select(ngap::RrcState::ALL)
}

/// What the AMF says so that a phone may rest.
fn resting() -> impl Strategy<
    Value = (
        Option<ngap::InactiveAssistance>,
        Option<ngap::InactiveReports>,
    ),
> {
    let seconds = (select(vec![2, 30, 60, 600, 3600, 36_000]), 0..32_u32);
    let every = of(seconds.prop_map(|(unit, count)| unit * count));
    let assistance = (s_tmsi(), of(select(ngap::PagingDrx::ALL)), every, tais()).prop_map(
        |(s_tmsi, drx, every, areas)| ngap::InactiveAssistance {
            index: s_tmsi.into(),
            drx,
            periodic_update: every
                .map_or(ngap::PeriodicUpdate::Never, ngap::PeriodicUpdate::Seconds),
            areas,
        },
    );
    (of(assistance), of(select(ngap::InactiveReports::ALL)))
}

fn context_changes() -> impl Strategy<Value = ngap::Message> {
    prop_oneof![
        (ue_ids(), of(ngap_ambr()), resting()).prop_map(
            |((amf_ue_id, ran_ue_id), ue_ambr, (assistance, reports))| {
                ngap::UeContextModificationRequest {
                    amf_ue_id,
                    ran_ue_id,
                    ue_ambr,
                    assistance,
                    reports,
                }
                .into()
            }
        ),
        (ue_ids(), rrc_state(), location()).prop_map(
            |((amf_ue_id, ran_ue_id), state, location)| {
                ngap::RrcInactiveTransitionReport {
                    amf_ue_id,
                    ran_ue_id,
                    state: Some(state),
                    location: Some(location),
                }
                .into()
            }
        ),
        (ue_ids(), of(rrc_state()), of(location()), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), state, location, diagnostics)| {
                ngap::UeContextModificationResponse {
                    amf_ue_id,
                    ran_ue_id,
                    state,
                    location,
                    diagnostics,
                }
                .into()
            }
        ),
        (ue_ids(), cause(), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), cause, diagnostics)| {
                ngap::UeContextModificationFailure {
                    amf_ue_id,
                    ran_ue_id,
                    cause: Some(cause),
                    diagnostics,
                }
                .into()
            }
        ),
    ]
}

fn session_message() -> impl Strategy<Value = ngap::Message> {
    let nas = || nas_octets().prop_map(ngap::NasPdu);
    let to_set_up = (
        session(),
        weighted(0.2, vec(any::<u8>(), 1..200).prop_map(ngap::NasPdu)),
        slice(),
        vec(any::<u8>(), 0..200),
    )
        .prop_map(|(session, nas, slice, transfer)| ngap::SessionToSetUp {
            session,
            nas,
            slice,
            transfer: transfer.into(),
        });
    prop_oneof![
        (ue_ids(), of(nas()), vec(to_set_up, 1..=16), of(ngap_ambr())).prop_map(
            |((amf_ue_id, ran_ue_id), nas, sessions, ue_ambr)| {
                ngap::PduSessionResourceSetupRequest {
                    amf_ue_id,
                    ran_ue_id,
                    nas,
                    sessions,
                    ue_ambr,
                }
                .into()
            }
        ),
        (
            ue_ids(),
            of(session_items()),
            of(session_items()),
            of(diagnostics())
        )
            .prop_map(|((amf_ue_id, ran_ue_id), set_up, failed, diagnostics)| {
                ngap::PduSessionResourceSetupResponse {
                    amf_ue_id,
                    ran_ue_id,
                    set_up,
                    failed,
                    diagnostics,
                }
                .into()
            }),
        session_change(),
        (ue_ids(), of(nas()), session_items()).prop_map(
            |((amf_ue_id, ran_ue_id), nas, sessions)| {
                ngap::PduSessionResourceReleaseCommand {
                    amf_ue_id,
                    ran_ue_id,
                    nas,
                    sessions,
                }
                .into()
            }
        ),
        (ue_ids(), session_items(), of(location()), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), released, location, diagnostics)| {
                ngap::PduSessionResourceReleaseResponse {
                    amf_ue_id,
                    ran_ue_id,
                    released: Some(released),
                    location,
                    diagnostics,
                }
                .into()
            }
        ),
        (
            ue_ids(),
            of(session_items()),
            of(session_items()),
            of(location())
        )
            .prop_map(|((amf_ue_id, ran_ue_id), notified, released, location)| {
                ngap::PduSessionResourceNotify {
                    amf_ue_id,
                    ran_ue_id,
                    notified,
                    released,
                    location,
                }
                .into()
            }),
    ]
}

pub(crate) fn ngap_message() -> impl Strategy<Value = ngap::Message> {
    // Together, they are too large for the stack of a test.
    prop_oneof![
        6 => other_ngap_message().boxed(),
        2 => session_message().boxed(),
        2 => handover_message().boxed(),
        2 => handover_step().boxed(),
        1 => path_switch().boxed(),
        1 => reset_message().boxed(),
    ]
}

fn reset_message() -> impl Strategy<Value = ngap::Message> {
    let connection = ue_ids().prop_flat_map(|(amf, ran)| {
        prop_oneof![
            Just(ngap::ConnectionIds::Pair { amf, ran }),
            Just(ngap::ConnectionIds::Amf(amf)),
            Just(ngap::ConnectionIds::Ran(ran)),
        ]
    });
    let connection = connection.boxed();
    let connections = prop_oneof![
        8 => vec(connection.clone(), 1..200),
        // In several parts.
        1 => vec(connection, 16_300..16_500),
    ];
    let connections = connections.boxed();
    let reset = prop_oneof![
        1 => Just(ngap::ResetType::All),
        3 => connections.clone().prop_map(ngap::ResetType::Connections),
    ];
    prop_oneof![
        (cause(), reset).prop_map(|(cause, reset)| {
            let cause = Some(cause);
            ngap::NgReset { cause, reset }.into()
        }),
        (of(connections), of(diagnostics())).prop_map(|(connections, diagnostics)| {
            ngap::NgResetAcknowledge {
                connections,
                diagnostics,
            }
            .into()
        }),
    ]
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
fn other_ngap_message() -> impl Strategy<Value = ngap::Message> {
    let nas = || nas_octets().prop_map(ngap::NasPdu);
    let gnb = (plmn(), gnb_id()).prop_map(|(plmn, gnb)| ngap::GlobalGnbId { plmn, gnb });
    let served = (guami(), weighted(0.2, name()))
        .prop_map(|(guami, backup_amf)| ngap::ServedGuami { guami, backup_amf });
    let capabilities = ngap_capabilities();
    let released = ue_ids().prop_flat_map(|(amf, ran)| {
        prop_oneof![
            Just(ngap::UeNgapIds::Pair { amf, ran }),
            Just(ngap::UeNgapIds::Amf(amf)),
        ]
    });
    prop_oneof![
        (
            gnb,
            of(name()),
            vec(supported_ta(), 1..4),
            select(ngap::PagingDrx::ALL)
        )
            .prop_map(|(gnb, name, tracking_areas, drx)| {
                ngap::NgSetupRequest {
                    gnb,
                    name,
                    tracking_areas,
                    default_paging_drx: Some(drx),
                }
                .into()
            }),
        (
            name(),
            vec(served, 1..5),
            any::<u8>(),
            vec(plmn_support(), 1..=12),
            of(diagnostics())
        )
            .prop_map(|(name, served_guamis, capacity, plmns, diagnostics)| {
                ngap::NgSetupResponse {
                    name,
                    served_guamis,
                    relative_capacity: Some(capacity),
                    plmns,
                    diagnostics,
                }
                .into()
            }),
        (
            cause(),
            of(select(ngap::TimeToWait::ALL)),
            of(diagnostics())
        )
            .prop_map(|(cause, time_to_wait, diagnostics)| {
                ngap::NgSetupFailure {
                    cause: Some(cause),
                    time_to_wait,
                    diagnostics,
                }
                .into()
            }),
        (
            ue_ids(),
            nas(),
            location(),
            select(ngap::RrcEstablishmentCause::ALL),
            of(s_tmsi()),
            any::<bool>(),
            of(slices(8))
        )
            .prop_map(
                |((_, ran_ue_id), nas, location, cause, s_tmsi, context_requested, slices)| {
                    ngap::InitialUeMessage {
                        ran_ue_id,
                        nas,
                        location,
                        establishment_cause: Some(cause),
                        s_tmsi,
                        context_requested,
                        allowed_slices: slices,
                    }
                    .into()
                }
            ),
        (ue_ids(), nas(), of(slices(8))).prop_map(|((amf_ue_id, ran_ue_id), nas, slices)| {
            ngap::DownlinkNasTransport {
                amf_ue_id,
                ran_ue_id,
                nas,
                allowed_slices: slices,
            }
            .into()
        }),
        (ue_ids(), nas(), location()).prop_map(|((amf_ue_id, ran_ue_id), nas, location)| {
            ngap::UplinkNasTransport {
                amf_ue_id,
                ran_ue_id,
                nas,
                location: Some(location),
            }
            .into()
        }),
        (of(select(ngap::OverloadAction::ALL)), of(1_u8..=99)).prop_map(|(action, percent)| {
            ngap::OverloadStart {
                response: action.map(ngap::OverloadResponse),
                reduction: percent.and_then(ngap::LoadReduction::new),
            }
            .into()
        }),
        Just(ngap::OverloadStop {}.into()),
        (ue_ids(), nas(), cause()).prop_map(|((amf_ue_id, ran_ue_id), nas, cause)| {
            ngap::NasNonDeliveryIndication {
                amf_ue_id,
                ran_ue_id,
                nas: Some(nas),
                cause: Some(cause),
            }
            .into()
        }),
        (
            ue_ids(),
            guami(),
            slices(8),
            capabilities,
            any::<[u8; 32]>(),
            of(nas()),
            (resting(), slice_rates())
        )
            .prop_map(
                |(
                    (amf_ue_id, ran_ue_id),
                    guami,
                    allowed_slices,
                    capabilities,
                    key,
                    nas,
                    ((assistance, reports), slice_rates),
                )| {
                    ngap::InitialContextSetupRequest {
                        amf_ue_id,
                        ran_ue_id,
                        guami,
                        allowed_slices,
                        security_capabilities: capabilities,
                        key: ngap::KGnb::from_bytes(key),
                        nas,
                        assistance,
                        reports,
                        slice_rates,
                    }
                    .into()
                }
            ),
        (ue_ids(), of(diagnostics())).prop_map(|((amf_ue_id, ran_ue_id), diagnostics)| {
            ngap::InitialContextSetupResponse {
                amf_ue_id,
                ran_ue_id,
                diagnostics,
            }
            .into()
        }),
        (ue_ids(), cause(), of(diagnostics())).prop_map(
            |((amf_ue_id, ran_ue_id), cause, diagnostics)| {
                ngap::InitialContextSetupFailure {
                    amf_ue_id,
                    ran_ue_id,
                    cause: Some(cause),
                    diagnostics,
                }
                .into()
            }
        ),
        context_changes(),
        (ue_ids(), of(vec(session(), 1..=256)), cause()).prop_map(
            |((amf_ue_id, ran_ue_id), sessions, cause)| {
                let listed = |ids: Vec<_>| ids.into_iter().map(ngap::ListedSession).collect();
                ngap::UeContextReleaseRequest {
                    amf_ue_id,
                    ran_ue_id,
                    sessions: sessions.map(listed),
                    cause: Some(cause),
                }
                .into()
            }
        ),
        (released, cause()).prop_map(|(ue_ids, cause)| {
            ngap::UeContextReleaseCommand {
                ue_ids,
                cause: Some(cause),
            }
            .into()
        }),
        (
            ue_ids(),
            of(location()),
            of(vec(session(), 1..=256)),
            of(diagnostics())
        )
            .prop_map(
                |((amf_ue_id, ran_ue_id), location, sessions, diagnostics)| {
                    let listed = |ids: Vec<_>| ids.into_iter().map(ngap::ListedSession).collect();
                    ngap::UeContextReleaseComplete {
                        amf_ue_id,
                        ran_ue_id,
                        location,
                        sessions: sessions.map(listed),
                        diagnostics,
                    }
                    .into()
                }
            ),
        (s_tmsi(), of(select(ngap::PagingDrx::ALL)), tais()).prop_map(|(s_tmsi, drx, areas)| {
            ngap::Paging {
                identity: ngap::PagingIdentity(s_tmsi),
                drx,
                tracking_areas: ngap::PagingAreas(areas),
            }
            .into()
        }),
        (of(ue_ids()), of(cause()), of(diagnostics()), of(s_tmsi())).prop_map(
            |(ids, cause, diagnostics, s_tmsi)| {
                let (amf_ue_id, ran_ue_id) = ids.unzip();
                ngap::ErrorIndication {
                    amf_ue_id,
                    ran_ue_id,
                    cause,
                    diagnostics,
                    s_tmsi,
                }
                .into()
            }
        ),
    ]
}

fn key_set() -> impl Strategy<Value = nas::KeySet> {
    (0..7_u8).prop_map(|id| nas::KeySet::native(id).unwrap())
}

fn identity() -> impl Strategy<Value = nas::MobileIdentity> {
    prop_oneof![
        suci().prop_map(nas::MobileIdentity::Suci),
        guti().prop_map(nas::MobileIdentity::Guti),
    ]
}

/// What only an Identity Response can carry.
fn device_identity() -> impl Strategy<Value = nas::MobileIdentity> {
    (0..100_000_000_000_000_u64, 0..100_u8).prop_flat_map(|(number, version)| {
        let imei: Imei = format!("{number:014}").parse().unwrap();
        let imeisv = Imeisv::new(imei, version).unwrap();
        prop_oneof![
            Just(nas::MobileIdentity::Imei(imei)),
            Just(nas::MobileIdentity::Imeisv(imeisv)),
        ]
    })
}

fn capability() -> impl Strategy<Value = nas::UeSecurityCapability> {
    (any::<[u8; 2]>(), of(any::<[u8; 2]>())).prop_map(|([ea, ia], eutra)| {
        let nr = nas::UeSecurityCapability::nr(ea, ia);
        eutra.map_or(nr.clone(), |[ea, ia]| nr.with_eutra(ea, ia))
    })
}

fn timer() -> impl Strategy<Value = nas::Timer> {
    prop_oneof![
        Just(nas::Timer::Deactivated),
        (
            1..32_u64,
            select(&[2_u64, 30, 60, 600, 3600, 36_000, 1_152_000])
        )
            .prop_map(|(count, unit)| nas::Timer::Seconds(count * unit)),
    ]
}

fn session_set() -> impl Strategy<Value = BTreeSet<PduSessionId>> {
    vec(session(), 0..=4).prop_map(|sessions| sessions.into_iter().collect())
}

/// T3346 in seconds, in each of its units (TS 24.008 table 10.5.163).
fn wait() -> impl Strategy<Value = NonZeroU16> {
    (1_u16..=31, prop::sample::select(vec![2, 60, 360]))
        .prop_map(|(value, unit)| NonZeroU16::new(value * unit).unwrap())
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub(crate) fn nas_message() -> impl Strategy<Value = nas::Message> {
    use nas::{AccessType, Algorithm, IdentityType, RegistrationKind};

    let container = || of(nas_octets().prop_map(nas::NasContainer));
    let gmm_cause = || select(nas::GmmCause::ALL);
    let algorithm = || select(&Algorithm::ALL);
    let kind = select(&[
        RegistrationKind::Initial,
        RegistrationKind::MobilityUpdate,
        RegistrationKind::PeriodicUpdate,
        RegistrationKind::Emergency,
        RegistrationKind::SnpnOnboarding,
        RegistrationKind::DisasterRoamingUpdate,
        RegistrationKind::DisasterRoamingInitial,
    ]);
    let access = select(&[
        AccessType::ThreeGpp,
        AccessType::NonThreeGpp,
        AccessType::Both,
    ]);
    let left = access.clone();
    let identity_type = select(&[
        IdentityType::Suci,
        IdentityType::Guti,
        IdentityType::Imei,
        IdentityType::STmsi,
        IdentityType::Imeisv,
        IdentityType::MacAddress,
        IdentityType::Eui64,
    ]);
    let request = select(&[
        nas::RequestType::Initial,
        nas::RequestType::Existing,
        nas::RequestType::InitialEmergency,
        nas::RequestType::ExistingEmergency,
        nas::RequestType::Modification,
        nas::RequestType::MultiAccess,
    ]);
    let service = select(&[
        nas::ServiceType::Signalling,
        nas::ServiceType::Data,
        nas::ServiceType::MobileTerminated,
        nas::ServiceType::Emergency,
        nas::ServiceType::EmergencyFallback,
        nas::ServiceType::HighPriority,
        nas::ServiceType::ElevatedSignalling,
    ]);
    prop_oneof![
        (
            kind,
            any::<bool>(),
            of(key_set()),
            identity(),
            of(capability()),
            (of(slices(8)), any::<bool>()),
            of(session_set()),
            container()
        )
            .prop_map(
                |(
                    kind,
                    follow_on,
                    key_set,
                    identity,
                    capability,
                    (slices, reads_extended_refusals),
                    sessions,
                    container,
                )| {
                    nas::RegistrationRequest {
                        kind,
                        follow_on,
                        key_set,
                        identity,
                        security_capability: capability,
                        requested_slices: slices,
                        reads_extended_refusals,
                        sessions,
                        container,
                    }
                    .into()
                }
            ),
        (
            access,
            of(guti()),
            of(tais()),
            of(slices(8)),
            refused_slices(),
            of(session_set()),
            of(timer())
        )
            .prop_map(
                |(
                    access,
                    guti,
                    tracking_areas,
                    allowed_slices,
                    (refused_slices, extended_refusals),
                    sessions,
                    timer,
                )| {
                    nas::RegistrationAccept {
                        access,
                        guti,
                        tracking_areas,
                        allowed_slices,
                        refused_slices,
                        extended_refusals,
                        sessions,
                        periodic_update_timer: timer,
                    }
                    .into()
                }
            ),
        Just(nas::RegistrationComplete.into()),
        (gmm_cause(), refused_slices(), of(wait())).prop_map(|(cause, refused, wait)| {
            let (refused_slices, extended_refusals) = refused;
            nas::RegistrationReject {
                cause,
                refused_slices,
                extended_refusals,
                wait,
            }
            .into()
        }),
        (
            any::<[bool; 2]>(),
            of(tais()),
            of(slices(8)),
            refused_slices()
        )
            .prop_map(
                |(
                    [acknowledge, register],
                    tracking_areas,
                    allowed_slices,
                    (refused_slices, extended_refusals),
                )| {
                    nas::ConfigurationUpdateCommand {
                        acknowledge,
                        register,
                        tracking_areas,
                        allowed_slices,
                        refused_slices,
                        extended_refusals,
                    }
                    .into()
                }
            ),
        Just(nas::ConfigurationUpdateComplete.into()),
        (any::<bool>(), left.clone(), of(key_set()), identity()).prop_map(
            |(switch_off, access, key_set, identity)| {
                nas::DeregistrationRequest {
                    switch_off,
                    access,
                    key_set,
                    identity,
                }
                .into()
            }
        ),
        Just(nas::DeregistrationAccept.into()),
        (any::<bool>(), left, of(gmm_cause()), of(wait())).prop_map(
            |(register_again, access, cause, wait)| {
                nas::NetworkDeregistrationRequest {
                    register_again,
                    access,
                    cause,
                    wait,
                }
                .into()
            }
        ),
        Just(nas::NetworkDeregistrationAccept.into()),
        (key_set(), abba(), authentication_challenge()).prop_map(|(key_set, abba, challenge)| {
            nas::AuthenticationRequest {
                key_set,
                abba,
                challenge,
            }
            .into()
        }),
        any::<[u8; 16]>()
            .prop_map(|res_star| nas::AuthenticationResponse::ResStar(res_star).into()),
        eap_packet().prop_map(|packet| nas::AuthenticationResponse::Eap(packet).into()),
        of(eap_packet()).prop_map(|eap| nas::AuthenticationReject { eap }.into()),
        (gmm_cause(), any::<[u8; 14]>()).prop_map(|(cause, auts)| {
            let auts = (cause == nas::GmmCause::SynchronizationFailure).then_some(auts);
            nas::AuthenticationFailure { cause, auts }.into()
        }),
        identity_type.prop_map(|identity| nas::IdentityRequest { identity }.into()),
        of(prop_oneof![identity(), device_identity()])
            .prop_map(|identity| nas::IdentityResponse { identity }.into()),
        (
            algorithm(),
            algorithm(),
            key_set(),
            capability(),
            any::<bool>(),
            of((eap_packet(), abba())),
        )
            .prop_map(
                |(ciphering, integrity, key_set, replayed_capability, resend_request, eap)| {
                    nas::SecurityModeCommand {
                        eap: eap.map(|(packet, abba)| nas::EapSuccess { packet, abba }),
                        ciphering,
                        integrity,
                        key_set,
                        replayed_capability,
                        resend_request,
                    }
                    .into()
                }
            ),
        container().prop_map(|container| nas::SecurityModeComplete { container }.into()),
        gmm_cause().prop_map(|cause| nas::SecurityModeReject { cause }.into()),
        (
            of(key_set()),
            service,
            guti(),
            of(session_set()),
            of(session_set()),
            container()
        )
            .prop_map(|(key_set, kind, guti, uplink_data, sessions, container)| {
                nas::ServiceRequest {
                    key_set,
                    kind,
                    identity: guti.s_tmsi(),
                    uplink_data,
                    sessions,
                    container,
                }
                .into()
            }),
        (of(session_set()), of(session_set())).prop_map(|(sessions, not_reactivated)| {
            nas::ServiceAccept {
                sessions,
                not_reactivated,
            }
            .into()
        }),
        (gmm_cause(), of(session_set()), of(wait())).prop_map(|(cause, sessions, wait)| {
            nas::ServiceReject {
                cause,
                sessions,
                wait,
            }
            .into()
        }),
        gmm_cause().prop_map(|cause| nas::GmmStatus { cause }.into()),
        (session(), nas_octets(), of(request), of(slice()), of(dnn())).prop_map(
            |(session, payload, request, slice, dnn)| {
                nas::UlNasTransport {
                    session,
                    payload: nas::NasContainer(payload),
                    request,
                    slice,
                    dnn,
                }
                .into()
            }
        ),
        (session(), nas_octets(), of(gmm_cause()), of(back_off())).prop_map(
            |(session, payload, cause, back_off)| {
                nas::DlNasTransport {
                    session,
                    payload: nas::NasContainer(payload),
                    cause,
                    back_off,
                }
                .into()
            }
        ),
    ]
}

/// The units of GPRS timer 3 (TS 24.008 §10.5.7.4a) without the one of 320 hours, which
/// a back-off timer does not have.
fn back_off() -> impl Strategy<Value = nas::Timer> {
    prop_oneof![
        Just(nas::Timer::Deactivated),
        (0..32_u64, select(&[2_u64, 30, 60, 600, 3600, 36_000]))
            .prop_map(|(count, unit)| nas::Timer::Seconds(count * unit)),
    ]
}

/// Filters whose components are valid (TS 24.501 table 9.11.4.13.1).
fn packet_filter() -> impl Strategy<Value = sm::PacketFilter> {
    use sm::Direction::{Both, Downlink, Uplink};
    let port = any::<[u8; 2]>().prop_map(|[a, b]| vec![0x50, a, b]);
    let protocol = any::<u8>().prop_map(|number| vec![0x30, number]);
    let address = any::<[u8; 8]>().prop_map(|octets| [&[0x10], &octets[..]].concat());
    let components = (of(address), protocol, of(port)).prop_map(|(address, protocol, port)| {
        let parts = [
            address.unwrap_or_default(),
            protocol,
            port.unwrap_or_default(),
        ];
        sm::Matches::Components(parts.concat())
    });
    let matches = prop_oneof![Just(sm::Matches::All), components];
    (0..16_u8, select(&[Downlink, Uplink, Both]), matches).prop_map(|(id, direction, matches)| {
        sm::PacketFilter {
            id,
            direction,
            matches,
        }
    })
}

fn qos_rule() -> impl Strategy<Value = sm::QosRule> {
    let filters = vec(packet_filter(), 1..=15).prop_map(|mut filters| {
        let first = filters.first().map_or(0, |filter| filter.id);
        for (id, filter) in (first..16).chain(0..first).zip(&mut filters) {
            filter.id = id;
        }
        filters
    });
    (1..=255_u8, any::<bool>(), filters, any::<u8>(), flow(1)).prop_map(
        |(id, default, filters, precedence, flow)| sm::QosRule {
            id,
            default,
            filters,
            precedence,
            flow,
        },
    )
}

/// Rules that go together (TS 24.501 §6.4.1.3).
fn qos_rules() -> impl Strategy<Value = Vec<sm::QosRule>> {
    let rules = vec(qos_rule(), 1..=8);
    (rules, any::<prop::sample::Index>()).prop_map(|(mut rules, default)| {
        let default = default.index(rules.len());
        let mut numbers = BTreeSet::new();
        let mut precedences = BTreeSet::new();
        for (place, rule) in rules.iter_mut().enumerate() {
            while !numbers.insert(rule.id) {
                rule.id = rule.id.checked_add(1).unwrap_or(1);
            }
            while !precedences.insert(rule.precedence) {
                rule.precedence = rule.precedence.wrapping_add(1);
            }
            rule.default = place == default;
        }
        rules
    })
}

/// Rates that NAS can say, as counts of the units 1 kbit/s, 4 kbit/s and so on up to 1 Gbit/s.
fn nas_ambr() -> impl Strategy<Value = Ambr> {
    ambr(nas_rate())
}

fn nas_rate() -> impl Strategy<Value = u64> + Clone {
    let units = [1_000, 4_000, 16_000, 256_000, 1_000_000, 64_000_000];
    (0..=62_500_u64, select(Vec::from(units))).prop_map(|(count, unit)| count * unit)
}

fn flow_description() -> impl Strategy<Value = sm::FlowDescription> {
    let rates = flow_rates(nas_rate()).prop_filter("no maximum", |rates| {
        rates.maximum_downlink.get() > 0 || rates.maximum_uplink.get() > 0
    });
    (flow(1), five_qi(), rates, any::<bool>()).prop_map(|(flow, five_qi, rates, has_rates)| {
        let has_rates = five_qi.has_guaranteed_rate() || has_rates;
        let rates = (has_rates && !five_qi.has_no_guaranteed_rate()).then_some(rates);
        sm::FlowDescription {
            flow,
            five_qi,
            rates,
        }
    })
}

fn accept() -> impl Strategy<Value = sm::EstablishmentAccept> {
    let cause = of(select(sm::SmCause::ALL));
    let interface = any::<[u8; 8]>;
    let address = prop_oneof![
        any::<Ipv4Addr>().prop_map(sm::PduAddress::V4),
        interface().prop_map(sm::PduAddress::V6),
        (any::<Ipv4Addr>(), interface()).prop_map(|(v4, v6)| sm::PduAddress::V4v6(v4, v6)),
    ];
    (
        (session_type(), ssc_mode(), qos_rules(), nas_ambr()),
        (cause, of(address), of(slice())),
        (vec(flow_description(), 0..=8), of(dnn())),
    )
        .prop_map(
            |(
                (session_type, ssc_mode, mut qos_rules, ambr),
                (cause, address, slice),
                (mut flows, dnn),
            )| {
                if session_type == SessionType::Unstructured {
                    qos_rules.truncate(1);
                    qos_rules[0].default = true;
                    qos_rules[0].filters.clear();
                }
                // Each flow once, and with a description if its number would stand for a
                // guaranteed rate.
                if session_type == SessionType::Unstructured {
                    flows.retain(|description| description.flow == qos_rules[0].flow);
                }
                let mut described = BTreeSet::new();
                flows.retain(|description| described.insert(description.flow));
                for flow in qos_rules.iter().map(|rule| rule.flow) {
                    let guaranteed = FiveQi::new(flow.get()).unwrap().has_guaranteed_rate();
                    if guaranteed && described.insert(flow) {
                        let five_qi = FiveQi::new(9).unwrap();
                        let rates = None;
                        flows.push(sm::FlowDescription {
                            flow,
                            five_qi,
                            rates,
                        });
                    }
                }
                sm::EstablishmentAccept {
                    session_type,
                    ssc_mode,
                    qos_rules,
                    ambr,
                    cause,
                    address,
                    slice,
                    flows,
                    dnn,
                }
            },
        )
}

fn ssc_mode() -> impl Strategy<Value = SscMode> {
    select(&[SscMode::Mode1, SscMode::Mode2, SscMode::Mode3])
}

/// Some of the rules are deleted, and the others are new.
fn rule_changes() -> impl Strategy<Value = Vec<sm::RuleChange>> {
    let change = |(rule, is_new): (sm::QosRule, bool)| {
        if is_new {
            sm::RuleChange::Create(rule)
        } else {
            sm::RuleChange::Delete(rule.id)
        }
    };
    (qos_rules(), any::<u16>()).prop_map(move |(rules, new)| {
        let rules = rules.into_iter().enumerate();
        let changes = rules.map(|(place, rule)| change((rule, new >> (place % 16) & 1 == 1)));
        changes.collect()
    })
}

fn flow_change() -> impl Strategy<Value = sm::FlowChange> {
    let rate = || of(nas_rate().prop_map(|rate| BitRate::new(rate).unwrap()));
    let parameters = (of(five_qi()), rate(), rate(), rate(), rate());
    let parameters = parameters.prop_map(
        |(five_qi, guaranteed_downlink, guaranteed_uplink, maximum_downlink, maximum_uplink)| {
            sm::FlowParameters {
                five_qi,
                guaranteed_downlink,
                guaranteed_uplink,
                maximum_downlink,
                maximum_uplink,
            }
        },
    );
    let zero = |rate: Option<BitRate>| rate.is_some_and(|rate| rate.get() == 0);
    let parameters = parameters.prop_filter("no maximum", move |all| {
        !(zero(all.maximum_downlink) && zero(all.maximum_uplink))
    });
    prop_oneof![
        (flow(1), parameters).prop_map(|(flow, all)| sm::FlowChange::Extend(flow, all)),
        flow_description().prop_map(sm::FlowChange::Create),
        flow_description().prop_map(sm::FlowChange::Modify),
        flow(1).prop_map(sm::FlowChange::Delete),
    ]
}

pub(crate) fn sm_message() -> impl Strategy<Value = sm::Message> {
    use sm::IntegrityRate::{Full, Kbps64, Null};
    let cause = || select(sm::SmCause::ALL);
    let rate = || select(&[Kbps64, Null, Full]);
    let modes = any::<[bool; 3]>().prop_map(|[mode_1, mode_2, mode_3]| sm::SscModes {
        mode_1,
        mode_2,
        mode_3,
    });
    let body = prop_oneof![
        1 => (rate(), rate(), of(session_type()), of(ssc_mode())).prop_map(
            |(uplink, downlink, session_type, ssc_mode)| {
                sm::EstablishmentRequest {
                    integrity_rates: sm::IntegrityRates { uplink, downlink },
                    session_type,
                    ssc_mode,
                }
                .into()
            }
        ),
        4 => accept().prop_map(sm::Body::from),
        1 => (cause(), of(back_off()), of(modes)).prop_map(|(cause, back_off, allowed_ssc_modes)| {
            sm::EstablishmentReject {
                cause,
                back_off,
                allowed_ssc_modes,
            }
            .into()
        }),
        2 => (of(cause()), of(nas_ambr()), rule_changes(), vec(flow_change(), 0..=8)).prop_map(
            |(cause, ambr, rules, flows)| {
                sm::ModificationCommand {
                    cause,
                    ambr,
                    rules,
                    flows,
                }
                .into()
            }
        ),
        1 => Just(sm::ModificationComplete.into()),
        1 => cause().prop_map(|cause| sm::ModificationCommandReject { cause }.into()),
        1 => of(cause()).prop_map(|cause| sm::ReleaseRequest { cause }.into()),
        1 => cause().prop_map(|cause| sm::ReleaseReject { cause }.into()),
        1 => (cause(), of(back_off()))
            .prop_map(|(cause, back_off)| sm::ReleaseCommand { cause, back_off }.into()),
        1 => of(cause()).prop_map(|cause| sm::ReleaseComplete { cause }.into()),
        1 => cause().prop_map(|cause| sm::Status { cause }.into()),
    ];
    (of(session()), 0..255_u8, body).prop_map(|(session, transaction, body)| sm::Message {
        session,
        transaction: sm::Transaction::new(transaction),
        body,
    })
}

fn xnap_cause() -> impl Strategy<Value = xnap::Cause> {
    use xnap::Cause;
    prop_oneof![
        4 => select(xnap::CauseRadioNetwork::ALL).prop_map(Cause::RadioNetwork),
        1 => select(xnap::CauseTransport::ALL).prop_map(Cause::Transport),
        1 => select(xnap::CauseProtocol::ALL).prop_map(Cause::Protocol),
        1 => select(xnap::CauseMisc::ALL).prop_map(Cause::Misc),
    ]
}

fn xnap_id() -> impl Strategy<Value = xnap::UeXnapId> {
    (any::<u32>(), 0..32_u32).prop_map(|(id, shift)| xnap::UeXnapId(id >> shift))
}

fn xnap_session() -> impl Strategy<Value = xnap::SessionToSetUp> {
    let parts = (
        session(),
        slice(),
        setup_request_transfer(),
        vec(flow(0), 0..=64),
    );
    parts.prop_map(
        |(session, slice, transfer, forwarding)| xnap::SessionToSetUp {
            security: transfer.security,
            session,
            slice,
            ambr: transfer.ambr,
            uplink: transfer.uplink,
            session_type: transfer.session_type,
            flows: transfer.flows,
            forwarding,
        },
    )
}

fn xnap_algorithms() -> impl Strategy<Value = ngap::UeSecurityCapabilities> {
    any::<[u16; 4]>().prop_map(
        |[
            nr_encryption,
            nr_integrity,
            eutra_encryption,
            eutra_integrity,
        ]| {
            ngap::UeSecurityCapabilities {
                nr_encryption,
                nr_integrity,
                eutra_encryption,
                eutra_integrity,
            }
        },
    )
}

fn xnap_forwarding() -> impl Strategy<Value = xnap::Forwarding> {
    (vec(flow(0), 1..=64), of(tunnel()))
        .prop_map(|(flows, downlink)| xnap::Forwarding { flows, downlink })
}

fn xnap_failed_flows() -> impl Strategy<Value = Vec<(Qfi, Option<xnap::Cause>)>> {
    vec((flow(0), of(xnap_cause())), 0..=64)
}

fn xnap_refused() -> impl Strategy<Value = xnap::RefusedSession> {
    (session(), of(xnap_cause()))
        .prop_map(|(session, cause)| xnap::RefusedSession { session, cause })
}

fn xnap_context() -> impl Strategy<Value = xnap::UeContext> {
    let key = (any::<[u8; 32]>(), 0..8_u8);
    let phone = (ue_ids(), tunnel(), xnap_algorithms(), key, ngap_ambr());
    (
        phone,
        vec(xnap_session(), 1..8),
        nas_octets(),
        slice_rates(),
    )
        .prop_map(|(phone, sessions, rrc, slice_rates)| {
            let ((amf_ue_id, _), amf, security_capabilities, (key, count), ambr) = phone;
            xnap::UeContext {
                amf_ue_id,
                amf_address: amf.address,
                security_capabilities,
                key: ngap::KGnb::from_bytes(key),
                chaining_count: count.try_into().unwrap(),
                ambr,
                sessions,
                rrc: rrc.into(),
                slice_rates,
            }
        })
}

fn xnap_handover() -> impl Strategy<Value = xnap::Message> {
    let request = (
        xnap_id(),
        xnap_cause(),
        guami(),
        xnap_context(),
        source_container(),
    )
        .prop_map(|(source_id, cause, guami, context, container)| {
            xnap::HandoverRequest {
                source_id,
                cause,
                target: container.target,
                guami,
                context,
                history: Some(xnap::History(container.history)),
            }
            .into()
        });
    let admitted = (
        session(),
        vec(flow(0), 1..=64),
        xnap_failed_flows(),
        of(xnap_forwarding()),
    )
        .prop_map(
            |(session, flows, failed_flows, forwarding)| xnap::AdmittedSession {
                session,
                flows,
                failed_flows,
                forwarding,
            },
        );
    let acknowledge = (
        (xnap_id(), xnap_id()),
        vec(admitted, 1..8),
        of(vec(xnap_refused(), 1..=256)),
        nas_octets(),
        of(diagnostics()),
    )
        .prop_map(
            |((source_id, target_id), admitted, not_admitted, container, diagnostics)| {
                xnap::HandoverRequestAcknowledge {
                    source_id,
                    target_id,
                    admitted: Some(admitted),
                    not_admitted,
                    container: Some(container.into()),
                    diagnostics,
                }
                .into()
            },
        );
    prop_oneof![request, acknowledge]
}

fn xnap_setup() -> impl Strategy<Value = xnap::Message> {
    let gnb =
        (plmn(), gnb_id()).prop_map(|(plmn, gnb)| xnap::Sender(ngap::GlobalGnbId { plmn, gnb }));
    let areas = vec(supported_ta(), 1..8).prop_map(xnap::TrackingAreas);
    let region = (plmn(), any::<u8>()).prop_map(|(plmn, region)| xnap::AmfRegion { plmn, region });
    let parts = (gnb, areas, vec(region, 1..=16), of(diagnostics()));
    (parts, any::<bool>()).prop_map(
        |((gnb, tracking_areas, amf_regions, diagnostics), is_request)| {
            if is_request {
                xnap::XnSetupRequest {
                    gnb,
                    tracking_areas,
                    amf_regions,
                }
                .into()
            } else {
                xnap::XnSetupResponse {
                    gnb,
                    tracking_areas,
                    diagnostics,
                    amf_regions: Some(amf_regions),
                }
                .into()
            }
        },
    )
}

fn xnap_refusal() -> impl Strategy<Value = xnap::Message> {
    let causes = (xnap_cause(), of(diagnostics()));
    let wait = of(select(ngap::TimeToWait::ALL));
    (causes, wait, (xnap_id(), of(xnap_id())), 0..5_u8).prop_map(
        |((cause, diagnostics), time_to_wait, (source_id, target_id), kind)| {
            let cause = Some(cause);
            match kind {
                0 => xnap::XnSetupFailure {
                    cause,
                    time_to_wait,
                    diagnostics,
                }
                .into(),
                1 => xnap::HandoverPreparationFailure {
                    source_id,
                    cause,
                    diagnostics,
                }
                .into(),
                2 => xnap::HandoverCancel {
                    source_id,
                    target_id,
                    cause,
                }
                .into(),
                3 => xnap::UeContextRelease {
                    source_id,
                    target_id: target_id.unwrap_or_default(),
                }
                .into(),
                _ => xnap::ErrorIndication {
                    source_id: Some(source_id),
                    target_id,
                    cause,
                    diagnostics,
                }
                .into(),
            }
        },
    )
}

fn xnap_added() -> impl Strategy<Value = xnap::AddedSession> {
    let parts = (
        session(),
        tunnel(),
        of(xnap_forwarding()),
        xnap_failed_flows(),
        of(protected()),
    );
    parts.prop_map(
        |(session, downlink, forwarding, failed_flows, protected)| xnap::AddedSession {
            protected,
            session,
            downlink,
            forwarding,
            failed_flows,
        },
    )
}

fn xnap_addition() -> impl Strategy<Value = xnap::Message> {
    let sessions = vec(xnap_session().prop_map(xnap::SessionToAdd), 1..8);
    let key = any::<[u8; 32]>().prop_map(ngap::KGnb::from_bytes);
    let bearers = vec(1..=32_u8, 1..=32).prop_map(xnap::Bearers);
    let phone = (xnap_id(), xnap_algorithms(), key, ngap_ambr());
    let request = (phone, sessions, nas_octets(), bearers).prop_map(
        |((first_id, algorithms, key, ambr), sessions, container, bearers)| {
            xnap::SNodeAdditionRequest {
                first_id,
                algorithms: xnap::Algorithms(algorithms),
                key,
                ambr,
                sessions,
                container: container.into(),
                bearers,
            }
            .into()
        },
    );
    let acknowledge = (
        (xnap_id(), xnap_id()),
        vec(xnap_added(), 1..8),
        of(vec(xnap_refused(), 1..=256)),
        nas_octets(),
        of(diagnostics()),
    )
        .prop_map(
            |((first_id, second_id), added, not_added, container, diagnostics)| {
                xnap::SNodeAdditionRequestAcknowledge {
                    first_id,
                    second_id,
                    added: Some(added),
                    not_added: not_added.map(xnap::NotAdded),
                    container: container.into(),
                    diagnostics,
                }
                .into()
            },
        );
    prop_oneof![request, acknowledge]
}

fn xnap_modification() -> impl Strategy<Value = xnap::Message> {
    let to_change = (
        session(),
        of(tunnel()),
        setup_request_transfer(),
        any::<bool>(),
        vec(flow(1), 0..=64),
    )
        .prop_map(
            |(session, uplink, transfer, has_flows, released)| xnap::SessionToChange {
                session,
                ambr: transfer.ambr,
                uplink,
                flows: if has_flows {
                    transfer.flows
                } else {
                    Vec::new()
                },
                released,
            },
        );
    let change = (
        of(any::<[u8; 32]>().prop_map(ngap::KGnb::from_bytes)),
        of(ngap_ambr()),
        vec(xnap_session().prop_map(xnap::SessionToAdd), 0..4),
        vec(to_change, 0..4),
        vec(xnap_refused(), 0..=256),
    )
        .prop_map(
            |(key, ambr, to_add, to_change, to_release)| xnap::PhoneChange {
                key,
                ambr,
                to_add,
                to_change,
                to_release,
            },
        );
    let ids = || (xnap_id(), xnap_id());
    let request =
        (ids(), xnap_cause(), of(change)).prop_map(|((first_id, second_id), cause, change)| {
            xnap::SNodeModificationRequest {
                first_id,
                second_id,
                cause: Some(cause),
                change,
            }
            .into()
        });
    let sessions = || vec(session(), 0..=256);
    let changed =
        (vec(xnap_added(), 0..4), sessions(), sessions()).prop_map(|(added, changed, released)| {
            xnap::Changed {
                added,
                changed,
                released,
            }
        });
    let acknowledge = (
        ids(),
        of(changed),
        of(sessions()),
        of(nas_octets()),
        of(diagnostics()),
    )
        .prop_map(
            |((first_id, second_id), changed, not_changed, container, diagnostics)| {
                xnap::SNodeModificationRequestAcknowledge {
                    first_id,
                    second_id,
                    changed,
                    not_changed: not_changed.map(xnap::NotChanged),
                    container: container.map(Into::into),
                    diagnostics,
                }
                .into()
            },
        );
    prop_oneof![request, acknowledge]
}

fn xnap_forwarded() -> impl Strategy<Value = Vec<xnap::SessionForwarding>> {
    let one = (session(), xnap_forwarding());
    let one = one.prop_map(|(session, forwarding)| xnap::SessionForwarding {
        session,
        forwarding,
    });
    vec(one, 1..8)
}

fn xnap_changed() -> impl Strategy<Value = xnap::AfterChange> {
    let one = (session(), of(xnap_forwarding()));
    let one = one.prop_map(|(session, forwarding)| xnap::ChangedSession {
        session,
        forwarding,
    });
    vec(one, 1..8).prop_map(xnap::AfterChange)
}

/// What refuses or confirms something about a phone with two gNBs.
fn xnap_answer_of_two() -> impl Strategy<Value = xnap::Message> {
    let parts = (xnap_id(), xnap_id(), of(xnap_cause()), of(diagnostics()));
    let forwarded = of(xnap_forwarded());
    (parts, forwarded, of(xnap_changed()), 0..3_u8).prop_map(
        |((first_id, second_id, cause, diagnostics), forwarded, moved, kind)| {
            if cause.is_none() {
                return match kind {
                    0 => xnap::SNodeModificationConfirm {
                        first_id,
                        second_id,
                        released: forwarded.map(xnap::AfterModification),
                        diagnostics,
                    }
                    .into(),
                    1 => xnap::SNodeReleaseConfirm {
                        first_id,
                        second_id,
                        released: forwarded.map(xnap::AfterRelease),
                        diagnostics,
                    }
                    .into(),
                    _ => xnap::SNodeChangeConfirm {
                        first_id,
                        second_id,
                        moved,
                        diagnostics,
                    }
                    .into(),
                };
            }
            match kind {
                0 => xnap::SNodeModificationRequestReject {
                    first_id,
                    second_id,
                    cause,
                    diagnostics,
                }
                .into(),
                1 => xnap::SNodeModificationRefuse {
                    first_id,
                    second_id,
                    cause,
                    diagnostics,
                }
                .into(),
                _ => xnap::SNodeChangeRefuse {
                    first_id,
                    second_id,
                    cause,
                    diagnostics,
                }
                .into(),
            }
        },
    )
}

/// What starts something about a phone with two gNBs, and is small.
fn xnap_rest_of_two() -> impl Strategy<Value = xnap::Message> {
    let ids = (xnap_id(), xnap_id(), any::<bool>());
    let target = (plmn(), gnb_id()).prop_map(|(plmn, gnb)| ngap::GlobalGnbId { plmn, gnb });
    let released = of(vec(session(), 1..=256));
    let parts = (ids, xnap_cause(), target, released, nas_octets());
    (parts, 0..8_u8).prop_map(
        |(((first_id, second_id, is_known), reason, target, released, octets), kind)| {
            let known = is_known.then_some(second_id);
            let cause = Some(reason);
            match kind {
                0 => xnap::SNodeAdditionRequestReject {
                    first_id,
                    second_id,
                    cause,
                    diagnostics: None,
                }
                .into(),
                1 => xnap::SNodeReleaseRequest {
                    first_id,
                    second_id: known,
                    cause,
                }
                .into(),
                2 => xnap::SNodeReleaseRequestAcknowledge {
                    first_id,
                    second_id: known,
                    diagnostics: None,
                }
                .into(),
                3 => xnap::SNodeReleaseRequired {
                    first_id,
                    second_id,
                    cause,
                }
                .into(),
                4 => xnap::SNodeModificationRequired {
                    first_id,
                    second_id,
                    cause,
                    released: released.map(xnap::ReleasedSessions),
                }
                .into(),
                5 => xnap::SNodeChangeRequired {
                    first_id,
                    second_id,
                    target: xnap::Sender(target),
                    cause,
                    container: octets.into(),
                }
                .into(),
                6 => xnap::ActivityNotification {
                    first_id,
                    second_id,
                    activity: Some(if is_known {
                        xnap::Activity::Inactive
                    } else {
                        xnap::Activity::Reactivated
                    }),
                }
                .into(),
                _ => xnap::SNodeReconfigurationComplete {
                    first_id,
                    second_id,
                    outcome: Some(if is_known {
                        xnap::Outcome::Rejected(reason)
                    } else {
                        xnap::Outcome::Applied(released.map(|_| octets.into()))
                    }),
                }
                .into(),
            }
        },
    )
}

fn xnap_rested() -> impl Strategy<Value = xnap::Message> {
    let identity = || (any::<u32>(), any::<u32>()).prop_map(|(a, b)| rrc::InactiveRnti::new(a, b));
    let cell = || (0..1_u64 << 36).prop_map(|cell| ngap::CellIdentity::try_from(cell).unwrap());
    let phone = (identity(), any::<u16>(), 0..=1007_u16);
    let phone = phone.prop_map(|(identity, c_rnti, pci)| xnap::RestedPhone {
        identity,
        c_rnti,
        pci,
    });
    let request =
        (xnap_id(), phone, any::<[u8; 2]>(), cell()).prop_map(|(target_id, phone, code, cell)| {
            xnap::RetrieveUeContextRequest {
                target_id,
                phone,
                code: xnap::ResumeCode(code),
                cell: xnap::AnyCell(cell),
            }
            .into()
        });
    let ids = || (xnap_id(), xnap_id());
    let response = (ids(), guami(), xnap_context(), of(diagnostics())).prop_map(
        |((target_id, source_id), guami, context, diagnostics)| {
            xnap::RetrieveUeContextResponse {
                target_id,
                source_id,
                guami,
                context: xnap::RestedContext(context),
                diagnostics,
            }
            .into()
        },
    );
    let failure =
        (xnap_id(), xnap_cause(), of(diagnostics())).prop_map(|(target_id, cause, diagnostics)| {
            xnap::RetrieveUeContextFailure {
                target_id,
                cause: Some(cause),
                diagnostics,
            }
            .into()
        });
    let address = (session(), of(xnap_forwarding()));
    let address = address.prop_map(|(session, forwarding)| xnap::AddressForSession {
        session,
        forwarding,
    });
    let addresses =
        (ids(), vec(address, 1..=256)).prop_map(|((target_id, source_id), sessions)| {
            xnap::XnUAddressIndication {
                target_id,
                source_id,
                sessions,
            }
            .into()
        });
    let area = (plmn(), vec(cell(), 1..=32));
    let page = (s_tmsi(), identity(), select(ngap::PagingDrx::ALL), area).prop_map(
        |(s_tmsi, identity, drx, (plmn, cells))| {
            xnap::RanPaging {
                index: s_tmsi.into(),
                phone: Some(xnap::CalledPhone(identity)),
                drx: Some(drx),
                area: xnap::CalledArea { plmn, cells },
            }
            .into()
        },
    );
    prop_oneof![request, response, failure, addresses, page]
}

pub(crate) fn xnap_message() -> impl Strategy<Value = xnap::Message> {
    prop_oneof![
        xnap_rested(),
        xnap_handover(),
        xnap_setup(),
        xnap_refusal(),
        xnap_addition(),
        xnap_modification(),
        xnap_answer_of_two(),
        xnap_rest_of_two()
    ]
}
