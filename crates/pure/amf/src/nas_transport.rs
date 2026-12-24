//! Reads and sends NAS messages, with and without protection (TS 24.501 §4.4).

use rusty_core_codec::{
    nas::{self, DecodeError, OpenError, Pdu, ProtectError, SecurityContext},
    ngap::{AmfUeNgapId, NasPdu},
};
use rusty_core_node::Ctx;

use crate::{Amf, Event};

/// Type of a Registration Request (TS 24.501 §9.7).
const REGISTRATION_REQUEST: u8 = 0x41;

impl Amf {
    /// Reads a message that arrives before messages are protected.
    pub(crate) fn read(
        &self,
        id: AmfUeNgapId,
        octets: &[u8],
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<nas::Message> {
        match read_unverified(octets) {
            Ok((message, _)) => Some(message),
            Err(error) => {
                if let Some(answer) = error.answer() {
                    self.send_plain(id, answer, ctx);
                }
                let error = OpenError::Decode(error);
                ctx.emit(|| Event::UnreadableNas { phone: id, error });
                None
            }
        }
    }

    /// Reads a message that has to be protected.
    pub(crate) fn open(
        &self,
        id: AmfUeNgapId,
        octets: &[u8],
        security: &mut SecurityContext,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<nas::Message> {
        match security.open(octets) {
            Ok(message) => Some(message),
            Err(error) => {
                if let Some(answer) = error.answer() {
                    self.send_protected(id, answer, security, ctx);
                }
                ctx.emit(|| Event::UnreadableNas { phone: id, error });
                None
            }
        }
    }

    pub(crate) fn send_plain(
        &self,
        id: AmfUeNgapId,
        message: impl Into<nas::Message>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message.into().encode() {
            Ok(octets) => self.send_nas(id, octets.into(), ctx),
            Err(error) => not_sent(id, ProtectError::Encode(error), ctx),
        }
    }

    pub(crate) fn send_protected(
        &self,
        id: AmfUeNgapId,
        message: impl Into<nas::Message>,
        security: &mut SecurityContext,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(nas) = protect(id, message, security, ctx) {
            self.send_nas(id, nas, ctx);
        }
    }
}

pub(crate) fn protect(
    id: AmfUeNgapId,
    message: impl Into<nas::Message>,
    security: &mut SecurityContext,
    ctx: &mut Ctx<'_, Amf>,
) -> Option<NasPdu> {
    match security.protect(&message.into()) {
        Ok(octets) => Some(octets.into()),
        Err(error) => {
            not_sent(id, error, ctx);
            None
        }
    }
}

fn not_sent(phone: AmfUeNgapId, error: ProtectError, ctx: &mut Ctx<'_, Amf>) {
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

/// Whether a message that may be faulty is meant as a Registration Request.
pub(crate) fn is_registration_request(octets: &[u8]) -> bool {
    let payload = match Pdu::decode(octets) {
        Ok(Pdu::Plain(octets)) => octets,
        Ok(Pdu::Protected(envelope)) => envelope.payload(),
        Err(_) => return false,
    };
    payload.get(2) == Some(&REGISTRATION_REQUEST)
}
