//! What goes into and comes out of the state machine.

use alloc::vec::Vec;
use core::fmt;

use rusty_core_codec::{
    nas::{GmmCause, OpenError, ProtectError, RegistrationKind, ServiceType},
    ngap::{self, AmfUeNgapId, Cause, DecodeError, EncodeError, GlobalGnbId},
    sbi::{
        OverloadControl, RequestId, namf, nausf,
        neir::{self, EquipmentStatus},
        nnsacf,
        nnssf::{self, AreaSlices},
        npcf, nsmf, nudm,
    },
};
use rusty_core_node::{HideKeys, NodeId};
use rusty_core_types::{AmfSet, Guti, Imeisv, PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

/// What an operator tells the AMF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Make a phone leave the network (TS 24.501 §5.5.2.3). If it is registering, it is
    /// rejected.
    Deregister {
        /// The phone.
        supi: Supi,
        /// Why. It decides what the phone does next (TS 24.501 §5.5.2.3.2).
        cause: GmmCause,
    },
}

/// What the AMF and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the AMF, from whoever operates it.
    Command(Command),
    /// The octets of one NGAP message, to or from a gNB.
    N2(Vec<u8>),
    /// From whoever carries N2, in the name of the gNB: the association with it is lost.
    /// Tell both ends, because the gNB has to set up again.
    N2Lost,
    /// From whoever runs the AMF: whether it gets more messages than it can handle. What it does then is in
    /// [`Config::back_off`](crate::Config::back_off).
    Overloaded(bool),
    /// To or from a function that asks the AMF, such as an SMF.
    Namf(namf::Message),
    /// To or from the AUSF.
    Nausf(nausf::Message),
    /// To or from the equipment identity register.
    Neir(neir::Message),
    /// The AMF asks the NSACF whether slices have room for a phone.
    Nnsacf(nnsacf::Message),
    /// To or from the NSSF.
    Nnssf(nnssf::Message),
    /// To or from the PCF.
    Npcf(npcf::Message),
    /// To or from an SMF.
    Nsmf(nsmf::Message),
    /// To or from the UDM.
    Nudm(nudm::Message),
}

impl Message {
    /// What a function that the AMF asked says about how much it has to do.
    pub(crate) const fn overload(&self) -> Option<OverloadControl> {
        match self {
            Self::Nausf(message) => message.overload(),
            Self::Neir(message) => message.overload(),
            Self::Nnssf(message) => message.overload(),
            Self::Nnsacf(message) => message.overload(),
            Self::Npcf(message) => message.overload(),
            Self::Nsmf(message) => message.overload(),
            Self::Nudm(message) => message.overload(),
            Self::Command(_) | Self::N2(_) | Self::N2Lost | Self::Overloaded(_) | Self::Namf(_) => {
                None
            }
        }
    }
}

impl From<nausf::Message> for Message {
    fn from(message: nausf::Message) -> Self {
        Self::Nausf(message)
    }
}

impl From<nudm::Message> for Message {
    fn from(message: nudm::Message) -> Self {
        Self::Nudm(message)
    }
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::Command(Command::Deregister { supi: _, cause: _ })
            | Self::N2Lost
            | Self::Overloaded(_) => self.clone(),
            Self::N2(octets) => Self::N2(ngap::without_keys(octets)),
            Self::Namf(message) => Self::Namf(message.without_keys()),
            Self::Nausf(message) => Self::Nausf(message.without_keys()),
            Self::Neir(message) => Self::Neir(message.without_keys()),
            Self::Nnsacf(message) => Self::Nnsacf(message.without_keys()),
            Self::Nnssf(message) => Self::Nnssf(message.without_keys()),
            Self::Npcf(message) => Self::Npcf(message.without_keys()),
            Self::Nsmf(message) => Self::Nsmf(message.without_keys()),
            Self::Nudm(message) => Self::Nudm(message.without_keys()),
        }
    }
}

/// Shows only the length of an NGAP message, because it can hold the key of a
/// phone. The other messages hide their keys themselves.
impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(command) => command.fmt(f),
            Self::N2(octets) => write!(f, "N2({} octets)", octets.len()),
            Self::N2Lost => f.write_str("N2Lost"),
            Self::Overloaded(is_overloaded) => write!(f, "Overloaded({is_overloaded})"),
            Self::Namf(message) => message.fmt(f),
            Self::Nausf(message) => message.fmt(f),
            Self::Neir(message) => message.fmt(f),
            Self::Nnsacf(message) => message.fmt(f),
            Self::Nnssf(message) => message.fmt(f),
            Self::Npcf(message) => message.fmt(f),
            Self::Nsmf(message) => message.fmt(f),
            Self::Nudm(message) => message.fmt(f),
        }
    }
}

/// What the AMF waits for, with the phone that it is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {
    /// T3570: the phone has to say who it is.
    Identity(AmfUeNgapId),
    /// T3560: the phone has to answer a challenge or a Security Mode Command.
    Authentication(AmfUeNgapId),
    /// T3550: the phone has to confirm a Registration Accept.
    Accept(AmfUeNgapId),
    /// T3522: the phone has to confirm that it leaves.
    Removal(AmfUeNgapId),
    /// The AUSF, the UDM or the NSSF has to answer.
    Function(AmfUeNgapId),
    /// An SMF has to answer this question, or it gets it again.
    Smf(RequestId),
    /// The NSACF has to answer about slices that a phone left or gets back, or it hears it again.
    Seats(RequestId),
    /// The NSSF has to answer what the AMF says about all areas, or the AMF says it again.
    Report,
    /// T3555: the phone has to confirm other slices.
    Configuration(AmfUeNgapId),
    /// The gNB has to let the phone go.
    Release(AmfUeNgapId),
    /// T3513: a phone without a connection has to answer when it is called.
    Paging(Supi),
    /// The mobile reachable timer, and then the implicit de-registration timer: a phone without a
    /// connection has to say that it is still there.
    Reachability(Supi),
    /// The gNBs are asked for more or fewer phones, while the AMF has [too much to do](Message::Overloaded) and until it
    /// has recovered.
    Overload,
    /// The new gNB of a phone and the SMFs have to prepare a handover, and then the phone has to
    /// arrive. Or it moved already, and only the SMFs have to do something.
    Handover(AmfUeNgapId),
}

/// What the AMF reports about itself. It names a phone by the number that it gave
/// the connection on N2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// A gNB completed NG Setup.
    GnbAccepted(GlobalGnbId),
    /// A gNB was refused.
    GnbRefused {
        /// The gNB.
        gnb: GlobalGnbId,
        /// Why.
        cause: Cause,
    },
    /// The association with a gNB is lost, and with it the connections of its phones. It
    /// has to set up again.
    GnbLost(NodeId),
    /// A gNB lost what it knew about some or all of its phones, and the AMF ended their
    /// connections.
    GnbReset {
        /// The gNB.
        gnb: NodeId,
        /// Why, if it said so.
        cause: Option<Cause>,
    },
    /// A phone connected.
    PhoneConnected {
        /// The phone.
        phone: AmfUeNgapId,
        /// The gNB that it uses.
        gnb: NodeId,
    },
    /// A phone could not connect, because too many are there that did not prove who they are,
    /// or its first message is too long.
    PhoneTurnedAway(NodeId),
    /// A phone proved who it is.
    Authenticated(AmfUeNgapId),
    /// The register said whether the device of a phone may be used.
    DeviceChecked {
        /// The phone.
        phone: AmfUeNgapId,
        /// Its device.
        pei: Imeisv,
        /// What the register said.
        status: EquipmentStatus,
    },
    /// The register did not answer, and the phone goes on without the check.
    DeviceNotChecked {
        /// The phone.
        phone: AmfUeNgapId,
        /// Its device.
        pei: Imeisv,
    },
    /// A phone came back with a temporary identity that this AMF gave it, and proved
    /// with the keys from then that it is the same one.
    Recognized(AmfUeNgapId),
    /// A phone that proved who it is registers from the start, although it still counted as
    /// registered. It vanished and is back, for example. The AMF deletes what it had for it.
    StillRegistered(AmfUeNgapId),
    /// A phone asked to be registered.
    RegistrationRequested {
        /// The phone.
        phone: AmfUeNgapId,
        /// What it registers for.
        kind: RegistrationKind,
        /// Whether it asks the same again before it is registered.
        is_repeated: bool,
    },
    /// A phone was accepted, and counts as registered from now on.
    RegistrationAccepted(AmfUeNgapId),
    /// A registered phone wants to use the network again.
    ServiceRequested {
        /// The phone.
        phone: AmfUeNgapId,
        /// What for.
        kind: ServiceType,
    },
    /// The AMF serves a registered phone again.
    ServiceAccepted(AmfUeNgapId),
    /// The AMF calls a phone without a connection, through the gNBs where it can be.
    Paged {
        /// The phone.
        supi: Supi,
        /// How often it did so in a row, with this time.
        attempt: u8,
    },
    /// A phone did not answer when it was called, and the AMF gave up.
    NotReached(Supi),
    /// The AMF does not serve a phone that says it is registered. The phone has to register
    /// from the start if the cause says so.
    ServiceRefused {
        /// The phone.
        phone: AmfUeNgapId,
        /// Why.
        cause: GmmCause,
    },
    /// The gNB could not serve a registered phone, which loses its connection and stays
    /// registered.
    ServiceFailed {
        /// The phone.
        phone: AmfUeNgapId,
        /// Why, which the gNB should say.
        cause: Option<Cause>,
    },
    /// The NSSF says that from now on these slices may be used, and in which areas. An area
    /// without any is absent.
    SlicesAvailable(Vec<AreaSlices>),
    /// The NSSF does not answer what the AMF tells it about all areas, although the AMF said it
    /// several times. The AMF begins again a little later.
    NssfSilent,
    /// A registered phone confirmed that it may use only these slices from now on. If there are
    /// none, it registers again.
    SlicesChanged {
        /// The phone.
        phone: AmfUeNgapId,
        /// The slices.
        allowed: Vec<Snssai>,
    },
    /// A phone did not confirm such a change, although it was told several times. It loses the
    /// slices that went away, but gets no new ones before it is told again.
    SlicesNotConfirmed(AmfUeNgapId),
    /// The NSACF said that these slices have no room for a phone.
    SlicesFull {
        /// The phone.
        phone: AmfUeNgapId,
        /// The slices.
        slices: Vec<Snssai>,
    },
    /// The NSACF did not answer, and the phone gets its slices without being counted.
    SlicesNotCounted(AmfUeNgapId),
    /// Another set of AMFs has all slices of a phone. This AMF serves the phone all the same,
    /// with those that it has.
    BetterServedBy {
        /// The phone.
        phone: AmfUeNgapId,
        /// The set.
        set: AmfSet,
    },
    /// The gNB of this phone goes by a new limit for all its data sessions together.
    LimitChanged(AmfUeNgapId),
    /// The gNB of a phone does not.
    LimitNotChanged {
        /// The phone.
        phone: AmfUeNgapId,
        /// Why, if the gNB said so.
        cause: Option<Cause>,
    },
    /// A phone rests: its gNB let go of the radio, but not of the connection with the AMF. Only a gNB that was
    /// asked reports it.
    Rests(AmfUeNgapId),
    /// A phone that rested uses its radio again.
    RestsNoMore(AmfUeNgapId),
    /// The PCF does not decide about a phone, so the subscription counts.
    NoPolicy {
        /// The phone.
        supi: Supi,
        /// What the PCF says.
        error: npcf::AmError,
    },
    /// The number of registered phones changed to this, connected or not.
    RegisteredPhones(usize),
    /// A phone completed its registration.
    Registered {
        /// The phone.
        phone: AmfUeNgapId,
        /// Its new temporary identity.
        guti: Guti,
    },
    /// A phone was not registered.
    NotRegistered {
        /// The phone.
        phone: AmfUeNgapId,
        /// Why.
        reason: Failure,
    },
    /// A phone is not registered any more. If it is connected, the gNB is told to let it go,
    /// after the phone was told to leave where that is needed.
    ///
    /// A phone that is rejected has [`Event::NotRegistered`] instead.
    Deregistered {
        /// The phone, which need not be connected.
        supi: Supi,
        /// What made it leave.
        departure: Departure,
    },
    /// The AMF should make a phone leave that is not registered.
    NothingToDeregister(Supi),
    /// A gNB wants another one to take over a phone.
    HandoverStarted {
        /// The phone.
        phone: AmfUeNgapId,
        /// The new gNB.
        gnb: NodeId,
    },
    /// A gNB asked again for the handover of this phone that is under way. That goes on.
    HandoverUnderWay(AmfUeNgapId),
    /// A phone is at its new gNB.
    HandedOver {
        /// The phone, by its number at the old gNB. That connection ends now.
        phone: AmfUeNgapId,
        /// Its number from now on.
        new_number: AmfUeNgapId,
        /// The new gNB.
        gnb: NodeId,
    },
    /// Another gNB does not take over a phone after all.
    HandoverFailed {
        /// The phone, which keeps its connection to the old gNB unless that ends too.
        phone: AmfUeNgapId,
        /// Why.
        cause: Cause,
    },
    /// A gNB could not give a message to this phone, and the AMF does not send it again. The phone does not move,
    /// or not soon enough, or it is not a message that the AMF sent there lately, or the AMF did that already.
    NotRepeated(AmfUeNgapId),
    /// A phone moved to another gNB without the AMF, which sends its packets there now.
    PathSwitched {
        /// The phone.
        phone: AmfUeNgapId,
        /// The new gNB.
        gnb: NodeId,
    },
    /// A phone moved to another gNB, but the AMF or the SMFs do not serve it there.
    PathNotSwitched {
        /// The phone.
        phone: AmfUeNgapId,
        /// The new gNB.
        gnb: NodeId,
    },
    /// The new gNB of a phone does not know right which algorithms the phone supports. The old gNB
    /// may want to have it use weaker ones (TS 33.501 §6.7.3.1).
    WrongCapabilities(AmfUeNgapId),
    /// A phone did not answer, although it was asked several times. The AMF ends its
    /// connection. If it is registered or accepted, it stays known.
    PhoneSilent(AmfUeNgapId),
    /// The connection of a phone ended. The AMF remembers the temporary identity and the
    /// keys of a phone that was registered, unless it had to leave.
    PhoneReleased(AmfUeNgapId),
    /// A message of a phone was not accepted.
    UnreadableNas {
        /// The phone.
        phone: AmfUeNgapId,
        /// Why.
        error: OpenError,
    },
    /// A message of a phone was dropped, because it does not fit what the AMF is
    /// doing.
    UnexpectedNas(AmfUeNgapId),
    /// The AMF made a message for a phone that cannot be sent.
    NasNotSent {
        /// The phone.
        phone: AmfUeNgapId,
        /// Why.
        error: ProtectError,
    },
    /// A gNB named a phone in a way that does not fit what the AMF knows. The phones at that
    /// gNB with one of the numbers lose their connection.
    WrongPhone(Cause),
    /// A gNB reports a fault in what the AMF sent.
    ReportedByGnb {
        /// The gNB.
        gnb: NodeId,
        /// What went wrong, if it said so.
        cause: Option<Cause>,
    },
    /// The AMF could not send what an SMF had for a phone or its gNB, and told the SMF.
    TransferRefused(namf::Error),
    /// A phone got a session message back, because no SMF could get it.
    NotForwarded {
        /// The phone.
        phone: AmfUeNgapId,
        /// The session that the message is about.
        session: PduSessionId,
    },
    /// The AMF ended a data session, because the phone started anew, replaced it or is
    /// gone. The SMF is told as soon as it has a context for it.
    SessionGivenUp {
        /// The phone.
        supi: Supi,
        /// The session.
        session: PduSessionId,
    },
    /// An SMF did not answer what it was asked about a data session, also not when it was asked again.
    /// The AMF ends the session.
    SmfSilent {
        /// The phone.
        supi: Supi,
        /// The session.
        session: PduSessionId,
    },
    /// An SMF restarted. The sessions that it had before end.
    PeerRestarted(NodeId),
    /// An SMF said that a data session is gone, or restarted and has lost it.
    SessionReleased {
        /// The phone, which need not be connected.
        supi: Supi,
        /// The session.
        session: PduSessionId,
    },
    /// A message could not be accepted as NGAP. It was answered if the
    /// specification asks for that.
    Unreadable(DecodeError),
    /// A message was dropped, because the AMF does not handle its kind or did not
    /// ask for it, or because the gNB has not set up. It was answered if the specification
    /// asks for that.
    Ignored,
    /// The AMF made a message that cannot be encoded, and did not send it.
    NotSent(EncodeError),
}

/// What ended the registration of a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Departure {
    /// The phone wanted to leave.
    Wanted,
    /// The phone is switched off.
    SwitchedOff,
    /// The phone did not say for a long time that it is still there.
    Silent,
    /// The [operator](Command::Deregister) wanted it to leave, for this reason.
    Removed(GmmCause),
}

/// Why a phone was not registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Failure {
    /// It did not prove who it is, and got an Authentication Reject.
    Authentication,
    /// It got a Registration Reject with this cause.
    Rejected(GmmCause),
    /// It refused the Security Mode Command with this cause.
    SecurityModeRefused(GmmCause),
    /// The gNB could not serve it. It should say why.
    ContextNotSetUp(Option<Cause>),
    /// It wanted to leave before it was accepted.
    Left,
    /// It did not answer.
    NoAnswer,
    /// The gNB lost it or gave it up. It should say why.
    ConnectionLost(Option<Cause>),
}
