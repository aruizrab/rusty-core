//! Reads and sends NAS messages, with and without protection (TS 24.501 §4.4).

use rusty_core_codec::{
    nas::{self, DecodeError, OpenError, Pdu, ProtectError, SecurityHeader},
    ngap::{AmfUeNgapId, Cause, CauseNas, NasPdu},
};
use rusty_core_node::Ctx;
use rusty_core_types::Snssai;

use crate::{Amf, Event};

/// Type of a Registration Request (TS 24.501 §9.7).
const REGISTRATION_REQUEST: u8 = 0x41;
/// Type of a Service Request.
const SERVICE_REQUEST: u8 = 0x4C;

impl Amf {
    /// Reads a message, which has to be protected once the connection is. Returns
    /// whether it had protection that could not be checked.
    pub(crate) fn read(
        &mut self,
        id: AmfUeNgapId,
        octets: &[u8],
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<(nas::Message, bool)> {
        let result = match self.phones.security(id) {
            Some(security) => {
                let opened = security.context.open(octets);
                opened.map(|message| (message, false))
            }
            None => read_unverified(octets).map_err(OpenError::Decode),
        };
        result
            .map_err(|error| {
                if let Some(answer) = error.answer() {
                    self.send(id, answer, ctx);
                }
                ctx.emit(|| Event::UnreadableNas { phone: id, error });
            })
            .ok()
    }

    /// Sends a message, protected if the connection is.
    pub(crate) fn send(
        &mut self,
        id: AmfUeNgapId,
        message: impl Into<nas::Message>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(nas) = self.protect(id, message, ctx) {
            self.send_nas(id, nas, ctx);
        }
    }

    /// Sends a message that says which slices the phone may use. The gNB learns them too.
    pub(crate) fn send_with_slices(
        &mut self,
        id: AmfUeNgapId,
        message: impl Into<nas::Message>,
        allowed_slices: &[Snssai],
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(nas) = self.protect(id, message, ctx) {
            self.send_nas_with_slices(id, nas, Some(allowed_slices), ctx);
        }
    }

    /// Encodes a message, and protects it if the connection is protected.
    ///
    /// If no count is left for that, the connection ends, and the phone has to start
    /// from the beginning (§4.4.3.5).
    pub(crate) fn protect(
        &mut self,
        id: AmfUeNgapId,
        message: impl Into<nas::Message>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<NasPdu> {
        let message = message.into();
        let result = match self.phones.security(id) {
            Some(security) => security.context.protect(&message),
            None => message.encode().map_err(ProtectError::Encode),
        };
        match result {
            Ok(octets) => Some(octets.into()),
            Err(error) => {
                not_sent(id, error, ctx);
                if error == ProtectError::CountsUsedUp {
                    self.phones.forget_keys(id);
                    self.release(id, Cause::Nas(CauseNas::Unspecified), ctx);
                }
                None
            }
        }
    }
}

pub(crate) fn not_sent(phone: AmfUeNgapId, error: ProtectError, ctx: &mut Ctx<'_, Amf>) {
    ctx.emit(|| Event::NasNotSent { phone, error });
}

/// Reads a message without checking its protection, for which there may be no keys.
/// Returns whether it had one.
pub(crate) fn read_unverified(octets: &[u8]) -> Result<(nas::Message, bool), DecodeError> {
    let (payload, was_protected) = match Pdu::decode(octets)? {
        Pdu::Plain(octets) => (octets, false),
        Pdu::Protected(envelope) => (envelope.payload(), true),
    };
    Ok((nas::Message::decode(payload)?, was_protected))
}

/// A request that starts a connection and has an answer of its own that refuses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirstRequest {
    Registration,
    Service,
}

/// What a message is meant as that may be faulty, if it is such a request.
pub(crate) fn first_request(octets: &[u8]) -> Option<FirstRequest> {
    let payload = match Pdu::decode(octets) {
        Ok(Pdu::Plain(octets)) => octets,
        Ok(Pdu::Protected(envelope)) => envelope.payload(),
        Err(_) => return None,
    };
    match *payload.get(2)? {
        REGISTRATION_REQUEST => Some(FirstRequest::Registration),
        SERVICE_REQUEST => Some(FirstRequest::Service),
        _ => None,
    }
}

/// Whether a message claims to be protected with the keys that a Security Mode Command
/// told the phone to use.
pub(crate) fn uses_new_keys(octets: &[u8]) -> bool {
    matches!(Pdu::decode(octets), Ok(Pdu::Protected(envelope))
        if envelope.header() == SecurityHeader::IntegrityCipheredNewContext)
}
