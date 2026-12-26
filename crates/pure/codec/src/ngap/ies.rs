//! The information elements of one message, before and after their values are
//! encoded. This is where the rules of TS 38.413 §10.3 are applied.

use alloc::vec::Vec;

use oxirush_aper::Writer;

use super::{
    Criticality, CriticalityDiagnostics, DecodeError, EncodeError, Fault, IeDiagnostics, IeError,
    TriggeringMessage, UeNgapIds,
    aper::{Aper, Decoder, MAX_REPORTED, RawField, Read, Unreadable},
    elements::encode,
    error::{Header, UeIds},
};

/// Identifiers that every message uses alike (TS 38.413 §9.4.7).
const ID_AMF_UE_NGAP_ID: u16 = 10;
const ID_RAN_UE_NGAP_ID: u16 = 85;
const ID_UE_NGAP_IDS: u16 = 114;

/// Whether a message has an element.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Presence {
    /// Mandatory, and a receiver cannot do without it. That is either because its
    /// criticality is "reject" or because it says which phone is meant.
    Required,
    /// Mandatory, but a receiver carries on if it is missing.
    Expected,
    /// Optional.
    Optional,
    /// Optional, and its only value is to be there.
    Flag,
}

/// The elements of a received message.
pub(super) struct Received<'a> {
    header: Header,
    fields: Vec<RawField<'a>>,
    /// Elements that make the message fail.
    fatal: Vec<IeDiagnostics>,
    /// Elements that the sender wants to hear about.
    notify: Vec<IeDiagnostics>,
}

impl<'a> Received<'a> {
    pub(super) fn read(header: Header, octets: &'a [u8]) -> Result<Self, DecodeError> {
        match RawField::read_all(octets) {
            Ok(fields) => Ok(Self {
                header,
                fields,
                fatal: Vec::new(),
                notify: Vec::new(),
            }),
            Err(_) => Err(DecodeError::after(header, Fault::Malformed)),
        }
    }

    /// Reads the value of an element. Without one, notes what that means.
    pub(super) fn value<T: Aper>(
        &mut self,
        id: u16,
        criticality: Criticality,
        presence: Presence,
    ) -> Result<Option<T>, DecodeError> {
        let error = match self.find::<T>(id) {
            Some(Ok((value, not_understood))) => {
                for element in not_understood {
                    self.note(element);
                }
                return Ok(Some(value));
            }
            Some(Err(Unreadable::Malformed)) => return Err(self.error(Fault::Malformed)),
            Some(Err(Unreadable::NotUnderstood)) => IeError::NotUnderstood,
            None if matches!(presence, Presence::Optional | Presence::Flag) => return Ok(None),
            None => IeError::Missing,
        };
        let element = IeDiagnostics {
            criticality,
            id,
            error,
        };
        if presence == Presence::Required {
            push(&mut self.fatal, element);
        } else {
            self.note(element);
        }
        Ok(None)
    }

    fn find<T: Aper>(&self, id: u16) -> Option<Read<(T, Vec<IeDiagnostics>)>> {
        let field = self.fields.iter().find(|field| field.id == id)?;
        Some(Decoder::whole(&field.value))
    }

    fn note(&mut self, element: IeDiagnostics) {
        match element.criticality {
            Criticality::Reject => push(&mut self.fatal, element),
            Criticality::Notify => push(&mut self.notify, element),
            Criticality::Ignore => {}
        }
    }

    /// Checks what is left after the values were read. `known` are the identifiers
    /// of the message in their order.
    pub(super) fn finish(
        &mut self,
        known: &[u16],
    ) -> Result<Option<CriticalityDiagnostics>, DecodeError> {
        // The order counts only among the elements that the receiver knows.
        let mut next = 0;
        for index in 0..self.fields.len() {
            let Some(RawField {
                id, criticality, ..
            }) = self.fields.get(index)
            else {
                break;
            };
            let (id, criticality) = (*id, *criticality);
            match known.iter().position(|known| *known == id) {
                Some(position) if position < next => {
                    return Err(self.error(Fault::FalselyConstructed));
                }
                Some(position) => next = position + 1,
                None => self.note(IeDiagnostics {
                    criticality,
                    id,
                    error: IeError::NotUnderstood,
                }),
            }
        }
        if !self.fatal.is_empty() {
            return Err(self.error(Fault::Elements));
        }
        let notify = core::mem::take(&mut self.notify);
        Ok((!notify.is_empty()).then(|| self.header.diagnostics(notify)))
    }

    pub(super) fn error(&self, fault: Fault) -> DecodeError {
        let pair = match self.first(ID_UE_NGAP_IDS) {
            Some(UeNgapIds::Pair { amf, ran }) => (Some(amf), Some(ran)),
            Some(UeNgapIds::Amf(amf)) => (Some(amf), None),
            None => (None, None),
        };
        DecodeError {
            fault,
            header: Some(self.header),
            ue_ids: UeIds {
                amf: self.first(ID_AMF_UE_NGAP_ID).or(pair.0),
                ran: self.first(ID_RAN_UE_NGAP_ID).or(pair.1),
            },
            elements: self.fatal.clone(),
        }
    }

    fn first<T: Aper>(&self, id: u16) -> Option<T> {
        Some(self.find(id)?.ok()?.0)
    }
}

/// Adds an element unless the list is as long as a report can be.
fn push(list: &mut Vec<IeDiagnostics>, element: IeDiagnostics) {
    if list.len() < MAX_REPORTED {
        list.push(element);
    }
}

/// The elements of a message to send.
#[derive(Default)]
pub(super) struct Sending {
    fields: Vec<(u16, Criticality, Vec<u8>)>,
}

impl Sending {
    pub(super) fn value<T: Aper>(
        &mut self,
        (name, id): (&'static str, u16),
        criticality: Criticality,
        presence: Presence,
        value: Option<&T>,
    ) -> Result<(), EncodeError> {
        let Some(value) = value else {
            return if matches!(presence, Presence::Optional | Presence::Flag) {
                Ok(())
            } else {
                Err(EncodeError::Missing(name))
            };
        };
        let value = encode(value).map_err(|_| EncodeError::Invalid(name))?;
        self.fields.push((id, criticality, value));
        Ok(())
    }

    /// Encodes the elements, which are all that some parts of a message consist of.
    pub(super) fn elements(self) -> Result<Vec<u8>, EncodeError> {
        let too_long = |_| EncodeError::TooLong;
        let mut message = Vec::new();
        let mut to = Writer::new(&mut message);
        to.bit(false);
        to.size(self.fields.len(), 0, usize::from(u16::MAX))
            .map_err(too_long)?;
        for (id, criticality, value) in &self.fields {
            to.unsigned((*id).into(), 0, u16::MAX.into(), false)
                .map_err(too_long)?;
            criticality
                .write(&mut to)
                .map_err(|_| EncodeError::TooLong)?;
            to.open_type(value);
        }
        Ok(message)
    }

    /// Encodes the message around the elements.
    pub(super) fn finish(self, header: Header) -> Result<Vec<u8>, EncodeError> {
        let message = self.elements()?;
        let mut octets = Vec::new();
        let mut to = Writer::new(&mut octets);
        to.index(header.triggering_message as u64, 3, true);
        to.unsigned(header.procedure_code.into(), 0, u8::MAX.into(), false)
            .map_err(|_| EncodeError::TooLong)?;
        header
            .criticality
            .write(&mut to)
            .map_err(|_| EncodeError::TooLong)?;
        to.open_type(&message);
        if octets.len() > crate::MAX_MESSAGE_LEN {
            return Err(EncodeError::TooLong);
        }
        Ok(octets)
    }
}

/// A copy of an encoded message with another value of one element, which has to be as long as the
/// old one. All else stays as it is, also what this crate does not know. There is no copy if
/// anything is encoded in a longer way than necessary.
pub(super) fn with_value<T: Aper>(octets: &[u8], id: u16, value: &T) -> Option<Vec<u8>> {
    let (header, message) = read_envelope(octets).ok()?;
    let mut fields = Vec::new();
    for field in RawField::read_all(&message).ok()? {
        fields.push((field.id, field.criticality, field.value.to_vec()));
    }
    let write = |fields| Sending { fields }.finish(header).ok();
    if write(fields.clone())? != octets {
        return None;
    }
    let (_, _, old) = fields.iter_mut().find(|(other, ..)| *other == id)?;
    let value = encode(value).ok()?;
    if value.len() != old.len() {
        return None;
    }
    *old = value;
    write(fields)
}

/// Reads the envelope around a message (TS 38.413 §9.4.3), and gives the elements
/// that are inside.
pub(super) fn read_envelope(
    octets: &[u8],
) -> Result<(Header, oxirush_aper::Octets<'_>), DecodeError> {
    let mut decoder = Decoder::new(octets);
    let header = read_header(&mut decoder).map_err(|_| DecodeError::early(Fault::Malformed))?;
    let message = decoder.reader.open_type();
    match (message, decoder.reader.finish()) {
        (Ok(message), Ok(())) => Ok((header, message)),
        _ => Err(DecodeError::after(header, Fault::Malformed)),
    }
}

fn read_header(from: &mut Decoder<'_>) -> Read<Header> {
    // An alternative after the extension marker is of a later release, and the
    // type of the message cannot be told.
    let triggering_message = match from.reader.index(3, 0, true)? {
        0 => TriggeringMessage::Initiating,
        1 => TriggeringMessage::SuccessfulOutcome,
        _ => TriggeringMessage::UnsuccessfulOutcome,
    };
    Ok(Header {
        procedure_code: Aper::read(from)?,
        triggering_message,
        criticality: Aper::read(from)?,
    })
}
