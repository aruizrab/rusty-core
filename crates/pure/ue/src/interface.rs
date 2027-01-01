//! What a phone exchanges with others and reports about itself.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{fmt, net::Ipv4Addr, ops::Not, time::Duration};

use rusty_core_codec::{
    nas::{
        DecodeError, GmmCause, ProtectError, RefusedSlice,
        sm::{self, FlowDescription, PduAddress, SmCause},
    },
    ngap::{ChainingCount, NasPdu, RrcEstablishmentCause},
    rrc::{HandoverCommand, InactiveRnti, SecondGnbCommand},
    session::{Ambr, SessionType},
    stream::Stream,
    traffic::{Amount, IpPacket},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_node::{HideKeys, NodeId, Time};
use rusty_core_radio::{Level, Mobility, Position};
use rusty_core_types::{Dnn, Guti, PduSessionId, Qfi, STmsi, Snssai};
use serde::{Deserialize, Serialize};

/// What a phone receives and sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the phone, from whoever uses it.
    Command(Command),
    /// To the gNB.
    Uplink(Uplink),
    /// From the gNB.
    Downlink(Downlink),
    /// From whoever carries the radio, in the name of a gNB: this was not sent yet when the phone left
    /// its cell. In a real phone, it never leaves its queue.
    NotSent(Uplink),
}

/// NAS messages and packets carry no keys, so this changes nothing. RES* in an
/// Authentication Response stays, because it crosses the radio in the clear anyway.
impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::Command(
                Command::Register
                | Command::Deregister
                | Command::SwitchOff
                | Command::Vanish { keeps_keys: _ }
                | Command::OpenSession {
                    session: _,
                    session_type: _,
                    dnn: _,
                }
                | Command::CloseSession(_)
                | Command::StopWanting(_)
                | Command::Ping { session: _, to: _ }
                | Command::ChangeTraffic { change: _, to: _ }
                | Command::EndTraffic { change: _ }
                | Command::Move {
                    mobility: _,
                    key: _,
                }
                | Command::Misbehave {
                    how: _,
                    count: _,
                    every: _,
                },
            )
            | Self::Uplink(
                Uplink::Connect {
                    cause: _,
                    s_tmsi: _,
                    nas: NasPdu(_),
                    attempt: _,
                    can_use_two: _,
                }
                | Uplink::Nas(NasPdu(_))
                | Uplink::HearsBetter(_)
                | Uplink::HearsSecond { .. }
                | Uplink::Arrive { .. }
                | Uplink::UsesSecond { .. }
                | Uplink::LostSecond { .. }
                | Uplink::Listen(_)
                | Uplink::Resume { .. }
                | Uplink::ListenForCall(_)
                | Uplink::StopListeningForCall(_)
                | Uplink::StopListening(_)
                | Uplink::Silence
                | Uplink::Release,
            )
            | Self::Downlink(
                Downlink::Heard(_)
                | Downlink::Reject { .. }
                | Downlink::Nas(NasPdu(_))
                | Downlink::SessionReady { .. }
                | Downlink::SessionReleased { .. }
                | Downlink::HandOver { .. }
                | Downlink::NewKey(_)
                | Downlink::Arrived
                | Downlink::UseSecond { .. }
                | Downlink::SecondServes(_)
                | Downlink::LeaveSecond
                | Downlink::Silence
                | Downlink::Signal
                | Downlink::Page(_)
                | Downlink::Rest { .. }
                | Downlink::CallResting(_)
                | Downlink::Resumed
                | Downlink::CannotResume
                | Downlink::Release
                | Downlink::NoConnection,
            ) => self.clone(),
            Self::Uplink(Uplink::Data {
                session,
                flow,
                packet,
            }) => Self::Uplink(Uplink::Data {
                session: *session,
                flow: *flow,
                packet: packet.without_keys(),
            }),
            Self::NotSent(uplink) => Self::NotSent(uplink.clone()),
            Self::Downlink(Downlink::Data {
                session,
                flow,
                packet,
            }) => Self::Downlink(Downlink::Data {
                session: *session,
                flow: *flow,
                packet: packet.without_keys(),
            }),
        }
    }
}

/// What the user of a phone makes it do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Start an initial registration (TS 24.501 §5.5.1.2). A phone that is registered, or
    /// about to be, drops its connection and its data sessions and starts again, with the
    /// keys that it still has.
    Register,
    /// Leave the network, and wait until it agrees (TS 24.501 §5.5.2.2).
    Deregister,
    /// Leave the network without waiting for an answer, because the phone is switched off. It
    /// comes back when it is told to register.
    SwitchOff,
    /// Stop everything at once without a word, as with an empty battery. The phone hears nothing
    /// until it is told to register or to misbehave. Whatever else it is told does not change that.
    Vanish {
        /// Whether it still has its keys then. One whose battery is empty has lost them, because a
        /// phone stores them for later only when it leaves (TS 24.501 §4.4.2.1).
        keeps_keys: bool,
    },
    /// Ask for a data session (TS 24.501 §6.4.1). A phone that is registering, or tries again
    /// by itself later, asks once it is registered.
    OpenSession {
        /// The number that the session gets.
        session: PduSessionId,
        /// What it should carry.
        session_type: SessionType,
        /// The data network. The core chooses if it is absent.
        dnn: Option<Dnn>,
    },
    /// Ask to release a data session (TS 24.501 §6.4.3).
    CloseSession(PduSessionId),
    /// Do not ask by itself again for this data session, or for any if absent, once it is lost. Nothing
    /// happens to one that is open. That is for a session that the network ends on purpose, because a
    /// phone without a connection could not tell this from a failure.
    StopWanting(Option<PduSessionId>),
    /// Send one ping, and wait for the answer.
    Ping {
        /// The data session to send it in.
        session: PduSessionId,
        /// The host to ask.
        to: Ipv4Addr,
    },
    /// Have these streams, or none, in place of its own and of those of all changes before. They hold
    /// until something [ends](Self::EndTraffic) them, also if the phone leaves and comes back.
    ChangeTraffic {
        /// The number of the change. Another one with the same number takes its place.
        change: u32,
        /// What it has instead.
        to: NewTraffic,
    },
    /// Go on with the traffic of before a change, where that would be by now.
    EndTraffic {
        /// The number of the change. All of them if absent.
        change: Option<u32>,
    },
    /// Move like this from now on, from where the phone is. That does not depend on what the phone
    /// does with the network, so it also moves while it is off.
    Move {
        /// Where it goes, and how.
        mobility: Mobility,
        /// Decides which random places it goes to.
        key: u64,
    },
    /// Do what no honest phone does, in place of any earlier misbehavior. It ends early if
    /// the phone is told to register, to leave or to switch off. If it sent something at
    /// the moment when it has to register, it waits for 1 ns, so that no answer to that gets
    /// in the way.
    ///
    /// Until the phone registers again, nobody can say in which state it is.
    Misbehave {
        /// What it does.
        how: Misbehavior,
        /// How many messages it sends.
        count: u32,
        /// The time between two of them. The first one goes out at once.
        every: Duration,
    },
}

/// What a phone does that no honest one does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Misbehavior {
    /// It sends again what it sent before, octet for octet. It needs to
    /// [remember](crate::Phone::remember) that.
    Replay,
    /// It asks to be registered, each time on a new connection, and never answers.
    Flood,
    /// It sends messages with random damage or of random octets, also with valid
    /// protection, and such packets if it has a data session.
    Malformed,
    /// It sends messages that it protects with keys that the network does not have.
    WrongKeys,
    /// It says that it comes from another gNB, each time with the next identity, to get the
    /// connection of a phone that really does. It does not have the key of that one.
    TakeOver,
    /// It restarts its modem because a host does not answer, and tells nobody that it goes. Only
    /// [apps](EachTry::RestartModem) do that, and no command.
    RestartModem,
    /// It asks the network although that told it to wait longer. Only [apps](Reaction::ignores_waits) do that, and no
    /// command.
    IgnoreWait,
}

/// What a phone has in place of its own traffic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NewTraffic {
    /// These streams, or none. The [key](Traffic::key) is always the same for a phone. That of each app is
    /// another one than in its own traffic and in all other changes. If the phone has traffic of its own,
    /// that says whether it is [real](Traffic::real).
    Streams(Box<Traffic>),
    /// Something that it also does by itself, or nothing if it does not know that.
    Behavior {
        /// The [name](crate::Behavior::name).
        name: Arc<str>,
        /// Tells the random numbers from those in its turns and in other changes.
        key: u64,
    },
}

/// The traffic that a phone has with a host. It serializes without sharing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traffic {
    /// The host, which has to understand [test traffic](rusty_core_codec::load).
    pub host: Ipv4Addr,
    /// Its streams, at most [`MAX_STREAMS`](rusty_core_codec::stream::MAX_STREAMS). Phones that have the same ones share them.
    pub apps: Arc<[App]>,
    /// Decides the random numbers. No other phone has the same.
    pub key: u64,
    /// Whether every packet is sent. Otherwise one message stands for each burst.
    pub real: bool,
    /// From when on nobody sends anything. What was sent before still arrives.
    pub until: Time,
}

/// What a phone and a host send each other for one app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    /// What it is called.
    pub name: Arc<str>,
    /// Decides the random numbers together with the [key of the phone](Traffic::key). No other
    /// name has the same.
    pub key: u64,
    /// The data session that it uses. It runs while the phone has this one.
    pub session: PduSessionId,
    /// What is sent, and when.
    pub stream: Stream,
    /// What it does if the host does not answer. `None` if the app does not notice, or if it waits for no answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<Arc<Reaction>>,
}

/// What an app does if its host does not answer. Its stream then fails: what it would usually send stays away,
/// and it sends only the burst that had no answer, again and again, until anything comes from the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    /// How long the app waits for an answer, from when it wants to send.
    pub answer_within: Duration,
    /// The longest time from then until it tries again.
    pub first_wait: Duration,
    /// How long each further wait is, in percent of the one before.
    pub grows_by_percent: u32,
    /// The waits do not get longer than this.
    pub longest_wait: Duration,
    /// The share of each wait that is random, in percent.
    pub random_percent: u8,
    /// How often it tries before it gives up. `None` if it never does.
    pub tries: Option<u32>,
    /// How long it sends nothing when it has given up. Then it goes on as before.
    pub rest_for: Duration,
    /// What it does each time.
    pub each_try: EachTry,
    /// Whether it asks the network at the time of its next try, although that told the phone to wait longer.
    pub ignores_waits: bool,
}

/// How an app tries again after its host did not answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EachTry {
    /// It sends the burst again.
    SendAgain,
    /// It closes its data session and opens it again first.
    ReopenSession,
    /// The phone restarts its modem first, and tells nobody that it goes.
    RestartModem,
}

/// What a phone tells the gNB over the radio.
///
/// This stands for the RRC messages of TS 38.331 and the packets on the radio, as far as
/// they matter to the core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Uplink {
    /// The phone connects.
    Connect {
        /// Why it connects.
        cause: RrcEstablishmentCause,
        /// Its temporary identity, if it has one (TS 24.501 §5.3.1.1).
        s_tmsi: Option<STmsi>,
        /// Its first message to the core.
        nas: NasPdu,
        /// A number of its own, if it dropped a connection to this gNB before. The gNB answers with
        /// [`Downlink::Heard`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u8>,
        /// Whether it can use a second gNB (TS 37.340 §4.1.3.3). A real gNB asks for that, and the
        /// phone answers with its `UECapabilityInformation` (TS 38.331 §5.6.1.3).
        #[serde(default, skip_serializing_if = "Not::not")]
        can_use_two: bool,
    },
    /// Another message to the core.
    Nas(NasPdu),
    /// A packet for the data network of a session.
    Data {
        /// The session.
        session: PduSessionId,
        /// The flow that the packet belongs to.
        flow: Qfi,
        /// The packet.
        packet: IpPacket,
    },
    /// The phone hears another gNB clearly better than this one. It stands for a measurement
    /// report (TS 38.331 §5.5.5) about event A3, and comes again as long as that is so.
    HearsBetter(NodeId),
    /// The phone could use a second gNB, or another one than its present one, or none any more. It
    /// stands for measurement reports about the events A4, A3 and A2, and comes again as long as that is
    /// so (TS 38.331 §5.5.4, TS 37.340 §7.2).
    HearsSecond {
        /// The gNBs that it hears well enough, the best one first. If it has a second gNB, they are
        /// clearly better than that.
        others: Vec<NodeId>,
        /// Whether it hears its second gNB too badly.
        #[serde(default, skip_serializing_if = "Not::not")]
        is_weak: bool,
    },
    /// The phone comes from another gNB. It stands for the `RRCReconfigurationComplete` that ends a
    /// reconfiguration with sync (TS 38.331 §5.3.5.3).
    Arrive {
        /// The identity that the phone got for this.
        identity: u16,
        /// Shows that it has the key for this gNB, see
        /// [`arrival_code`](rusty_core_codec::rrc::arrival_code).
        code: [u8; 4],
        /// Whether it keeps its first gNB, for which this one is the second. The gNB finds that by the identity,
        /// and needs this only if it does not know that.
        #[serde(default, skip_serializing_if = "Not::not")]
        stays: bool,
    },
    /// The phone uses the second gNB that it was told about. It stands for the
    /// `RRCReconfigurationComplete` for that one (TS 38.331 §5.3.5.3).
    UsesSecond {
        /// The identity that the phone has there.
        identity: u16,
    },
    /// The phone cannot use its second gNB. It stands for `SCGFailureInformation` (TS 38.331
    /// §5.7.3).
    LostSecond {
        /// The identity that the phone has there.
        identity: u16,
    },
    /// The phone has no connection, and listens for pages with this identity from now on. There
    /// is no such message in RRC: a real gNB sends a page to nobody in particular, and everyone
    /// in the cell hears it (TS 38.331 §5.3.2). Here the gNB has to know who that is.
    Listen(STmsi),
    /// The phone, which rested, needs its radio again, or only says that it is there. It stands for an
    /// `RRCResumeRequest` (TS 38.331 §5.3.13).
    Resume {
        /// The identity that it got for this.
        identity: InactiveRnti,
        /// Why it comes.
        cause: ResumeCause,
        /// Shows another gNB than the one that let it rest that it is that phone, see
        /// [`resume_code`](rusty_core_codec::rrc::resume_code). A real phone always sends it, but its last gNB does
        /// not look at it here.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<[u8; 2]>,
    },
    /// The phone rests and has come to this gNB without a word. It listens for calls with this identity. Like
    /// [`Self::Listen`], there is no such message in RRC.
    ListenForCall(InactiveRnti),
    /// The phone does not listen there any more with this identity, with which it rests or did so.
    StopListeningForCall(InactiveRnti),
    /// The phone does not listen there any more with this identity.
    StopListening(STmsi),
    /// The gNB does not hear the phone any more, which has vanished. The phone sends no such
    /// message. It stands for the end of its signal, which a gNB notices after a while.
    Silence,
    /// The phone drops the connection. There is no such message in RRC. It stands for
    /// what a gNB does to find out that a phone is gone.
    Release,
}

/// Why a phone that rested comes back (`ResumeCause`, TS 38.331 §6.2.2, as far as it has a reason here).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResumeCause {
    /// It was called.
    Called,
    /// It has something to say to the core.
    Signaling,
    /// It has a packet to send.
    Data,
    /// It says that it is there, or that it hears another gNB better.
    Update,
}

/// What the gNB tells a phone over the radio. See [`Uplink`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Downlink {
    /// The gNB has heard that the phone connects, with this number. What the phone hears before this belongs to a
    /// connection that it has dropped. It stands for the contention resolution of the random access, which repeats
    /// what the phone said of itself (TS 38.300 §8.1, §9.2.6, TS 38.331 §5.3.3.3). Only a phone that
    /// may still hear something old needs it.
    Heard(u8),
    /// The phone cannot connect.
    Reject {
        /// If the gNB has no room, after how many seconds the phone may try again.
        wait: Option<u8>,
    },
    /// A message from the core.
    Nas(NasPdu),
    /// A packet from the data network of a session.
    Data {
        /// The session.
        session: PduSessionId,
        /// The flow that the UPF put it in.
        flow: Qfi,
        /// The packet.
        packet: IpPacket,
    },
    /// The phone can use a session again that it had before. This stands for the RRC
    /// message that sets up the radio for it (TS 38.331 §5.3.5.6.5).
    SessionReady {
        /// The session.
        session: PduSessionId,
    },
    /// The radio has nothing for a session any more, but nobody told the phone that the session
    /// ended. This stands for the RRC message that releases it (TS 38.331 §5.3.5.6.4).
    SessionReleased {
        /// The session.
        session: PduSessionId,
    },
    /// The phone has to go to another gNB, with its data sessions. It stands for a
    /// reconfiguration with sync (TS 38.331 §5.3.5.5.2).
    HandOver {
        /// The gNB.
        to: NodeId,
        /// What that one says to the phone: how it recognizes it, and from which key the phone
        /// makes the next one.
        command: HandoverCommand,
        /// The sessions that do not move, because the core or the other gNB did not take them. They
        /// stay open, but the phone has to ask for their user plane there.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        without: Vec<PduSessionId>,
    },
    /// The phone has new keys for the core. From now on, the key that it shares with the gNB comes
    /// from those, with this count. It stands for a reconfiguration with sync in the same cell
    /// (TS 33.501 §6.9.2.3.2, §6.9.4.4), after which the phone has nothing to say here.
    NewKey(ChainingCount),
    /// The phone, which came from another gNB, has its connection here now. It stands for the end
    /// of the random access (TS 38.331 §5.3.5.3).
    Arrived,
    /// The phone also uses another gNB from now on. It stands for a reconfiguration with a secondary
    /// cell group (TS 38.331 §5.3.5.3).
    UseSecond {
        /// The other gNB.
        gnb: NodeId,
        /// What that one says to the phone.
        command: SecondGnbCommand,
        /// From which the phone makes the key for that gNB (TS 33.501 §6.10.3.1).
        counter: u16,
        /// The sessions that it has there.
        sessions: Vec<PduSessionId>,
    },
    /// The second gNB of the phone has these sessions from now on. It stands for a reconfiguration
    /// (TS 38.331 §5.3.5.3).
    SecondServes(Vec<PduSessionId>),
    /// The phone does not use its second gNB any more. It stands for a reconfiguration that releases
    /// the secondary cell group (TS 38.331 §5.3.5.4).
    LeaveSecond,
    /// The core looks for the phone with this identity (TS 38.331 §5.3.2). It is for phones
    /// without a connection.
    Page(STmsi),
    /// The phone lets go of the radio, but keeps its connection with the core and its sessions. It stands for an
    /// `RRCRelease` that suspends the connection (TS 38.331 §5.3.8.3).
    Rest {
        /// With which the phone comes back.
        identity: InactiveRnti,
        /// T380: how often it has to say that it is there.
        update_every: Duration,
        /// The other gNBs where the phone can rest without a word (`ran-NotificationAreaInfo`). Any of them calls
        /// it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        neighbors: Vec<NodeId>,
        /// From which key the phone makes the one for another gNB if it comes back there (TS 33.501
        /// §6.8.2.1.2).
        chaining_count: ChainingCount,
    },
    /// The gNB looks for the phone that rests with this identity (TS 38.331 §5.3.2).
    CallResting(InactiveRnti),
    /// The phone, which rested, has its radio again, as it was. It stands for an `RRCResume` (TS 38.331
    /// §5.3.13.4).
    Resumed,
    /// The gNB does not know the phone, which rested. It stands for an `RRCSetup`, with which the phone
    /// starts anew (TS 38.331 §5.3.13.7).
    CannotResume,
    /// The connection ends.
    Release,
    /// There is no connection for what the phone sent. It is no news if a release came before.
    NoConnection,
    /// Not sent by the gNB: it went off, and the phone hears nothing of it from now on.
    Silence,
    /// Not sent by the gNB: it is on again, and the phone hears it.
    Signal,
}

/// What a timer of a phone is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// T3510: the network neither accepted nor rejected the registration.
    Registration,
    /// T3521: the network did not let the phone go.
    Deregistration,
    /// T3520: the network did not react after the phone refused its challenge.
    Challenge,
    /// T3511: time for the next attempt to register.
    ShortPause,
    /// T3502: time to try again after many attempts.
    LongPause,
    /// T3247: time to forget that somebody refused the phone without protection.
    Refusal,
    /// T3516: the answer to a challenge is no longer of use.
    AnswerLifetime,
    /// T3519: time to conceal the permanent identity anew.
    SuciLifetime,
    /// T3517: the network did not answer a service request.
    Service,
    /// T3512: time to tell the network that the phone is still there.
    PeriodicUpdate,
    /// T3525: time to ask for a service again after many attempts.
    ServicePause,
    /// T3580 or T3582: the network did not answer a request about this data session.
    SessionAnswer(PduSessionId),
    /// Time to ask again for a data session that the phone gave up or lost.
    OpenAgain(PduSessionId),
    /// Nobody answered the ping with this number.
    PingAnswer(u16),
    /// Time for the next burst of the stream with this number.
    Burst(u8),
    /// Time to count what a host sends next in the stream with this number.
    Count(u8),
    /// The turn of what the phone does by itself is over.
    Turn,
    /// Look further for the place where a stream that was hidden goes on.
    GoOn(u8),
    /// By now, something should have come of the stream with this number, which a host begins. If nothing did,
    /// the host may not know of it.
    OrderAgain(u8),
    /// Time to look whether the host answered the stream with this number, or for what the app does if it did not.
    Answer(u8),
    /// Time for the next measurement of the cells around a phone that moves.
    Measurement,
    /// T304: the gNB to which the phone was handed over did not answer.
    Arrival,
    /// T304: the second gNB did not answer.
    SecondArrival,
    /// Time for the next message of a phone that misbehaves, or to register after that.
    Misbehave,
    /// T3540: the network did not end a connection that the phone does not use any more. Also for a
    /// phone that is switched off.
    Release,
    /// T3540: the network wants the phone to update its registration on a new connection, but did
    /// not end this one.
    ReleaseForUpdate,
    /// T302: the gNB may have room for the phone now.
    NoRoom,
    /// T310: the phone has heard nothing from its gNB for too long.
    Silence,
    /// T3346: the core may have time for the phone now.
    CoreIsBusy,
    /// T380: time for a phone that rests to tell its gNB that it is there.
    RestUpdate,
    /// T319: the gNB did not answer a phone that rested and wants to come back.
    Resume,
}

/// Why a phone refuses a challenge that comes with EAP (TS 24.501 §5.4.1.2.2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EapRefusal {
    /// Its home network did not make it, or not for this network.
    NotAccepted,
    /// The sequence number does not fit.
    WrongSequenceNumber,
    /// It cannot be read, or its code is wrong.
    Unusable,
}

/// How a phone hears its second gNB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MeasuredSecond {
    /// The second gNB.
    pub gnb: NodeId,
    /// How strong the phone receives it in dBm (TS 38.215 §5.1.1).
    pub rsrp: Level,
    /// How much stronger that is than everything else on its channel in dB (TS 38.215 §5.1.5).
    pub sinr: Level,
}

/// What a phone reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// The phone heard nothing from its gNB for a second, so its connection has failed (TS 38.331
    /// §5.3.10.3).
    RadioLinkFailed {
        /// The gNB.
        at: NodeId,
    },
    /// All gNBs that the phone may use are off, or too far away to hear. It waits for one.
    NoCell,
    /// The phone hears a gNB again, after [`Event::NoCell`].
    CellFound {
        /// The gNB.
        at: NodeId,
    },
    /// The network called the phone, which has no connection, because something waits for it.
    Paged,
    /// The network proved that it is genuine, and the phone answered its challenge.
    NetworkAuthenticated,
    /// The phone refused a challenge.
    ChallengeRefused(GmmCause),
    /// The phone refused a challenge that came with EAP.
    EapChallengeRefused(EapRefusal),
    /// Messages are protected from now on.
    Secured {
        /// How they are encrypted.
        ciphering: NasAlgorithm,
    },
    /// The phone refused to protect messages in the way that the network asked.
    SecurityRefused(GmmCause),
    /// The phone is registered.
    Registered {
        /// The temporary identity that it got.
        guti: Option<Guti>,
    },
    /// The phone may not use these slices, for which it asked.
    SlicesRefused(Vec<RefusedSlice>),
    /// The network changed the slices that the phone may use to these. Without any, the phone
    /// registers again once the network has ended the connection.
    SlicesChanged(Vec<Snssai>),
    /// The registration ended without success.
    RegistrationFailed(Failure),
    /// The phone will register again by itself.
    WillRetry {
        /// How long it waits before that.
        after: Duration,
    },
    /// The phone will ask by itself again for a data session that it gave up or lost.
    WillOpenAgain {
        /// The session.
        session: PduSessionId,
        /// How long it waits before that.
        after: Duration,
    },
    /// The phone dropped its connection, and stays registered.
    Disconnected(Failure),
    /// A registered phone without a connection asked for one, and the network serves it again.
    ServiceAccepted,
    /// The network accepted what a registered phone told it about a change.
    RegistrationUpdated,
    /// It did not get that far. The phone may still be registered.
    RegistrationUpdateFailed(Failure),
    /// The network does not serve the registered phone.
    ServiceRejected(GmmCause),
    /// The phone is not registered any more.
    Deregistered(Departure),
    /// The phone was told to leave, but is not registered. It does not try to register by
    /// itself any more.
    NothingToLeave,
    /// A message was dropped, because the phone may not trust it.
    Untrusted,
    /// The core sent something that cannot be read.
    Undecodable(DecodeError),
    /// Something arrived that does not fit what the phone is doing. It was
    /// dropped.
    Unexpected {
        /// The sender.
        from: NodeId,
    },
    /// The core reports a fault in what the phone sent.
    ReportedByCore(GmmCause),
    /// The phone could not send a message.
    NotSent(ProtectError),
    /// A data session is open.
    SessionOpened {
        /// Its number.
        session: PduSessionId,
        /// What it carries.
        session_type: SessionType,
        /// The address that the phone got.
        address: Option<PduAddress>,
        /// The data network.
        dnn: Option<Dnn>,
    },
    /// A data session that the phone was told to open did not open.
    SessionNotOpened {
        /// Its number.
        session: PduSessionId,
        /// Why.
        reason: SessionFailure,
    },
    /// The network changed an open data session.
    SessionChanged {
        /// Its number.
        session: PduSessionId,
        /// The most that its flows without a guaranteed rate may use together now.
        ambr: Ambr,
        /// Its flows whose number is not their 5QI, as they are now.
        flows: Vec<FlowDescription>,
    },
    /// The network wanted to change an open data session, and the phone left it as it was.
    SessionNotChanged {
        /// Its number.
        session: PduSessionId,
        /// Why.
        cause: SmCause,
    },
    /// An open data session is gone.
    SessionClosed {
        /// Its number.
        session: PduSessionId,
        /// Why.
        reason: SessionEnd,
    },
    /// The phone was told to close a data session, and did not.
    SessionNotClosed {
        /// Its number.
        session: PduSessionId,
        /// Why.
        reason: SessionFailure,
    },
    /// The core sent something about a data session that cannot be read.
    UndecodableSession(sm::DecodeError),
    /// The core reports a fault in what the phone sent about a data session.
    ReportedBySmf {
        /// The number of the session.
        session: PduSessionId,
        /// What is wrong.
        cause: SmCause,
    },
    /// A ping was answered.
    PingAnswered {
        /// The session that it was sent in.
        session: PduSessionId,
        /// The host.
        by: Ipv4Addr,
        /// How long that took.
        after: Duration,
    },
    /// Nobody answered a ping in time.
    PingNotAnswered {
        /// The session that it was sent in.
        session: PduSessionId,
        /// The host that should have.
        by: Ipv4Addr,
    },
    /// The phone was told to send a ping, and could not.
    PingNotSent {
        /// The session.
        session: PduSessionId,
        /// Why.
        reason: SendFailure,
    },
    /// The gNB has no room for the phone, which waits before it asks for a connection again.
    NoRoom {
        /// How long at most.
        after: Duration,
    },
    /// The phone lets go of the radio, because its gNB lets it rest. It stays connected with the core.
    Rests,
    /// The phone, which rested, has its radio again.
    Resumed,
    /// The gNB does not take the phone back, which rested. It goes on like one without a connection.
    NotResumed,
    /// The core has too much to do, so the phone waits before it asks for anything again.
    CoreIsBusy {
        /// How long at most.
        after: Duration,
    },
    /// The phone sent a burst of its traffic, or as much of it as the session may send. Nothing
    /// says so if that is nothing, but [`Event::AboveRate`] does.
    BurstSent {
        /// The session that it was sent in.
        session: PduSessionId,
        /// The [name](App::name) of its stream.
        stream: Arc<str>,
        /// How much it was, whether as real packets or as an example.
        amount: Amount,
    },
    /// It was time for a burst, and the phone could not send it. It tries again when the
    /// next one is due. Or it could not tell a host to begin a stream.
    BurstNotSent {
        /// The session.
        session: PduSessionId,
        /// The [name](App::name) of its stream.
        stream: Arc<str>,
        /// Why.
        reason: SendFailure,
    },
    /// A host did not answer an app in time, which now reacts.
    NoAnswer {
        /// The session.
        session: PduSessionId,
        /// The [name](App::name) of its stream.
        stream: Arc<str>,
        /// How often it has tried again since the host last answered.
        tries: u32,
        /// How long it sends nothing now.
        after: Duration,
        /// Whether it gives up. Then it goes on after that time with what it usually sends. Otherwise, it tries
        /// again.
        gives_up: bool,
    },
    /// The host answers again, after [`Event::NoAnswer`]. The app goes on with what it usually sends.
    AnswersAgain {
        /// The session.
        session: PduSessionId,
        /// The [name](App::name) of its stream.
        stream: Arc<str>,
    },
    /// The phone does this from now on, in a turn of its [habits](crate::Habits) or because it was told
    /// to. It says so when it begins, and when it opens a data session after it had none.
    Behaves {
        /// What the behavior is called.
        behavior: Arc<str>,
        /// The part of its day, if that has a name. `None` if the phone was told to.
        part: Option<Arc<str>>,
    },
    /// The phone was told to have other traffic, or to go on with that of before.
    TrafficChanged {
        /// The [names](App::name) of all streams that it has now.
        streams: Vec<Arc<str>>,
    },
    /// The phone told a host to begin a stream.
    TrafficOrdered {
        /// The session that it wants it in.
        session: PduSessionId,
        /// The [name](App::name) of the stream.
        stream: Arc<str>,
    },
    /// Traffic arrived that the phone had asked for.
    TrafficReceived {
        /// The session that it came in.
        session: PduSessionId,
        /// The [name](App::name) of its stream.
        stream: Arc<str>,
        /// How much it was.
        amount: Amount,
    },
    /// Traffic arrived that the phone already had.
    TrafficRepeated {
        /// The session that it came in.
        session: PduSessionId,
        /// The [name](App::name) of its stream.
        stream: Arc<str>,
        /// How much it was.
        amount: Amount,
    },
    /// Traffic arrived so late that the phone does not remember whether it already had it. Very much of the
    /// stream came since, and some of what was sent before is still missing.
    TrafficTooLate {
        /// The session that it came in.
        session: PduSessionId,
        /// The [name](App::name) of its stream.
        stream: Arc<str>,
        /// How much it was.
        amount: Amount,
    },
    /// The phone measured the cells around it.
    Measured {
        /// Where it is.
        position: Position,
        /// Its gNB, whether it has a connection or not.
        gnb: NodeId,
        /// How strong it receives the gNB in dBm (TS 38.215 §5.1.1).
        rsrp: Level,
        /// How much stronger that is than everything else in dB (TS 38.215 §5.1.5).
        sinr: Level,
        /// The same for its second gNB, if it has one or has just been told to use one.
        #[serde(skip_serializing_if = "Option::is_none")]
        second: Option<MeasuredSecond>,
    },
    /// The phone was told to move in another way, and leaves for this place.
    Moves {
        /// Where it is.
        from: Position,
        /// Where it goes first.
        to: Position,
    },
    /// The phone was told to move, but has no place. It hears its gNB everywhere.
    NotMoved,
    /// Its gNB handed the phone over to another one, with its data sessions.
    HandedOver {
        /// The new gNB.
        to: NodeId,
    },
    /// The gNB to which the phone was handed over did not answer, so the phone has no connection
    /// any more.
    NotArrived {
        /// That gNB.
        at: NodeId,
    },
    /// The phone is gone from one moment to the next, for example because its battery is empty. It
    /// tells nobody.
    Vanished,
    /// The phone is there again after it vanished.
    CameBack,
    /// Something was sent to the phone, which does not hear it because it vanished.
    NotHeard,
    /// The phone uses a second gNB, which has answered.
    UsesSecondGnb {
        /// The second gNB.
        gnb: NodeId,
    },
    /// The second gNB did not answer or does not know the phone, which told the first one.
    LostSecondGnb,
    /// The phone misbehaves on purpose. What it sends next is a part of that.
    Misbehaves(Misbehavior),
    /// The phone was told to replay messages, but does not know any that it sent.
    NothingToReplay,
    /// The phone dropped packets instead of sending them, because the session may not send more.
    AboveRate {
        /// The session.
        session: PduSessionId,
        /// The slice of the session.
        slice: Option<Snssai>,
        /// How much was dropped.
        amount: Amount,
    },
    /// A packet was dropped, because it is not an answer that the phone waits for.
    PacketDropped {
        /// The session that it came in.
        session: PduSessionId,
    },
}

const PAUSING: &str = "the phone asks for nothing for a minute, because the network did not answer";

/// Why a phone could not send a ping or a burst of traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum SendFailure {
    /// The phone is not registered.
    NotRegistered,
    /// The data session is not open.
    NotOpen,
    /// The session lost its user plane with an earlier connection, and the network did not
    /// bring it back, or too much waits for that.
    NoUserPlane,
    /// The session has no user plane, and the phone does not ask for one, because T3525 runs: the
    /// network did not answer its last service requests (TS 24.501 §5.6.1.7 a).
    Pausing,
    /// The phone has no IPv4 address in the session.
    NoIpv4Address,
    /// The rules of the session do not say in which flow to send it.
    NoFlow,
}

impl fmt::Display for SendFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotRegistered => "the phone is not registered",
            Self::NotOpen => "the session is not open",
            Self::NoUserPlane => "the session has no user plane",
            Self::Pausing => PAUSING,
            Self::NoIpv4Address => "the phone has no IPv4 address",
            Self::NoFlow => "the phone does not know which flow to use",
        })
    }
}

/// Why a data session is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum SessionEnd {
    /// The network released it, by itself or because the phone asked for it.
    Released(SmCause),
    /// The network released it with a command that has this fault, so its own cause is not
    /// known.
    ReleasedWithFault(SmCause),
    /// The phone forgot it without a word from the network that it is released.
    Dropped(SessionFailure),
}

impl fmt::Display for SessionEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Released(cause) => write!(f, "the network released it ({cause:?})"),
            Self::ReleasedWithFault(fault) => {
                write!(
                    f,
                    "the network released it with a faulty command ({fault:?})"
                )
            }
            Self::Dropped(failure) => failure.fmt(f),
        }
    }
}

/// Why something about a data session did not work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum SessionFailure {
    /// The network refused the request.
    Rejected(SmCause),
    /// The AMF could not pass the request on.
    NotForwarded(GmmCause),
    /// The network offered a session with a fault, and the phone asks to release it.
    Unusable(SmCause),
    /// The network could not handle the request.
    Aborted(SmCause),
    /// The network did not answer, however often the phone asked.
    NoAnswer,
    /// The phone did not ask, because T3525 runs: the network did not answer its last service
    /// requests (TS 24.501 §5.6.1.7 a).
    Pausing,
    /// The connection ended before the network answered.
    ConnectionLost,
    /// The phone is not registered any more, or registers again.
    RegistrationEnded,
    /// The phone is not registered, or gets no connection.
    NotConnected,
    /// The phone needed a connection, and the network refused it.
    ServiceRejected(GmmCause),
    /// The network does not have the session.
    UnknownToNetwork,
    /// The phone was told to close the session before it could ask for it.
    Withdrawn,
    /// The phone uses the number of the session already.
    InUse,
    /// The network told the phone to wait before it asks again.
    MustWait,
    /// There is no open session with this number.
    NotOpen,
}

impl fmt::Display for SessionFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rejected(cause) => return write!(f, "the network rejected it ({cause:?})"),
            Self::NotForwarded(cause) => {
                return write!(f, "the core could not pass the request on ({cause:?})");
            }
            Self::Unusable(cause) => {
                return write!(f, "the network offered it with a fault ({cause:?})");
            }
            Self::Aborted(cause) => {
                return write!(f, "the network could not handle the request ({cause:?})");
            }
            Self::ServiceRejected(cause) => {
                return write!(f, "the network does not serve the phone ({cause:?})");
            }
            Self::UnknownToNetwork => "the network does not have it",
            Self::NoAnswer => "the network did not answer",
            Self::Pausing => PAUSING,
            Self::ConnectionLost => "the connection ended too early",
            Self::RegistrationEnded => "the registration ended",
            Self::NotConnected => "the phone is not registered or has no connection",
            Self::Withdrawn => "the phone does not want it any more",
            Self::InUse => "the session is in use",
            Self::MustWait => "the phone has to wait before it asks again",
            Self::NotOpen => "the session is not open",
        })
    }
}

/// Why a phone is not registered any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Departure {
    /// It wanted to leave.
    Wanted,
    /// It is switched off.
    SwitchedOff,
    /// The network made it leave. It should say why.
    Removed(Option<GmmCause>),
    /// The network wants it to register again, which it does as soon as its connection has
    /// ended.
    ToRegisterAgain,
    /// The network does not believe any more that it is genuine.
    AuthenticationRejected,
}

impl fmt::Display for Departure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Wanted => "the phone wanted to leave",
            Self::SwitchedOff => "the phone is switched off",
            Self::Removed(Some(cause)) => {
                return write!(f, "the network made it leave ({cause:?})");
            }
            Self::Removed(None) => "the network made it leave",
            Self::ToRegisterAgain => "the network wants it to register again",
            Self::AuthenticationRejected => "the network rejected the authentication",
        })
    }
}

/// Why a registration or a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Failure {
    /// The network rejected the registration.
    Rejected(GmmCause),
    /// The network does not accept the phone's answer to the challenge, or does
    /// not want to challenge it again.
    AuthenticationRejected,
    /// The network could not prove that it is genuine.
    NetworkNotGenuine,
    /// The network did not answer in time.
    NoAnswer,
    /// The gNB turned the phone away.
    NoConnection,
    /// The connection ended too early.
    ConnectionLost,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rejected(cause) => return write!(f, "the network rejected it ({cause:?})"),
            Self::AuthenticationRejected => "the network rejected the authentication",
            Self::NetworkNotGenuine => "the network is not genuine",
            Self::NoAnswer => "the network did not answer in time",
            Self::NoConnection => "the gNB turned the phone away",
            Self::ConnectionLost => "the connection ended too early",
        })
    }
}
