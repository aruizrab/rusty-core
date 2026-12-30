//! Aligned PER, the encoding of NGAP (ITU-T X.691), for the types of this crate.
//!
//! [`Aper`] is private, so that the crate underneath does not show in the
//! interface of our types.

use alloc::vec::Vec;

use oxirush_aper::{Bits, Reader, Writer};

use super::{Criticality, IeDiagnostics, IeError};

/// The most faults that one message can report (TS 38.413 §9.3.1.3).
pub(crate) const MAX_REPORTED: usize = 256;
/// `maxProtocolIEs` and `maxProtocolExtensions` (TS 38.413 §9.4.7).
const MAX_FIELDS: usize = 65_535;

/// Why a value cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unreadable {
    /// The octets are not an encoding of the type.
    Malformed,
    /// The octets are valid, but mean something that is not implemented here or
    /// belongs to a later release.
    NotUnderstood,
}

impl From<oxirush_aper::Error> for Unreadable {
    fn from(_: oxirush_aper::Error) -> Self {
        Self::Malformed
    }
}

/// The value does not fit the constraints of its type.
#[derive(Debug)]
pub(crate) struct Unwritable;

impl From<oxirush_aper::Error> for Unwritable {
    fn from(_: oxirush_aper::Error) -> Self {
        Self
    }
}

pub(crate) type Read<T> = Result<T, Unreadable>;
pub(crate) type Write = Result<(), Unwritable>;

/// A value that NGAP can carry.
pub(crate) trait Aper: Sized {
    fn read(from: &mut Decoder<'_>) -> Read<Self>;
    fn write(&self, to: &mut Writer<'_>) -> Write;
}

/// Reads values, and notes the extensions in them that are not understood.
pub(crate) struct Decoder<'a> {
    pub(crate) reader: Reader<'a>,
    pub(crate) not_understood: Vec<IeDiagnostics>,
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(octets: &'a [u8]) -> Self {
        Self {
            reader: Reader::new(octets),
            not_understood: Vec::new(),
        }
    }

    /// Reads one value that takes up all the octets.
    pub(crate) fn whole<T: Aper>(octets: &'a [u8]) -> Read<(T, Vec<IeDiagnostics>)> {
        let mut decoder = Self::new(octets);
        let value = T::read(&mut decoder)?;
        decoder.reader.finish()?;
        Ok((value, decoder.not_understood))
    }

    /// Reads a SEQUENCE of this protocol. They all start with a bit for
    /// additions and one bit for each optional field, and their last optional
    /// field is `iE-Extensions`.
    ///
    /// `fields` gets the bits of the other `OPTIONAL` optional fields, in order.
    pub(crate) fn sequence<const OPTIONAL: usize, T>(
        &mut self,
        fields: impl FnOnce(&mut Self, [bool; OPTIONAL]) -> Read<T>,
    ) -> Read<T> {
        self.sequence_with(fields, |_| Ok(false))
    }

    /// Reads a SEQUENCE of which one extension is implemented, the one with this number. If a later
    /// release gave it another value, it is ignored like the others.
    pub(crate) fn sequence_with_extension<const OPTIONAL: usize, T, E: Aper>(
        &mut self,
        id: u16,
        fields: impl FnOnce(&mut Self, [bool; OPTIONAL]) -> Read<T>,
    ) -> Read<(T, Option<E>)> {
        let mut found = None;
        let value = self.sequence_with(fields, |field| {
            if field.id != id {
                return Ok(false);
            }
            found = match Decoder::whole(&field.value) {
                Ok((value, _)) => Some(value),
                Err(Unreadable::NotUnderstood) => return Ok(false),
                Err(malformed) => return Err(malformed),
            };
            Ok(true)
        })?;
        Ok((value, found))
    }

    /// Like [`Self::sequence`]. `extension` gets each extension and says whether it is implemented.
    fn sequence_with<const OPTIONAL: usize, T>(
        &mut self,
        fields: impl FnOnce(&mut Self, [bool; OPTIONAL]) -> Read<T>,
        extension: impl FnMut(&RawField<'a>) -> Read<bool>,
    ) -> Read<T> {
        let extended = self.reader.bit()?;
        let mut present = [false; OPTIONAL];
        for bit in &mut present {
            *bit = self.reader.bit()?;
        }
        let has_extensions = self.reader.bit()?;
        let value = fields(self, present)?;
        if has_extensions {
            self.extensions(extension)?;
        }
        if extended {
            self.reader.skip_additions()?;
        }
        Ok(value)
    }

    /// Skips the extensions of a SEQUENCE that `extension` does not know.
    fn extensions(&mut self, mut extension: impl FnMut(&RawField<'a>) -> Read<bool>) -> Read<()> {
        for _ in 0..self.reader.size(1, MAX_FIELDS)? {
            let field = RawField::read(self)?;
            if extension(&field)? {
                continue;
            }
            if field.criticality != Criticality::Ignore && self.not_understood.len() < MAX_REPORTED
            {
                self.not_understood.push(IeDiagnostics {
                    criticality: field.criticality,
                    id: field.id,
                    error: IeError::NotUnderstood,
                });
            }
        }
        Ok(())
    }

    /// Reads the alternative of a CHOICE whose last alternative, number `known`,
    /// is `choice-Extensions`. None of those is implemented here.
    pub(crate) fn choice(&mut self, known: u64) -> Read<u64> {
        let index = self.reader.index(known + 1, 0, false)?;
        if index == known {
            RawField::read(self)?;
            return Err(Unreadable::NotUnderstood);
        }
        Ok(index)
    }

    /// Reads the index of an extensible ENUMERATED that has `root` values and
    /// `additions` later ones. A value after those belongs to a later release.
    pub(crate) fn enumerated(&mut self, root: u64, additions: u64) -> Read<u64> {
        if self.reader.bit()? {
            let index = self.reader.small()?;
            return if index < additions {
                Ok(root + index)
            } else {
                Err(Unreadable::NotUnderstood)
            };
        }
        Ok(self.reader.index(root, 0, false)?)
    }

    pub(crate) fn list<T: Aper>(&mut self, max: usize) -> Read<Vec<T>> {
        let count = self.reader.size(1, max)?;
        // Grows with what is really there: every item takes up some octets.
        let mut items = Vec::new();
        for _ in 0..count {
            items.push(T::read(self)?);
        }
        Ok(items)
    }

    /// Reads a list that can have 65,536 items or more, and hands each on to `item`. The
    /// length of such a list counts from 0, and more than 16,383 items come in fragments
    /// (X.691 §11.9.3.5 to §11.9.3.8).
    pub(crate) fn long_list(
        &mut self,
        max: usize,
        mut item: impl FnMut(&mut Self) -> Read<()>,
    ) -> Read<()> {
        let mut total = 0;
        let (mut count, mut more) = self.reader.length()?;
        loop {
            total += count;
            if total > max {
                return Err(Unreadable::Malformed);
            }
            for _ in 0..count {
                item(self)?;
            }
            if !more {
                break;
            }
            (count, more) = self.reader.length_after(count)?;
        }
        if total == 0 {
            return Err(Unreadable::Malformed);
        }
        Ok(())
    }

    pub(crate) fn bits(&mut self, len: usize) -> Read<u64> {
        Ok(self.reader.bits_sized(len, len)?.value())
    }

    pub(crate) fn optional<T: Aper>(&mut self, present: bool) -> Read<Option<T>> {
        present.then(|| T::read(self)).transpose()
    }
}

/// Starts a SEQUENCE without additions or extensions. `present` says which of its
/// other optional fields follow.
pub(crate) fn begin_sequence<const OPTIONAL: usize>(
    to: &mut Writer<'_>,
    present: [bool; OPTIONAL],
) {
    to.bit(false);
    for bit in present {
        to.bit(bit);
    }
    to.bit(false);
}

/// Writes the only extension of a SEQUENCE, whose bit for extensions has to be set.
pub(crate) fn write_extension(
    id: u16,
    criticality: Criticality,
    value: &impl Aper,
    to: &mut Writer<'_>,
) -> Write {
    to.size(1, 1, MAX_FIELDS)?;
    to.unsigned(id.into(), 0, u16::MAX.into(), false)?;
    criticality.write(to)?;
    let start = to.begin_open_type();
    value.write(to)?;
    to.end_open_type(start);
    Ok(())
}

pub(crate) fn write_list<T: Aper>(items: &[T], max: usize, to: &mut Writer<'_>) -> Write {
    to.size(items.len(), 1, max)?;
    items.iter().try_for_each(|item| item.write(to))
}

/// Writes a list as [`Decoder::long_list`] reads it.
pub(crate) fn write_long_list<T>(
    items: &[T],
    max: usize,
    to: &mut Writer<'_>,
    write: impl Fn(&T, &mut Writer<'_>) -> Write,
) -> Write {
    if items.is_empty() || items.len() > max {
        return Err(Unwritable);
    }
    let mut left = items;
    loop {
        let (count, more) = to.length(left.len());
        let (now, later) = left.split_at_checked(count).ok_or(Unwritable)?;
        now.iter().try_for_each(|item| write(item, to))?;
        if !more {
            return Ok(());
        }
        left = later;
    }
}

pub(crate) fn write_bits(value: u64, len: usize, to: &mut Writer<'_>) -> Write {
    Ok(to.bits_sized(Bits::new(value, len)?, len, len)?)
}

/// An information element or extension whose value was not read yet.
#[derive(Clone)]
pub(crate) struct RawField<'a> {
    pub(crate) id: u16,
    pub(crate) criticality: Criticality,
    pub(crate) value: oxirush_aper::Octets<'a>,
}

impl<'a> RawField<'a> {
    pub(crate) fn read(from: &mut Decoder<'a>) -> Read<Self> {
        Ok(Self {
            id: read_id(&mut from.reader)?,
            criticality: Criticality::read(from)?,
            value: from.reader.open_type()?,
        })
    }

    /// Reads the fields of a message, which is a SEQUENCE of them and nothing
    /// else.
    pub(crate) fn read_all(octets: &'a [u8]) -> Read<Vec<Self>> {
        let mut decoder = Decoder::new(octets);
        let extended = decoder.reader.bit()?;
        let count = decoder.reader.size(0, MAX_FIELDS)?;
        let mut fields = Vec::new();
        for _ in 0..count {
            fields.push(Self::read(&mut decoder)?);
        }
        if extended {
            decoder.reader.skip_additions()?;
        }
        decoder.reader.finish()?;
        Ok(fields)
    }
}

pub(crate) fn read_id(from: &mut Reader<'_>) -> Read<u16> {
    let id = from.unsigned(0, u16::MAX.into(), false)?;
    u16::try_from(id).map_err(|_| Unreadable::Malformed)
}

/// Defines an ENUMERATED, with its values in the order of the specification.
/// Those after `...` follow the extension marker.
macro_rules! enumerated {
    ($(#[$doc:meta])* $vis:vis $name:ident {
        $($(#[$root_doc:meta])* $root:ident,)*
        ...
        $(, $(#[$addition_doc:meta])* $addition:ident)* $(,)?
    }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[non_exhaustive]
        $vis enum $name {
            $($(#[$root_doc])* $root,)*
            $($(#[$addition_doc])* $addition,)*
        }

        impl $name {
            /// Every value, in the order of the specification.
            $vis const ALL: &[Self] = &[$(Self::$root,)* $(Self::$addition,)*];
            const ROOT: u64 = [$(Self::$root),*].len() as u64;
        }

        impl $crate::ngap::aper::Aper for $name {
            fn read(
                from: &mut $crate::ngap::aper::Decoder<'_>,
            ) -> $crate::ngap::aper::Read<Self> {
                let index = from.enumerated(Self::ROOT, Self::ALL.len() as u64 - Self::ROOT)?;
                usize::try_from(index)
                    .ok()
                    .and_then(|index| Self::ALL.get(index).copied())
                    .ok_or($crate::ngap::aper::Unreadable::Malformed)
            }

            fn write(&self, to: &mut oxirush_aper::Writer<'_>) -> $crate::ngap::aper::Write {
                to.index(*self as u64, Self::ROOT, true);
                Ok(())
            }
        }
    };
}
pub(crate) use enumerated;
