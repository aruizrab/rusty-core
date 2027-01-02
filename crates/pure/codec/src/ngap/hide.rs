use alloc::{vec, vec::Vec};

use rusty_core_types::{Msin, Plmn};

use super::{
    DownlinkNasTransport, DownlinkRanStatusTransfer, ErrorIndication, HandoverCancel,
    HandoverCancelAcknowledge, HandoverCommand, HandoverFailure, HandoverNotify,
    HandoverPreparationFailure, HandoverRequest, HandoverRequestAcknowledge, HandoverRequired,
    InitialContextSetupFailure, InitialContextSetupRequest, InitialContextSetupResponse,
    InitialUeMessage, KGnb, Message, NasNonDeliveryIndication, NasPdu, NgReset, NgResetAcknowledge,
    NgSetupFailure, NgSetupRequest, NgSetupResponse, OverloadStart, OverloadStop, Paging,
    PathSwitchRequest, PathSwitchRequestAcknowledge, PathSwitchRequestFailure,
    PduSessionResourceModifyConfirm, PduSessionResourceModifyIndication,
    PduSessionResourceModifyRequest, PduSessionResourceModifyResponse, PduSessionResourceNotify,
    PduSessionResourceReleaseCommand, PduSessionResourceReleaseResponse,
    PduSessionResourceSetupRequest, PduSessionResourceSetupResponse, RrcInactiveTransitionReport,
    SecurityContext, SessionToSetUp, SourceContainer, Transfer, UeContextModificationFailure,
    UeContextModificationRequest, UeContextModificationResponse, UeContextReleaseCommand,
    UeContextReleaseComplete, UeContextReleaseRequest, UplinkNasTransport, UplinkRanStatusTransfer,
    ies::with_value, modification::SessionToModify,
};
use crate::nas;

/// The identifier of the element with the container of the old gNB,
/// `id-SourceToTarget-TransparentContainer` (TS 38.413 §9.4.7).
const SOURCE_CONTAINER: u16 = 101;

/// A copy of an encoded message with zeros in place of `K_gNB` or NH, and of the radio message
/// that an old gNB sends to a new one, which can have keys too. Everything else stays as it was,
/// so the copy has the same length and still decodes.
///
/// All octets become zero if nobody can say where the message holds a key: if
/// [`Message::decode`] refuses it, or if it is encoded in such a way that the key is not in one
/// piece.
///
/// An element that decoding skips, because this crate does not implement it, stays
/// in the copy. If a future one holds a key, it has to be added here.
#[must_use]
pub fn without_keys(octets: &[u8]) -> Vec<u8> {
    let copy = readable_without_keys(octets);
    copy.map_or_else(|| vec![0; octets.len()], |(copy, _)| copy)
}

/// What a message is, for those who do not need what it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    /// As [`Message::name`] gives it.
    pub name: &'static str,
    /// As [`Message::is_ue_associated`] gives it.
    pub is_ue_associated: bool,
}

/// The same copy as [`without_keys`], and what the message is, without decoding it again. `None`
/// if all octets of that copy are zero, so that nobody can read it.
#[must_use]
pub fn readable_without_keys(octets: &[u8]) -> Option<(Vec<u8>, Kind)> {
    let received = Message::decode(octets).ok()?;
    let kind = Kind {
        name: received.message.name(),
        is_ue_associated: received.message.is_ue_associated(),
    };
    let Parts { key, container, .. } = parts(&received.message);
    let copy = match container {
        Some(Transfer(container)) => {
            let hidden = Transfer(without_radio_message(container));
            with_value(octets, SOURCE_CONTAINER, &hidden)
        }
        None => Some(octets.to_vec()),
    };
    let mut copy = copy?;
    if let Some(key) = key
        && replace(&copy.clone(), &mut copy, key.as_bytes(), &[0; 32]) == 0
    {
        return None;
    }
    Some((copy, kind))
}

/// A copy of an encoded [`SourceContainer`] with zeros in place of the radio message. That can
/// have keys for other cells (`key-gNodeB-Star`, TS 38.331 §11.2.2), and this crate does not
/// read it. If the container cannot be read, or the radio message is so long that it is encoded in
/// several parts, everything becomes zero.
fn without_radio_message(container: &[u8]) -> Vec<u8> {
    let hidden = vec![0; container.len()];
    let Ok(SourceContainer {
        rrc: NasPdu(rrc), ..
    }) = SourceContainer::decode(container)
    else {
        return hidden;
    };
    // Before it are one octet, which says what is there, and its length in one or two octets.
    let length = match u16::try_from(rrc.len()) {
        Ok(length @ ..0x80) => length.to_be_bytes()[1..].to_vec(),
        Ok(length @ ..0x4000) => (length | 0x8000).to_be_bytes().to_vec(),
        _ => return hidden,
    };
    let Some((first, rest)) = container.split_first() else {
        return hidden;
    };
    // The length can also be written in a longer way than necessary.
    let after = rest.strip_prefix(length.as_slice());
    let Some(after) = after.and_then(|rest| rest.strip_prefix(rrc.as_slice())) else {
        return hidden;
    };
    [&[*first], length.as_slice(), &vec![0; rrc.len()], after].concat()
}

/// A copy of an encoded message with other permanent identities in the messages of phones, as
/// [`nas::with_other_identities`] writes them. No element of NGAP itself that this crate knows
/// has one. The copy has the same length.
///
/// All octets become zero if the message cannot be read, or if it is not clear where the one of
/// a phone is. That is so if it is so long that it is encoded in several parts, or so short that
/// something else has the same octets.
#[must_use]
pub fn with_other_identities(octets: &[u8], rename: &mut dyn FnMut(Plmn, Msin) -> Msin) -> Vec<u8> {
    let Ok(received) = Message::decode(octets) else {
        return vec![0; octets.len()];
    };
    let mut copy = octets.to_vec();
    let messages = parts(&received.message).nas;
    for message in &messages {
        let NasPdu(sent) = message;
        let other = nas::with_other_identities(sent, rename);
        let expected = messages.iter().filter(|it| *it == message).count();
        if other != *sent && replace(octets, &mut copy, sent, &other) != expected {
            return vec![0; octets.len()];
        }
    }
    copy
}

/// What a message has that a recording may have to hide.
#[derive(Default)]
struct Parts<'a> {
    key: Option<&'a KGnb>,
    /// An encoded [`SourceContainer`].
    container: Option<&'a Transfer>,
    /// What it carries to or from a phone.
    nas: Vec<&'a NasPdu>,
}

impl<'a> Parts<'a> {
    fn nas(message: &'a NasPdu) -> Self {
        Self {
            nas: vec![message],
            ..Self::default()
        }
    }
}

#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
fn parts(message: &Message) -> Parts<'_> {
    // Without `..`, so that a new element has to be considered here.
    match message {
        Message::InitialContextSetupRequest(InitialContextSetupRequest {
            amf_ue_id: _,
            ran_ue_id: _,
            guami: _,
            allowed_slices: _,
            security_capabilities: _,
            assistance: _,
            reports: _,
            key,
            nas,
            slice_rates: _,
        }) => Parts {
            key: Some(key),
            nas: nas.iter().collect(),
            ..Parts::default()
        },
        Message::HandoverRequest(HandoverRequest {
            amf_ue_id: _,
            handover_type: _,
            cause: _,
            ue_ambr: _,
            security_capabilities: _,
            security_context:
                SecurityContext {
                    chaining_count: _,
                    next_hop,
                },
            has_new_key: _,
            // Not a message, but parameters without a permanent identity (TS 24.501 §9.11.2.6).
            nas: _,
            sessions: _,
            allowed_slices: _,
            container,
            assistance: _,
            reports: _,
            guami: _,
            slice_rates: _,
        }) => Parts {
            key: Some(next_hop),
            container: Some(container),
            nas: Vec::new(),
        },
        Message::PathSwitchRequestAcknowledge(PathSwitchRequestAcknowledge {
            amf_ue_id: _,
            ran_ue_id: _,
            security_capabilities: _,
            security_context:
                SecurityContext {
                    chaining_count: _,
                    next_hop,
                },
            has_new_key: _,
            switched: _,
            released: _,
            allowed_slices: _,
            assistance: _,
            reports: _,
            diagnostics: _,
        }) => Parts {
            key: Some(next_hop),
            ..Parts::default()
        },
        Message::HandoverRequired(HandoverRequired {
            amf_ue_id: _,
            ran_ue_id: _,
            handover_type: _,
            cause: _,
            target: _,
            has_direct_path: _,
            sessions: _,
            container,
        }) => Parts {
            container: Some(container),
            ..Parts::default()
        },
        Message::InitialUeMessage(InitialUeMessage {
            ran_ue_id: _,
            nas,
            location: _,
            establishment_cause: _,
            s_tmsi: _,
            context_requested: _,
            allowed_slices: _,
        })
        | Message::DownlinkNasTransport(DownlinkNasTransport {
            amf_ue_id: _,
            ran_ue_id: _,
            nas,
            allowed_slices: _,
        })
        | Message::UplinkNasTransport(UplinkNasTransport {
            amf_ue_id: _,
            ran_ue_id: _,
            nas,
            location: _,
        }) => Parts::nas(nas),
        Message::NasNonDeliveryIndication(NasNonDeliveryIndication {
            amf_ue_id: _,
            ran_ue_id: _,
            nas,
            cause: _,
        }) => {
            let mut parts = Parts::default();
            parts.nas.extend(nas);
            parts
        }
        // Of a transfer, the types here can say no key either.
        Message::PduSessionResourceSetupRequest(PduSessionResourceSetupRequest {
            amf_ue_id: _,
            ran_ue_id: _,
            nas,
            sessions,
            ue_ambr: _,
        }) => {
            let mut parts = Parts::default();
            parts.nas.extend(nas);
            for SessionToSetUp {
                session: _,
                nas,
                slice: _,
                transfer: _,
            } in sessions
            {
                parts.nas.extend(nas);
            }
            parts
        }
        Message::PduSessionResourceModifyRequest(PduSessionResourceModifyRequest {
            amf_ue_id: _,
            ran_ue_id: _,
            sessions,
        }) => {
            let mut parts = Parts::default();
            for SessionToModify {
                session: _,
                nas,
                transfer: _,
            } in sessions
            {
                parts.nas.extend(nas);
            }
            parts
        }
        Message::PduSessionResourceReleaseCommand(PduSessionResourceReleaseCommand {
            amf_ue_id: _,
            ran_ue_id: _,
            nas,
            sessions: _,
        }) => Parts {
            nas: nas.iter().collect(),
            ..Parts::default()
        },
        // None of these has either.
        Message::NgSetupRequest(NgSetupRequest {
            gnb: _,
            name: _,
            tracking_areas: _,
            default_paging_drx: _,
        })
        | Message::NgSetupResponse(NgSetupResponse {
            name: _,
            served_guamis: _,
            relative_capacity: _,
            plmns: _,
            diagnostics: _,
        })
        | Message::NgSetupFailure(NgSetupFailure {
            cause: _,
            time_to_wait: _,
            diagnostics: _,
        })
        | Message::InitialContextSetupResponse(InitialContextSetupResponse {
            amf_ue_id: _,
            ran_ue_id: _,
            diagnostics: _,
        })
        | Message::InitialContextSetupFailure(InitialContextSetupFailure {
            amf_ue_id: _,
            ran_ue_id: _,
            cause: _,
            diagnostics: _,
        })
        | Message::UeContextModificationRequest(UeContextModificationRequest {
            amf_ue_id: _,
            ran_ue_id: _,
            ue_ambr: _,
            assistance: _,
            reports: _,
        })
        | Message::UeContextModificationResponse(UeContextModificationResponse {
            amf_ue_id: _,
            ran_ue_id: _,
            state: _,
            location: _,
            diagnostics: _,
        })
        | Message::UeContextModificationFailure(UeContextModificationFailure {
            amf_ue_id: _,
            ran_ue_id: _,
            cause: _,
            diagnostics: _,
        })
        | Message::RrcInactiveTransitionReport(RrcInactiveTransitionReport {
            amf_ue_id: _,
            ran_ue_id: _,
            state: _,
            location: _,
        })
        | Message::UeContextReleaseRequest(UeContextReleaseRequest {
            amf_ue_id: _,
            ran_ue_id: _,
            sessions: _,
            cause: _,
        })
        | Message::UeContextReleaseCommand(UeContextReleaseCommand {
            ue_ids: _,
            cause: _,
        })
        | Message::UeContextReleaseComplete(UeContextReleaseComplete {
            amf_ue_id: _,
            ran_ue_id: _,
            location: _,
            sessions: _,
            diagnostics: _,
        })
        | Message::PduSessionResourceSetupResponse(PduSessionResourceSetupResponse {
            amf_ue_id: _,
            ran_ue_id: _,
            set_up: _,
            failed: _,
            diagnostics: _,
        })
        | Message::PduSessionResourceModifyResponse(PduSessionResourceModifyResponse {
            amf_ue_id: _,
            ran_ue_id: _,
            modified: _,
            failed: _,
            location: _,
            diagnostics: _,
        })
        | Message::PduSessionResourceModifyIndication(PduSessionResourceModifyIndication {
            amf_ue_id: _,
            ran_ue_id: _,
            sessions: _,
            location: _,
        })
        | Message::PduSessionResourceModifyConfirm(PduSessionResourceModifyConfirm {
            amf_ue_id: _,
            ran_ue_id: _,
            modified: _,
            failed: _,
            diagnostics: _,
        })
        | Message::PduSessionResourceReleaseResponse(PduSessionResourceReleaseResponse {
            amf_ue_id: _,
            ran_ue_id: _,
            released: _,
            location: _,
            diagnostics: _,
        })
        | Message::PduSessionResourceNotify(PduSessionResourceNotify {
            amf_ue_id: _,
            ran_ue_id: _,
            notified: _,
            released: _,
            location: _,
        })
        | Message::NgReset(NgReset { cause: _, reset: _ })
        | Message::NgResetAcknowledge(NgResetAcknowledge {
            connections: _,
            diagnostics: _,
        })
        | Message::Paging(Paging {
            identity: _,
            drx: _,
            tracking_areas: _,
        })
        | Message::HandoverCommand(HandoverCommand {
            amf_ue_id: _,
            ran_ue_id: _,
            handover_type: _,
            moving: _,
            released: _,
            container: _,
            diagnostics: _,
        })
        | Message::HandoverPreparationFailure(HandoverPreparationFailure {
            amf_ue_id: _,
            ran_ue_id: _,
            cause: _,
            diagnostics: _,
        })
        | Message::HandoverRequestAcknowledge(HandoverRequestAcknowledge {
            amf_ue_id: _,
            ran_ue_id: _,
            admitted: _,
            failed: _,
            container: _,
            diagnostics: _,
        })
        | Message::HandoverFailure(HandoverFailure {
            amf_ue_id: _,
            cause: _,
            diagnostics: _,
        })
        | Message::HandoverNotify(HandoverNotify {
            amf_ue_id: _,
            ran_ue_id: _,
            location: _,
        })
        // Only numbers of packets.
        | Message::UplinkRanStatusTransfer(UplinkRanStatusTransfer {
            amf_ue_id: _,
            ran_ue_id: _,
            status: _,
        })
        | Message::DownlinkRanStatusTransfer(DownlinkRanStatusTransfer {
            amf_ue_id: _,
            ran_ue_id: _,
            status: _,
        })
        | Message::HandoverCancel(HandoverCancel {
            amf_ue_id: _,
            ran_ue_id: _,
            cause: _,
        })
        | Message::HandoverCancelAcknowledge(HandoverCancelAcknowledge {
            amf_ue_id: _,
            ran_ue_id: _,
            diagnostics: _,
        })
        | Message::PathSwitchRequest(PathSwitchRequest {
            ran_ue_id: _,
            amf_ue_id: _,
            location: _,
            security_capabilities: _,
            sessions: _,
            failed: _,
        })
        | Message::PathSwitchRequestFailure(PathSwitchRequestFailure {
            amf_ue_id: _,
            ran_ue_id: _,
            released: _,
            diagnostics: _,
        })
        | Message::ErrorIndication(ErrorIndication {
            amf_ue_id: _,
            ran_ue_id: _,
            cause: _,
            diagnostics: _,
            s_tmsi: _,
        })
        | Message::OverloadStart(OverloadStart {
            response: _,
            reduction: _,
        })
        | Message::OverloadStop(OverloadStop {}) => Parts::default(),
    }
}

/// Writes something else of the same length into the copy wherever `part` is in the message.
/// Returns how often it is there. Keys and messages for phones are a whole number of octets and
/// aligned, see `KGnb`, so they usually appear as they are.
fn replace(octets: &[u8], copy: &mut [u8], part: &[u8], other: &[u8]) -> usize {
    let mut count = 0;
    // Windows cannot be empty.
    for (place, found) in octets.windows(part.len().max(1)).enumerate() {
        if found == part {
            count += 1;
            let there = copy.iter_mut().skip(place);
            there.zip(other).for_each(|(octet, other)| *octet = *other);
        }
    }
    count
}
