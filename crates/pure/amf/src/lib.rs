//! Access and mobility management function (AMF).
//!
//! [`Amf`] is the state machine. It speaks NGAP with the gNBs over N2
//! (TS 38.413) and knows each by the [`NodeId`] that its messages come from. Inside
//! NGAP it speaks NAS with the phones (TS 24.501), and registers them:
//!
//! ```text
//! phone                      AMF                       AUSF, UDM
//!  │── Registration Request ──>│                            │
//!  │<─ Identity Request ───────│ only if the phone sent a   │
//!  │── Identity Response ─────>│ temporary identity         │
//!  │                           │── Authenticate ───────────>│
//!  │<─ Authentication Request ─│<── challenge ──────────────│
//!  │── Authentication Response>│── Confirm ────────────────>│
//!  │<─ Security Mode Command ──│<── K_SEAF, SUPI ───────────│
//!  │── Security Mode Complete >│── RegisterAmf ────────────>│
//!  │                           │── GetAccessData ──────────>│
//!  │<─ Registration Accept ────│<── subscribed slices ──────│
//!  │── Registration Complete ─>│                            │
//! ```
//!
//! If there is an equipment identity register ([`Config::eir`]), the AMF asks the phone for the
//! IMEISV of its device after the security mode control, and asks the register before it tells
//! the UDM (TS 23.502 §4.2.2.2.2, steps 11 and 12). It refuses a device that is not permitted
//! with cause #6, and lets the phone in if the register does not answer, also after it was asked again.
//!
//! If there is an NSSF ([`Config::nssf`]), the AMF asks it which of these slices the phone gets,
//! before it accepts the phone (TS 29.531 §5.2.2.2.2). It tells the NSSF which slices its gNBs
//! support, and hears from it when one goes away or comes back (§5.3). It does not ask again
//! when a phone updates its registration, because it knows all that it needs then.
//!
//! A phone that was registered before can protect its request with the keys from then.
//! If that is in order, the AMF goes on with `RegisterAmf` at once (TS 24.501 §4.4.2.5).
//!
//! For a phone that is registered, it passes session messages between the phone and its
//! gNB on one side and the SMF on the other. This opens a session (TS 23.502
//! §4.3.2.2.1):
//!
//! ```text
//! phone            gNB                    AMF                      SMF
//!  │── request ─────┼─────────────────────>│── CreateSmContext ────>│
//!  │                │                      │<─ its context ─────────│
//!  │                │                      │<─ N1N2MessageTransfer ─│
//!  │                │<─ session request ───│── what became of it ──>│
//!  │<─ accept ──────│                      │                        │
//!  │                │── tunnel or failure >│── UpdateSmContext ────>│
//! ```
//!
//! # Which SMF
//!
//! The slice decides ([`Config::smfs`]). From then on, the AMF remembers for each session
//! the SMF and the name that the SMF gave it, also while the phone has no connection. It
//! forgets them when the SMF says that the session is gone.
//!
//! A phone can open another session with the number of an old one. The AMF then ends the
//! old one, and tells late messages about it from those about the new one.
//!
//! When a phone registers from the start, leaves or cannot come back, the AMF ends all its
//! sessions.
//!
//! # When a phone leaves
//!
//! A phone can leave by itself, also when it is switched off, or an operator can
//! [make it leave](Command::Deregister) (TS 23.502 §4.2.2.3):
//!
//! ```text
//! phone                      AMF                       SMFs, UDM
//!  │── Deregistration Request >│── ReleaseSmContext ───────>│
//!  │                           │── DeregisterAmf ──────────>│
//!  │<─ Deregistration Accept ──│ not if it is switched off  │
//! ```
//!
//! Then the gNB lets the phone go. If the phone has to leave, the AMF sends the request, and
//! the phone the answer. A phone without a connection learns nothing. The AMF only stops to count
//! it as registered, and has it register from the start when it asks for a service.
//!
//! The AMF also tells the UDM about a phone that it rejects after `RegisterAmf`, or that
//! cannot come back.
//!
//! # When a phone comes back
//!
//! ```text
//! phone                         AMF                       SMF
//!  │── Service Request ────────>│                          │
//!  │                            │── ReleaseSmContext ─────>│ for each session that the
//!  │                            │                          │ phone does not have any more
//!  │                            │── UpdateSmContext ──────>│ for each session in which the
//!  │                            │<─ tunnel for the gNB ────│ phone wants to send something
//!  │<─ Service Accept ──────────│                          │
//! ```
//!
//! The gNB gets the new keys of the phone at once, because it asks for them (TS 23.502
//! §4.2.3.2, step 3a, and TS 38.413 §8.6.1.2), with the accept if there is nothing to wait for.
//! It gets each tunnel as soon as it is there, and the phone gets the accept after the last one
//! (step 12).
//!
//! A registered phone that lost its connection asks for a service (TS 24.501 §5.6.1). Both
//! sides say which sessions they have, so that they agree afterwards. If the AMF cannot check
//! the request, the phone has to register from the start.
//!
//! # When something waits for a phone
//!
//! ```text
//! phone                         AMF                       SMF
//!  │                            │<─ N1N2MessageTransfer ───│ packets wait in the UPF
//!  │                            │── attempting ───────────>│
//!  │<─ Paging, through gNBs ────│                          │
//!  │── Service Request ────────>│                          │ as above, and the AMF asks
//!  │                            │── UpdateSmContext ──────>│ for this session by itself
//! ```
//!
//! The AMF has every gNB call the phone that has a cell in the tracking area where the phone was
//! last (TS 23.502 §4.2.3.3, TS 24.501 §5.6.2). If the phone does not answer three calls, the AMF
//! tells the SMF.
//!
//! A phone without a connection says from time to time that it is still there. If it does not, the
//! AMF first stops to call it, and then ends its registration (TS 24.501 §5.3.7).
//!
//! A gNB can let a phone rest that the AMF takes for connected (TS 23.501 §5.3.3.2.5). The AMF tells
//! each gNB what it needs for that, if [`Config::rest`] allows it, and can ask to be told each time (TS 38.413
//! §8.3.5).
//!
//! # When a phone moves to another gNB
//!
//! The gNB of a phone can ask for this while the phone is connected (TS 23.502 §4.9.1.3).
//!
//! ```text
//! old gNB                       AMF                       SMFs, new gNB
//!  │── Handover Required ──────>│── UpdateSmContext ──────>│ preparing
//!  │                            │── Handover Request ─────>│ with the next key of the chain
//!  │                            │<─ its tunnels ───────────│
//!  │                            │── UpdateSmContext ──────>│ prepared
//!  │<─ Handover Command ────────│                          │
//!  │                            │<─ Handover Notify ───────│ the phone is there
//!  │<─ UE Context Release ──────│── UpdateSmContext ──────>│ completed
//! ```
//!
//! The phone has a second number at the new gNB and keeps only that. What an SMF has for the
//! phone waits until the end, and so do new keys. If anything goes wrong before, or the old gNB
//! cancels it, the phone stays where it is and the others are told. A session that the new gNB
//! does not take loses its user plane.
//!
//! Two gNBs can also arrange that directly (TS 23.502 §4.9.1.2). Then the AMF learns it when the
//! phone is there.
//!
//! ```text
//! new gNB                       AMF                       SMFs
//!  │── Path Switch Request ────>│── UpdateSmContext ──────>│ its tunnels
//!  │<─ Acknowledge ─────────────│                          │ with the next key of the chain
//! ```
//!
//! The phone keeps its number. If no session can be switched, the phone loses its connection and
//! has to come back.
//!
//! # When something goes wrong
//!
//! The AMF sends a message again if the phone does not answer, and gives up after a
//! while. Until a phone confirms its new temporary identity, it is also known by the old
//! one (TS 24.501 §5.5.1.2.8). It also asks the AUSF, the UDM, the NSSF and the register again
//! if a question about a phone gets no answer (TS 29.500 §5.2.8).
//!
//! It does not notice that a phone with a connection has been quiet for long, because only the gNB
//! sees all of its traffic. If the gNB forgot the connection and could not say so, the AMF keeps it
//! until the phone comes back or the AMF sends it something.
//!
//! If a phone says that the sequence number of its challenge does not fit, the UDM
//! corrects the number and the phone gets a new challenge (TS 33.501 §6.1.3.3.2).
//!
//! Each phone has one connection at most. A request on a new connection ends the older
//! one as soon as the phone has proved who it is. A request on the same connection
//! replaces the one in progress, unless both say the same.
//!
//! When the counters of the messages of a phone get close to their end, the AMF
//! authenticates it again, which gives new keys (TS 24.501 §4.4.3.5).
//!
//! While a registered phone switches to new keys, it cannot read messages with the old ones.
//! What an SMF has for it waits until that is over.
//!
//! # What it tells the NSSF
//!
//! Each time a gNB comes or goes, the AMF reports which slices there are in each area, and then
//! subscribes to changes. When the last gNB is gone, it has the NSSF delete the report (TS 29.531
//! §5.3.2.6). It repeats each of these until the NSSF answers. If a change reaches a registered phone
//! that is connected, the gNB learns the new slices with the same message. A phone that did not
//! confirm them is told again when it next sends something.
//!
//! # When a slice is full
//!
//! If there is an NSACF ([`Config::nsacf`]), the AMF asks it before a phone gets a slice that can be
//! full, and says when the phone does not have that slice any more (TS 23.502 §4.2.11.2). A phone gets the
//! other slices that it asked for, or the default ones that are never full if it can have none of these. It learns how long
//! to wait before it asks again, which is another time for each phone. If the NSACF does not answer, phones
//! get in.
//!
//! # When a gNB fails
//!
//! A gNB that lost what it knew about its phones resets them, or sets up again (TS 38.413
//! §8.7.4 and §8.7.1). If its association is lost, whoever runs the AMF says so with
//! [`Message::N2Lost`]. In each case the connections of these phones end. Those that are
//! registered stay so and can come back, through any gNB.
//!
//! # When it has too much to do
//!
//! Whoever runs the AMF says so with [`Message::Overloaded`]. Until that is over, it refuses phones that want a new
//! connection, with the cause "congestion" and a random time to stay away (TS 24.501 §5.3.9). It serves those that have
//! priority or that it calls, and lets all go that want to leave. Phones that are connected go on. What it knows about a
//! registered phone stays, and it does not give the phone up during the time.
//!
//! A refusal is work too, so the AMF also asks the gNBs to turn away half of these phones before it hears of them (TS
//! 38.413 §8.7.7). As long as it has too much to do, it lets only half as many come each time, down to 1 in 100. Once
//! that is over, it doubles them each time, until all can come.
//!
//! # When an SMF restarts
//!
//! The SMF has lost its sessions then. The next time it answers about any session, or has something
//! for a phone, it says when it started, and the AMF drops all that this SMF had before (TS 23.527 §6.3.2). It has the gNBs release
//! them, after a handover if one goes on. Only an SMF could tell the phones that a session ended, so
//! each phone keeps it until it wants to use it, and then learns from the answer that it is gone (TS
//! 24.501 §5.6.1.4.1). The AMF tells SMFs and the UDM when it started itself, for the same reason.
//!
//! # What it leaves out
//!
//! - It never loses a part of its own state, so it does not start an NG Reset.
//! - It calls a phone only for packets, not for a message of the SMF or to tell it to leave
//!   (issue #415). Nothing is more urgent than something else, so a second SMF has to ask again.
//! - It waits for an SMF without a time limit, except in a handover. A phone asks again if nothing
//!   happens.
//! - If a phone moved while the AMF brings back its user planes, the AMF refuses the path switch.
//!   The phone loses its connection and has to ask again.
//! - If a phone moved while the AMF tells it to leave, the path switch gets no answer, although TS 38.413
//!   §8.4.4 has one for each. The phone gets the message at the new gNB, and then the AMF ends the
//!   connection. Our gNB asks again after 3 s and gives the phone up after three tries.
//! - A phone without any session cannot be handed over, because the messages for it name at
//!   least one (TS 38.413 §9.2.3.4).
//! - Sessions for emergencies, over several accesses, or from another access or 4G.
//! - It has the SMFs take the user plane down before it lets the gNB release a phone, but
//!   does not wait for their answers, so that a slow SMF does not hold the radio. TS 23.502
//!   §4.2.6, step 5, puts the answers first if the gNB listed the sessions. Nor does it
//!   give them the cause and the location of the phone (issue #381).
//! - If another AMF could serve a phone better, the AMF only reports it. It cannot pass the phone
//!   on (TS 23.502 §4.2.2.2.3, issue #487).
//! - It checks the device only when a phone registers from the start, not when it updates its
//!   registration or asks for a service. It does not tell the UDM, the SMF or a PCF which
//!   device a phone uses (TS 23.502 §4.2.2.2.2). It asks the phone for it with an Identity Request,
//!   not with the Security Mode Command (§4.2.2.2.1, issue #123).
//! - When a phone updates its registration, the AMF does not bring back the user planes that
//!   the phone wants with it. The phone has to ask for a service. Nor does it ask the UDM for
//!   other slices than the phone got at first. Both are issue #401.
//! - When a connected phone gets new keys, the gNB does not get a new one for the radio
//!   (TS 33.501 §6.9.4.4, issue #141). The next gNB gets one if the phone is handed over.
//! - It asks the PCF only for the most that all sessions of a phone may use together (TS 23.502
//!   §4.2.2.2.2, step 16), and does not wait for the answer. There is no policy for the phone
//!   itself (step 21b).
//! - It does not subscribe to changes in the UDM (step 14c).
//! - It keeps the temporary identity and the keys of a phone without a connection, also if
//!   the phone left by itself (TS 33.501 §6.8.1.1.1). They go when the phone is
//!   authenticated again or rejected, when it confirms that it was removed, or when its
//!   message counters are used up, however long that takes. A phone that was removed and
//!   did not confirm it may still have its keys, and can register with them. That is one
//!   entry at most for each subscriber.
//! - It never tells a phone to leave and register again.
//! - It does not authenticate a phone that connects only to leave, and whose request it
//!   cannot check. It drops the request.
//! - While a phone switches to new keys, the AMF cannot tell it to leave, and only ends its
//!   connection.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod admission;
mod authentication;
mod availability;
mod configuration;
mod congestion;
mod deregistration;
mod equipment;
mod handover;
mod interface;
mod n2;
mod nas_transport;
mod ng_setup;
mod paging;
mod path_switch;
mod phones;
mod policy;
mod reachability;
mod refusal;
mod registration;
mod reset;
mod rest;
mod service;
mod sessions;
mod slices;
mod tunnel_move;
mod update;
mod waiting;

use alloc::vec::Vec;

use core::time::Duration;

use rusty_core_codec::{
    ngap::{self, EncodeError, NodeName},
    sbi::{PeerOverload, Peers, RecoveryTime, nsmf::SmContextRef},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use rusty_core_types::{
    Dnn, GnbId, Guami, Guti, PduSessionId, Plmn, Snssai, Supi, Tac,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use admission::Seats;
use availability::Availability;
pub use congestion::{ASK_GNBS, BACK_OFF};
pub use interface::{Command, Departure, Event, Failure, Message, Timer};
use paging::Pages;
use phones::Phones;
pub use phones::{OnN2, Registration};
use policy::Policies;
pub use reachability::PERIODIC_UPDATE;
use reachability::Silent;
pub use rest::Rest;
use sessions::contexts::Sessions;

/// What an operator decides about an AMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Its name, for people.
    pub name: NodeName,
    /// Its identity. The network in it is the one that the AMF serves.
    pub guami: Guami,
    /// The slices of that network, 1 to 1024.
    pub slices: Vec<Snssai>,
    /// The gNBs of that network that it accepts, or all if there is no list.
    pub gnbs: Option<BTreeSet<GnbId>>,
    /// How NAS messages are encrypted. A phone that does not support this is refused.
    pub ciphering: NasAlgorithm,
    /// T3512: how often a phone without a connection has to say that it is still there. If it is
    /// silent for longer, the AMF gives it up. Usually [`PERIODIC_UPDATE`].
    pub periodic_update: Duration,
    /// Whether gNBs may let phones rest.
    pub rest: Rest,
    /// The AUSF to ask.
    pub ausf: NodeId,
    /// The UDM to ask.
    pub udm: NodeId,
    /// The NSSF to ask which slices a phone gets. If this is absent, the AMF decides it by
    /// itself.
    pub nssf: Option<NodeId>,
    /// The equipment identity register to ask about the device of each phone that registers.
    /// Without one, the AMF does not ask which device a phone uses.
    pub eir: Option<NodeId>,
    /// The NSACF to ask before a phone gets a slice that can be full. Without one, there is always room.
    pub nsacf: Option<NsacfChoice>,
    /// The PCF to ask what phones may do. If this is absent, the subscription decides it.
    pub pcf: Option<NodeId>,
    /// The SMF for each slice. In a slice without one, no phone gets a data session.
    pub smfs: BTreeMap<Snssai, SmfChoice>,
    /// How many strangers can connect. Any number can if this is absent.
    pub limits: Option<Limits>,
    /// The most that phones stay away that the AMF turns away while it has [too much to do](Message::Overloaded). It
    /// chooses a time from half of this on for each (T3346, TS 24.501 §5.3.9). Usually [`BACK_OFF`]. If this is
    /// absent, it turns nobody away.
    pub back_off: Option<Duration>,
    /// How long the AMF waits before it asks the gNBs to turn away more or fewer phones, while it has too much to do
    /// and until it has recovered (TS 38.413 §8.7.7). Usually [`ASK_GNBS`]. If this is absent, it does not ask them.
    pub ask_gnbs: Option<Duration>,
}

/// How many strangers an AMF remembers. Each can send only messages of limited length, also
/// without these limits. Beyond a limit, it refuses without keeping anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// How many gNBs can be connected.
    pub gnbs: usize,
    /// How many connected phones can be there that never proved who they are.
    pub new_phones: usize,
    /// The same at each gNB, so that one cannot use up all.
    pub new_phones_at_gnb: usize,
}

/// Which slices can be full (TS 23.502 §4.2.11.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NsacfChoice {
    /// Who counts the phones there.
    pub nsacf: NodeId,
    /// The slices.
    pub slices: BTreeSet<Snssai>,
}

/// Which SMF serves the data sessions of a slice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmfChoice {
    /// The SMF.
    pub smf: NodeId,
    /// The data network of a session for which the phone names none.
    pub default_dnn: Dnn,
    /// Whether it is told which gNB a phone uses, which it needs to choose among several UPFs.
    pub needs_gnb: bool,
}

/// A gNB that completed NG Setup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gnb {
    /// The network in the identity of the gNB.
    pub plmn: Plmn,
    /// The gNB within that network.
    pub id: GnbId,
    /// Its tracking areas in the network of the AMF, with the slices that it supports
    /// there.
    pub tracking_areas: BTreeMap<Tac, BTreeSet<Snssai>>,
}

/// The state of an AMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amf {
    config: Config,
    gnbs: BTreeMap<NodeId, Gnb>,
    phones: Phones,
    sessions: Sessions,
    pages: Pages,
    /// The phones without a connection.
    silent: Silent,
    availability: Availability,
    policies: Policies,
    /// Which phones count in slices that can be full.
    seats: Seats,
    /// The phones for which the UDM was told that this AMF serves them.
    known_to_udm: BTreeSet<Supi>,
    /// When it started. This counts once it had its first input.
    recovery_time: RecoveryTime,
    has_started: bool,
    /// When the SMFs started.
    smfs: Peers,
    /// Whether it gets more messages than it can handle.
    is_overloaded: bool,
    /// How much it asked of the gNBs, as a place in a list. Zero if nothing.
    asked_of_gnbs: usize,
    /// Until when phones stay away that were told to for longer than they are silent anyway. Only until their
    /// connection ends.
    told_to_wait: BTreeMap<Supi, Time>,
    /// Which functions that it asks get more messages than they can handle.
    peers: PeerOverload,
}

impl Amf {
    /// Creates an AMF that knows no gNB and no phone yet.
    ///
    /// # Errors
    ///
    /// If no gNB could be told about the configuration, because it has no slices
    /// or too many, if no phone could be told how often to update its registration, or none how long to stay
    /// away.
    pub fn new(config: Config) -> Result<Self, EncodeError> {
        ngap::Message::from(ng_setup::response(&config, None)).encode()?;
        reachability::check(config.periodic_update)?;
        congestion::check(config.back_off)?;
        Ok(Self {
            config,
            gnbs: BTreeMap::new(),
            phones: Phones::default(),
            sessions: Sessions::default(),
            pages: Pages::default(),
            silent: Silent::default(),
            availability: Availability::default(),
            policies: Policies::default(),
            seats: Seats::default(),
            known_to_udm: BTreeSet::new(),
            recovery_time: RecoveryTime::ZERO,
            has_started: false,
            smfs: Peers::default(),
            is_overloaded: false,
            asked_of_gnbs: 0,
            told_to_wait: BTreeMap::new(),
            peers: PeerOverload::default(),
        })
    }

    /// The gNB at `node`, if it completed NG Setup.
    #[must_use]
    pub fn gnb(&self, node: NodeId) -> Option<&Gnb> {
        self.gnbs.get(&node)
    }

    /// What a phone got, if it completed its registration and is connected.
    #[must_use]
    pub fn registration(&self, supi: Supi) -> Option<&Registration> {
        self.phones.registration(supi)
    }

    /// What SMFs call the data sessions of phones, as far as they have told the AMF. An SMF can have
    /// lost them since.
    pub fn session_contexts(
        &self,
    ) -> impl Iterator<Item = (Supi, PduSessionId, Snssai, NodeId, SmContextRef)> {
        self.sessions.contexts()
    }

    /// The data sessions for which an SMF has a context, whether they are accepted yet or not.
    pub fn data_sessions(&self) -> impl Iterator<Item = (Supi, PduSessionId)> {
        self.sessions.known()
    }

    /// Whether a phone is registered, connected or not.
    #[must_use]
    pub fn is_registered(&self, supi: Supi) -> bool {
        self.phones.is_registered(supi)
    }

    /// The phones that are connected to a gNB or on their way to one, as far as the AMF knows.
    pub fn connections(&self) -> impl Iterator<Item = OnN2> {
        self.phones.connections()
    }

    /// The temporary identities that phones can use, with whose they are.
    pub fn temporary_identities(&self) -> impl Iterator<Item = (Supi, Guti)> {
        let guami = self.config.guami;
        let numbers = self.phones.temporary_numbers();
        numbers.map(move |(tmsi, supi)| (supi, Guti { guami, tmsi }))
    }

    /// How many phones are registered, whether they are connected or not.
    #[must_use]
    pub fn registered_phones(&self) -> usize {
        self.phones.registered()
    }

    /// How many phones are connected, whether they are registered or not.
    #[must_use]
    pub fn connected_phones(&self) -> usize {
        self.phones.connected()
    }
}

impl Node for Amf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        // At the instant of a restart, a message can arrive before `Input::Start`.
        if !self.has_started {
            self.has_started = true;
            self.recovery_time = RecoveryTime::at(ctx.now());
            let first = self.recovery_time.first_number();
            self.phones.count_questions_from(first);
        }
        let registered = self.registered_phones();
        match input {
            // The gNB speaks first (TS 38.413 §8.7.1.1).
            Input::Start => {}
            Input::Message { from, message } => {
                self.peers.learn(from, message.overload(), ctx.now());
                match message {
                    Message::Command(Command::Deregister { supi, cause }) => {
                        self.remove(supi, cause, ctx);
                    }
                    Message::N2(octets) => self.receive_ngap(from, &octets, ctx),
                    Message::N2Lost => self.gnb_lost(from, ctx),
                    Message::Overloaded(is_overloaded) => self.overloaded(is_overloaded, ctx),
                    Message::Namf(message) => self.receive_namf(from, message, ctx),
                    Message::Nsmf(message) => self.receive_nsmf(from, message, ctx),
                    Message::Nausf(message) if from == self.config.ausf => {
                        self.receive_nausf(message, ctx);
                    }
                    Message::Nudm(message) if from == self.config.udm => {
                        self.receive_nudm(message, ctx);
                    }
                    Message::Nnssf(message) if Some(from) == self.config.nssf => {
                        self.receive_nnssf(from, message, ctx);
                    }
                    Message::Nnsacf(message)
                        if (self.config.nsacf.as_ref()).is_some_and(|it| it.nsacf == from) =>
                    {
                        self.receive_nnsacf(message, ctx);
                    }
                    Message::Neir(message) if Some(from) == self.config.eir => {
                        self.receive_neir(message, ctx);
                    }
                    Message::Npcf(message) if Some(from) == self.config.pcf => {
                        self.receive_npcf(from, message, ctx);
                    }
                    Message::Nausf(_)
                    | Message::Nudm(_)
                    | Message::Nnssf(_)
                    | Message::Npcf(_)
                    | Message::Neir(_)
                    | Message::Nnsacf(_) => {
                        ctx.emit(|| Event::Ignored);
                    }
                }
            }
            Input::Timer(timer) => self.expired(timer, ctx),
        }
        let now = self.registered_phones();
        if now != registered {
            ctx.emit(|| Event::RegisteredPhones(now));
        }
    }
}
