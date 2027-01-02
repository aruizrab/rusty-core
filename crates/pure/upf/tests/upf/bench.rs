//! A UPF without a network, and requests that would work.

use std::{net::Ipv4Addr, time::Duration};

use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_codec::pfcp::{
    Addresses, ApplyAction, AssociationSetupRequest, AssociationSetupResponse, Body, Cause,
    CpFeatures, CreateFar, CreatePdr, DestinationInterface, FSeid, FailedRuleId, Family, FarId,
    ForwardingParameters, LocalTunnel, Message, ModificationFlags, NetworkInstance, NodeId as Name,
    OuterHeaderCreation, OuterHeaderRemoval, Pdi, PdnType, PdrId, SdfFilter, Seid,
    SessionEstablishmentRequest, SessionEstablishmentResponse, SessionModificationRequest,
    SessionModificationResponse, SourceInterface, Timestamp, Tunnel, UpFeatures, UpdateFar,
    UpdateForwardingParameters, UpdatePdr, delivery::Datagram,
};
use rusty_core_node::{Ctx, Effect, EventId, Input, Node, NodeId, Time, TimerId};
use rusty_core_types::Teid;
use rusty_core_upf::{Config, DataNetwork, Event, Gnbs, Message as Packet, Timer, Upf};

pub(crate) const UPF: NodeId = NodeId::new(2, 0);
pub(crate) const SMF: NodeId = NodeId::new(1, 0);
pub(crate) const OTHER_SMF: NodeId = NodeId::new(1, 1);
pub(crate) const GNB: NodeId = NodeId::new(3, 0);
pub(crate) const GNB_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
/// A data network.
pub(crate) const INTERNET: NodeId = NodeId::new(4, 0);
/// How long the UPF does not report unknown tunnels.
pub(crate) const SILENCE: Duration = Duration::from_secs(30);
/// The address of the UPF.
pub(crate) const N3: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 5);
pub(crate) const ELSEWHERE: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 9);
/// The name that the SMF gives its session.
pub(crate) const REMOTE: Seid = Seid(0xA0);
pub(crate) const FAILURE: Cause = Cause::RuleCreationModificationFailure;

pub(crate) struct Bench {
    pub(crate) upf: Upf,
    pub(crate) now: Time,
    random: ChaCha8Rng,
    next_id: EventId,
    sequence: u32,
    pub(crate) events: Vec<Event>,
    /// The timers that it set with the last input.
    pub(crate) timers: Vec<Timer>,
    /// All timers that run.
    pub(crate) running: Vec<(TimerId, Timer)>,
    /// What it sent to other UPFs with its last answer to an SMF.
    pub(crate) questions: Vec<(NodeId, Packet)>,
    /// Whether it saves and reads the UPF after each input. That takes long if much waits.
    pub(crate) saves: bool,
}

impl Bench {
    /// A UPF without associations.
    pub(crate) fn new() -> Self {
        Self::with(|_| {})
    }

    /// The same with another configuration.
    pub(crate) fn with(change: impl FnOnce(&mut Config)) -> Self {
        let mut config = Config {
            name: Name::Name("upf.example".into()),
            n4_address: Ipv4Addr::new(192, 0, 2, 4),
            n3_address: N3,
            smfs: [SMF, OTHER_SMF].into(),
            gnbs: Gnbs::Listed([(GNB_ADDRESS, GNB)].into()),
            upfs: rusty_core_types::collections::BTreeMap::new(),
            checks_senders: false,
            enforces_rates: false,
            data_networks: [(
                INTERNET,
                DataNetwork::whole(NetworkInstance(b"internet".into())),
            )]
            .into(),
            silence_after_start: SILENCE,
            epoch: Timestamp::from_unix(1_800_000_000),
        };
        change(&mut config);
        let mut bench = Self {
            upf: Upf::new(config),
            now: Time::ZERO.after(Duration::from_secs(1)),
            random: ChaCha8Rng::seed_from_u64(1),
            next_id: EventId::default(),
            sequence: 0,
            events: Vec::new(),
            timers: Vec::new(),
            running: Vec::new(),
            questions: Vec::new(),
            saves: true,
        };
        assert_eq!(bench.input(Input::Start), []);
        bench
    }

    /// A UPF with an association.
    pub(crate) fn associated() -> Self {
        Self::associated_with(|_| {})
    }

    /// The same with another configuration.
    pub(crate) fn associated_with(change: impl FnOnce(&mut Config)) -> Self {
        let mut bench = Self::with(change);
        bench.associate(SMF, "smf.example");
        bench
    }

    pub(crate) fn associate(&mut self, smf: NodeId, name: &str) {
        let response = self.ask_to_associate(smf, name);
        assert_eq!(response.cause, Cause::RequestAccepted);
        assert_eq!(
            response.up_features,
            UpFeatures::FTUP | UpFeatures::EMPU | UpFeatures::MNOP
        );
    }

    pub(crate) fn ask_to_associate(&mut self, smf: NodeId, name: &str) -> AssociationSetupResponse {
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
    pub(crate) fn input(&mut self, input: Input<Packet, Timer>) -> Vec<(NodeId, Packet)> {
        let mut effects = Vec::new();
        let (random, next_id) = (&mut self.random, &mut self.next_id);
        let mut ctx = Ctx::new(self.now, UPF, random, next_id, &mut effects, true);
        self.upf.handle(input, &mut ctx);
        if self.saves {
            let saved = serde_json::to_string(&self.upf).unwrap();
            assert_eq!(serde_json::from_str::<Upf>(&saved).unwrap(), self.upf);
        }
        self.events.clear();
        self.timers.clear();
        let mut sent = Vec::new();
        for effect in effects {
            match effect {
                Effect::Send { to, message, .. } => sent.push((to, message)),
                Effect::Emit { event, .. } => self.events.push(event),
                Effect::SetTimer { id, timer, .. } => {
                    self.timers.push(timer);
                    self.running.push((id, timer));
                }
                Effect::CancelTimer { timer, .. } => self.running.retain(|(id, _)| *id != timer),
            }
        }
        sent
    }

    /// The octets arrive, and at most one answer comes back.
    pub(crate) fn octets(&mut self, from: NodeId, octets: Vec<u8>) -> Option<Message> {
        let message = Packet::N4(Datagram(octets));
        let sent = self.input(Input::Message { from, message });
        let (questions, sent) = sent
            .into_iter()
            .partition(|(_, sent)| matches!(sent, Packet::N9(_)));
        self.questions = questions;
        let sent: Vec<_> = sent;
        let decoded = sent.into_iter().map(|(to, sent)| {
            assert_eq!(to, from);
            let Packet::N4(datagram) = sent else {
                panic!("{sent:?}");
            };
            Message::decode(&datagram.0).unwrap().message
        });
        // A heartbeat follows the answer to a setup.
        let mut answers = decoded.filter(|m| !matches!(m.body, Body::HeartbeatRequest(_)));
        let answer = answers.next();
        assert_eq!(answers.next(), None);
        answer
    }

    pub(crate) fn encoded(&mut self, session: Option<Seid>, body: impl Into<Body>) -> Vec<u8> {
        self.sequence += 1;
        let message = match session {
            Some(session) => Message::session(session, self.sequence, body),
            None => Message::node(self.sequence, body),
        };
        message.encode().unwrap()
    }

    /// Sends a request and returns the answer.
    pub(crate) fn ask(
        &mut self,
        from: NodeId,
        session: Option<Seid>,
        body: impl Into<Body>,
    ) -> Body {
        let octets = self.encoded(session, body);
        let answer = self.octets(from, octets).unwrap();
        assert_eq!(answer.header.sequence, self.sequence);
        if let Some(named) = answer.header.session {
            // The name that the SMF gave, or none if there is no such session.
            assert!([REMOTE, Seid(0)].contains(&named));
        }
        answer.body
    }

    pub(crate) fn establish(
        &mut self,
        request: SessionEstablishmentRequest,
    ) -> SessionEstablishmentResponse {
        match self.ask(SMF, Some(Seid(0)), request) {
            Body::SessionEstablishmentResponse(response) => *response,
            other => panic!("{other:?}"),
        }
    }

    pub(crate) fn modify(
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
    pub(crate) fn refuses_to_establish(&mut self, request: SessionEstablishmentRequest, why: Why) {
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
    pub(crate) fn refuses_to_modify(
        &mut self,
        id: Seid,
        request: SessionModificationRequest,
        why: Why,
    ) {
        let before = self.upf.clone();
        let response = self.modify(id, request);
        assert_eq!((response.cause, response.failed_rule), why);
        assert!(self.upf.sessions().eq(before.sessions()));
    }
}

pub(crate) type Why = (Cause, Option<FailedRuleId>);

pub(crate) fn pdr(id: u16, tunnel: Option<LocalTunnel>) -> CreatePdr {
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

pub(crate) fn far(id: u32) -> CreateFar {
    CreateFar {
        id: FarId(id),
        action: ApplyAction::DROP,
        forwarding: None,
        bar: None,
    }
}

pub(crate) fn forwarding(destination: DestinationInterface) -> ForwardingParameters {
    ForwardingParameters {
        destination,
        network: None,
        outer_header: None,
        transport_level_marking: None,
    }
}

pub(crate) const fn choose(same_as: Option<u8>) -> LocalTunnel {
    let family = Family::V4;
    LocalTunnel::Choose { family, same_as }
}

pub(crate) const fn given(teid: u32, address: Ipv4Addr) -> LocalTunnel {
    LocalTunnel::Given(Tunnel {
        teid: Teid(teid),
        addresses: Addresses::V4(address),
    })
}

pub(crate) fn establishment() -> SessionEstablishmentRequest {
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

pub(crate) fn modification() -> SessionModificationRequest {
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

pub(crate) fn update_pdr(id: u16) -> UpdatePdr {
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

pub(crate) fn update_far(id: u32, forwarding: Option<UpdateForwardingParameters>) -> UpdateFar {
    UpdateFar {
        id: FarId(id),
        action: Some(ApplyAction::FORW),
        forwarding,
        bar: None,
    }
}

pub(crate) fn new_forwarding() -> UpdateForwardingParameters {
    UpdateForwardingParameters {
        destination: Some(DestinationInterface::Access),
        network: None,
        outer_header: None,
        transport_level_marking: None,
        flags: ModificationFlags::default(),
    }
}

/// Changes something in a request that would work.
pub(crate) fn with<T>(mut request: T, change: impl FnOnce(&mut T)) -> T {
    change(&mut request);
    request
}

pub(crate) fn filter(description: &str) -> SdfFilter {
    SdfFilter {
        flow_description: Some(description.into()),
        traffic_class: None,
        security_parameter_index: None,
        flow_label: None,
        id: None,
    }
}

/// The header of a tunnel to the gNB.
pub(crate) const fn to_gnb(teid: u32) -> OuterHeaderCreation {
    OuterHeaderCreation(Tunnel {
        teid: Teid(teid),
        addresses: Addresses::V4(GNB_ADDRESS),
    })
}
