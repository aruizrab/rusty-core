//! A phone on its own, and a way to play the gNB and the core.
//!
//! The network computes its side of the authentication here, from the key and with
//! the cryptography crate alone.
#![allow(
    clippy::allow_attributes,
    dead_code,
    reason = "every test file uses a part of it"
)]

use std::time::Duration;

use rusty_core_codec::{
    nas::{
        AccessType, Algorithm, AuthenticationChallenge, AuthenticationRequest, InitialMessage,
        KeySet, Message as Nas, MobileIdentity, RegistrationAccept, RegistrationKind,
        RegistrationRequest, SecurityContext, SecurityHeader, SecurityModeCommand, Side,
        UeSecurityCapability,
    },
    ngap::{NasPdu, RrcEstablishmentCause},
    rrc::InactiveRnti,
    sbi::Challenge,
    traffic::IpPacket,
};
use rusty_core_crypto::{
    Milenage, NasAlgorithm,
    key::{K, KAmf, KAusf, KSeaf, Opc, ResStar},
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{Guti, PduSessionId, Qfi, STmsi};
use rusty_core_ue::{Command, Config, Downlink, Event, Message, Phone, ResumeCause, Timer, Uplink};

pub(crate) const GNB: NodeId = NodeId::new(1, 0);
/// Where a phone that moves can go.
pub(crate) const OTHER_GNB: NodeId = NodeId::new(1, 2);
pub(crate) const PHONE: NodeId = NodeId::new(2, 0);
pub(crate) const USER: NodeId = NodeId::new(3, 0);

/// 5G-EA0, 128-5G-EA2 and 128-5G-IA2.
pub(crate) const CAPABILITY: UeSecurityCapability = UeSecurityCapability::nr(0xA0, 0x20);
pub(crate) const KEY_SET: u8 = 2;

/// What the phone did, in order.
#[derive(Debug, PartialEq)]
pub(crate) enum Did {
    Connected(RrcEstablishmentCause, Option<STmsi>, Vec<u8>),
    /// It sent this to the core, without protection or with the right one.
    Said(Nas),
    /// It sent this on a connection that it has, protected like the message that starts one.
    Repeated(InitialMessage),
    /// It sent a packet in this flow of a data session.
    Packet(PduSessionId, Qfi, IpPacket),
    /// It rested and asks its gNB to come back.
    Resumes(InactiveRnti, ResumeCause),
    /// It dropped its connection.
    Left,
    Reported(Event),
}

#[derive(Default)]
struct Recorder {
    done: Vec<Raw>,
    /// Where the phone listens, which only few tests want to know.
    listening: Vec<Uplink>,
    /// The same for calls of gNBs while it rests.
    resting: Vec<Option<(NodeId, InactiveRnti)>>,
    /// The gNB that has to say that it heard this attempt.
    unheard: Option<(NodeId, u8)>,
}

enum Raw {
    Sent(Uplink),
    Reported(Event),
}

impl Observer<Phone> for Recorder {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if event.node != PHONE {
            return;
        }
        self.done.push(match event.kind {
            EventKind::Sent { to, message } => match (to, message.with_keys()) {
                (_, Message::Uplink(uplink @ (Uplink::Listen(_) | Uplink::StopListening(_)))) => {
                    return self.listening.push(uplink.clone());
                }
                (gnb, Message::Uplink(Uplink::ListenForCall(identity))) => {
                    self.resting.push(Some((gnb, *identity)));
                    return;
                }
                (_, Message::Uplink(Uplink::StopListeningForCall(_))) => {
                    return self.resting.push(None);
                }
                (GNB | OTHER_GNB, Message::Uplink(uplink)) => {
                    if let Uplink::Connect { attempt, .. } = uplink {
                        self.unheard = attempt.map(|attempt| (to, attempt));
                    }
                    Raw::Sent(uplink.clone())
                }
                (to, message) => panic!("the phone sent {message:?} to {to}"),
            },
            EventKind::Reported(event) => Raw::Reported(event.clone()),
            _ => return,
        });
    }
}

pub(crate) fn config() -> Config {
    Config {
        gnb: GNB,
        supi: "imsi-999700000000001".parse().unwrap(),
        network: "999-70".parse().unwrap(),
        device: "imeisv-0099970000000101".parse().unwrap(),
        k: K::from_bytes([1; 16]),
        opc: Opc::from_bytes([2; 16]),
        concealment_key: None,
        slices: Vec::new(),
        knows_full_slices: false,
        movement: None,
        enforces_rates: false,
        traffic: None,
        habits: None,
    }
}

/// A simulation in which only the phone exists. The test plays everyone else.
pub(crate) struct Bench {
    pub sim: Sim<Phone>,
    /// The core's side of the protection. `None` until there is any.
    pub network: Option<SecurityContext>,
    /// The identity with which the phone waits to be called.
    pub listens: Option<STmsi>,
    /// The gNB that calls the phone although another one let it rest, and with which identity.
    pub rests_at: Option<(NodeId, InactiveRnti)>,
    /// The last message to a gNB, except those about calls.
    pub sent: Option<Uplink>,
}

impl Bench {
    /// A phone that nobody uses yet.
    pub(crate) fn new() -> Self {
        Self::with(config())
    }

    pub(crate) fn with(config: Config) -> Self {
        let mut sim = Sim::new(1);
        sim.insert(PHONE, Phone::new(config).unwrap(), Time::ZERO)
            .unwrap();
        Self {
            sim,
            network: None,
            listens: None,
            rests_at: None,
            sent: None,
        }
    }

    /// A phone that has sent its request.
    pub(crate) fn registering() -> Self {
        Self::registering_with(config())
    }

    pub(crate) fn registering_with(config: Config) -> Self {
        let mut bench = Self::with(config);
        bench.register();
        bench
    }

    /// A phone that has answered a challenge. The core knows the keys, but the
    /// phone does not protect messages yet.
    pub(crate) fn challenged() -> (Self, Expected) {
        Self::registering().challenge()
    }

    fn challenge(mut self) -> (Self, Expected) {
        let (challenge, expected) = challenge(1);
        self.plain(challenge);
        (self, expected)
    }

    /// A phone that protects messages.
    pub(crate) fn secured() -> Self {
        Self::registering().secure()
    }

    pub(crate) fn secure(self) -> Self {
        let (mut bench, expected) = self.challenge();
        bench.network = Some(expected.security(NasAlgorithm::Aes));
        bench.protected(command(NasAlgorithm::Aes));
        bench
    }

    /// A registered phone that is connected.
    pub(crate) fn registered() -> Self {
        Self::registered_with(config())
    }

    pub(crate) fn registered_with(config: Config) -> Self {
        let mut bench = Self::registering_with(config).secure();
        bench.protected(accept());
        bench
    }

    /// A phone that registered and then lost its connection.
    pub(crate) fn idle() -> Self {
        let mut bench = Self::registered();
        bench.radio(Downlink::Release);
        bench
    }

    pub(crate) fn phone(&self) -> &Phone {
        self.sim.node(PHONE).unwrap()
    }

    pub(crate) fn send(&mut self, from: NodeId, message: Message) -> Vec<Did> {
        self.sim.send(from, PHONE, message, &mut ());
        self.wait(Duration::ZERO)
    }

    /// The gNB says at the end that it heard the phone, if the phone waits for that.
    pub(crate) fn wait(&mut self, time: Duration) -> Vec<Did> {
        let mut recorder = Recorder::default();
        let end = self.sim.now().after(time);
        self.sim.run_until(end, &mut recorder);
        if let Some((gnb, attempt)) = recorder.unheard {
            let heard = Message::Downlink(Downlink::Heard(attempt));
            self.sim.send(gnb, PHONE, heard, &mut ());
            self.sim.run_until(end, &mut recorder);
        }
        for change in recorder.listening {
            match change {
                Uplink::Listen(identity) => self.listens = Some(identity),
                _ => self.listens = None,
            }
        }
        if let Some(last) = recorder.resting.pop() {
            self.rests_at = last;
        }
        for did in &recorder.done {
            if let Raw::Sent(uplink) = did {
                self.sent = Some(uplink.clone());
            }
        }
        let raw = recorder.done.into_iter();
        raw.map(|raw| match raw {
            Raw::Reported(event) => Did::Reported(event),
            Raw::Sent(Uplink::Connect {
                cause, s_tmsi, nas, ..
            }) => Did::Connected(cause, s_tmsi, nas.0),
            Raw::Sent(Uplink::Data {
                session,
                flow,
                packet,
            }) => Did::Packet(session, flow, packet),
            Raw::Sent(Uplink::Nas(NasPdu(octets))) => match &mut self.network {
                Some(network) if octets[1] == SecurityHeader::Integrity as u8 => {
                    Did::Repeated(network.open_initial(&octets).unwrap())
                }
                Some(network) => Did::Said(network.open(&octets).unwrap()),
                None => Did::Said(Nas::decode(&octets).unwrap()),
            },
            Raw::Sent(Uplink::Resume {
                identity, cause, ..
            }) => Did::Resumes(identity, cause),
            Raw::Sent(_) => Did::Left,
        })
        .collect()
    }

    pub(crate) fn register(&mut self) -> Vec<Did> {
        self.send(USER, Message::Command(Command::Register))
    }

    pub(crate) fn radio(&mut self, downlink: Downlink) -> Vec<Did> {
        self.send(GNB, Message::Downlink(downlink))
    }

    pub(crate) fn octets(&mut self, octets: Vec<u8>) -> Vec<Did> {
        self.radio(Downlink::Nas(NasPdu(octets)))
    }

    /// Lets the phone use up its counts, up to this many. It must have sent a Security Mode
    /// Complete and a Registration Complete, and nothing else under protection.
    pub(crate) fn leave_counts(&mut self, left: u32) {
        let saved = serde_json::to_string(&self.sim).unwrap();
        let count = format!("\"next_sent\":{}", (1 << 24) - left);
        let used_up = saved.replace("\"next_sent\":2", &count);
        assert_ne!(used_up, saved);
        self.sim = serde_json::from_str(&used_up).unwrap();
        let saved = serde_json::to_string(&self.network).unwrap();
        let count = count.replace("sent", "received");
        let used_up = saved.replace("\"next_received\":2", &count);
        self.network = serde_json::from_str(&used_up).unwrap();
    }

    /// The core sends a message without protection.
    pub(crate) fn plain(&mut self, message: impl Into<Nas>) -> Vec<Did> {
        self.octets(message.into().encode().unwrap())
    }

    /// The core sends a message with protection.
    pub(crate) fn protected(&mut self, message: impl Into<Nas>) -> Vec<Did> {
        let network = self.network.as_mut().unwrap();
        let octets = network.protect(&message.into()).unwrap();
        self.octets(octets)
    }
}

/// What the home network expects after a challenge.
pub(crate) struct Expected {
    pub res_star: [u8; 16],
    pub k_amf: KAmf,
}

impl Expected {
    pub(crate) fn security(&self, ciphering: NasAlgorithm) -> SecurityContext {
        SecurityContext::new(Side::Network, &self.k_amf, ciphering)
    }
}

/// The sequence number with this counter, always with the same index.
pub(crate) const fn sqn(counter: u64) -> u64 {
    counter << 5 | 1
}

/// The genuine challenge with a counter, which starts at 1.
pub(crate) fn challenge(counter: u64) -> (AuthenticationRequest, Expected) {
    challenge_with(1, counter, [0x80, 0])
}

/// The challenge of a network with this key and authentication management field.
pub(crate) fn challenge_with(
    k: u8,
    counter: u64,
    amf: [u8; 2],
) -> (AuthenticationRequest, Expected) {
    const NETWORK: &str = "5G:mnc070.mcc999.3gppnetwork.org";
    let milenage = milenage(k);
    let rand = rand(counter);
    let sqn = *sqn(counter).to_be_bytes().last_chunk().unwrap();
    let hidden = milenage.f5(&rand).mask(sqn);
    let code = milenage.f1(&rand, sqn, amf);
    let autn = [&hidden[..], &amf, code.as_bytes()].concat();

    let (ck, ik) = (milenage.f3(&rand), milenage.f4(&rand));
    let k_ausf = KAusf::derive(&ck, &ik, NETWORK, hidden).unwrap();
    let k_seaf = KSeaf::derive(&k_ausf, NETWORK).unwrap();
    let res = milenage.f2(&rand);
    let res_star = ResStar::derive(&ck, &ik, NETWORK, &rand, &res).unwrap();
    let request = AuthenticationRequest {
        key_set: KeySet::native(KEY_SET).unwrap(),
        abba: vec![0, 0],
        challenge: AuthenticationChallenge::FiveGAka(Challenge {
            rand,
            autn: autn.try_into().unwrap(),
        }),
    };
    let expected = Expected {
        res_star: *res_star.as_bytes(),
        k_amf: KAmf::derive(&k_seaf, "999700000000001", &[0, 0]).unwrap(),
    };
    (request, expected)
}

pub(crate) fn milenage(k: u8) -> Milenage {
    Milenage::new(&K::from_bytes([k; 16]), &Opc::from_bytes([2; 16]))
}

/// A different one for each counter.
pub(crate) fn rand(counter: u64) -> [u8; 16] {
    (u128::from(counter) << 64 | 0xAB).to_be_bytes()
}

pub(crate) fn command(ciphering: NasAlgorithm) -> SecurityModeCommand {
    SecurityModeCommand {
        ciphering: ciphering.into(),
        integrity: Algorithm::Aes,
        key_set: KeySet::native(KEY_SET).unwrap(),
        replayed_capability: CAPABILITY,
        resend_request: false,
        eap: None,
    }
}

pub(crate) fn accept() -> RegistrationAccept {
    RegistrationAccept {
        access: AccessType::ThreeGpp,
        guti: Some(guti()),
        tracking_areas: None,
        allowed_slices: None,
        refused_slices: Vec::new(),
        extended_refusals: false,
        sessions: None,
        periodic_update_timer: None,
    }
}

/// What a phone with these sessions says when they changed.
pub(crate) fn update(sessions: &[u8]) -> RegistrationRequest {
    let session = |number: &u8| PduSessionId::new(*number).unwrap();
    RegistrationRequest {
        kind: RegistrationKind::MobilityUpdate,
        follow_on: false,
        key_set: KeySet::native(KEY_SET),
        identity: MobileIdentity::Guti(guti()),
        security_capability: Some(CAPABILITY),
        requested_slices: None,
        reads_extended_refusals: false,
        sessions: Some(sessions.iter().map(session).collect()),
        container: None,
    }
}

pub(crate) fn updates(sessions: &[u8]) -> Did {
    Did::Said(update(sessions).into())
}

pub(crate) const UPDATED: Did = Did::Reported(Event::RegistrationUpdated);

/// The answer to an update of a phone that keeps its identity.
pub(crate) fn accept_update() -> RegistrationAccept {
    RegistrationAccept {
        guti: None,
        ..accept()
    }
}

pub(crate) fn guti() -> Guti {
    "5g-guti-9997001004100000001".parse().unwrap()
}
