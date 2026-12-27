//! What a recording leaves out of a message.

use alloc::{vec, vec::Vec};

use super::{HandoverRequest, Message, UeContext};
use crate::ngap::{KGnb, Transfer, ies::with_value};

/// The identifier of the element with the phone, `id-UEContextInfoHORequest` (TS 38.423 §9.3.7).
const UE_CONTEXT: u16 = 83;

/// A copy of an encoded message with zeros in place of `K_NG-RAN*`, and of the radio message that an
/// old gNB sends to a new one, which can have keys too. Everything else stays as it was, so the copy
/// has the same length and still decodes.
///
/// All octets become zero if nobody can say where the message holds a key, as in
/// [`ngap::without_keys`](crate::ngap::without_keys). That is also so if it says something about the
/// phone that this crate does not implement.
#[must_use]
pub fn without_keys(octets: &[u8]) -> Vec<u8> {
    let hidden = || vec![0; octets.len()];
    let Ok(received) = Message::decode(octets) else {
        return hidden();
    };
    match received.message {
        Message::HandoverRequest(HandoverRequest { context, .. }) => {
            let context = UeContext {
                key: KGnb::from_bytes([0; 32]),
                rrc: Transfer(vec![0; context.rrc.0.len()]),
                ..context
            };
            with_value(octets, UE_CONTEXT, &context).unwrap_or_else(hidden)
        }
        // None of these has one.
        Message::HandoverRequestAcknowledge(_)
        | Message::HandoverPreparationFailure(_)
        | Message::HandoverCancel(_)
        | Message::UeContextRelease(_)
        | Message::XnSetupRequest(_)
        | Message::XnSetupResponse(_)
        | Message::XnSetupFailure(_)
        | Message::ErrorIndication(_) => octets.to_vec(),
    }
}
