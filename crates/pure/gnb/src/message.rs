//! What a gNB exchanges with others and reports about itself.

use alloc::vec::Vec;
use core::{fmt, ops::Not, time::Duration};

use rusty_core_codec::{
    gtpu,
    ngap::{
        self, Cause, ChainingCount, DecodeError, EncodeError, NasPdu, NodeName, RanUeNgapId,
        RrcEstablishmentCause,
    },
    rate::Way,
    rrc::{HandoverCommand, InactiveRnti, SecondGnbCommand},
    session::{Ambr, ArpPriority, Protected, TrafficProtection},
    traffic::{Amount, IpPacket, TunnelDatagram},
    xnap,
};
use rusty_core_node::{HideKeys, NodeId};
use rusty_core_types::{PduSessionId, Qfi, STmsi, Snssai, Teid};
use serde::{Deserialize, Serialize};

use crate::{Capacity, Neighbor};

/// What a gNB receives and sends.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the gNB, from whoever operates it.
    Command(Command),
    /// The octets of one NGAP message, to or from the AMF.
    N2(Vec<u8>),
    /// From whoever carries N2, in the name of the AMF: the association with it is lost.
    /// Tell both ends. An AMF that alone forgets the gNB refuses every phone from there.
    N2Lost,
    /// One GTP-U packet, to or from a UPF.
    N3(TunnelDatagram),
    /// The octets of one `XnAP` message, to or from another gNB.
    Xn(Vec<u8>),
    /// One GTP-U packet, to or from another gNB: something for a phone that went from one of the two
    /// to the other, or about the tunnel for that (Xn-U).
    XnU(TunnelDatagram),
    /// From a phone.
    Uplink(Uplink),
    /// To a phone.
    Downlink(Downlink),
    /// From whoever carries the radio, in the name of a phone: this was not sent yet when the phone left
    /// the cell. In a real gNB, it never leaves its queue.
    NotSent(Downlink),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N2(octets) => Self::N2(ngap::without_keys(octets)),
            Self::N2Lost => Self::N2Lost,
            Self::N3(datagram) => Self::N3(datagram.without_keys()),
            Self::XnU(datagram) => Self::XnU(datagram.without_keys()),
            Self::Xn(octets) => Self::Xn(xnap::without_keys(octets)),
            Self::Uplink(uplink) => Self::Uplink(uplink.without_keys()),
            Self::Downlink(downlink) => Self::Downlink(downlink.without_keys()),
            // None carries a key.
            Self::Command(command) => Self::Command(command.clone()),
            Self::NotSent(downlink) => Self::NotSent(downlink.without_keys()),
        }
    }
}

/// Leaves out the octets of N2 and Xn, because some messages there carry a key.
impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(command) => command.fmt(f),
            Self::N2(octets) => write!(f, "N2({} octets)", octets.len()),
            Self::N2Lost => f.write_str("N2Lost"),
            Self::N3(datagram) | Self::XnU(datagram) => datagram.fmt(f),
            Self::Xn(octets) => write!(f, "Xn({} octets)", octets.len()),
            Self::Uplink(uplink) => uplink.fmt(f),
            Self::Downlink(downlink) => downlink.fmt(f),
            Self::NotSent(downlink) => write!(f, "NotSent({downlink:?})"),
        }
    }
}

/// What an operator tells the gNB.
///
/// A real gNB decides by itself which phones use two gNBs at once (TS 37.340 §10), from how well they
/// hear their cells and how much there is to do. The specifications do not say how.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Phones can go to this gNB too from now on. It changes nothing if the gNB knows it already.
    AddNeighbor {
        /// Who gets its messages.
        gnb: NodeId,
        /// What it is like.
        neighbor: Neighbor,
    },
    /// The gNB lets all phones go, takes no new ones, and [says](Event::ReadyToSwitchOff) when it can be
    /// switched off.
    SwitchOff,
    /// A phone goes to another gNB, whatever it hears. What it hears then counts again, so it can
    /// come back.
    HandOver {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        to: NodeId,
        /// Whether the phone hears that one well enough. A real gNB learns this from what the phone
        /// measures. If not, the phone stays.
        hears: bool,
    },
    /// A phone of this gNB uses another one too. If it uses a second one already, the other one
    /// takes its place.
    AddSecond {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        gnb: NodeId,
        /// The sessions that go there. If empty, all, or those that the present second gNB has.
        sessions: Vec<PduSessionId>,
        /// Whether the phone can hear that gNB at all, as for a handover.
        hears: bool,
    },
    /// Some sessions of a phone go to the other one of its two gNBs. The second gNB can only give
    /// sessions back.
    MoveSessions {
        /// The phone.
        phone: NodeId,
        /// The sessions that go to the second gNB.
        to_second: Vec<PduSessionId>,
        /// The sessions that go to the first gNB.
        to_first: Vec<PduSessionId>,
    },
    /// A phone does not use its second gNB any more. Either of the two can be told so.
    ReleaseSecond {
        /// The phone.
        phone: NodeId,
    },
    /// This gNB, the second one of a phone, wants another one to take its place.
    ReplaceSecond {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        gnb: NodeId,
    },
    /// It takes this many phones from now on, or any number. If there are more, they stay.
    TakePhones(Option<u32>),
    /// Its cell carries this much from now on. Flows with a guaranteed rate that have a place keep it.
    Carry(Capacity),
}

/// What a phone tells the gNB over the radio.
///
/// This stands for the RRC messages of TS 38.331 and the packets on the radio, which are
/// not encoded. Only what they carry for the core matters here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Uplink {
    /// The phone connects. It drops any connection it had.
    Connect {
        /// Why it connects.
        cause: RrcEstablishmentCause,
        /// Its temporary identity, if it has one.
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
        /// The flow that the phone put it in.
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
    /// The phone rests and has come here without a word. It listens for calls with this identity. Like
    /// [`Self::Listen`], there is no such message in RRC.
    ListenForCall(InactiveRnti),
    /// The phone does not listen here any more with this identity, with which it rests or did so.
    StopListeningForCall(InactiveRnti),
    /// The phone does not listen here any more with this identity.
    StopListening(STmsi),
    /// The gNB does not hear the phone any more, which has vanished. The phone sends no such
    /// message. It stands for the end of its signal, which the gNB notices only
    /// [after a while](Timer::Silence).
    Silence,
    /// The phone drops the connection. There is no such message in RRC. It stands for
    /// what a gNB does to find out that a phone is gone.
    Release,
}

/// NAS messages and packets carry no keys, so this changes nothing.
impl HideKeys for Uplink {
    fn without_keys(&self) -> Self {
        match self {
            Self::Connect {
                cause: _,
                s_tmsi: _,
                nas: NasPdu(_),
                attempt: _,
                can_use_two: _,
            }
            | Self::Nas(NasPdu(_))
            | Self::HearsBetter(_)
            | Self::HearsSecond { .. }
            | Self::Arrive { .. }
            | Self::UsesSecond { .. }
            | Self::LostSecond { .. }
            | Self::Listen(_)
            | Self::Resume { .. }
            | Self::ListenForCall(_)
            | Self::StopListeningForCall(_)
            | Self::StopListening(_)
            | Self::Silence
            | Self::Release => self.clone(),
            Self::Data {
                session,
                flow,
                packet,
            } => Self::Data {
                session: *session,
                flow: *flow,
                packet: packet.without_keys(),
            },
        }
    }
}

/// Why a phone that rested comes back (`ResumeCause`, TS 38.331 §6.2.2, as far as our phones have a reason).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResumeCause {
    /// It was called.
    Called,
    /// It has something to say to the core.
    Signaling,
    /// It has a packet to send.
    Data,
    /// It says that it is there, or that it has another gNB. Otherwise it goes on resting.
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
    /// The phone cannot connect, because the gNB cannot pass its first message on or has no room (TS 38.331
    /// §5.3.15).
    Reject {
        /// If there is no room, after how many seconds the phone may try again: 1 to 16.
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
    /// message that sets up the radio for it (TS 38.331 §5.3.5.6.5). For a new session, the
    /// NAS message that accepts it says enough.
    SessionReady {
        /// The session.
        session: PduSessionId,
    },
    /// The phone keeps a session, but the radio has nothing for it any more, because the core had
    /// the gNB release it without a word to the phone. This stands for the RRC message that
    /// releases it (TS 38.331 §5.3.5.6.4).
    SessionReleased {
        /// The session.
        session: PduSessionId,
    },
    /// The phone has to go to another gNB, with its sessions. It stands for a reconfiguration
    /// with sync (TS 38.331 §5.3.5.5.2).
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
    /// Not sent by a gNB. Whoever runs it says to a phone that it went off, so the phone hears nothing of
    /// it from now on.
    Silence,
    /// Not sent by a gNB. It is on again, and the phone hears it.
    Signal,
}

/// NAS messages and packets carry no keys, so this changes nothing.
impl HideKeys for Downlink {
    fn without_keys(&self) -> Self {
        match self {
            Self::Heard(_)
            | Self::Reject { .. }
            | Self::Nas(NasPdu(_))
            | Self::SessionReady { .. }
            | Self::SessionReleased { .. }
            | Self::HandOver { .. }
            | Self::NewKey(_)
            | Self::Arrived
            | Self::UseSecond { .. }
            | Self::SecondServes(_)
            | Self::LeaveSecond
            | Self::Silence
            | Self::Signal
            | Self::Page(_)
            | Self::Rest { .. }
            | Self::CallResting(_)
            | Self::Resumed
            | Self::CannotResume
            | Self::Release
            | Self::NoConnection => self.clone(),
            Self::Data {
                session,
                flow,
                packet,
            } => Self::Data {
                session: *session,
                flow: *flow,
                packet: packet.without_keys(),
            },
        }
    }
}

/// What a timer of a gNB is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// Ask the AMF again to accept this gNB.
    RetrySetup,
    /// The AMF has not let go of a phone that is gone, which has this number. Or it is not there
    /// yet.
    Release(RanUeNgapId),
    /// The phone with this number may have been quiet for long enough to let it go.
    Inactivity(RanUeNgapId),
    /// The gNB has not heard the phone with this number for a while. If it did not connect again
    /// meanwhile, it is gone.
    Silence(RanUeNgapId),
    /// The phone with this number may have been quiet for long enough to rest.
    Rest(RanUeNgapId),
    /// The phone with this number, which rests, should have said that it is there.
    RestGuard(RanUeNgapId),
    /// Call the phone with this number again, which rests.
    CallResting(RanUeNgapId),
    /// The last gNB of a phone should have said what it knows of it. The phone has this number here if it comes.
    Fetch(RanUeNgapId),
    /// The phone with this number should have moved to another gNB.
    Handover(RanUeNgapId),
    /// Ask the AMF again to switch the path of the phone with this number.
    PathSwitch(RanUeNgapId),
    /// Nobody said that no more packets come in this tunnel, whose phone has moved.
    Forwarding(Teid),
    /// Ask this gNB again for a connection over Xn.
    XnSetup(NodeId),
    /// A second gNB, or the phone that should use it, has not answered. The phone has this number on
    /// Xn.
    SecondGnb(xnap::UeXnapId),
    /// The first gNB of the phone with this number has not answered, or the phone has not come.
    Guest(RanUeNgapId),
    /// Nothing more comes for the sessions that the phone with this number does not have here any
    /// more, although it is still a phone of two gNBs.
    GuestSessions(RanUeNgapId),
    /// The first gNB of this guest was busy when this one wanted to give a session back.
    GiveBack(RanUeNgapId),
    /// The core has not said whether it sends the packets for the phone with this number to the gNB
    /// that serves each session.
    Paths(RanUeNgapId),
    /// The gNB is to be switched off, and does not wait any longer.
    SwitchOff,
}

/// What a gNB reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// The AMF accepted the gNB. Phones can connect from now on.
    SetupComplete {
        /// The name of the AMF.
        amf: NodeName,
    },
    /// The AMF refused the gNB.
    SetupRefused {
        /// Why, if the AMF said so.
        cause: Option<Cause>,
        /// How long the gNB waits before it tries again. `None` if it gave up.
        retry_after: Option<Duration>,
    },
    /// The association with the AMF is lost, and with it the connections of all phones. If
    /// the gNB was not refused before, it soon sets up again.
    AmfLost,
    /// The AMF lost what it knew about some or all phones, and the gNB let them go.
    Reset {
        /// Why, if the AMF said so.
        cause: Option<Cause>,
    },
    /// The gNB is to be switched off, and lets all phones go.
    SwitchingOff,
    /// It has no phones any more, or did not wait any longer. It can be switched off.
    ReadyToSwitchOff,
    /// The AMF neither accepted nor refused the gNB in time. The gNB asks again.
    SetupNotAnswered,
    /// A phone connected.
    PhoneConnected {
        /// The phone.
        phone: NodeId,
        /// The number that the gNB gave it.
        ran_ue_id: RanUeNgapId,
    },
    /// The AMF looks for a phone that listens here, and the gNB called it.
    PhonePaged {
        /// The phone.
        phone: NodeId,
    },
    /// A quiet phone rests from now on. The core only knows if it asked for it.
    PhoneRests {
        /// The phone.
        phone: NodeId,
    },
    /// A phone that rests said that it is there.
    PhoneStillRests {
        /// The phone.
        phone: NodeId,
    },
    /// The gNB called a phone that rests, because something waits for it.
    RestingPhoneCalled {
        /// The phone.
        phone: NodeId,
    },
    /// A phone that rested uses its radio again.
    PhoneResumed {
        /// The phone.
        phone: NodeId,
        /// Why it came.
        cause: ResumeCause,
        /// The gNB where it rested, if that is another one.
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<NodeId>,
    },
    /// A phone that rested at another gNB wants to come back here, and one that can be that one was
    /// asked about it.
    RestingPhoneWanted {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        from: NodeId,
    },
    /// A phone that rested here comes back at another gNB, which got what it needs for that.
    RestingPhoneGone {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        to: NodeId,
    },
    /// A phone that rested wants to come back, but neither this gNB nor another one knows it, or this one cannot
    /// serve it. It has to connect anew.
    PhoneNotResumed {
        /// The phone.
        phone: NodeId,
    },
    /// A phone was turned away, because the AMF has not accepted the gNB, the
    /// first message of the phone is too long, there are too many phones, or the AMF has too much to do.
    PhoneRejected {
        /// The phone.
        phone: NodeId,
        /// In the last two cases, how many seconds it has to wait.
        #[serde(skip_serializing_if = "Option::is_none")]
        wait: Option<u8>,
    },
    /// The gNB begins to turn phones away, because it has as many as it takes.
    Full,
    /// The gNB has no room for a phone that wants to come, whether from another gNB or not. What it answers comes
    /// after this.
    Refused,
    /// It takes phones again.
    Free,
    /// There is no room for the guaranteed rate of a flow, also not in place of less important ones. The
    /// rest of its data session goes on, but not at a second gNB.
    FlowRefused {
        /// Where there is none.
        full: Room,
        /// The phone, if it is here already.
        phone: Option<NodeId>,
        /// The data session.
        session: PduSessionId,
        /// Its slice.
        slice: Snssai,
        /// The flow.
        flow: Qfi,
        /// Whether it stays with the rate that it had, because it only wanted a higher one.
        stays: bool,
        /// How important it is.
        importance: ArpPriority,
    },
    /// The gNB ended a flow with a guaranteed rate, because a more important one needs the room.
    FlowEnded {
        /// Where the other one had none.
        full: Room,
        /// The phone.
        phone: NodeId,
        /// The data session.
        session: PduSessionId,
        /// Its slice.
        slice: Snssai,
        /// The flow.
        flow: Qfi,
        /// How important it is.
        importance: ArpPriority,
        /// How important the other one is.
        other: ArpPriority,
    },
    /// The cell carries less than before, or a data session came back from the second gNB of its phone, and the gNB
    /// cannot keep the guaranteed rate of a flow. It treats it as one without.
    RateNotKept {
        /// Where there is no room for it.
        full: Room,
        /// The phone.
        phone: NodeId,
        /// The data session.
        session: PduSessionId,
        /// Its slice.
        slice: Snssai,
        /// The flow.
        flow: Qfi,
        /// How important it is.
        importance: ArpPriority,
    },
    /// It can keep the rate again.
    RateKeptAgain {
        /// The phone.
        phone: NodeId,
        /// The data session.
        session: PduSessionId,
        /// Its slice.
        slice: Snssai,
        /// The flow.
        flow: Qfi,
        /// How important it is.
        importance: ArpPriority,
    },

    /// The AMF has too much to do, so the gNB turns away many of the phones that nobody calls and that have no priority.
    AmfOverloaded {
        /// How many percent of them. All if absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        reduction: Option<u8>,
    },
    /// The AMF takes all phones again, or did not say which ones it does not want.
    AmfRecovered,
    /// The gNB has what it needs from the AMF to serve a phone.
    PhoneContextSetUp {
        /// The phone.
        phone: NodeId,
    },
    /// All data sessions of a phone together may use another rate.
    PhoneLimited {
        /// The phone.
        phone: NodeId,
        /// The most that they may use now.
        limit: Ambr,
    },
    /// A phone can use a data session.
    SessionSetUp {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
        /// How the SMF wants its packets protected on the radio, if it says that.
        wanted: Option<TrafficProtection>,
        /// How the gNB protects them. The simulated radio only signals it.
        protected: Option<Protected>,
    },
    /// The SMF wants the packets of a session protected in another way than the old gNB of the phone
    /// said (TS 33.501 §6.6.1).
    ProtectionChanged {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
        /// What the SMF wants.
        wanted: TrafficProtection,
        /// What the gNB does now. Absent if it cannot do what is wanted, so that it lets the session go.
        protected: Option<Protected>,
    },
    /// The gNB cannot serve a data session of a phone, and told the SMF why.
    SessionNotSetUp {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
        /// Why.
        cause: Cause,
    },
    /// The core changed a data session.
    SessionModified {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
    },
    /// The gNB cannot change a data session of a phone as the core wants, and told the SMF why.
    /// The session stays as it was.
    SessionNotModified {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
        /// Why.
        cause: Cause,
    },
    /// The core ended a data session.
    SessionReleased {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
    },
    /// The gNB is connected to another one over Xn. If it was before, the other one asked again,
    /// usually because it started anew.
    XnSetUp {
        /// The other gNB.
        gnb: NodeId,
    },
    /// Another gNB does not want a connection over Xn. If there was one, it is gone.
    XnRefused {
        /// The other gNB.
        gnb: NodeId,
        /// Why. It should say so.
        cause: Option<xnap::Cause>,
        /// After what time the gNB asks again.
        retry_after: Duration,
    },
    /// The gNB turned down the connection over Xn that another one asked for, or an answer that
    /// came from somebody else. If there was a connection, it is gone.
    XnNotSetUp {
        /// The other gNB.
        gnb: NodeId,
        /// Why.
        cause: xnap::Cause,
    },
    /// Another gNB did not answer the request for a connection over Xn, which the gNB sends again.
    XnNotAnswered {
        /// The other gNB.
        gnb: NodeId,
    },
    /// Another gNB sent something that is not a valid message.
    XnUndecodable {
        /// The other gNB.
        gnb: NodeId,
        /// What is wrong.
        error: xnap::DecodeError,
    },
    /// Another gNB reports a fault in what this one sent.
    ReportedByGnb {
        /// The other gNB.
        gnb: NodeId,
        /// What went wrong, if it said so.
        cause: Option<xnap::Cause>,
    },
    /// A phone is no longer connected, and has no data session here any more.
    PhoneReleased {
        /// The phone.
        phone: NodeId,
        /// The number that the gNB gave it.
        ran_ue_id: RanUeNgapId,
        /// Why.
        reason: ReleaseReason,
    },
    /// The gNB asked another one to take over a phone, or the AMF to arrange that.
    HandoverRequested {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        to: NodeId,
        /// Whom it asked.
        path: HandoverPath,
    },
    /// The operator wants a phone at another gNB, which does not happen. The phone stays.
    HandoverNotStarted {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        to: NodeId,
        /// Why.
        why: WhyNoHandover,
    },
    /// The other gNB does not take over the phone, which stays.
    HandoverFailed {
        /// The phone.
        phone: NodeId,
        /// Why, if whoever was asked said so.
        cause: Option<HandoverCause>,
    },
    /// The other gNB is ready, and the gNB told the phone to go there.
    PhoneSentAway {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        to: NodeId,
    },
    /// The gNB is ready for a phone that comes from another one.
    PhoneExpected {
        /// The number that the gNB gave it.
        ran_ue_id: RanUeNgapId,
    },
    /// The gNB cannot take over a phone from another one.
    PhoneNotTaken {
        /// Why.
        cause: HandoverCause,
    },
    /// A phone came from another gNB.
    PhoneArrived {
        /// The phone.
        phone: NodeId,
        /// The number that the gNB gave it.
        ran_ue_id: RanUeNgapId,
    },
    /// The core sends the packets for a phone here now. It came over Xn, and the old gNB was told
    /// that it can forget the phone.
    PathSwitched {
        /// The phone.
        phone: NodeId,
    },
    /// A phone did not come from another gNB in time. The gNB asks the AMF to let it go, unless it
    /// would have come over Xn, because then the AMF does not know about that.
    PhoneNotArrived {
        /// The number that the gNB gave it.
        ran_ue_id: RanUeNgapId,
    },
    /// The AMF did not answer when the gNB asked it several times to let a phone go. The gNB
    /// has forgotten the phone, but the AMF may still take it for connected.
    ReleaseNotAnswered {
        /// The number that the gNB gave the phone.
        ran_ue_id: RanUeNgapId,
    },
    /// The gNB asked another one to serve a phone too.
    SecondGnbRequested {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        gnb: NodeId,
    },
    /// A phone does not get another gNB as its second one.
    SecondGnbNotAdded {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        gnb: NodeId,
        /// Why, if the other gNB said so.
        cause: Option<xnap::Cause>,
    },
    /// A phone uses another gNB too.
    SecondGnbAdded {
        /// The phone.
        phone: NodeId,
        /// The other gNB.
        gnb: NodeId,
    },
    /// The second gNB of a phone has other sessions, or knows what the core has changed.
    SecondGnbChanged {
        /// The phone.
        phone: NodeId,
        /// The second gNB.
        gnb: NodeId,
    },
    /// The second gNB of a phone did not change all that it should.
    SecondGnbNotChanged {
        /// The phone.
        phone: NodeId,
        /// The second gNB.
        gnb: NodeId,
        /// Why, if that one said so.
        cause: Option<xnap::Cause>,
    },
    /// A phone uses only this gNB again, or the second one has changed.
    SecondGnbReleased {
        /// The phone.
        phone: NodeId,
        /// The gNB that was the second one.
        gnb: NodeId,
    },
    /// The core sends the packets of a session of a phone with two gNBs to this one from now on.
    PathMoved {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
        /// The gNB, which is the second one of the phone or the one that reports this.
        gnb: NodeId,
    },
    /// The core does not send the packets of a session to the gNB that serves it.
    PathNotMoved {
        /// The phone.
        phone: NodeId,
        /// The session.
        session: PduSessionId,
    },
    /// One of the two gNBs of a phone did not answer when the other one asked it several times to
    /// end that. This one has forgotten it.
    SecondGnbNotAnswered {
        /// The other gNB.
        gnb: NodeId,
    },
    /// The gNB cannot do what the operator wants.
    CommandIgnored {
        /// The phone.
        phone: NodeId,
    },
    /// The gNB is ready for a phone of another one, which uses both.
    GuestExpected {
        /// The first gNB of the phone.
        gnb: NodeId,
    },
    /// The gNB cannot serve a phone of another one.
    GuestNotTaken {
        /// The first gNB of the phone.
        gnb: NodeId,
        /// Why.
        cause: xnap::Cause,
    },
    /// A phone of another gNB uses this one too.
    GuestArrived {
        /// The phone.
        phone: NodeId,
    },
    /// A phone of another gNB has other sessions here, or the core has changed them.
    GuestChanged {
        /// The first gNB of the phone.
        gnb: NodeId,
    },
    /// The first gNB of a phone does not want what this one asked for.
    GuestNotChanged {
        /// The first gNB of the phone.
        gnb: NodeId,
        /// Why, if that one said so.
        cause: Option<xnap::Cause>,
    },
    /// The gNB does not serve a phone of another one any more.
    GuestLeft {
        /// The first gNB of the phone.
        gnb: NodeId,
        /// The phone, if it had come.
        phone: Option<NodeId>,
    },
    /// A message was dropped, because its sender should not have sent it now.
    Unexpected {
        /// The sender.
        from: NodeId,
    },
    /// A phone claimed to be one that comes from another gNB, but does not have its key. The gNB goes
    /// on waiting for the right one.
    ArrivalRefused {
        /// The phone that made the claim.
        phone: NodeId,
    },
    /// The AMF sent something that is not a valid message.
    Undecodable(DecodeError),
    /// The AMF named a phone in a way that does not fit what the gNB knows.
    WrongPhone(Cause),
    /// The AMF reports a fault in what the gNB sent.
    ReportedByAmf(Option<Cause>),
    /// The gNB could not encode a message, because a phone sent too much.
    Unsendable(EncodeError),
    /// A packet to or from a phone was dropped.
    PacketDropped(DropReason),
    /// Packets were dropped, because the phone may not use more.
    AboveRate {
        /// The phone.
        phone: NodeId,
        /// The session that they are in.
        session: PduSessionId,
        /// The slice of the session.
        slice: Option<Snssai>,
        /// Whether they are from or for the phone.
        way: Way,
        /// Which limit they are above.
        rate: Rate,
        /// How much was dropped.
        amount: Amount,
    },
    /// A UPF or another gNB sent a packet in a tunnel that cannot be read. It was answered if the specification asks
    /// for that.
    UnreadableTunnelPacket(gtpu::DecodeError),
    /// Nothing more comes in this tunnel, because the phone has moved to another gNB. The UPF says
    /// so to the old gNB, and that one to the new one.
    TunnelEnded(Teid),
    /// Nobody said in time that nothing more comes in this tunnel, whose phone has moved. The gNB
    /// goes on as if somebody had.
    TunnelNotEnded(Teid),
    /// The UPF or another gNB does not know this tunnel, in which the gNB sent it a packet.
    TunnelLost(Teid),
}

/// How two gNBs arrange a handover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum HandoverPath {
    /// Through the AMF.
    N2,
    /// Between them.
    Xn,
}

/// Why a gNB does not even try to hand over a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum WhyNoHandover {
    /// It is the gNB that serves the phone.
    AlreadyThere,
    /// The phone has no connection here, or the core does not know it yet.
    NoConnection,
    /// The phone has no data session, which a request has to name.
    NoSession,
    /// The gNB does not know the other one.
    NotNeighbor,
    /// Another handover of the phone is under way, or the AMF may still get a request to switch its
    /// path to here.
    Busy,
    /// It cannot reach the AMF, or say what it has to.
    NotSent,
    /// The phone does not hear the other one: it does not move, may not use that one, or that one is too weak
    /// where the phone is.
    NotHeard,
}

/// Why a handover does not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HandoverCause {
    /// The AMF or this gNB said so on N2.
    N2(Cause),
    /// One of the two gNBs said so on Xn.
    Xn(xnap::Cause),
}

/// What limits the traffic of a phone: the lower one of the first two for all flows without a
/// guaranteed rate together (TS 23.501 §5.7.2.6), the third one for each of the others, and the last one for
/// both, if the slice has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Rate {
    /// What the AMF said for the phone (UE-AMBR).
    Phone,
    /// The sum of what the SMF said for each session (Session-AMBR).
    Sessions,
    /// The most that a flow with a guaranteed rate may use (MFBR, TS 23.501 §5.7.2.5).
    Flow(Qfi),
    /// The most that all flows in the slice may use together (UE-Slice-MBR, TS 23.501 §5.7.1.10).
    Slice,
}

/// What has no room for a guaranteed rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Room {
    /// The cell, with those of all phones.
    Cell,
    /// What the phone may use in the slice, with its other ones there (TS 23.501 §5.7.1.10).
    SliceRate,
}

/// Why a packet was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DropReason {
    /// The phone has no such data session.
    UnknownSession,
    /// It came in a tunnel that does not exist.
    UnknownTunnel,
    /// It is in no flow of its data session.
    UnknownFlow,
    /// Its tunnel leads to a UPF that the gNB does not know.
    NoRoute,
    /// It does not fit in a tunnel.
    TooLong,
    /// The phone is on its way to or from another gNB.
    BetweenGnbs,
    /// It was not sent yet when the phone lost its connection.
    NotSent,
    /// The phone rests, and too many packets wait for it already.
    Resting,
    /// It waited for a phone that rested and did not come.
    NotReached,
}

/// Why a phone is no longer connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReleaseReason {
    /// The AMF asked for it. It should say why.
    Command(Option<Cause>),
    /// The phone dropped the connection.
    PhoneLost,
    /// The gNB does not hear the phone any more.
    PhoneSilent,
    /// The phone rested, and did not come when it was called, or did not say in time that it is there.
    NotReached,
    /// The phone should rest, but went on as if it had a radio.
    MissedRest,
    /// The phone connected again.
    Reconnected,
    /// The gNB and the AMF do not agree on its numbers (TS 38.413 §10.6).
    Mismatch,
    /// The AMF did not accept its first message, so it does not know the phone.
    NotAccepted,
    /// The AMF reset the connection.
    Reset,
    /// The association with the AMF is lost.
    AmfLost,
    /// The gNB is being switched off, and the AMF has not let the phone go in time.
    SwitchedOff,
    /// It was sent to another gNB, and neither the AMF nor that one said in time that it arrived.
    HandoverExpired,
    /// It is at another gNB, which said so over Xn.
    HandedOver,
    /// It came over Xn, but the core did not send its packets here.
    PathNotSwitched,
}
