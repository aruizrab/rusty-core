//! What the UPF does with messages that our SMF would not send. The tests of the SMF
//! cover the rest, with this UPF.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{net::Ipv4Addr, time::Duration};

use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_codec::pfcp::{
    Addresses, ApplicationId, ApplyAction, AssociationReleaseRequest, AssociationSetupRequest,
    AssociationSetupResponse, BarId, Body, Cause, CpFeatures, CreateFar, CreatePdr,
    DestinationInterface, Direction, FSeid, FailedRuleId, Family, FarId, ForwardingParameters,
    LocalTunnel, Message, ModificationFlags, NetworkInstance, NodeId as Name, OuterHeaderCreation,
    OuterHeaderRemoval, Pdi, PdnType, PdrId, PhoneAddress, PhoneTraffic, PredefinedRules, QerId,
    RemoveFar, RemovePdr, Seid, SessionDeletionRequest, SessionEstablishmentRequest,
    SessionEstablishmentResponse, SessionModificationRequest, SessionModificationResponse,
    SourceInterface, Timestamp, Tunnel, UpFeatures, UpdateFar, UpdateForwardingParameters,
    UpdatePdr, UrrId, delivery::Datagram,
};
use rusty_core_node::{Ctx, Effect, EventId, Input, Node, NodeId, Time};
use rusty_core_types::Teid;
use rusty_core_upf::{Config, End, Event, Message as Packet, Timer, Upf};

const UPF: NodeId = NodeId::new(2, 0);
const SMF: NodeId = NodeId::new(1, 0);
const OTHER_SMF: NodeId = NodeId::new(1, 1);
const N3: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 5);
const ELSEWHERE: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 9);
/// The name that the SMF gives its session.
const REMOTE: Seid = Seid(0xA0);
const FAILURE: Cause = Cause::RuleCreationModificationFailure;

struct Bench {
    upf: Upf,
    random: ChaCha8Rng,
    next_id: EventId,
    sequence: u32,
    events: Vec<Event>,
}

impl Bench {
    /// A UPF without associations.
    fn new() -> Self {
        let mut bench = Self {
            upf: Upf::new(Config {
                name: Name::Name("upf.example".into()),
                n4_address: Ipv4Addr::new(192, 0, 2, 4),
                n3_address: N3,
                smfs: [SMF, OTHER_SMF].into(),
                epoch: Timestamp::from_unix(1_800_000_000),
            }),
            random: ChaCha8Rng::seed_from_u64(1),
            next_id: EventId::default(),
            sequence: 0,
            events: Vec::new(),
        };
        assert_eq!(bench.input(Input::Start), []);
        bench
    }

    /// A UPF with an association.
    fn associated() -> Self {
        let mut bench = Self::new();
        bench.associate(SMF, "smf.example");
        bench
    }

    fn associate(&mut self, smf: NodeId, name: &str) {
        let response = self.ask_to_associate(smf, name);
        assert_eq!(response.cause, Cause::RequestAccepted);
        assert_eq!(response.up_features, UpFeatures::FTUP);
    }

    fn ask_to_associate(&mut self, smf: NodeId, name: &str) -> AssociationSetupResponse {
        let request = AssociationSetupRequest {
            node: Name::Name(name.into()),
            started: Timestamp(1),
            up_features: UpFeatures::default(),
            cp_features: CpFeatures::default(),
        };
        match self.ask(smf, None, request) {
            Body::AssociationSetupResponse(response) => *response,
            other => panic!("{other:?}"),
        }
    }

    /// Returns what it sent.
    fn input(&mut self, input: Input<Packet, Timer>) -> Vec<(NodeId, Vec<u8>)> {
        let mut effects = Vec::new();
        let (random, next_id) = (&mut self.random, &mut self.next_id);
        let now = Time::ZERO.after(Duration::from_secs(1));
        let mut ctx = Ctx::new(now, UPF, random, next_id, &mut effects, true);
        self.upf.handle(input, &mut ctx);
        let saved = serde_json::to_string(&self.upf).unwrap();
        assert_eq!(serde_json::from_str::<Upf>(&saved).unwrap(), self.upf);
        self.events.clear();
        let mut sent = Vec::new();
        for effect in effects {
            match effect {
                Effect::Send { to, message, .. } => {
                    let Packet::N4(datagram) = message;
                    sent.push((to, datagram.0));
                }
                Effect::Emit { event, .. } => self.events.push(event),
                Effect::SetTimer { .. } | Effect::CancelTimer { .. } => {}
            }
        }
        sent
    }

    /// The octets arrive, and at most one answer comes back.
    fn octets(&mut self, from: NodeId, octets: Vec<u8>) -> Option<Message> {
        let message = Packet::N4(Datagram(octets));
        let sent = self.input(Input::Message { from, message });
        let decoded = sent.into_iter().map(|(to, octets)| {
            assert_eq!(to, from);
            Message::decode(&octets).unwrap().message
        });
        // A heartbeat follows the answer to a setup.
        let mut answers = decoded.filter(|m| !matches!(m.body, Body::HeartbeatRequest(_)));
        let answer = answers.next();
        assert_eq!(answers.next(), None);
        answer
    }

    fn encoded(&mut self, session: Option<Seid>, body: impl Into<Body>) -> Vec<u8> {
        self.sequence += 1;
        let message = match session {
            Some(session) => Message::session(session, self.sequence, body),
            None => Message::node(self.sequence, body),
        };
        message.encode().unwrap()
    }

    /// Sends a request and returns the answer.
    fn ask(&mut self, from: NodeId, session: Option<Seid>, body: impl Into<Body>) -> Body {
        let octets = self.encoded(session, body);
        let answer = self.octets(from, octets).unwrap();
        assert_eq!(answer.header.sequence, self.sequence);
        if let Some(named) = answer.header.session {
            // The name that the SMF gave, or none if there is no such session.
            assert!([REMOTE, Seid(0)].contains(&named));
        }
        answer.body
    }

    fn establish(&mut self, request: SessionEstablishmentRequest) -> SessionEstablishmentResponse {
        match self.ask(SMF, Some(Seid(0)), request) {
            Body::SessionEstablishmentResponse(response) => *response,
            other => panic!("{other:?}"),
        }
    }

    fn modify(
        &mut self,
        id: Seid,
        request: SessionModificationRequest,
    ) -> SessionModificationResponse {
        match self.ask(SMF, Some(id), request) {
            Body::SessionModificationResponse(response) => *response,
            other => panic!("{other:?}"),
        }
    }

    /// The request is refused and changes nothing.
    #[track_caller]
    fn refuses_to_establish(&mut self, request: SessionEstablishmentRequest, why: Why) {
        let before: Vec<_> = self.upf.sessions().map(|(id, _)| id).collect();
        let response = self.establish(request);
        assert_eq!((response.cause, response.failed_rule), why);
        assert_eq!(response.up_seid, None);
        assert_eq!(response.created_pdrs, []);
        let (cause, rule) = why;
        assert_eq!(self.events, [Event::Refused { cause, rule }]);
        assert!(self.upf.sessions().map(|(id, _)| id).eq(before));
    }

    #[track_caller]
    fn refuses_to_modify(&mut self, id: Seid, request: SessionModificationRequest, why: Why) {
        let before = self.upf.clone();
        let response = self.modify(id, request);
        assert_eq!((response.cause, response.failed_rule), why);
        assert!(self.upf.sessions().eq(before.sessions()));
    }
}

type Why = (Cause, Option<FailedRuleId>);

fn pdr(id: u16, tunnel: Option<LocalTunnel>) -> CreatePdr {
    CreatePdr {
        id: PdrId(id),
        precedence: 100,
        detection: Pdi {
            source: SourceInterface::Access,
            tunnel,
            network: None,
            phone: Vec::new(),
            filters: Vec::new(),
            application: None,
            flows: Vec::new(),
        },
        outer_header_removal: Some(OuterHeaderRemoval::GtpUdpIpv4),
        far: Some(FarId(1)),
        urrs: Vec::new(),
        qers: Vec::new(),
        predefined_rules: Vec::new(),
    }
}

fn far(id: u32) -> CreateFar {
    CreateFar {
        id: FarId(id),
        action: ApplyAction::DROP,
        forwarding: None,
        bar: None,
    }
}

fn forwarding(destination: DestinationInterface) -> ForwardingParameters {
    ForwardingParameters {
        destination,
        network: None,
        outer_header: None,
        transport_level_marking: None,
    }
}

const fn choose(same_as: Option<u8>) -> LocalTunnel {
    let family = Family::V4;
    LocalTunnel::Choose { family, same_as }
}

const fn given(teid: u32, address: Ipv4Addr) -> LocalTunnel {
    LocalTunnel::Given(Tunnel {
        teid: Teid(teid),
        addresses: Addresses::V4(address),
    })
}

fn establishment() -> SessionEstablishmentRequest {
    SessionEstablishmentRequest {
        node: Name::Name("smf.example".into()),
        cp_seid: FSeid {
            seid: REMOTE,
            addresses: Addresses::V4(Ipv4Addr::new(192, 0, 2, 3)),
        },
        pdrs: vec![pdr(1, Some(choose(None)))],
        fars: vec![far(1)],
        urrs: Vec::new(),
        qers: Vec::new(),
        bar: None,
        pdn_type: Some(PdnType::Ipv4),
        inactivity_timer: None,
    }
}

fn modification() -> SessionModificationRequest {
    SessionModificationRequest {
        cp_seid: None,
        remove_pdrs: Vec::new(),
        remove_fars: Vec::new(),
        remove_urrs: Vec::new(),
        remove_qers: Vec::new(),
        remove_bar: None,
        create_pdrs: Vec::new(),
        create_fars: Vec::new(),
        create_urrs: Vec::new(),
        create_qers: Vec::new(),
        create_bar: None,
        update_pdrs: Vec::new(),
        update_fars: Vec::new(),
        update_urrs: Vec::new(),
        update_qers: Vec::new(),
        update_bar: None,
        flags: ModificationFlags::default(),
        query_urrs: Vec::new(),
        inactivity_timer: None,
        query: None,
    }
}

fn update_pdr(id: u16) -> UpdatePdr {
    UpdatePdr {
        id: PdrId(id),
        outer_header_removal: None,
        precedence: None,
        detection: None,
        far: None,
        urrs: Vec::new(),
        qers: Vec::new(),
        activate: Vec::new(),
        deactivate: Vec::new(),
    }
}

fn update_far(id: u32, forwarding: Option<UpdateForwardingParameters>) -> UpdateFar {
    UpdateFar {
        id: FarId(id),
        action: Some(ApplyAction::FORW),
        forwarding,
        bar: None,
    }
}

fn new_forwarding() -> UpdateForwardingParameters {
    UpdateForwardingParameters {
        destination: Some(DestinationInterface::Access),
        network: None,
        outer_header: None,
        transport_level_marking: None,
        flags: ModificationFlags::default(),
    }
}

/// Changes something in a request that would work.
fn with<T>(mut request: T, change: impl FnOnce(&mut T)) -> T {
    change(&mut request);
    request
}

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

#[test]
fn rules_that_it_cannot_apply_are_refused() {
    type Alter = fn(&mut SessionEstablishmentRequest);
    let cases: &[(Alter, Why)] = &[
        // A rule that does not exist.
        (|r| r.pdrs[0].far = Some(FarId(2)), failed_pdr(1)),
        (|r| r.pdrs[0].qers = vec![QerId(1)], failed_pdr(1)),
        // Two rules with the same number.
        (|r| r.fars.push(far(1)), failed_far(1)),
        (|r| r.pdrs.push(pdr(1, None)), failed_pdr(1)),
        // What it does not do yet.
        (|r| r.pdrs[0].urrs = vec![UrrId(1)], failed_pdr(1)),
        (|r| r.fars[0].bar = Some(BarId(1)), failed_far(1)),
        (|r| r.fars[0].action = ApplyAction::BUFF, failed_far(1)),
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
        (
            |r| r.inactivity_timer = Some(60),
            (Cause::ServiceNotSupported, None),
        ),
    ];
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
    let different: std::collections::BTreeSet<_> = tunnels.iter().map(|t| t.teid).collect();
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
    let response = bench.establish(establishment());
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
        r.update_fars = vec![update_far(1, Some(new))];
        r.update_pdrs = vec![with(update_pdr(1), |pdr| pdr.precedence = Some(7))];
    });
    assert_eq!(bench.modify(id, request).cause, Cause::RequestAccepted);
    let request = with(modification(), |r| {
        let mut new = new_forwarding();
        new.destination = None;
        new.network = Some(network.clone());
        r.update_fars = vec![update_far(1, Some(new))];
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
    let mut expected_far = far(1);
    expected_far.action = ApplyAction::FORW;
    expected_far.forwarding = Some(ForwardingParameters {
        destination: DestinationInterface::Access,
        network: Some(network),
        outer_header: Some(gnb),
        transport_level_marking: None,
    });
    assert_eq!(session.rules().fars[&FarId(1)], expected_far);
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
        // Forwarding without a destination, and an end marker.
        (|r| r.update_fars = vec![update_far(1, None)], failed_far(1)),
        (
            |r| {
                let mut new = new_forwarding();
                new.destination = None;
                r.update_fars = vec![update_far(1, Some(new))];
            },
            failed_far(1),
        ),
        (
            |r| {
                let mut new = new_forwarding();
                new.flags = ModificationFlags::SNDEM;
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
        (
            |r| r.inactivity_timer = Some(60),
            (Cause::ServiceNotSupported, None),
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
