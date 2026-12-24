use alloc::{vec, vec::Vec};

use super::{InitialContextSetupRequest, KGnb, Message};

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
        Message::NgSetupRequest(_)
        | Message::NgSetupResponse(_)
        | Message::NgSetupFailure(_)
        | Message::InitialUeMessage(_)
        | Message::DownlinkNasTransport(_)
        | Message::UplinkNasTransport(_)
        | Message::InitialContextSetupResponse(_)
        | Message::InitialContextSetupFailure(_)
        | Message::UeContextReleaseCommand(_)
        | Message::UeContextReleaseComplete(_)
        | Message::ErrorIndication(_) => octets.to_vec(),
    }
}

/// The key is a whole number of octets and aligned, see `KGnb`, so its octets
/// appear in the message as they are.
fn without(key: &KGnb, octets: &[u8]) -> Vec<u8> {
    let key = key.as_bytes();
    let mut copy = octets.to_vec();
    for (place, found) in octets.windows(key.len()).enumerate() {
        if found == key {
            copy[place..place + key.len()].fill(0);
        }
    }
    copy
}
