//! The messages of mobility management (TS 24.501 §8.2).
//!
//! To add one, write its type and its [`Convert`], and add a row to `messages!`.
//! Then add it to `samples.rs` and `any.rs` of the tests, which every check uses.

use alloc::vec::Vec;
use core::{fmt, num::NonZeroU16};

use oxirush_nas::{Error as WireError, nas_5gs as wire};
use rusty_core_types::{Dnn, Guti, PduSessionId, STmsi, Snssai, Tai, collections::BTreeSet};
use wire::GmmMessage as Wire;

use super::{
    AccessType, Algorithm, DecodeError, EncodeError, GmmCause, IdentityType, KeySet,
    MobileIdentity, NasContainer, RefusedSlice, RegistrationKind, RequestType, ServiceType, Timer,
    UeSecurityCapability,
    convert::{
        access_from_wire, access_to_wire, areas_from_wire, areas_to_wire, capability_from_wire,
        capability_to_wire, cause_from_wire, cause_to_wire, dnn_from_wire, dnn_to_wire,
        identity_from_wire, identity_to_wire, identity_type_from_wire, identity_type_to_wire,
        key_set_from_wire, key_set_to_wire, kind_from_wire, kind_to_wire, left_access_from_wire,
        left_access_to_wire, refused_from_extended, refused_from_wire, refused_to_extended,
        refused_to_wire, request_from_wire, request_to_wire, response_from_wire, response_to_wire,
        s_tmsi_from_wire, s_tmsi_to_wire, service_from_wire, service_to_wire, sessions_from_wire,
        sessions_to_wire, slice_from_wire, slice_to_wire, slices_from_wire, slices_to_wire,
        timer_from_wire, timer_to_wire, wait_from_wire, wait_to_wire,
    },
    envelope::Pdu,
    sm::{back_off_from_wire, back_off_to_wire},
};
use crate::{eap, sbi::Challenge};

/// Octets that ABBA has at least (TS 24.501 §9.11.3.10).
const MIN_ABBA_LEN: usize = 2;
/// The bits of the Configuration update indication (TS 24.501 §9.11.3.18).
const ACKNOWLEDGE: u8 = 0b01;
const REGISTER: u8 = 0b10;

/// One message, between our type and that of the crate that knows the octets.
trait Convert: Sized {
    type Wire;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError>;
    fn to_wire(&self) -> Result<Self::Wire, EncodeError>;
}

macro_rules! messages {
    ($($name:ident is $wire:ident,)*) => {
        /// Every message that is implemented, without protection.
        #[derive(Clone, Debug, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum Message {
            $(
                #[doc = concat!("See [`", stringify!($name), "`].")]
                $name($name),
            )*
        }

        impl Message {
            /// The name of the message, such as `RegistrationRequest`.
            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    $(Self::$name(_) => stringify!($name),)*
                }
            }

            fn from_wire(message: Wire, code: u8) -> Result<Self, DecodeError> {
                match message {
                    $(Wire::$wire(message) => $name::from_wire(*message).map(Self::$name),)*
                    _ => Err(DecodeError::UnknownType(code)),
                }
            }

            fn to_wire(&self) -> Result<Wire, EncodeError> {
                match self {
                    $(Self::$name(message) => message.to_wire().map(|m| Wire::$wire(m.into())),)*
                }
            }
        }

        $(
            impl From<$name> for Message {
                fn from(message: $name) -> Self {
                    Self::$name(message)
                }
            }
        )*
    };
}

messages! {
    RegistrationRequest is RegistrationRequest,
    RegistrationAccept is RegistrationAccept,
    RegistrationComplete is RegistrationComplete,
    RegistrationReject is RegistrationReject,
    DeregistrationRequest is DeregistrationRequestUeOriginating,
    DeregistrationAccept is DeregistrationAcceptUeOriginating,
    NetworkDeregistrationRequest is DeregistrationRequestUeTerminated,
    NetworkDeregistrationAccept is DeregistrationAcceptUeTerminated,
    AuthenticationRequest is AuthenticationRequest,
    AuthenticationResponse is AuthenticationResponse,
    AuthenticationReject is AuthenticationReject,
    AuthenticationFailure is AuthenticationFailure,
    IdentityRequest is IdentityRequest,
    IdentityResponse is IdentityResponse,
    SecurityModeCommand is SecurityModeCommand,
    SecurityModeComplete is SecurityModeComplete,
    SecurityModeReject is SecurityModeReject,
    ServiceRequest is ServiceRequest,
    ServiceAccept is ServiceAccept,
    ServiceReject is ServiceReject,
    GmmStatus is FiveGmmStatus,
    UlNasTransport is UlNasTransport,
    DlNasTransport is DlNasTransport,
    ConfigurationUpdateCommand is ConfigurationUpdateCommand,
    ConfigurationUpdateComplete is ConfigurationUpdateComplete,
}

impl Message {
    /// Decodes a message without a security envelope, which must take up all the
    /// octets.
    ///
    /// # Errors
    ///
    /// If the message cannot be accepted. [`DecodeError::answer`] gives the message
    /// to answer with.
    pub fn decode(octets: &[u8]) -> Result<Self, DecodeError> {
        let Pdu::Plain(octets) = Pdu::decode(octets)? else {
            return Err(DecodeError::WrongEnvelope);
        };
        let [_, _, code, ..] = *octets else {
            return Err(DecodeError::TooShort);
        };
        let message = wire::Message::decode(octets).map_err(|error| match error {
            WireError::UnknownMessageType(code) => DecodeError::UnknownType(code),
            WireError::InvalidMandatoryIe { .. } | WireError::UnknownIeCutShort { .. } => {
                DecodeError::InvalidMandatory
            }
            _ => DecodeError::Malformed,
        })?;
        let wire::Message::Gmm(_, message) = message else {
            return Err(DecodeError::WrongEnvelope);
        };
        let mut unknown = message.unknown_ies().iter();
        if unknown.any(|element| element.is_comprehension_required()) {
            return Err(DecodeError::InvalidMandatory);
        }
        Self::from_wire(message, code)
    }

    /// Encodes the message. The same message always gives the same octets.
    ///
    /// # Errors
    ///
    /// If a field does not fit, such as a list that is empty or too long.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        wire::Message::new_5gmm(self.to_wire()?)
            .encode()
            .map_err(|_| EncodeError::Invalid("length"))
    }
}

/// A phone wants to register (TS 24.501 §8.2.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationRequest {
    /// What for.
    pub kind: RegistrationKind,
    /// Whether it has more to say right after, so that the network keeps the
    /// connection.
    pub follow_on: bool,
    /// The keys it still has.
    pub key_set: Option<KeySet>,
    /// Who it is.
    pub identity: MobileIdentity,
    /// The algorithms it supports.
    pub security_capability: Option<UeSecurityCapability>,
    /// The slices it asks for, 1 to 8.
    pub requested_slices: Option<Vec<Snssai>>,
    /// Whether the network can say in an extended list why it refuses slices (ER-NSSAI, TS 24.501
    /// §9.11.3.1).
    pub reads_extended_refusals: bool,
    /// The sessions that it has. If they are named, the network releases all others.
    pub sessions: Option<BTreeSet<PduSessionId>>,
    /// The whole request, if this one is only the part that may be sent without
    /// ciphering (TS 24.501 §4.4.6).
    pub container: Option<NasContainer>,
}

impl RegistrationRequest {
    /// The part that may be sent without ciphering (TS 24.501 §4.4.6).
    ///
    /// Send only this part while there are no keys, and the whole request in the
    /// Security Mode Complete.
    #[must_use]
    pub fn cleartext(&self) -> Self {
        // Names every field, so that a new one is not sent in the clear by accident.
        let Self {
            kind,
            follow_on,
            key_set,
            identity,
            security_capability,
            requested_slices: _,
            reads_extended_refusals: _,
            sessions: _,
            container: _,
        } = self;
        Self {
            kind: *kind,
            follow_on: *follow_on,
            key_set: *key_set,
            identity: identity.clone(),
            security_capability: security_capability.clone(),
            requested_slices: None,
            reads_extended_refusals: false,
            sessions: None,
            container: None,
        }
    }
}

impl Convert for RegistrationRequest {
    type Wire = wire::RegistrationRequest;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let kind = wire.fgs_registration_type;
        Ok(Self {
            // The network reads the unused value as this (TS 24.501 §9.11.3.7).
            kind: kind_from_wire(kind.registration_type()).unwrap_or(RegistrationKind::Initial),
            follow_on: kind.follow_on_request(),
            key_set: key_set_from_wire(wire.ngksi),
            identity: identity_from_wire(&wire.fgs_mobile_identity)?
                .ok_or(DecodeError::InvalidMandatory)?,
            // A faulty optional element counts as absent (§7.7.1).
            security_capability: (wire.ue_security_capability.as_ref())
                .and_then(capability_from_wire),
            requested_slices: wire.requested_nssai.as_ref().and_then(slices_from_wire),
            reads_extended_refusals: (wire.fgmm_capability.as_ref())
                .is_some_and(wire::GmmCapability::er_nssai),
            sessions: status_from_wire(wire.pdu_session_status),
            container: container_from_wire(wire.nas_message_container),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut kind = wire::RegistrationType::from_registration_type(kind_to_wire(self.kind));
        kind.set_follow_on_request(self.follow_on);
        let mut wire = Self::Wire::new(
            kind,
            key_set_to_wire(self.key_set),
            identity_to_wire(&self.identity)?,
        );
        wire.ue_security_capability = self.security_capability.as_ref().map(capability_to_wire);
        wire.requested_nssai = (self.requested_slices.as_ref())
            .map(|slices| slices_to_wire(slices, "requested_slices"))
            .transpose()?;
        if self.reads_extended_refusals {
            let mut capability = wire::GmmCapability::new([0; 3].to_vec());
            capability.set_er_nssai(true);
            wire.fgmm_capability = Some(capability);
        }
        wire.pdu_session_status = status_to_wire(self.sessions.as_ref())?;
        wire.nas_message_container = container_to_wire(self.container.as_ref())?;
        Ok(wire)
    }
}

fn container_from_wire(container: Option<wire::MessageContainer>) -> Option<NasContainer> {
    container.map(|container| NasContainer(container.value.to_vec()))
}

fn container_to_wire(
    container: Option<&NasContainer>,
) -> Result<Option<wire::MessageContainer>, EncodeError> {
    let Some(NasContainer(octets)) = container else {
        return Ok(None);
    };
    if octets.is_empty() || octets.len() > usize::from(u16::MAX) {
        return Err(EncodeError::Invalid("container"));
    }
    Ok(Some(wire::MessageContainer::new(octets.clone())))
}

/// The network accepts a phone (TS 24.501 §8.2.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationAccept {
    /// Where the phone is registered now.
    pub access: AccessType,
    /// Its new temporary identity.
    pub guti: Option<Guti>,
    /// Where it can move without telling the network, 1 to 16 areas.
    pub tracking_areas: Option<Vec<Tai>>,
    /// The slices it may use, 1 to 8.
    pub allowed_slices: Option<Vec<Snssai>>,
    /// The slices that it asked for and may not use, up to 8.
    pub refused_slices: Vec<RefusedSlice>,
    /// Whether they are in an extended list, which only a phone reads that
    /// [says so](RegistrationRequest::reads_extended_refusals).
    pub extended_refusals: bool,
    /// The sessions that the network has. If they are named, the phone drops all others.
    pub sessions: Option<BTreeSet<PduSessionId>>,
    /// How often it has to say that it is still there, T3512.
    pub periodic_update_timer: Option<Timer>,
}

impl Convert for RegistrationAccept {
    type Wire = wire::RegistrationAccept;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let guti = wire.fg_guti.as_ref().map(identity_from_wire);
        let access = match access_from_wire(wire.fgs_registration_result.result()) {
            Some(access) => access,
            None if (wire.fgs_registration_result.value.first()).is_none_or(|o| o & 7 == 7) => {
                return Err(DecodeError::InvalidMandatory);
            }
            // Only 7 is reserved. The phone reads the unused values as this
            // (TS 24.501 §9.11.3.6).
            None => AccessType::ThreeGpp,
        };
        let (refused_slices, extended_refusals) = refused_from_either(
            wire.rejected_nssai.as_ref(),
            wire.extended_rejected_nssai.as_ref(),
        );
        Ok(Self {
            access,
            guti: match guti {
                Some(Ok(Some(MobileIdentity::Guti(guti)))) => Some(guti),
                _ => None,
            },
            tracking_areas: wire.tai_list.as_ref().and_then(areas_from_wire),
            allowed_slices: wire.allowed_nssai.as_ref().and_then(slices_from_wire),
            refused_slices,
            extended_refusals,
            sessions: status_from_wire(wire.pdu_session_status),
            periodic_update_timer: wire.t3512_value.as_ref().and_then(timer_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let result = wire::RegistrationResult::from_result(access_to_wire(self.access));
        let mut wire = Self::Wire::new(result);
        wire.fg_guti = (self.guti)
            .map(|guti| identity_to_wire(&MobileIdentity::Guti(guti)))
            .transpose()?;
        wire.tai_list = (self.tracking_areas.as_ref())
            .map(|areas| areas_to_wire(areas))
            .transpose()?;
        wire.allowed_nssai = (self.allowed_slices.as_ref())
            .map(|slices| slices_to_wire(slices, "allowed_slices"))
            .transpose()?;
        if self.extended_refusals {
            wire.extended_rejected_nssai = refused_to_extended(&self.refused_slices)?;
        } else {
            wire.rejected_nssai = refused_to_wire(&self.refused_slices)?;
        }
        wire.pdu_session_status = status_to_wire(self.sessions.as_ref())?;
        wire.t3512_value = self.periodic_update_timer.map(timer_to_wire).transpose()?;
        Ok(wire)
    }
}

/// The network refuses a phone (TS 24.501 §8.2.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationReject {
    /// Why.
    pub cause: GmmCause,
    /// The slices that it asked for and may not use, up to 8.
    pub refused_slices: Vec<RefusedSlice>,
    /// Whether they are in an extended list, which only a phone reads that
    /// [says so](RegistrationRequest::reads_extended_refusals).
    pub extended_refusals: bool,
    /// How long the phone waits before it asks for anything again (T3346), if the cause is
    /// [`GmmCause::Congestion`]. Multiples of 2 s up to 62 s, of a minute up to 31, or of 6 minutes up to 186.
    pub wait: Option<NonZeroU16>,
}

impl RegistrationReject {
    /// A refusal that is not about slices.
    #[must_use]
    pub const fn new(cause: GmmCause) -> Self {
        Self {
            cause,
            refused_slices: Vec::new(),
            wait: None,
            extended_refusals: false,
        }
    }
}

impl Convert for RegistrationReject {
    type Wire = wire::RegistrationReject;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let (refused_slices, extended_refusals) = refused_from_either(
            wire.rejected_nssai.as_ref(),
            wire.extended_rejected_nssai.as_ref(),
        );
        Ok(Self {
            cause: cause_from_wire(wire.fgmm_cause),
            refused_slices,
            extended_refusals,
            wait: wire.t3346_value.as_ref().and_then(wait_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new(cause_to_wire(self.cause));
        if self.extended_refusals {
            wire.extended_rejected_nssai = refused_to_extended(&self.refused_slices)?;
        } else {
            wire.rejected_nssai = refused_to_wire(&self.refused_slices)?;
        }
        wire.t3346_value = self.wait.map(wait_to_wire).transpose()?;
        Ok(wire)
    }
}

/// The network changes what a registered phone was told (TS 24.501 §8.2.19).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigurationUpdateCommand {
    /// Whether the phone has to say that it took this over.
    pub acknowledge: bool,
    /// Whether the phone has to register again.
    pub register: bool,
    /// Its new registration area, 1 to 16.
    pub tracking_areas: Option<Vec<Tai>>,
    /// The slices it may use from now on, 1 to 8.
    pub allowed_slices: Option<Vec<Snssai>>,
    /// The slices that it may not use, up to 8.
    pub refused_slices: Vec<RefusedSlice>,
    /// Whether they are in an extended list, which only a phone reads that
    /// [says so](RegistrationRequest::reads_extended_refusals).
    pub extended_refusals: bool,
}

impl Convert for ConfigurationUpdateCommand {
    type Wire = wire::ConfigurationUpdateCommand;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let indication = wire.configuration_update_indication;
        let is_set = |bit: u8| indication.as_ref().is_some_and(|it| it.value & bit != 0);
        let (refused_slices, extended_refusals) = refused_from_either(
            wire.rejected_nssai.as_ref(),
            wire.extended_rejected_nssai.as_ref(),
        );
        Ok(Self {
            acknowledge: is_set(ACKNOWLEDGE),
            register: is_set(REGISTER),
            tracking_areas: wire.tai_list.as_ref().and_then(areas_from_wire),
            allowed_slices: wire.allowed_nssai.as_ref().and_then(slices_from_wire),
            refused_slices,
            extended_refusals,
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new();
        wire.configuration_update_indication = (self.acknowledge || self.register).then(|| {
            wire::ConfigurationUpdateIndication::from_flags(self.acknowledge, self.register)
        });
        wire.tai_list = (self.tracking_areas.as_ref())
            .map(|areas| areas_to_wire(areas))
            .transpose()?;
        wire.allowed_nssai = (self.allowed_slices.as_ref())
            .map(|slices| slices_to_wire(slices, "allowed_slices"))
            .transpose()?;
        if self.extended_refusals {
            wire.extended_rejected_nssai = refused_to_extended(&self.refused_slices)?;
        } else {
            wire.rejected_nssai = refused_to_wire(&self.refused_slices)?;
        }
        Ok(wire)
    }
}

/// The refused slices of a message, and whether they are in an extended list. An extended list without any slice that can
/// be read counts as absent.
fn refused_from_either(
    refused: Option<&wire::RejectedNssai>,
    extended: Option<&wire::ExtendedRejectedNssai>,
) -> (Vec<RefusedSlice>, bool) {
    let slices = extended.map_or_else(Vec::new, refused_from_extended);
    if slices.is_empty() {
        let slices = refused.map_or_else(Vec::new, refused_from_wire);
        return (slices, false);
    }
    (slices, true)
}

/// Defines a message that has no elements which are implemented.
macro_rules! empty_messages {
    ($($(#[$doc:meta])* $name:ident is $wire:ident,)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct $name;

        impl Convert for $name {
            type Wire = wire::$wire;

            fn from_wire(_: Self::Wire) -> Result<Self, DecodeError> {
                Ok(Self)
            }

            fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
                Ok(Self::Wire::new())
            }
        }
    )*};
}

empty_messages! {
    /// The phone took over what the network assigned (TS 24.501 §8.2.8).
    RegistrationComplete is RegistrationComplete,
    /// The network lets a phone go that asked for it (TS 24.501 §8.2.13).
    DeregistrationAccept is DeregistrationAcceptUeOriginating,
    /// The phone goes because the network told it to (TS 24.501 §8.2.15).
    NetworkDeregistrationAccept is DeregistrationAcceptUeTerminated,
    /// The phone took over what the network changed (TS 24.501 §8.2.20).
    ConfigurationUpdateComplete is ConfigurationUpdateComplete,
}

/// Defines a message that has a cause and nothing else that is implemented.
macro_rules! cause_messages {
    ($($(#[$doc:meta])* $name:ident,)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name {
            /// Why.
            pub cause: GmmCause,
        }

        impl Convert for $name {
            type Wire = wire::$name;

            fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
                Ok(Self { cause: cause_from_wire(wire.fgmm_cause) })
            }

            fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
                Ok(Self::Wire::new(cause_to_wire(self.cause)))
            }
        }
    )*};
}

cause_messages! {
    /// The phone refuses the security mode (TS 24.501 §8.2.27).
    SecurityModeReject,
    /// Reports an error (TS 24.501 §8.2.29).
    GmmStatus,
}

/// A registered phone wants to use its connection again, or for more (TS 24.501 §8.2.16).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRequest {
    /// The keys that it has.
    pub key_set: Option<KeySet>,
    /// What for.
    pub kind: ServiceType,
    /// Its temporary identity.
    pub identity: STmsi,
    /// The sessions for which it has user data to send.
    pub uplink_data: Option<BTreeSet<PduSessionId>>,
    /// The sessions that it has. If they are named, the network releases all others.
    pub sessions: Option<BTreeSet<PduSessionId>>,
    /// The whole request, if this one is only the part that may be sent without
    /// ciphering (TS 24.501 §4.4.6).
    pub container: Option<NasContainer>,
}

impl ServiceRequest {
    /// The part that may be sent without ciphering (TS 24.501 §4.4.6).
    #[must_use]
    pub const fn cleartext(&self) -> Self {
        // Names every field, so that a new one is not sent in the clear by accident.
        let Self {
            key_set,
            kind,
            identity,
            uplink_data: _,
            sessions: _,
            container: _,
        } = self;
        Self {
            key_set: *key_set,
            kind: *kind,
            identity: *identity,
            uplink_data: None,
            sessions: None,
            container: None,
        }
    }
}

impl Convert for ServiceRequest {
    type Wire = wire::ServiceRequest;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        Ok(Self {
            key_set: key_set_from_wire(wire.ngksi),
            kind: service_from_wire(wire.service_type),
            identity: s_tmsi_from_wire(&wire.fg_s_tmsi)?,
            uplink_data: (wire.uplink_data_status)
                .map(|status| sessions_from_wire(status.sessions_with_data())),
            sessions: status_from_wire(wire.pdu_session_status),
            container: (wire.nas_message_container)
                .map(|container| NasContainer(container.value.to_vec())),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new(
            key_set_to_wire(self.key_set),
            service_to_wire(self.kind),
            s_tmsi_to_wire(self.identity)?,
        );
        wire.uplink_data_status = (self.uplink_data.as_ref())
            .map(|sessions| wire::UplinkDataStatus::from_sessions(&sessions_to_wire(sessions)))
            .transpose()
            .map_err(|_| EncodeError::Invalid("session"))?;
        wire.pdu_session_status = status_to_wire(self.sessions.as_ref())?;
        wire.nas_message_container = (self.container.as_ref())
            .map(|NasContainer(octets)| wire::MessageContainer::new(octets.clone()));
        Ok(wire)
    }
}

fn status_from_wire(status: Option<wire::PduSessionStatus>) -> Option<BTreeSet<PduSessionId>> {
    status.map(|status| sessions_from_wire(status.active_sessions()))
}

fn status_to_wire(
    sessions: Option<&BTreeSet<PduSessionId>>,
) -> Result<Option<wire::PduSessionStatus>, EncodeError> {
    sessions
        .map(|sessions| wire::PduSessionStatus::from_sessions(&sessions_to_wire(sessions)))
        .transpose()
        .map_err(|_| EncodeError::Invalid("session"))
}

/// The phone may use its connection (TS 24.501 §8.2.17).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServiceAccept {
    /// The sessions that the network has. If they are named, the phone drops all others.
    pub sessions: Option<BTreeSet<PduSessionId>>,
    /// The sessions whose user plane the network should have brought back, but did not. It is
    /// there if the phone or the network asked for any.
    pub not_reactivated: Option<BTreeSet<PduSessionId>>,
}

impl Convert for ServiceAccept {
    type Wire = wire::ServiceAccept;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        Ok(Self {
            sessions: status_from_wire(wire.pdu_session_status),
            not_reactivated: (wire.pdu_session_reactivation_result)
                .map(|result| sessions_from_wire(result.failed_sessions())),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new();
        wire.pdu_session_status = status_to_wire(self.sessions.as_ref())?;
        wire.pdu_session_reactivation_result = (self.not_reactivated.as_ref())
            .map(|failed| {
                wire::PduSessionReactivationResult::from_failed_sessions(&sessions_to_wire(failed))
            })
            .transpose()
            .map_err(|_| EncodeError::Invalid("session"))?;
        Ok(wire)
    }
}

/// The phone may not use its connection (TS 24.501 §8.2.18).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceReject {
    /// Why not, which also says what the phone does next.
    pub cause: GmmCause,
    /// The sessions that the network has, as in [`ServiceAccept`].
    pub sessions: Option<BTreeSet<PduSessionId>>,
    /// How long the phone waits before it asks for anything again (T3346), if the cause is
    /// [`GmmCause::Congestion`]. Multiples of 2 s up to 62 s, of a minute up to 31, or of 6 minutes up to 186.
    pub wait: Option<NonZeroU16>,
}

impl Convert for ServiceReject {
    type Wire = wire::ServiceReject;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        Ok(Self {
            cause: cause_from_wire(wire.fgmm_cause),
            sessions: status_from_wire(wire.pdu_session_status),
            wait: wire.t3346_value.as_ref().and_then(wait_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new(cause_to_wire(self.cause));
        wire.pdu_session_status = status_to_wire(self.sessions.as_ref())?;
        wire.t3346_value = self.wait.map(wait_to_wire).transpose()?;
        Ok(wire)
    }
}

/// A phone wants to leave the network (TS 24.501 §8.2.12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeregistrationRequest {
    /// Whether it is switched off. Then it does not wait for an answer.
    pub switch_off: bool,
    /// The access that it leaves.
    pub access: AccessType,
    /// The keys it has.
    pub key_set: Option<KeySet>,
    /// Who it is.
    pub identity: MobileIdentity,
}

impl Convert for DeregistrationRequest {
    type Wire = wire::DeregistrationRequestUeOriginating;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let kind = wire.de_registration_type;
        Ok(Self {
            switch_off: kind.switch_off(),
            access: deregistration_access(kind)?,
            key_set: key_set_from_wire(wire.ngksi),
            identity: identity_from_wire(&wire.fgs_mobile_identity)?
                .ok_or(DecodeError::InvalidMandatory)?,
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut kind = deregistration_type(self.access);
        kind.set_switch_off(self.switch_off);
        Ok(Self::Wire::new(
            kind,
            key_set_to_wire(self.key_set),
            identity_to_wire(&self.identity)?,
        ))
    }
}

/// The network makes a phone leave (TS 24.501 §8.2.14).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkDeregistrationRequest {
    /// Whether the phone has to register again right away.
    pub register_again: bool,
    /// The access that it has to leave.
    pub access: AccessType,
    /// Why.
    pub cause: Option<GmmCause>,
    /// How long the phone waits before it asks for anything again (T3346), if the cause is
    /// [`GmmCause::Congestion`]. Multiples of 2 s up to 62 s, of a minute up to 31, or of 6 minutes up to 186.
    pub wait: Option<NonZeroU16>,
}

impl Convert for NetworkDeregistrationRequest {
    type Wire = wire::DeregistrationRequestUeTerminated;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let kind = wire.de_registration_type;
        Ok(Self {
            register_again: kind.re_registration_required(),
            access: deregistration_access(kind)?,
            cause: wire.fgmm_cause.map(cause_from_wire),
            wait: wire.t3346_value.as_ref().and_then(wait_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut kind = deregistration_type(self.access);
        kind.set_re_registration_required(self.register_again);
        let mut wire = Self::Wire::new(kind);
        wire.fgmm_cause = self.cause.map(cause_to_wire);
        wire.t3346_value = self.wait.map(wait_to_wire).transpose()?;
        Ok(wire)
    }
}

/// Reads the access. The value that is left is reserved (§9.11.3.20).
fn deregistration_access(kind: wire::DeRegistrationType) -> Result<AccessType, DecodeError> {
    left_access_from_wire(kind.access_type()).ok_or(DecodeError::InvalidMandatory)
}

fn deregistration_type(access: AccessType) -> wire::DeRegistrationType {
    wire::DeRegistrationType::new(left_access_to_wire(access).into())
}

/// The network challenges a phone (TS 24.501 §8.2.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticationRequest {
    /// The number of the keys that this will make.
    pub key_set: KeySet,
    /// ABBA, which binds the keys to the features of the network
    /// (TS 33.501 §A.7.1). At least 2 octets.
    pub abba: Vec<u8>,
    /// What the phone has to answer.
    pub challenge: AuthenticationChallenge,
}

/// What a phone has to answer. Which of the two it is tells it the method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthenticationChallenge {
    /// 5G-AKA.
    FiveGAka(Challenge),
    /// A request of EAP (§8.2.1.5).
    Eap(eap::Packet),
}

impl Convert for AuthenticationRequest {
    type Wire = wire::AuthenticationRequest;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let abba = abba_from_wire(&wire.abba).ok_or(DecodeError::InvalidMandatory)?;
        // One or the other is there (§8.2.1.2, §8.2.1.3 and §8.2.1.5).
        let challenge = if let Some(packet) = wire.eap_message {
            AuthenticationChallenge::Eap(eap_from_wire(&packet)?)
        } else {
            let rand = wire.authentication_parameter_rand;
            let autn = wire.authentication_parameter_autn;
            AuthenticationChallenge::FiveGAka(Challenge {
                rand: (rand.as_ref().and_then(|rand| rand.rand().copied()))
                    .ok_or(DecodeError::Conditional)?,
                autn: (autn.as_ref().and_then(|autn| autn.autn().copied()))
                    .ok_or(DecodeError::Conditional)?,
            })
        };
        Ok(Self {
            key_set: key_set_from_wire(wire.ngksi).ok_or(DecodeError::InvalidMandatory)?,
            abba,
            challenge,
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let abba = abba_to_wire(&self.abba)?;
        let mut wire = Self::Wire::new(key_set_to_wire(Some(self.key_set)), abba);
        match &self.challenge {
            AuthenticationChallenge::FiveGAka(Challenge { rand, autn }) => {
                wire.authentication_parameter_rand =
                    Some(wire::AuthenticationParameterRand::from_rand(*rand));
                wire.authentication_parameter_autn =
                    Some(wire::AuthenticationParameterAutn::from_autn(*autn));
            }
            AuthenticationChallenge::Eap(packet) => wire.eap_message = Some(eap_to_wire(packet)),
        }
        Ok(wire)
    }
}

fn abba_from_wire(abba: &wire::Abba) -> Option<Vec<u8>> {
    (abba.value.len() >= MIN_ABBA_LEN).then(|| abba.value.to_vec())
}

fn abba_to_wire(abba: &[u8]) -> Result<wire::Abba, EncodeError> {
    if !(MIN_ABBA_LEN..=255).contains(&abba.len()) {
        return Err(EncodeError::Invalid("abba"));
    }
    Ok(wire::Abba::new(abba.to_vec()))
}

fn eap_from_wire(packet: &wire::EapMessage) -> Result<eap::Packet, DecodeError> {
    (packet.value.to_vec().try_into()).map_err(|_| DecodeError::Conditional)
}

fn eap_to_wire(packet: &eap::Packet) -> wire::EapMessage {
    wire::EapMessage::new(packet.octets().to_vec())
}

/// The phone answers the challenge (TS 24.501 §8.2.2).
///
/// `Debug` does not show the answer.
#[derive(Clone, PartialEq, Eq)]
pub enum AuthenticationResponse {
    /// RES*, for 5G-AKA.
    ResStar([u8; 16]),
    /// A response of EAP. It can also say that the phone does not accept the challenge.
    Eap(eap::Packet),
}

impl fmt::Debug for AuthenticationResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthenticationResponse(..)")
    }
}

impl Convert for AuthenticationResponse {
    type Wire = wire::AuthenticationResponse;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        if let Some(packet) = wire.eap_message {
            return eap_from_wire(&packet).map(Self::Eap);
        }
        let parameter = wire.authentication_response_parameter;
        (parameter.as_ref().and_then(|p| p.res_star().copied()))
            .map(Self::ResStar)
            .ok_or(DecodeError::Conditional)
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new();
        match self {
            Self::ResStar(res_star) => {
                wire.authentication_response_parameter = Some(
                    wire::AuthenticationResponseParameter::from_res_star(*res_star),
                );
            }
            Self::Eap(packet) => wire.eap_message = Some(eap_to_wire(packet)),
        }
        Ok(wire)
    }
}

/// The network does not believe the phone (TS 24.501 §8.2.5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthenticationReject {
    /// What EAP says about that, if the network used it.
    pub eap: Option<eap::Packet>,
}

impl Convert for AuthenticationReject {
    type Wire = wire::AuthenticationReject;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        // What is no EAP packet counts as absent (§7.7.1).
        let eap = wire.eap_message.and_then(|it| eap_from_wire(&it).ok());
        Ok(Self { eap })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new();
        wire.eap_message = self.eap.as_ref().map(eap_to_wire);
        Ok(wire)
    }
}

/// The phone does not accept the challenge (TS 24.501 §8.2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthenticationFailure {
    /// Why.
    pub cause: GmmCause,
    /// AUTS, with which the network can catch up. It goes with
    /// [`GmmCause::SynchronizationFailure`].
    pub auts: Option<[u8; 14]>,
}

impl Convert for AuthenticationFailure {
    type Wire = wire::AuthenticationFailure;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let cause = cause_from_wire(wire.fgmm_cause);
        if cause != GmmCause::SynchronizationFailure {
            return Ok(Self { cause, auts: None });
        }
        let parameter = wire.authentication_failure_parameter;
        let auts = parameter.as_ref().and_then(|p| p.auts().copied());
        Ok(Self {
            cause,
            auts: Some(auts.ok_or(DecodeError::Conditional)?),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        if (self.cause == GmmCause::SynchronizationFailure) != self.auts.is_some() {
            return Err(EncodeError::Invalid("auts"));
        }
        let mut wire = Self::Wire::new(cause_to_wire(self.cause));
        wire.authentication_failure_parameter =
            (self.auts).map(wire::AuthenticationFailureParameter::from_auts);
        Ok(wire)
    }
}

/// The network asks who a phone is (TS 24.501 §8.2.21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdentityRequest {
    /// The kind of identity it wants.
    pub identity: IdentityType,
}

impl Convert for IdentityRequest {
    type Wire = wire::IdentityRequest;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        // A phone takes an unknown type for a SUCI (§9.11.3.3).
        let identity = (wire.identity_type.identity_type())
            .and_then(identity_type_from_wire)
            .unwrap_or(IdentityType::Suci);
        Ok(Self { identity })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        wire::IdentityType::from_identity_type(identity_type_to_wire(self.identity))
            .map(Self::Wire::new)
            .map_err(|_| EncodeError::Invalid("identity"))
    }
}

/// The phone says who it is (TS 24.501 §8.2.22).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityResponse {
    /// Its identity, or `None` if it does not have the one it was asked for.
    pub identity: Option<MobileIdentity>,
}

impl Convert for IdentityResponse {
    type Wire = wire::IdentityResponse;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        response_from_wire(&wire.mobile_identity).map(|identity| Self { identity })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let identity = match &self.identity {
            Some(identity) => response_to_wire(identity)?,
            None => wire::MobileIdentity::from_no_identity(),
        };
        Ok(Self::Wire::new(identity))
    }
}

/// The network starts to protect messages (TS 24.501 §8.2.25).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecurityModeCommand {
    /// The algorithm for ciphering.
    pub ciphering: Algorithm,
    /// The algorithm for integrity.
    pub integrity: Algorithm,
    /// The keys to use.
    pub key_set: KeySet,
    /// What the phone said it supports, so that it can tell whether someone
    /// changed it on the way.
    pub replayed_capability: UeSecurityCapability,
    /// Whether the phone has to send its whole request again, because the network
    /// got only a part or could not check it (RINMR, TS 24.501 §9.11.3.12).
    pub resend_request: bool,
    /// Says that EAP succeeded, if the keys come from it.
    pub eap: Option<EapSuccess>,
}

/// What a Security Mode Command adds if the keys come from EAP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EapSuccess {
    /// The packet that says it (§8.2.25.6).
    pub packet: eap::Packet,
    /// The same ABBA as in the challenge (§8.2.25.7).
    pub abba: Vec<u8>,
}

impl Convert for SecurityModeCommand {
    type Wire = wire::SecurityModeCommand;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let algorithms = wire.selected_nas_security_algorithms.value;
        // The numbers above 7 are reserved, which makes an element incorrect
        // (TS 24.007 §11.4.2).
        let algorithm =
            |number| Algorithm::from_number(number).ok_or(DecodeError::InvalidMandatory);
        // What is no EAP packet counts as absent (§7.7.1).
        let packet = wire.eap_message.and_then(|it| eap_from_wire(&it).ok());
        let eap = packet.map(|packet| {
            let abba = wire.abba.as_ref().and_then(abba_from_wire);
            let abba = abba.ok_or(DecodeError::Conditional)?;
            Ok(EapSuccess { packet, abba })
        });
        Ok(Self {
            ciphering: algorithm(algorithms >> 4)?,
            integrity: algorithm(algorithms & 0x0F)?,
            key_set: key_set_from_wire(wire.ngksi).ok_or(DecodeError::InvalidMandatory)?,
            replayed_capability: capability_from_wire(&wire.replayed_ue_security_capabilities)
                .ok_or(DecodeError::InvalidMandatory)?,
            resend_request: (wire.additional_5g_security_information)
                .is_some_and(|information| information.rinmr()),
            eap: eap.transpose()?,
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let algorithms = (self.ciphering as u8) << 4 | self.integrity as u8;
        let mut wire = Self::Wire::new(
            wire::SecurityAlgorithms::new(algorithms),
            key_set_to_wire(Some(self.key_set)),
            capability_to_wire(&self.replayed_capability),
        );
        wire.additional_5g_security_information = (self.resend_request)
            .then(|| wire::Additional5gSecurityInformation::from_flags(true, false));
        if let Some(EapSuccess { packet, abba }) = &self.eap {
            wire.eap_message = Some(eap_to_wire(packet));
            wire.abba = Some(abba_to_wire(abba)?);
        }
        Ok(wire)
    }
}

/// The phone protects its messages from now on (TS 24.501 §8.2.26).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecurityModeComplete {
    /// The whole request that the phone started with.
    pub container: Option<NasContainer>,
}

impl Convert for SecurityModeComplete {
    type Wire = wire::SecurityModeComplete;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        Ok(Self {
            container: container_from_wire(wire.nas_message_container),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let mut wire = Self::Wire::new();
        wire.nas_message_container = container_to_wire(self.container.as_ref())?;
        Ok(wire)
    }
}

/// Carries a [session message](super::sm) from a phone (TS 24.501 §8.2.10).
///
/// Other payloads, such as text messages, are not implemented. The session that a new
/// one replaces is dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UlNasTransport {
    /// The session, by which the AMF finds the SMF.
    pub session: PduSessionId,
    /// The message, which the AMF passes on unread.
    pub payload: NasContainer,
    /// What the phone wants. It is there if the AMF may have to choose an SMF.
    pub request: Option<RequestType>,
    /// The slice in which the phone wants the session.
    pub slice: Option<Snssai>,
    /// The data network that the phone wants to reach.
    pub dnn: Option<Dnn>,
}

/// Reads the session and the session message that a transport message carries. Both
/// transport messages have to name the session of such a payload (§8.2.10.2,
/// §8.2.11.2).
fn payload_from_wire(
    kind: wire::PayloadContainerType,
    payload: &wire::PayloadContainer,
    session: Option<wire::PduSessionIdentity2>,
) -> Result<(PduSessionId, NasContainer), DecodeError> {
    if !kind.is_n1_sm() {
        return Err(DecodeError::UnsupportedPayload);
    }
    let session = (session.and_then(|id| PduSessionId::new(id.value).ok()))
        .ok_or(DecodeError::Conditional)?;
    Ok((session, NasContainer(payload.value.to_vec())))
}

fn payload_to_wire(
    payload: &NasContainer,
) -> Result<(wire::PayloadContainerType, wire::PayloadContainer), EncodeError> {
    let NasContainer(octets) = payload;
    if octets.is_empty() || octets.len() > usize::from(u16::MAX) {
        return Err(EncodeError::Invalid("payload"));
    }
    Ok((
        wire::PayloadContainerType::from_kind(wire::PayloadContainerKind::N1SmInformation),
        wire::PayloadContainer::new(octets.clone()),
    ))
}

impl Convert for UlNasTransport {
    type Wire = wire::UlNasTransport;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let (session, payload) = payload_from_wire(
            wire.payload_container_type,
            &wire.payload_container,
            wire.pdu_session_id,
        )?;
        Ok(Self {
            session,
            payload,
            request: wire.request_type.map(request_from_wire),
            slice: wire.s_nssai.as_ref().and_then(slice_from_wire),
            dnn: wire.dnn.as_ref().and_then(dnn_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let (kind, payload) = payload_to_wire(&self.payload)?;
        let mut wire = Self::Wire::new(kind, payload);
        wire.pdu_session_id = Some(wire::PduSessionIdentity2::new(self.session.get()));
        wire.request_type = self.request.map(request_to_wire);
        wire.s_nssai = self.slice.map(slice_to_wire);
        wire.dnn = self.dnn.as_ref().map(dnn_to_wire).transpose()?;
        Ok(wire)
    }
}

/// Carries a [session message](super::sm) to a phone (TS 24.501 §8.2.11). Other
/// payloads are not implemented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DlNasTransport {
    /// The session.
    pub session: PduSessionId,
    /// The message, from the SMF or, if there is a cause, from the phone itself.
    pub payload: NasContainer,
    /// Why the AMF sends a message back that it could not pass on (§8.2.11.4).
    pub cause: Option<GmmCause>,
    /// How long the phone waits before it sends the message again.
    pub back_off: Option<Timer>,
}

impl Convert for DlNasTransport {
    type Wire = wire::DlNasTransport;

    fn from_wire(wire: Self::Wire) -> Result<Self, DecodeError> {
        let (session, payload) = payload_from_wire(
            wire.payload_container_type,
            &wire.payload_container,
            wire.pdu_session_id,
        )?;
        Ok(Self {
            session,
            payload,
            cause: wire.fgmm_cause.map(cause_from_wire),
            back_off: (wire.back_off_timer_value.as_ref()).and_then(back_off_from_wire),
        })
    }

    fn to_wire(&self) -> Result<Self::Wire, EncodeError> {
        let (kind, payload) = payload_to_wire(&self.payload)?;
        let mut wire = Self::Wire::new(kind, payload);
        wire.pdu_session_id = Some(wire::PduSessionIdentity2::new(self.session.get()));
        wire.fgmm_cause = self.cause.map(cause_to_wire);
        wire.back_off_timer_value = self.back_off.map(back_off_to_wire).transpose()?;
        Ok(wire)
    }
}
