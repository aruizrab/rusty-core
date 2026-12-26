use alloc::{vec, vec::Vec};

use rusty_core_types::{Msin, Plmn};

use super::{
    DownlinkNasTransport, ErrorIndication, InitialContextSetupFailure, InitialContextSetupRequest,
    InitialContextSetupResponse, InitialUeMessage, KGnb, Message, NasPdu, NgReset,
    NgResetAcknowledge, NgSetupFailure, NgSetupRequest, NgSetupResponse, Paging,
    PduSessionResourceReleaseCommand, PduSessionResourceReleaseResponse,
    PduSessionResourceSetupRequest, PduSessionResourceSetupResponse, UeContextReleaseCommand,
    UeContextReleaseComplete, UeContextReleaseRequest, UplinkNasTransport, session::SessionToSetUp,
};
use crate::nas;

/// A copy of an encoded message with zeros in place of `K_gNB`. Everything else
/// stays as it was, so the copy has the same length and still decodes.
///
/// Of a message that [`Message::decode`] refuses, nobody can say where it holds a
/// key. All its octets become zero.
///
/// An element that decoding skips, because this crate does not implement it, stays
/// in the copy. If a future one holds a key, it has to be added here.
#[must_use]
pub fn without_keys(octets: &[u8]) -> Vec<u8> {
    let Ok(received) = Message::decode(octets) else {
        return vec![0; octets.len()];
    };
    let mut copy = octets.to_vec();
    if let Some(key) = parts(&received.message).key {
        replace(octets, &mut copy, key.as_bytes(), &[0; 32]);
    }
    copy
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
    /// What it carries to or from a phone.
    nas: Vec<&'a NasPdu>,
}

impl<'a> Parts<'a> {
    fn nas(message: &'a NasPdu) -> Self {
        Self {
            key: None,
            nas: vec![message],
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
            key,
            nas,
        }) => Parts {
            key: Some(key),
            nas: nas.iter().collect(),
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
        Message::PduSessionResourceReleaseCommand(PduSessionResourceReleaseCommand {
            amf_ue_id: _,
            ran_ue_id: _,
            nas,
            sessions: _,
        }) => Parts {
            key: None,
            nas: nas.iter().collect(),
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
        | Message::PduSessionResourceReleaseResponse(PduSessionResourceReleaseResponse {
            amf_ue_id: _,
            ran_ue_id: _,
            released: _,
            location: _,
            diagnostics: _,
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
        | Message::ErrorIndication(ErrorIndication {
            amf_ue_id: _,
            ran_ue_id: _,
            cause: _,
            diagnostics: _,
            s_tmsi: _,
        }) => Parts::default(),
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
