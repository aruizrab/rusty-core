//! What the UPF does with messages that our SMF would not send. The tests of the SMF
//! cover the rest, with this UPF.

use crate::bench::*;
use std::net::Ipv4Addr;

use rusty_core_codec::pfcp::{
    Addresses, ApplicationId, ApplyAction, AssociationReleaseRequest, AssociationSetupRequest,
    BarId, Body, Cause, CpFeatures, CreateBar, DestinationInterface, Direction, Dscp, FailedRuleId,
    Family, FarId, ForwardingParameters, LocalTunnel, Message, NetworkInstance, NodeId as Name,
    OuterHeaderCreation, OuterHeaderRemoval, OverloadFlags, PdnType, PdrId, PhoneAddress,
    PhoneTraffic, PredefinedRules, QerId, RemoveFar, RemovePdr, Seid, SessionDeletionRequest,
    SessionEstablishmentRequest, SessionModificationRequest, SourceInterface, Timestamp, Tunnel,
    UpFeatures, UrrId,
};
use rusty_core_codec::sbi::{OwnOverload, TELL_OTHERS};
use rusty_core_node::NodeId;
use rusty_core_types::{Qfi, Teid};
use rusty_core_upf::{End, Event};

const fn failed_pdr(id: u16) -> Why {
    (FAILURE, Some(FailedRuleId::Pdr(PdrId(id))))
}

const fn failed_far(id: u32) -> Why {
    (FAILURE, Some(FailedRuleId::Far(FarId(id))))
}

#[test]
fn nothing_works_without_an_association() {
    let mut bench = Bench::new();
    let why = (Cause::NoEstablishedPfcpAssociation, None);
    bench.refuses_to_establish(establishment(), why);
    bench.refuses_to_modify(Seid(1), modification(), why);
    let answer = bench.ask(SMF, Some(Seid(1)), SessionDeletionRequest {});
    assert!(matches!(answer, Body::SessionDeletionResponse(r) if r.cause == why.0));
    let release = AssociationReleaseRequest {
        node: Name::Name("smf.example".into()),
    };
    let answer = bench.ask(SMF, None, release);
    assert!(matches!(answer, Body::AssociationReleaseResponse(r) if r.cause == why.0));
}

/// Whoever can reach it could fill its memory otherwise.
#[test]
fn nothing_is_kept_for_strangers() {
    let mut bench = Bench::new();
    let size = |bench: &Bench| serde_json::to_string(&bench.upf).unwrap().len();
    let before = size(&bench);
    for index in 0..10 {
        bench.ask(SMF, Some(Seid(1)), SessionDeletionRequest {});
        let response = bench.ask_to_associate(NodeId::new(9, index), "stranger.example");
        assert_eq!(response.cause, Cause::RequestRejected);
    }
    assert_eq!(size(&bench), before);
}

/// Changes a request that would work.
type Alter = fn(&mut SessionEstablishmentRequest);

#[track_caller]
fn are_refused(cases: &[(Alter, Why)]) {
    let mut bench = Bench::associated();
    for (alter, why) in cases {
        bench.refuses_to_establish(with(establishment(), alter), *why);
    }
    // Nothing of them is left.
    let response = bench.establish(establishment());
    assert_eq!(response.cause, Cause::RequestAccepted);
    assert_eq!(bench.upf.sessions().count(), 1);
}

#[test]
fn rules_that_it_cannot_apply_are_refused() {
    let cases: &[(Alter, Why)] = &[
        // A rule that does not exist.
        (|r| r.pdrs[0].far = Some(FarId(2)), failed_pdr(1)),
        (|r| r.pdrs[0].qers = vec![QerId(1)], failed_pdr(1)),
        // Two rules with the same number.
        (|r| r.fars.push(far(1)), failed_far(1)),
        (|r| r.pdrs.push(pdr(1, None)), failed_pdr(1)),
        (|r| r.pdrs[0].urrs = vec![UrrId(1)], failed_pdr(1)),
        // What it does not do yet.
        (|r| r.fars[0].bar = Some(BarId(1)), failed_far(1)),
        // Packets from the phone do not wait.
        (|r| r.fars[0].action = ApplyAction::BUFF, failed_pdr(1)),
        (
            |r| r.fars[0].action = ApplyAction::BUFF | ApplyAction::BDPN,
            failed_far(1),
        ),
        (
            |r| {
                let (id, packets) = (BarId(1), Some(9));
                r.bar = Some(CreateBar { id, packets });
            },
            (FAILURE, Some(FailedRuleId::Bar(BarId(1)))),
        ),
        (
            |r| r.pdrs[0].predefined_rules = vec![PredefinedRules(b"free".into())],
            failed_pdr(1),
        ),
        (
            |r| r.pdrs[0].detection.application = Some(ApplicationId(b"video".into())),
            failed_pdr(1),
        ),
        (
            |r| r.pdrs[0].detection.source = SourceInterface::CpFunction,
            failed_pdr(1),
        ),
        (
            |r| r.pdrs[0].outer_header_removal = Some(OuterHeaderRemoval::GtpUdpIpv6),
            failed_pdr(1),
        ),
        (
            |r| {
                r.pdrs[0].detection.tunnel = Some(LocalTunnel::Choose {
                    family: Family::V6,
                    same_as: None,
                });
            },
            failed_pdr(1),
        ),
        (
            |r| {
                let detection = &mut r.pdrs[0].detection;
                detection.network = Some(NetworkInstance(b"\x08internet".into()));
                detection.phone = vec![PhoneTraffic {
                    direction: Direction::Source,
                    address: PhoneAddress::Choose(Family::V4),
                }];
            },
            failed_pdr(1),
        ),
        // To where it cannot send.
        (
            |r| r.fars[0].forwarding = Some(forwarding(DestinationInterface::CpFunction)),
            failed_far(1),
        ),
        // The UPF chooses the tunnels.
        (
            |r| r.pdrs[0].detection.tunnel = Some(given(7, N3)),
            (
                Cause::InvalidFTeidAllocationOption,
                Some(FailedRuleId::Pdr(PdrId(1))),
            ),
        ),
        (
            |r| r.pdn_type = Some(PdnType::Ipv6),
            (Cause::ServiceNotSupported, None),
        ),
    ];
    are_refused(cases);
}

/// Makes the rule one for packets from the data network, with addresses of the phone.
fn from_network(request: &mut SessionEstablishmentRequest, phones: &[Direction]) {
    let detection = &mut request.pdrs[0].detection;
    detection.source = SourceInterface::Core;
    detection.tunnel = None;
    let phone = |&direction| PhoneTraffic {
        direction,
        address: PhoneAddress::Given(Addresses::V4(Ipv4Addr::new(10, 45, 0, 2))),
    };
    detection.phone = phones.iter().map(phone).collect();
}

/// No packet could be forwarded as such rules want.
#[test]
fn rules_for_impossible_ways_are_refused() {
    let cases: &[(Alter, Why)] = &[
        // A packet filter that it cannot apply.
        (
            |r| r.pdrs[0].detection.filters = vec![filter("permit out udp from any to assigned")],
            failed_pdr(1),
        ),
        // From another UPF back to one or to the data network, and with the header of the tunnel.
        (
            |r| {
                r.pdrs[0].detection.source = SourceInterface::Core;
                r.fars[0].action = ApplyAction::FORW;
                r.fars[0].forwarding = Some(with(forwarding(DestinationInterface::Core), |f| {
                    f.outer_header = Some(to_gnb(9));
                }));
            },
            failed_pdr(1),
        ),
        (
            |r| {
                r.pdrs[0].detection.source = SourceInterface::Core;
                r.pdrs[0].outer_header_removal = None;
                r.fars[0].action = ApplyAction::FORW;
                r.fars[0].forwarding = Some(with(forwarding(DestinationInterface::Access), |f| {
                    f.outer_header = Some(to_gnb(9));
                }));
            },
            failed_pdr(1),
        ),
        // To the phone without a tunnel.
        (
            |r| {
                r.fars[0].action = ApplyAction::FORW;
                r.fars[0].forwarding = Some(forwarding(DestinationInterface::Access));
            },
            failed_far(1),
        ),
        // To the data network with a marking, which only the header of a tunnel can have.
        (
            |r| {
                r.fars[0].action = ApplyAction::FORW;
                r.fars[0].forwarding = Some(with(forwarding(DestinationInterface::Core), |f| {
                    f.transport_level_marking = Some(Dscp(46));
                }));
            },
            failed_far(1),
        ),
        // From one gNB to another, but only some packets.
        (
            |r| {
                r.pdrs[0].detection.flows = vec![Qfi::new(9).unwrap()];
                r.fars[0].action = ApplyAction::FORW;
                r.fars[0].forwarding = Some(with(forwarding(DestinationInterface::Access), |f| {
                    f.outer_header = Some(to_gnb(9));
                }));
            },
            failed_pdr(1),
        ),
        // On to the data network with the header of the tunnel, and back to it.
        (
            |r| {
                r.fars[0].action = ApplyAction::FORW;
                r.fars[0].forwarding = Some(forwarding(DestinationInterface::Core));
                r.pdrs[0].outer_header_removal = None;
            },
            failed_pdr(1),
        ),
        (
            |r| {
                r.fars[0].action = ApplyAction::FORW;
                r.fars[0].forwarding = Some(forwarding(DestinationInterface::Core));
                from_network(r, &[Direction::Destination]);
            },
            failed_pdr(1),
        ),
        // From the data network without the address of a phone, with one that only the
        // sender could have, and in a flow. From the phone without any tunnel.
        (|r| from_network(r, &[]), failed_pdr(1)),
        (|r| from_network(r, &[Direction::Source]), failed_pdr(1)),
        (
            |r| {
                from_network(r, &[Direction::Destination]);
                r.pdrs[0].detection.flows = vec![Qfi::new(9).unwrap()];
            },
            failed_pdr(1),
        ),
        (|r| r.pdrs[0].detection.tunnel = None, failed_pdr(1)),
    ];
    are_refused(cases);
}

#[test]
fn rules_of_one_request_can_share_a_tunnel() {
    let mut bench = Bench::associated();
    let response = bench.establish(with(establishment(), |r| {
        r.pdrs = vec![
            pdr(1, Some(choose(Some(5)))),
            pdr(2, Some(choose(Some(5)))),
            pdr(3, Some(choose(Some(6)))),
            pdr(4, Some(choose(None))),
            pdr(5, Some(choose(None))),
        ];
    }));
    let id = response.up_seid.unwrap().seid;
    let tunnels: Vec<_> = response
        .created_pdrs
        .iter()
        .map(|c| c.tunnel.unwrap())
        .collect();
    let shared = tunnels[0];
    assert_eq!(shared, tunnels[1]);
    let different: rusty_core_types::collections::BTreeSet<_> =
        tunnels.iter().map(|t| t.teid).collect();
    assert_eq!((tunnels.len(), different.len()), (5, 4));
    for tunnel in tunnels {
        assert_eq!(tunnel.addresses, Addresses::V4(N3));
        assert_eq!(bench.upf.session_of_tunnel(tunnel.teid), Some(id));
    }

    // A tunnel stays as long as one rule needs it.
    let remove = |id| {
        with(modification(), |r| {
            r.remove_pdrs = vec![RemovePdr { id: PdrId(id) }];
        })
    };
    bench.modify(id, remove(1));
    assert_eq!(bench.upf.session_of_tunnel(shared.teid), Some(id));
    bench.modify(id, remove(2));
    assert_eq!(bench.upf.session_of_tunnel(shared.teid), None);
}

#[test]
fn an_update_changes_only_what_it_names() {
    let mut bench = Bench::associated();
    // One forwarding rule is on the way to a gNB, which no uplink rule may use.
    let response = bench.establish(with(establishment(), |r| r.fars.push(far(2))));
    let id = response.up_seid.unwrap().seid;
    let tunnel = response.created_pdrs[0].tunnel.unwrap();

    let gnb = OuterHeaderCreation(Tunnel {
        teid: Teid(9),
        addresses: Addresses::V4(ELSEWHERE),
    });
    let network = NetworkInstance(b"\x08internet".into());
    let request = with(modification(), |r| {
        let mut new = new_forwarding();
        new.outer_header = Some(gnb);
        r.update_fars = vec![update_far(2, Some(new))];
        r.update_pdrs = vec![with(update_pdr(1), |pdr| pdr.precedence = Some(7))];
    });
    assert_eq!(bench.modify(id, request).cause, Cause::RequestAccepted);
    let request = with(modification(), |r| {
        let mut new = new_forwarding();
        new.destination = None;
        new.network = Some(network.clone());
        r.update_fars = vec![update_far(2, Some(new))];
        // The tunnel that it chose may be named again.
        let mut detection = pdr(1, Some(LocalTunnel::Given(tunnel))).detection;
        detection.network = Some(network.clone());
        r.update_pdrs = vec![with(update_pdr(1), |pdr| pdr.detection = Some(detection))];
    });
    assert_eq!(bench.modify(id, request).cause, Cause::RequestAccepted);

    let (_, session) = bench.upf.sessions().next().unwrap();
    let mut expected_pdr = pdr(1, Some(LocalTunnel::Given(tunnel)));
    expected_pdr.precedence = 7;
    expected_pdr.detection.network = Some(network.clone());
    assert_eq!(session.rules().pdrs[&PdrId(1)], expected_pdr);
    let mut expected_far = far(2);
    expected_far.action = ApplyAction::FORW;
    expected_far.forwarding = Some(ForwardingParameters {
        destination: DestinationInterface::Access,
        network: Some(network),
        outer_header: Some(gnb),
        transport_level_marking: None,
    });
    assert_eq!(session.rules().fars[&FarId(2)], expected_far);
    assert_eq!(bench.upf.session_of_tunnel(tunnel.teid), Some(id));
}

#[test]
fn a_change_that_fails_changes_nothing() {
    type Alter = fn(&mut SessionModificationRequest);
    let wrong_tunnel = (
        Cause::InvalidFTeidAllocationOption,
        Some(FailedRuleId::Pdr(PdrId(1))),
    );
    let cases: &[(Alter, Why)] = &[
        // Rules that do not exist.
        (
            |r| r.remove_fars = vec![RemoveFar { id: FarId(2) }],
            failed_far(2),
        ),
        (
            |r| r.remove_pdrs = vec![RemovePdr { id: PdrId(2) }],
            failed_pdr(2),
        ),
        (|r| r.update_fars = vec![update_far(2, None)], failed_far(2)),
        (|r| r.update_pdrs = vec![update_pdr(2)], failed_pdr(2)),
        // Rules that exist already.
        (|r| r.create_fars = vec![far(1)], failed_far(1)),
        (|r| r.create_pdrs = vec![pdr(1, None)], failed_pdr(1)),
        // Forwarding without a destination.
        (|r| r.update_fars = vec![update_far(1, None)], failed_far(1)),
        (
            |r| {
                let mut new = new_forwarding();
                new.destination = None;
                r.update_fars = vec![update_far(1, Some(new))];
            },
            failed_far(1),
        ),
        // The answer cannot name the tunnel that an update gets.
        (
            |r| {
                let detection = pdr(1, Some(choose(None))).detection;
                r.update_pdrs = vec![with(update_pdr(1), |pdr| pdr.detection = Some(detection))];
            },
            failed_pdr(1),
        ),
        (
            |r| {
                let detection = pdr(1, Some(given(7, N3))).detection;
                r.update_pdrs = vec![with(update_pdr(1), |pdr| pdr.detection = Some(detection))];
            },
            wrong_tunnel,
        ),
    ];
    let mut bench = Bench::associated();
    let id = bench.establish(establishment()).up_seid.unwrap().seid;
    for (alter, why) in cases {
        // This part would work.
        let request = with(modification(), |r| r.create_fars = vec![far(9)]);
        let request = with(request, |r| {
            alter(r);
            if r.create_fars[0].id != FarId(9) {
                r.create_fars.insert(0, far(9));
            }
        });
        bench.refuses_to_modify(id, request, *why);
    }
}

/// Such rules leave open what happens to their packets, which the documentation of
/// `Rules` says.
#[test]
fn a_removed_rule_is_forgotten_by_the_others() {
    let mut bench = Bench::associated();
    let id = bench.establish(establishment()).up_seid.unwrap().seid;
    let request = with(modification(), |r| {
        r.remove_fars = vec![RemoveFar { id: FarId(1) }];
    });
    assert_eq!(bench.modify(id, request).cause, Cause::RequestAccepted);
    let (_, session) = bench.upf.sessions().next().unwrap();
    assert_eq!(session.rules().pdrs[&PdrId(1)].far, None);
}

#[test]
fn an_smf_only_reaches_its_own_sessions() {
    let mut bench = Bench::associated();
    let id = bench.establish(establishment()).up_seid.unwrap().seid;
    bench.associate(OTHER_SMF, "other.example");
    let answer = bench.ask(OTHER_SMF, Some(id), SessionDeletionRequest {});
    let unknown = Cause::SessionContextNotFound;
    assert!(matches!(answer, Body::SessionDeletionResponse(r) if r.cause == unknown));
    assert_eq!(bench.upf.sessions().count(), 1);

    // The end of the other association does not touch it either.
    let release = AssociationReleaseRequest {
        node: Name::Name("other.example".into()),
    };
    bench.ask(OTHER_SMF, None, release);
    assert_eq!(bench.upf.sessions().count(), 1);
}

/// The name identifies an SMF, not the address (TS 29.244 §6.2.6.2.2).
#[test]
fn an_smf_that_moved_replaces_itself() {
    let mut bench = Bench::associated();
    bench.establish(establishment());
    bench.associate(OTHER_SMF, "smf.example");
    let ended = Event::AssociationEnded {
        smf: SMF,
        reason: End::Replaced,
        sessions: 1,
    };
    assert_eq!(bench.events, [ended, Event::Associated(OTHER_SMF)]);
    assert_eq!(bench.upf.sessions().count(), 0);
}

/// Puts an element that nobody knows into the message, at the end of the message or of
/// its first element, which is a group.
fn with_unknown_element(mut octets: Vec<u8>, in_group: bool) -> Vec<u8> {
    let unknown = [0x7F, 0xFF, 0, 1, 0];
    let grow = |octets: &mut Vec<u8>, at: usize| {
        let old = u16::from_be_bytes([octets[at], octets[at + 1]]);
        let new = old + u16::try_from(unknown.len()).unwrap();
        octets[at..at + 2].copy_from_slice(&new.to_be_bytes());
        usize::from(old)
    };
    grow(&mut octets, 2);
    // The header of a message about a session has 16 octets.
    let mut end = octets.len();
    if in_group {
        end = 16 + 4 + grow(&mut octets, 16 + 2);
    }
    octets.splice(end..end, unknown);
    octets
}

/// An unknown element in a rule could be a condition, so the rule would mean something
/// else without it.
#[test]
fn unknown_elements_only_matter_inside_rules() {
    let mut bench = Bench::associated();
    let id = bench.establish(establishment()).up_seid.unwrap().seid;
    for (in_group, cause) in [
        (false, Cause::RequestAccepted),
        (true, Cause::ServiceNotSupported),
    ] {
        let request = with(modification(), |r| {
            r.update_pdrs = vec![with(update_pdr(1), |pdr| pdr.precedence = Some(3))];
        });
        let octets = bench.encoded(Some(id), request);
        let octets = with_unknown_element(octets, in_group);
        let received = Message::decode(&octets).unwrap();
        assert_eq!(received.ignored.len(), 1);
        let answer = bench.octets(SMF, octets).unwrap();
        assert_eq!(answer.header.session, Some(REMOTE));
        let Body::SessionModificationResponse(response) = answer.body else {
            panic!("{answer:?}");
        };
        assert_eq!(response.cause, cause);
    }
}

/// A rule without content counts as absent, but the SMF wanted something.
#[test]
fn an_empty_rule_is_refused() {
    let mut bench = Bench::associated();
    let id = bench.establish(establishment()).up_seid.unwrap().seid;
    for element in [10, 15] {
        let mut octets = bench.encoded(Some(id), modification());
        octets.extend([0, element, 0, 0]);
        octets[3] += 4;
        let answer = bench.octets(SMF, octets).unwrap();
        let Body::SessionModificationResponse(response) = answer.body else {
            panic!("{answer:?}");
        };
        assert_eq!(response.cause, Cause::ServiceNotSupported);
    }
}

#[test]
fn what_it_cannot_read_is_answered_with_the_name_of_the_session() {
    let mut bench = Bench::associated();
    let id = bench.establish(establishment()).up_seid.unwrap().seid;
    let request = with(modification(), |r| {
        r.remove_fars = vec![RemoveFar { id: FarId(1) }];
    });
    for (named, expected) in [(id, REMOTE), (Seid(5), Seid(0))] {
        let mut octets = bench.encoded(Some(named), request.clone());
        // The number of the rule is cut off after its type.
        octets.truncate(16 + 4 + 2);
        octets[2..4].copy_from_slice(&18_u16.to_be_bytes());
        octets[18..20].copy_from_slice(&2_u16.to_be_bytes());
        let answer = bench.octets(SMF, octets).unwrap();
        assert_eq!(answer.header.session, Some(expected));
        assert!(
            matches!(bench.events[..], [Event::Unreadable(_)]),
            "{:?}",
            bench.events
        );
        let Body::SessionModificationResponse(response) = answer.body else {
            panic!("{answer:?}");
        };
        assert!(!response.cause.is_accepted());
    }
    let (_, session) = bench.upf.sessions().next().unwrap();
    assert_eq!(session.rules().fars.len(), 1);
}

/// TS 29.244 §6.2.4. Only an SMF that says that it uses it is told.
#[test]
fn tells_how_much_it_has_to_do() {
    for cp_features in [CpFeatures::default(), CpFeatures::OVRL] {
        let mut bench = Bench::new();
        let request = AssociationSetupRequest {
            node: Name::Name("smf".into()),
            started: Timestamp(1),
            up_features: UpFeatures::default(),
            cp_features,
        };
        bench.ask(SMF, None, request);
        *bench.upf.overload() = OwnOverload::new(Some(TELL_OTHERS));
        assert_eq!(bench.establish(establishment()).overload, None);
        let now = bench.now;
        bench.upf.overload().set(true, now);
        let told = bench.establish(establishment()).overload;
        let told = told.map(|told| (told.reduction, told.flags));
        let expected = Some((50, OverloadFlags::AOCI));
        assert_eq!(told, expected.filter(|_| cp_features == CpFeatures::OVRL));
    }
}
