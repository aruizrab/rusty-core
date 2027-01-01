//! The messages (TS 24.501 §8.3).
//!
//! To add one, write its type and its [`Convert`], and add a row to `bodies!`. Then
//! add it to `samples.rs` and `any.rs` of the tests, which every check uses.

use alloc::vec::Vec;

use oxirush_nas::{Error as WireError, nas_5gs as wire};
use rusty_core_types::{Dnn, PduSessionId, Snssai};
use wire::GsmMessage as Wire;

use super::{
    DecodeError, EncodeError, Fault, FlowChange, FlowDescription, IntegrityRates, NotChanged,
    PduAddress, QosRule, RuleChange, SmCause, SscModes, Transaction,
    elements::{
        address_from_wire, address_to_wire, ambr_from_wire, ambr_to_wire, back_off_from_wire,
        back_off_to_wire, rates_from_wire, rates_to_wire, session_type_from_wire,
        session_type_to_wire, ssc_mode_from_wire, ssc_mode_to_wire, ssc_modes_from_wire,
        ssc_modes_to_wire,
    },
    error::Header,
    qos::{
        change_flows, change_rules, changes_from_wire, changes_to_wire, check_flows,
        flows_from_wire, flows_to_wire, rule_changes_from_wire, rule_changes_to_wire,
        rules_from_wire, rules_to_wire,
    },
};
use crate::{
    nas::{
        Side, Timer,
        convert::{dnn_from_wire, dnn_to_wire, slice_from_wire, slice_to_wire},
    },
    session::{Ambr, SessionType, SscMode},
};

/// Extended protocol discriminator of session management (TS 24.007 §11.2.3.1.1A).
const SESSION_MANAGEMENT: u8 = 0x2E;
/// The most that a transport message can carry (TS 24.501 §9.11.3.39).
const MAX_LEN: usize = u16::MAX as usize;

/// One message, between our type and that of the crate that knows the octets.
trait Convert: Sized {
    type Wire;

    fn from_wire(wire: Self::Wire) -> Result<Self, Fault>;
    fn to_wire(&self) -> Result<Self::Wire, EncodeError>;
}

/// A message about one data session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// The session. `None` is the number 0, which names none.
    pub session: Option<PduSessionId>,
    /// The procedure of the phone that the message belongs to, or `None` if the
    /// network started it.
    pub transaction: Option<Transaction>,
    /// What it says.
    pub body: Body,
}

/// Lists the messages, each with its number and who can receive it.
macro_rules! bodies {
    ($($name:ident is $wire:ident = $code:path, for $($receiver:ident)|+;)*) => {
        /// What a message says. Every type that is implemented is here.
        #[derive(Clone, Debug, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum Body {
            $(
                #[doc = concat!("See [`", stringify!($name), "`].")]
                $name($name),
            )*
        }

        impl Body {
            /// The type of each message (TS 24.501 §9.7).
            const CODES: &[u8] = &[$($code),*];

            /// Whether this side can receive messages of this type (TS 24.501 §8.3).
            pub(super) const fn is_type_for(code: u8, receiver: Side) -> bool {
                match code {
                    $($code => matches!(receiver, $(Side::$receiver)|+),)*
                    _ => false,
                }
            }

            /// Whether this side can receive the message. If not, its type counts as one
            /// that does not exist (TS 24.501 §7.4).
            #[must_use]
            pub const fn is_for(&self, receiver: Side) -> bool {
                match self {
                    $(Self::$name(_) => Self::is_type_for($code, receiver),)*
                }
            }

            fn from_wire(message: Wire, code: u8) -> Result<Self, Fault> {
                match message {
                    $(Wire::$wire(message) => $name::from_wire(*message).map(Self::$name),)*
                    _ => Err(Fault::UnknownType(code)),
                }
            }

            fn to_wire(&self) -> Result<Wire, EncodeError> {
                match self {
                    $(Self::$name(message) => message.to_wire().map(|m| Wire::$wire(m.into())),)*
                }
            }
        }

        $(
            impl From<$name> for Body {
                fn from(message: $name) -> Self {
                    Self::$name(message)
                }
            }
        )*
    };
}

bodies! {
    EstablishmentRequest is PduSessionEstablishmentRequest = Message::ESTABLISHMENT_REQUEST,
        for Network;
    EstablishmentAccept is PduSessionEstablishmentAccept = Message::ESTABLISHMENT_ACCEPT,
        for Phone;
    EstablishmentReject is PduSessionEstablishmentReject = Message::ESTABLISHMENT_REJECT,
        for Phone;
    ModificationCommand is PduSessionModificationCommand = Message::MODIFICATION_COMMAND,
        for Phone;
    ModificationComplete is PduSessionModificationComplete = Message::MODIFICATION_COMPLETE,
        for Network;
    ModificationCommandReject is PduSessionModificationCommandReject =
        Message::MODIFICATION_COMMAND_REJECT, for Network;
    ReleaseRequest is PduSessionReleaseRequest = Message::RELEASE_REQUEST, for Network;
    ReleaseReject is PduSessionReleaseReject = Message::RELEASE_REJECT, for Phone;
    ReleaseCommand is PduSessionReleaseCommand = Message::RELEASE_COMMAND, for Phone;
    ReleaseComplete is PduSessionReleaseComplete = Message::RELEASE_COMPLETE, for Network;
    Status is FiveGsmStatus = Message::STATUS, for Phone | Network;
}

impl Message {
    // Types of messages (TS 24.501 §9.7).
    pub(super) const ESTABLISHMENT_REQUEST: u8 = 193;
    pub(super) const ESTABLISHMENT_ACCEPT: u8 = 194;
    pub(super) const ESTABLISHMENT_REJECT: u8 = 195;
    pub(super) const MODIFICATION_COMMAND: u8 = 203;
    pub(super) const MODIFICATION_COMPLETE: u8 = 204;
    pub(super) const MODIFICATION_COMMAND_REJECT: u8 = 205;
    pub(super) const RELEASE_REQUEST: u8 = 209;
    pub(super) const RELEASE_REJECT: u8 = 210;
    pub(super) const RELEASE_COMMAND: u8 = 211;
    pub(super) const RELEASE_COMPLETE: u8 = 212;
    const STATUS: u8 = 214;
    // These are not implemented, but the checks of the header know them.
    pub(super) const AUTHENTICATION_COMMAND: u8 = 197;
    pub(super) const AUTHENTICATION_COMPLETE: u8 = 198;
    pub(super) const AUTHENTICATION_RESULT: u8 = 199;
    pub(super) const MODIFICATION_REQUEST: u8 = 201;
    pub(super) const MODIFICATION_REJECT: u8 = 202;

    /// Decodes a message, which must take up all the octets.
    ///
    /// This does not know who received it. So a message whose content is correct can still
    /// be for the other side, which [`Body::is_for`] tells, or have a transaction or a session
    /// that does not fit (TS 24.501 §7.3). Whoever receives it checks that.
    ///
    /// # Errors
    ///
    /// If the message cannot be accepted. [`DecodeError::answer`] gives the message
    /// to answer with.
    pub fn decode(octets: &[u8]) -> Result<Self, DecodeError> {
        let (session, transaction, code) = match *octets {
            [discriminator, ..] if discriminator != SESSION_MANAGEMENT => {
                return Err(DecodeError::early(Fault::WrongProtocol));
            }
            [_, session, transaction, code, ..] => (session, transaction, code),
            _ => return Err(DecodeError::early(Fault::TooShort)),
        };
        if transaction == u8::MAX {
            return Err(DecodeError::early(Fault::ReservedTransaction));
        }
        let header = Header {
            session: match session {
                0 => None,
                id => Some(
                    PduSessionId::new(id)
                        .map_err(|_| DecodeError::early(Fault::ReservedSession))?,
                ),
            },
            transaction: Transaction::new(transaction),
            code,
        };
        let body = Self::decode_body(octets, code).map_err(|fault| DecodeError {
            fault,
            header: Some(header),
        })?;
        Ok(Self {
            session: header.session,
            transaction: header.transaction,
            body,
        })
    }

    fn decode_body(octets: &[u8], code: u8) -> Result<Body, Fault> {
        if octets.len() > MAX_LEN {
            return Err(Fault::TooLong);
        }
        // This comes before what is wrong with the content (§7.1), and `oxirush-nas` knows
        // more types.
        if !Body::CODES.contains(&code) {
            return Err(Fault::UnknownType(code));
        }
        let message = wire::Message::decode(octets).map_err(|error| match error {
            WireError::InvalidMandatoryIe { .. } | WireError::UnknownIeCutShort { .. } => {
                Fault::InvalidMandatory
            }
            _ => Fault::Malformed,
        })?;
        let wire::Message::Gsm(_, message) = message else {
            return Err(Fault::WrongProtocol);
        };
        let mut unknown = message.unknown_ies().iter();
        if unknown.any(|element| element.is_comprehension_required()) {
            return Err(Fault::InvalidMandatory);
        }
        Body::from_wire(message, code)
    }

    /// Encodes the message. The same message always gives the same octets.
    ///
    /// # Errors
    ///
    /// If a field does not fit, such as a list that is empty or too long.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        let octets = wire::Message::new_5gsm(
            self.body.to_wire()?,
            self.session.map_or(0, PduSessionId::get),
            self.transaction.map_or(0, Transaction::get),
        )
        .encode();
        (octets.ok())
            .filter(|octets| octets.len() <= MAX_LEN)
            .ok_or(EncodeError::Invalid("length"))
    }
}

fn cause_to_wire(cause: SmCause) -> wire::GsmCause {
    wire::GsmCause::new(cause.code())
}

/// A phone wants a new session (TS 24.501 §8.3.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EstablishmentRequest {
    /// How fast it can check the integrity of the traffic.
    pub integrity_rates: IntegrityRates,
    /// What the session should carry. The network chooses if it is absent.
    pub session_type: Option<SessionType>,
    /// What should happen when the phone moves. The network chooses if it is
    /// absent.
    pub ssc_mode: Option<SscMode>,
}

impl Convert for EstablishmentRequest {
    type Wire = wire::PduSessionEstablishmentRequest;

    fn from_wire(wire: Self::Wire) -> Result<Self, Fault> {
        Ok(Self {
            integrity_rates: rates_from_wire(wire.integrity_protection_maximum_data_rate),
            session_type: wire.pdu_session_type.and_then(session_type_from_wire),
            ssc_mode: wire.ssc_mode.and_then(ssc_mode_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new(rates_to_wire(self.integrity_rates));
        wire.pdu_session_type = self.session_type.map(session_type_to_wire);
        wire.ssc_mode = self.ssc_mode.map(ssc_mode_to_wire);
        Ok(wire)
    }
}

/// The network sets a session up (TS 24.501 §8.3.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstablishmentAccept {
    /// What the session carries.
    pub session_type: SessionType,
    /// What happens when the phone moves.
    pub ssc_mode: SscMode,
    /// Which packets belong to which flow. Exactly one rule is the default one, and no
    /// two have the same number or precedence. A session of unstructured data has only
    /// the default one.
    pub qos_rules: Vec<QosRule>,
    /// The most that the flows without a guaranteed rate may use together. NAS only
    /// has numbers up to 65,535 of units such as 1 kbit/s, 4 kbit/s or 1 Mbit/s
    /// (§9.11.4.14). A rate that is none of those cannot be encoded.
    pub ambr: Ambr,
    /// Why the session is not of the type that the phone asked for.
    pub cause: Option<SmCause>,
    /// The address of the phone, for a session that carries IP packets.
    pub address: Option<PduAddress>,
    /// The slice. Only a session for emergencies has none.
    pub slice: Option<Snssai>,
    /// The flows whose number is not their 5QI, each once. For a session of unstructured
    /// data, only the flow of the default rule.
    pub flows: Vec<FlowDescription>,
    /// The data network. Only a session for emergencies has none.
    pub dnn: Option<Dnn>,
}

impl Convert for EstablishmentAccept {
    type Wire = wire::PduSessionEstablishmentAccept;

    fn from_wire(wire: Self::Wire) -> Result<Self, Fault> {
        let session_type = session_type_from_wire(wire.selected_pdu_session_type)
            .ok_or(Fault::InvalidMandatory)?;
        let qos_rules = rules_from_wire(&wire.authorized_qos_rules, session_type)?;
        let flows = (wire.authorized_qos_flow_descriptions.as_ref())
            .map_or(Ok(Vec::new()), flows_from_wire)?;
        check_flows(&qos_rules, &flows, session_type)?;
        Ok(Self {
            session_type,
            ssc_mode: ssc_mode_from_wire(wire.selected_ssc_mode).ok_or(Fault::InvalidMandatory)?,
            qos_rules,
            ambr: ambr_from_wire(&wire.session_ambr)?,
            cause: (wire.fgsm_cause).map(|cause| SmCause::from_code_for_phone(cause.value)),
            // A faulty optional element counts as absent (§7.7.1).
            address: wire.pdu_address.as_ref().and_then(address_from_wire),
            slice: wire.s_nssai.as_ref().and_then(slice_from_wire),
            flows,
            dnn: wire.dnn.as_ref().and_then(dnn_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new(
            session_type_to_wire(self.session_type),
            ssc_mode_to_wire(self.ssc_mode),
            rules_to_wire(&self.qos_rules, self.session_type)?,
            ambr_to_wire(self.ambr)?,
        );
        wire.fgsm_cause = self.cause.map(cause_to_wire);
        wire.pdu_address = self.address.map(address_to_wire);
        wire.s_nssai = self.slice.map(slice_to_wire);
        wire.authorized_qos_flow_descriptions =
            flows_to_wire(&self.qos_rules, &self.flows, self.session_type)?;
        wire.dnn = self.dnn.as_ref().map(dnn_to_wire).transpose()?;
        Ok(wire)
    }
}

/// The network refuses a session (TS 24.501 §8.3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EstablishmentReject {
    /// Why.
    pub cause: SmCause,
    /// How long the phone waits before it asks again. 0 seconds lets it ask at once,
    /// [`Timer::Deactivated`] only after a restart or the like (§6.4.1.4.2).
    pub back_off: Option<Timer>,
    /// What it can ask for instead, with [`SmCause::NotSupportedSscMode`].
    pub allowed_ssc_modes: Option<SscModes>,
}

impl EstablishmentReject {
    /// A refusal that only has a cause.
    #[must_use]
    pub const fn new(cause: SmCause) -> Self {
        Self {
            cause,
            back_off: None,
            allowed_ssc_modes: None,
        }
    }
}

impl Convert for EstablishmentReject {
    type Wire = wire::PduSessionEstablishmentReject;

    fn from_wire(wire: Self::Wire) -> Result<Self, Fault> {
        Ok(Self {
            cause: SmCause::from_code_for_phone(wire.fgsm_cause.value),
            back_off: (wire.back_off_timer_value.as_ref()).and_then(back_off_from_wire),
            allowed_ssc_modes: wire.allowed_ssc_mode.map(ssc_modes_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new(cause_to_wire(self.cause));
        wire.back_off_timer_value = self.back_off.map(back_off_to_wire).transpose()?;
        wire.allowed_ssc_mode = self.allowed_ssc_modes.map(ssc_modes_to_wire);
        Ok(wire)
    }
}

/// The network changes a session (TS 24.501 §8.3.9).
///
/// Rules that sort packets into flows can be created and deleted. A command that changes one in
/// another way is refused with a cause for phones that cannot have more rules (§6.3.2.4). See
/// [`change`](Self::change) for another deviation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModificationCommand {
    /// Why, if there is something to say.
    pub cause: Option<SmCause>,
    /// The most that the flows without a guaranteed rate may use together from now on, if
    /// that changes. It has the same limits as in an [`EstablishmentAccept`].
    pub ambr: Option<Ambr>,
    /// What happens to the rules that sort packets into flows, in this order.
    pub rules: Vec<RuleChange>,
    /// What happens to the descriptions of flows, in this order, after that.
    pub flows: Vec<FlowChange>,
}

impl ModificationCommand {
    /// The rules and the descriptions that a session has after the change, if it had these before.
    ///
    /// The phone refuses some commands that it should accept, and then ask to delete a flow,
    /// because it cannot ask for a change yet (issue #158): one with a flow besides the default one
    /// in a session of unstructured data (§6.3.2.4 a, case 16), and one with a flow that lacks a
    /// rate next to a valid description (§6.3.2.4 b, case 8). The same holds for two rules with one
    /// precedence, a second rule for unstructured data, and a rule for a flow that needs a rate and has
    /// none (§6.3.2.4 a, cases 5 and 10, and b, case 7).
    ///
    /// # Errors
    ///
    /// If the phone has to refuse the command or to release the session (§6.3.2.4).
    pub fn change(
        &self,
        rules: &[QosRule],
        flows: &[FlowDescription],
        session_type: SessionType,
    ) -> Result<(Vec<QosRule>, Vec<FlowDescription>), NotChanged> {
        let rules = change_rules(&self.rules, rules, session_type)?;
        let flows = change_flows(&self.flows, &rules, flows, session_type)?;
        Ok((rules, flows))
    }
}

impl Convert for ModificationCommand {
    type Wire = wire::PduSessionModificationCommand;

    fn from_wire(wire: Self::Wire) -> Result<Self, Fault> {
        Ok(Self {
            cause: (wire.fgsm_cause).map(|cause| SmCause::from_code_for_phone(cause.value)),
            // A faulty optional element counts as absent (§7.7.1).
            ambr: (wire.session_ambr.as_ref()).and_then(|ambr| ambr_from_wire(ambr).ok()),
            rules: (wire.authorized_qos_rules.as_ref())
                .map_or(Ok(Vec::new()), rule_changes_from_wire)?,
            flows: (wire.authorized_qos_flow_descriptions.as_ref())
                .map_or(Ok(Vec::new()), changes_from_wire)?,
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new();
        wire.fgsm_cause = self.cause.map(cause_to_wire);
        wire.session_ambr = self.ambr.map(ambr_to_wire).transpose()?;
        wire.authorized_qos_rules = rule_changes_to_wire(&self.rules)?;
        wire.authorized_qos_flow_descriptions = changes_to_wire(&self.flows)?;
        Ok(wire)
    }
}

/// The phone changed a session as the network wanted (TS 24.501 §8.3.10).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModificationComplete;

impl Convert for ModificationComplete {
    type Wire = wire::PduSessionModificationComplete;

    fn from_wire(_: Self::Wire) -> Result<Self, Fault> {
        Ok(Self)
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        Ok(Self::Wire::new())
    }
}

/// The network releases a session (TS 24.501 §8.3.14).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseCommand {
    /// Why.
    pub cause: SmCause,
    /// How long the phone waits before it asks for a session again, as in
    /// [`EstablishmentReject`].
    pub back_off: Option<Timer>,
}

impl Convert for ReleaseCommand {
    type Wire = wire::PduSessionReleaseCommand;

    fn from_wire(wire: Self::Wire) -> Result<Self, Fault> {
        Ok(Self {
            cause: SmCause::from_code_for_phone(wire.fgsm_cause.value),
            back_off: (wire.back_off_timer_value.as_ref()).and_then(back_off_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new(cause_to_wire(self.cause));
        wire.back_off_timer_value = self.back_off.map(back_off_to_wire).transpose()?;
        Ok(wire)
    }
}

/// Defines a message that has a cause and nothing else that is implemented. The
/// function reads a cause as the side that gets the message does.
macro_rules! cause_messages {
    ($($(#[$doc:meta])* $name:ident is $wire:ident, $read:ident;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name {
            /// Why.
            pub cause: SmCause,
        }

        impl Convert for $name {
            type Wire = wire::$wire;

            fn from_wire(wire: Self::Wire) -> Result<Self, Fault> {
                Ok(Self { cause: SmCause::$read(wire.fgsm_cause.value) })
            }

            fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
                Ok(Self::Wire::new(cause_to_wire(self.cause)))
            }
        }
    )*};
}

cause_messages! {
    /// The network does not release a session (TS 24.501 §8.3.13).
    ReleaseReject is PduSessionReleaseReject, from_code_for_phone;
    /// The phone leaves a session as it was (TS 24.501 §8.3.11).
    ModificationCommandReject is PduSessionModificationCommandReject, from_code_for_network;
    /// Reports an error, in either direction (TS 24.501 §8.3.16). An unknown cause
    /// is read as the network does, because the message does not say who sent it.
    Status is GsmStatus, from_code_for_network;
}

/// Defines a message from the phone that may have a cause and has nothing else that
/// is implemented.
macro_rules! optional_cause_messages {
    ($($(#[$doc:meta])* $name:ident is $wire:ident;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct $name {
            /// Why, if there is something to say.
            pub cause: Option<SmCause>,
        }

        impl Convert for $name {
            type Wire = wire::$wire;

            fn from_wire(wire: Self::Wire) -> Result<Self, Fault> {
                let cause = wire.fgsm_cause;
                Ok(Self {
                    cause: cause.map(|cause| SmCause::from_code_for_network(cause.value)),
                })
            }

            fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
                let mut wire = Self::Wire::new();
                wire.fgsm_cause = self.cause.map(cause_to_wire);
                Ok(wire)
            }
        }
    )*};
}

optional_cause_messages! {
    /// The phone wants to release a session (TS 24.501 §8.3.12).
    ReleaseRequest is PduSessionReleaseRequest;
    /// The phone released a session (TS 24.501 §8.3.15).
    ReleaseComplete is PduSessionReleaseComplete;
}
