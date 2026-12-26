use alloc::{vec, vec::Vec};

use super::{
    DownlinkNasTransport, ErrorIndication, InitialContextSetupFailure, InitialContextSetupRequest,
    InitialContextSetupResponse, InitialUeMessage, KGnb, Message, NgReset, NgResetAcknowledge,
    NgSetupFailure, NgSetupRequest, NgSetupResponse, PduSessionResourceReleaseCommand,
    PduSessionResourceReleaseResponse, PduSessionResourceSetupRequest,
    PduSessionResourceSetupResponse, UeContextReleaseCommand, UeContextReleaseComplete,
    UeContextReleaseRequest, UplinkNasTransport,
};

/// A copy of an encoded message with zeros in place of `K_gNB`. Everything else
/// stays as it was, so the copy has the same length and still decodes.
///
/// Of a message that [`Message::decode`] refuses, nobody can say where it holds a
/// key. All its octets become zero.
///
/// An element that decoding skips, because this crate does not implement it, stays
/// in the copy. If a future one holds a key, it has to be added here.
#[must_use]
#[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
pub fn without_keys(octets: &[u8]) -> Vec<u8> {
    let Ok(received) = Message::decode(octets) else {
        return vec![0; octets.len()];
    };
    // Without `..`, so that a new element has to be considered here.
    match &received.message {
        Message::InitialContextSetupRequest(InitialContextSetupRequest {
            amf_ue_id: _,
            ran_ue_id: _,
            guami: _,
            allowed_slices: _,
            security_capabilities: _,
            key,
            nas: _,
        }) => without(key, octets),
        // None of these has an element for a key.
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
        | Message::InitialUeMessage(InitialUeMessage {
            ran_ue_id: _,
            nas: _,
            location: _,
            establishment_cause: _,
            s_tmsi: _,
            context_requested: _,
            allowed_slices: _,
        })
        | Message::DownlinkNasTransport(DownlinkNasTransport {
            amf_ue_id: _,
            ran_ue_id: _,
            nas: _,
            allowed_slices: _,
        })
        | Message::UplinkNasTransport(UplinkNasTransport {
            amf_ue_id: _,
            ran_ue_id: _,
            nas: _,
            location: _,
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
        // Of a transfer, the types here can say no key either.
        | Message::PduSessionResourceSetupRequest(PduSessionResourceSetupRequest {
            amf_ue_id: _,
            ran_ue_id: _,
            nas: _,
            sessions: _,
            ue_ambr: _,
        })
        | Message::PduSessionResourceSetupResponse(PduSessionResourceSetupResponse {
            amf_ue_id: _,
            ran_ue_id: _,
            set_up: _,
            failed: _,
            diagnostics: _,
        })
        | Message::PduSessionResourceReleaseCommand(PduSessionResourceReleaseCommand {
            amf_ue_id: _,
            ran_ue_id: _,
            nas: _,
            sessions: _,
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
        | Message::ErrorIndication(ErrorIndication {
            amf_ue_id: _,
            ran_ue_id: _,
            cause: _,
            diagnostics: _,
            s_tmsi: _,
        }) => octets.to_vec(),
    }
}

/// The key is a whole number of octets and aligned, see `KGnb`, so its octets
/// appear in the message as they are.
fn without(key: &KGnb, octets: &[u8]) -> Vec<u8> {
    let key = key.as_bytes();
    let mut copy = octets.to_vec();
    for (place, found) in octets.windows(key.len()).enumerate() {
        if found == key {
            copy.iter_mut()
                .skip(place)
                .take(key.len())
                .for_each(|octet| *octet = 0);
        }
    }
    copy
}
