//! Reading and writing information elements (TS 29.244 §8.1), and the tables that
//! say which elements a message or a group has.

use alloc::vec::Vec;

use oxirush_pfcp::{Codec, framing};

use super::{Cause, EncodeError};

/// An element, or a part of it, that the receiver did not use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ignored {
    /// Type of the element (TS 29.244 §8.1.2).
    pub element: u16,
    /// Type of the group that it is in, or `None` if it is in the message itself.
    pub within: Option<u16>,
}

/// Collects what a reader does not use. It has no limit of its own, because a list that
/// is cut could hide that a rule lost a filter. Every entry takes at least the four
/// octets of an element's header, so the list stays in proportion to the message.
#[derive(Default)]
pub(super) struct Notes {
    within: Option<u16>,
    element: u16,
    pub(super) ignored: Vec<Ignored>,
}

impl Notes {
    /// Reports the element that is being read, once.
    pub(super) fn incomplete(&mut self) {
        let ignored = Ignored {
            element: self.element,
            within: self.within,
        };
        if self.ignored.last() != Some(&ignored) {
            self.ignored.push(ignored);
        }
    }

    /// Reports an element that is not read.
    fn ignore(&mut self, element: u16) {
        self.element = element;
        self.incomplete();
    }
}

/// Why an element cannot be read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    /// The octets are not a value of its type.
    Value,
    /// An element inside it, or next to it, is at fault.
    Element {
        cause: Cause,
        id: u16,
        name: &'static str,
    },
}

impl Fault {
    /// A mandatory element that is not there (TS 29.244 §7.6.6).
    pub(super) const fn mandatory(id: u16, name: &'static str) -> Self {
        Self::Element {
            cause: Cause::MandatoryIeMissing,
            id,
            name,
        }
    }

    /// A conditional element that is not there although others show that it has to be
    /// (TS 29.244 §7.6.6).
    pub(super) const fn conditional(id: u16, name: &'static str) -> Self {
        Self::Element {
            cause: Cause::ConditionalIeMissing,
            id,
            name,
        }
    }

    /// An element with a value that it cannot have there (TS 29.244 §7.6.8).
    pub(super) const fn incorrect(id: u16, name: &'static str) -> Self {
        Self::Element {
            cause: Cause::MandatoryIeIncorrect,
            id,
            name,
        }
    }

    /// The fault as the group around it reports it, where the element `id` is what
    /// was being read.
    fn inside(self, id: u16, name: &'static str, presence: Presence) -> Self {
        match self {
            Self::Value => Self::incorrect(id, name),
            // What is mandatory in a conditional group is conditional for the
            // message (TS 29.244 §7.2.3.2).
            Self::Element {
                cause: Cause::MandatoryIeMissing,
                id,
                name,
            } if presence != Presence::Mandatory => Self::conditional(id, name),
            fault @ Self::Element { .. } => fault,
        }
    }

    /// The same as an error of the sender.
    pub(super) fn unsent(self) -> EncodeError {
        match self {
            Self::Element {
                cause: Cause::MandatoryIeMissing | Cause::ConditionalIeMissing,
                name,
                ..
            } => EncodeError::Missing(name),
            Self::Element { name, .. } => EncodeError::Invalid(name),
            Self::Value => EncodeError::Invalid("value"),
        }
    }
}

/// The content of an element.
pub(super) trait Element: Sized {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault>;
    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError>;

    /// Whether this is a group without anything in it. It is not written, because
    /// without content it would ask the receiver to remove what is there
    /// (TS 29.244 §8.1.1).
    fn is_empty(&self) -> bool {
        false
    }
}

/// A value whose layout `oxirush-pfcp` knows.
pub(super) trait Value: Sized {
    type Wire: Codec + PartialEq;

    /// `None` if a receiver has to refuse the value.
    fn from_wire(wire: &Self::Wire) -> Option<Self>;
    /// `None` if the fields cannot be sent.
    fn to_wire(&self) -> Option<Self::Wire>;
}

impl<T: Value> Element for T {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let wire = T::Wire::decode(octets).ok_or(Fault::Value)?;
        let value = T::from_wire(&wire).ok_or(Fault::Value)?;
        // Spare bits, octets of later releases, and fields that we do not have.
        if value.to_wire().is_none_or(|again| again != wire) {
            notes.incomplete();
        }
        Ok(value)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        let refused = EncodeError::Invalid("value");
        self.to_wire()
            .ok_or(refused)?
            .encode(to)
            .map_err(|_| refused)
    }
}

/// When an element is there (TS 29.244 §7.2.3.1).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Presence {
    Mandatory,
    Conditional,
    Optional,
}

/// A row of a table.
#[derive(Clone, Copy)]
pub(super) struct Row {
    pub(super) id: u16,
    pub(super) name: &'static str,
    pub(super) presence: Presence,
}

impl Row {
    /// Reads the element into its place. Only the first one of those that may be
    /// there once counts (TS 29.244 §7.6.10).
    pub(super) fn one<T: Element>(
        self,
        octets: &[u8],
        notes: &mut Notes,
        place: &mut Option<T>,
    ) -> Result<(), Fault> {
        if place.is_some() {
            notes.ignore(self.id);
        } else {
            *place = self.read(octets, notes)?;
        }
        Ok(())
    }

    /// Reads one element of a list.
    pub(super) fn another<T: Element>(
        self,
        octets: &[u8],
        notes: &mut Notes,
        list: &mut Vec<T>,
    ) -> Result<(), Fault> {
        list.extend(self.read(octets, notes)?);
        Ok(())
    }

    fn read<T: Element>(self, octets: &[u8], notes: &mut Notes) -> Result<Option<T>, Fault> {
        // No octets are not an error (TS 29.244 §8.1.1), and say as much as no
        // element. In an update they ask to remove it, which we do not support.
        if octets.is_empty() {
            notes.ignore(self.id);
            return Ok(None);
        }
        let outer = notes.within;
        notes.element = self.id;
        let result = T::read(octets, notes);
        notes.within = outer;
        match result.map_err(|fault| fault.inside(self.id, self.name, self.presence)) {
            Ok(value) => Ok((!value.is_empty()).then_some(value)),
            Err(Fault::Element { cause, .. })
                if self.presence == Presence::Optional && cause != Cause::InvalidLength =>
            {
                notes.ignore(self.id);
                Ok(None)
            }
            Err(fault) => Err(fault),
        }
    }

    pub(super) fn needed<T>(self, value: Option<T>) -> Result<T, Fault> {
        value.ok_or(Fault::mandatory(self.id, self.name))
    }

    pub(super) fn some<T>(self, list: Vec<T>) -> Result<Vec<T>, Fault> {
        if list.is_empty() {
            return Err(Fault::mandatory(self.id, self.name));
        }
        Ok(list)
    }

    /// Writes the element with its header.
    pub(super) fn write<T: Element>(self, value: &T, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        if value.is_empty() {
            return Ok(());
        }
        to.extend(self.id.to_be_bytes());
        let start = to.len();
        to.extend([0, 0]);
        value.write(to).map_err(|error| match error {
            // A value does not know what it is called here.
            EncodeError::Invalid("value") => EncodeError::Invalid(self.name),
            error => error,
        })?;
        let length = u16::try_from(to.len() - start - 2).map_err(|_| EncodeError::TooLong)?;
        to.splice(start..start + 2, length.to_be_bytes());
        Ok(())
    }
}

/// Calls `take` with every element in the octets of a group or a message.
pub(super) fn each(
    octets: &[u8],
    notes: &mut Notes,
    mut take: impl FnMut(u16, &[u8], &mut Notes) -> Result<bool, Fault>,
) -> Result<(), Fault> {
    // The elements inside are in the element that is being read. At the top there
    // is none.
    notes.within = (notes.element != 0).then_some(notes.element);
    let within = notes.within;
    for element in framing::ies(octets) {
        let element = element.map_err(|fault| Fault::Element {
            cause: Cause::InvalidLength,
            id: match fault {
                oxirush_pfcp::IeFault::Length { ie_type, .. } => ie_type,
                oxirush_pfcp::IeFault::HeaderCut { .. } => within.unwrap_or(0),
            },
            name: "length",
        })?;
        if !take(element.ie_type, element.content(), notes)? {
            notes.ignore(element.ie_type);
        }
    }
    Ok(())
}

/// What a group or a message has to fulfil beyond the presence of its elements.
pub(super) trait Conditions {
    /// Checks the conditions that the content itself shows, when it is read and when it
    /// is written.
    fn check(&self) -> Result<(), Fault> {
        Ok(())
    }

    /// Checks conditions that peers in the field break. A reader has to do without them.
    fn check_written(&self) -> Result<(), Fault> {
        Ok(())
    }
}

/// `Ok` if the condition holds.
pub(super) fn ensure(condition: bool, fault: Fault) -> Result<(), Fault> {
    if condition { Ok(()) } else { Err(fault) }
}

/// Defines groups and messages by their tables, one row for each element:
/// number, presence, field and type. The presence is one of
///
/// - `Mandatory`: a plain field;
/// - `Conditional` and `Optional`: an `Option`. They differ when the value cannot be
///   read: that refuses a request, or counts as absent (TS 29.244 §7.6.8);
/// - `Several`: a mandatory list, so with at least one entry;
/// - `Any`: a conditional list;
/// - `Flags`: a set of flags. The sender leaves an empty one out, which means the same;
/// - `Extra`: an optional list.
macro_rules! tables {
    ($(
        $(#[$doc:meta])*
        $name:ident {
            $($(#[$field_doc:meta])* $id:literal $presence:ident $field:ident: $type:ty,)*
        }
    )*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $name {
            $($(#[$field_doc])* pub $field: tables!(@field $presence $type),)*
        }

        impl $crate::pfcp::element::Element for $name {
            fn read(
                octets: &[u8],
                notes: &mut $crate::pfcp::element::Notes,
            ) -> Result<Self, $crate::pfcp::element::Fault> {
                $(let mut $field: tables!(@place $presence $type) = Default::default();)*
                $crate::pfcp::element::each(octets, notes, |id, _octets, _notes| {
                    Ok(match id {
                        $($id => {
                            let row = tables!(@row $id $presence $field);
                            tables!(@read $presence)(row, _octets, _notes, &mut $field)?;
                            true
                        })*
                        _ => false,
                    })
                })?;
                let value = Self {
                    $($field: tables!(@take $presence $field tables!(@row $id $presence $field)),)*
                };
                $crate::pfcp::element::Conditions::check(&value)?;
                Ok(value)
            }

            fn write(&self, _to: &mut alloc::vec::Vec<u8>) -> Result<(), $crate::pfcp::EncodeError> {
                $crate::pfcp::element::Conditions::check(self)
                    .and_then(|()| $crate::pfcp::element::Conditions::check_written(self))
                    .map_err($crate::pfcp::element::Fault::unsent)?;
                $(
                    let row = tables!(@row $id $presence $field);
                    tables!(@write $presence (self.$field) row _to);
                )*
                Ok(())
            }

            fn is_empty(&self) -> bool {
                true $(&& tables!(@empty $presence (self.$field)))*
            }
        }
    )*};

    (@field Mandatory $type:ty) => { $type };
    (@field Conditional $type:ty) => { Option<$type> };
    (@field Optional $type:ty) => { Option<$type> };
    (@field Flags $type:ty) => { $type };
    (@field $list:ident $type:ty) => { alloc::vec::Vec<$type> };

    (@place Mandatory $type:ty) => { Option<$type> };
    (@place Flags $type:ty) => { Option<$type> };
    (@place $other:ident $type:ty) => { tables!(@field $other $type) };

    (@row $id:literal Several $field:ident) => { tables!(@row $id Mandatory $field) };
    (@row $id:literal Any $field:ident) => { tables!(@row $id Conditional $field) };
    (@row $id:literal Flags $field:ident) => { tables!(@row $id Conditional $field) };
    (@row $id:literal Extra $field:ident) => { tables!(@row $id Optional $field) };
    (@row $id:literal $presence:ident $field:ident) => {
        $crate::pfcp::element::Row {
            id: $id,
            name: stringify!($field),
            presence: $crate::pfcp::element::Presence::$presence,
        }
    };

    (@read Mandatory) => { $crate::pfcp::element::Row::one };
    (@read Conditional) => { $crate::pfcp::element::Row::one };
    (@read Optional) => { $crate::pfcp::element::Row::one };
    (@read Flags) => { $crate::pfcp::element::Row::one };
    (@read $list:ident) => { $crate::pfcp::element::Row::another };

    (@take Mandatory $field:ident $row:expr) => { $row.needed($field)? };
    (@take Several $field:ident $row:expr) => { $row.some($field)? };
    (@take Flags $field:ident $row:expr) => { $field.unwrap_or_default() };
    (@take $other:ident $field:ident $row:expr) => { $field };

    (@empty Mandatory ($value:expr)) => { false };
    (@empty Several ($value:expr)) => { false };
    (@empty Conditional ($value:expr)) => { $value.is_none() };
    (@empty Optional ($value:expr)) => { $value.is_none() };
    (@empty $other:ident ($value:expr)) => { $value.is_empty() };

    (@write Mandatory ($value:expr) $row:ident $to:ident) => { $row.write(&$value, $to)?; };
    (@write Several ($value:expr) $row:ident $to:ident) => {
        if $value.is_empty() {
            return Err($crate::pfcp::EncodeError::Missing($row.name));
        }
        tables!(@write Any ($value) $row $to);
    };
    (@write Flags ($value:expr) $row:ident $to:ident) => {
        if !$value.is_empty() {
            $row.write(&$value, $to)?;
        }
    };
    // An `Option` or a list.
    (@write $other:ident ($value:expr) $row:ident $to:ident) => {
        for value in &$value {
            $row.write(value, $to)?;
        }
    };
}
pub(super) use tables;
