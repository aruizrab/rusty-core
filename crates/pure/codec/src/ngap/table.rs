//! Turns a table of messages and their information elements into types. NGAP and `XnAP` have the
//! same structure and the same rules for elements that are missing or not understood (TS 38.413
//! §10.3, TS 38.423 §10).
//!
//! What a module needs for `messages!` is what the names in it stand for there.

macro_rules! field_type {
    (Required $type:ty) => { $type };
    (Flag $type:ty) => { bool };
    ($presence:ident $type:ty) => { Option<$type> };
}

macro_rules! received_field {
    (Required $value:ident, $ies:ident) => {
        // Never missing here, because `finish` fails if one was.
        $value.ok_or_else(|| $ies.error(Fault::Elements))?
    };
    (Flag $value:ident, $ies:ident) => {
        $value.is_some()
    };
    ($presence:ident $value:ident, $ies:ident) => {
        $value
    };
}

macro_rules! sent_field {
    (Required $value:expr) => {
        Some(&$value)
    };
    (Flag $value:expr) => {
        $value.then_some(&Requested::Requested)
    };
    ($presence:ident $value:expr) => {
        $value.as_ref()
    };
}

macro_rules! messages {
    ($(
        $(#[$doc:meta])*
        $name:ident = $code:literal $part:ident $procedure_criticality:ident {$(
            $(#[$field_doc:meta])*
            $id:literal $criticality:ident $presence:ident $field:ident: $type:ty,
        )*}
    )*) => {
        /// Every message that is implemented.
        #[derive(Clone, Debug, PartialEq, Eq)]
        #[non_exhaustive]
        pub enum Message {
            $(
                #[doc = concat!("See [`", stringify!($name), "`].")]
                $name($name),
            )*
        }

        impl Message {
            /// Decodes a message, which must take up all the octets.
            ///
            /// # Errors
            ///
            /// If the message cannot be accepted. [`DecodeError::answer`] gives the
            /// message to answer with.
            pub fn decode(octets: &[u8]) -> Result<Received, DecodeError> {
                if octets.len() > crate::MAX_MESSAGE_LEN {
                    return Err(Flaw::early(Fault::TooLong).into());
                }
                let (header, elements) = ies::read_envelope(octets)?;
                let received = match (header.procedure_code, header.triggering_message) {
                    $(($code, TriggeringMessage::$part) => {
                        ies::Received::read(header, &elements).and_then($name::read)
                    })*
                    _ => Err(Flaw::after(header, Fault::UnknownProcedure)),
                };
                received.map_err(|flaw| DecodeError::about(flaw, &elements))
            }

            /// The name of the message, such as `HandoverRequest`.
            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    $(Self::$name(_) => stringify!($name),)*
                }
            }

            /// Encodes the message. The same message always gives the same octets.
            ///
            /// # Errors
            ///
            /// If a mandatory field is `None`, or a list is empty or too long.
            pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
                match self {
                    $(Self::$name(message) => message.write(),)*
                }
            }
        }

        $(
            $(#[$doc])*
            #[derive(Clone, Debug, PartialEq, Eq)]
            pub struct $name {
                $($(#[$field_doc])* pub $field: $crate::ngap::table::field_type!($presence $type),)*
            }

            impl $name {
                /// Number of the procedure that the message belongs to.
                pub const PROCEDURE_CODE: u8 = $code;

                fn read(mut ies: ies::Received<'_>) -> Result<Received, Flaw> {
                    $(let $field = ies.value::<$type>(
                        $id,
                        Criticality::$criticality,
                        Presence::$presence,
                    )?;)*
                    let ignored = ies.finish(&[$($id),*])?;
                    let message = Message::$name(Self {
                        $($field: $crate::ngap::table::received_field!($presence $field, ies),)*
                    });
                    Ok(Received { message, ignored })
                }

                #[allow(
                    clippy::allow_attributes,
                    unused_mut,
                    reason = "used only if the message has elements"
                )]
                fn write(&self) -> Result<Vec<u8>, EncodeError> {
                    let mut ies = Sending::default();
                    $(ies.value::<$type>(
                        (stringify!($field), $id),
                        Criticality::$criticality,
                        Presence::$presence,
                        $crate::ngap::table::sent_field!($presence self.$field),
                    )?;)*
                    ies.finish(Header {
                        procedure_code: $code,
                        triggering_message: TriggeringMessage::$part,
                        criticality: Criticality::$procedure_criticality,
                    })
                }
            }

            impl From<$name> for Message {
                fn from(message: $name) -> Self {
                    Self::$name(message)
                }
            }
        )*
    };
}

pub(crate) use {field_type, messages, received_field, sent_field};
