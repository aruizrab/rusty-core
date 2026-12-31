//! What a recording leaves out of a message.

use alloc::{vec, vec::Vec};

use super::{
    HandoverRequest, Message, PhoneChange, RestedContext, RetrieveUeContextResponse,
    SNodeModificationRequest, UeContext,
};
use crate::ngap::{KGnb, Transfer, ies::with_value};

/// The identifier of the element with the phone, `id-UEContextInfoHORequest` (TS 38.423 §9.3.7).
const UE_CONTEXT: u16 = 83;
/// That of a phone that comes back, `id-UEContextInfoRetrUECtxtResp`.
const RESTED_CONTEXT: u16 = 84;
/// That of the key for a second gNB, `id-s-ng-RANnode-SecurityKey`.
const SECOND_KEY: u16 = 69;
/// That of a change at a second gNB, `id-UEContextInfo-SNModRequest`.
const PHONE_CHANGE: u16 = 85;

/// A copy of an encoded message with zeros in place of `K_NG-RAN*` and `K_SN`, and of the radio
/// message that an old gNB sends to a new one, which can have keys too. Everything else stays as it was, so the copy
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
    let no_key = || KGnb::from_bytes([0; 32]);
    let hide_in = |context: UeContext| UeContext {
        key: no_key(),
        rrc: Transfer(vec![0; context.rrc.0.len()]),
        ..context
    };
    match received.message {
        Message::HandoverRequest(HandoverRequest { context, .. }) => {
            with_value(octets, UE_CONTEXT, &hide_in(context)).unwrap_or_else(hidden)
        }
        Message::RetrieveUeContextResponse(RetrieveUeContextResponse { context, .. }) => {
            let context = RestedContext(hide_in(context.0));
            with_value(octets, RESTED_CONTEXT, &context).unwrap_or_else(hidden)
        }
        Message::SNodeAdditionRequest(_) => {
            with_value(octets, SECOND_KEY, &no_key()).unwrap_or_else(hidden)
        }
        Message::SNodeModificationRequest(SNodeModificationRequest {
            change: Some(change @ PhoneChange { key: Some(_), .. }),
            ..
        }) => {
            let change = PhoneChange {
                key: Some(no_key()),
                ..change
            };
            with_value(octets, PHONE_CHANGE, &change).unwrap_or_else(hidden)
        }
        // None of these has one.
        Message::HandoverRequestAcknowledge(_)
        | Message::HandoverPreparationFailure(_)
        | Message::HandoverCancel(_)
        | Message::RetrieveUeContextRequest(_)
        | Message::RetrieveUeContextFailure(_)
        | Message::RanPaging(_)
        | Message::XnUAddressIndication(_)
        | Message::UeContextRelease(_)
        | Message::SNodeAdditionRequestAcknowledge(_)
        | Message::SNodeAdditionRequestReject(_)
        | Message::SNodeReconfigurationComplete(_)
        | Message::SNodeModificationRequest(_)
        | Message::SNodeModificationRequestAcknowledge(_)
        | Message::SNodeModificationRequestReject(_)
        | Message::SNodeModificationRequired(_)
        | Message::SNodeModificationConfirm(_)
        | Message::SNodeModificationRefuse(_)
        | Message::SNodeReleaseRequest(_)
        | Message::SNodeReleaseRequestAcknowledge(_)
        | Message::SNodeReleaseRequired(_)
        | Message::SNodeReleaseConfirm(_)
        | Message::SNodeChangeRequired(_)
        | Message::SNodeChangeConfirm(_)
        | Message::SNodeChangeRefuse(_)
        | Message::ActivityNotification(_)
        | Message::XnSetupRequest(_)
        | Message::XnSetupResponse(_)
        | Message::XnSetupFailure(_)
        | Message::ErrorIndication(_) => octets.to_vec(),
    }
}
