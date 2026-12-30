//! Packets with a meaning (TS 29.281 §7).

use alloc::vec::Vec;
use core::{error::Error, fmt, net::IpAddr};

use rusty_core_types::Teid;
use serde::Serialize;

use super::{
    Frame, PduSessionContainer,
    frame::{EXTENSION, GTP, SEQUENCE, VERSION_1},
    take,
};

/// Types of information elements (TS 29.281 §8.1).
const RECOVERY: u8 = 14;
const TEID_DATA: u8 = 16;
const PEER_ADDRESS: u8 = 133;
const EXTENSION_HEADER_TYPES: u8 = 141;

/// The extension headers that a receiver of this core understands.
const UNDERSTOOD: &[u8] = &[PduSessionContainer::TYPE];

/// A packet between two nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    /// The tunnel, by the number that its receiver chose. It is 0 in a message that is
    /// not about a tunnel, and also in an [`ErrorIndication`](Message::ErrorIndication).
    pub teid: Teid,
    /// Number of the packet. Only [`Data`](Message::Data) can go without one, and an
    /// [`EndMarker`](Message::EndMarker) never has one.
    pub sequence: Option<u16>,
    /// What to know about the flow. Data between a gNB and the core has it.
    pub container: Option<PduSessionContainer>,
    /// What the packet says or carries.
    pub message: Message<'a>,
}

/// What a packet says or carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message<'a> {
    /// Asks whether the peer still works (TS 29.281 §7.2.1).
    EchoRequest,
    /// Answer to [`EchoRequest`](Self::EchoRequest), with its sequence number
    /// (TS 29.281 §7.2.2).
    EchoResponse,
    /// Data arrived for a tunnel that does not exist (TS 29.281 §7.3.1).
    ErrorIndication {
        /// The tunnel.
        teid: Teid,
        /// The address that the data was sent to.
        address: IpAddr,
    },
    /// The types of extension headers that the sender understands, after it got another
    /// one that it should have understood (TS 29.281 §7.2.3).
    SupportedExtensionHeaders(&'a [u8]),
    /// No more data follows in the tunnel (TS 29.281 §7.3.2).
    EndMarker,
    /// A packet of the user. It can be empty, for example to measure delays
    /// (TS 29.281 §5.2.2.7).
    Data(&'a [u8]),
}

impl Message<'_> {
    /// The name of the message, such as `EchoRequest`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::EchoRequest => "EchoRequest",
            Self::EchoResponse => "EchoResponse",
            Self::ErrorIndication { .. } => "ErrorIndication",
            Self::SupportedExtensionHeaders(_) => "SupportedExtensionHeaders",
            Self::EndMarker => "EndMarker",
            Self::Data(_) => "Data",
        }
    }

    /// Type of the message (TS 29.281 §6.1).
    const fn message_type(&self) -> u8 {
        match self {
            Self::EchoRequest => 1,
            Self::EchoResponse => 2,
            Self::ErrorIndication { .. } => 26,
            Self::SupportedExtensionHeaders(_) => 31,
            Self::EndMarker => 254,
            Self::Data(_) => 255,
        }
    }

    /// Writes the user data or the information elements, sorted by type.
    fn encode(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::EchoRequest | Self::EndMarker => {}
            // The counter is always 0 (TS 29.281 §7.2.2).
            Self::EchoResponse => to.extend([RECOVERY, 0]),
            Self::ErrorIndication { teid, address } => {
                to.push(TEID_DATA);
                to.extend(teid.0.to_be_bytes());
                match address {
                    IpAddr::V4(address) => {
                        to.extend([PEER_ADDRESS, 0, 4]);
                        to.extend(address.octets());
                    }
                    IpAddr::V6(address) => {
                        to.extend([PEER_ADDRESS, 0, 16]);
                        to.extend(address.octets());
                    }
                }
            }
            Self::SupportedExtensionHeaders(types) => {
                let length = u8::try_from(types.len()).map_err(|_| EncodeError::TooLong)?;
                to.extend([EXTENSION_HEADER_TYPES, length]);
                to.extend(*types);
            }
            Self::Data(data) => to.extend(*data),
        }
        Ok(())
    }
}

/// The information elements that messages need. Others are skipped.
#[derive(Default)]
struct Elements<'a> {
    recovery: bool,
    teid: Option<Teid>,
    address: Option<IpAddr>,
    types: Option<&'a [u8]>,
}

impl<'a> Elements<'a> {
    /// `None` if one is cut off, has a wrong length, or has no length and an unknown
    /// type.
    fn decode(mut octets: &'a [u8]) -> Option<Self> {
        let mut elements = Self::default();
        while let Some([element]) = take(&mut octets) {
            match *element {
                RECOVERY => {
                    take::<1>(&mut octets)?;
                    elements.recovery = true;
                }
                TEID_DATA => {
                    let teid = Teid(u32::from_be_bytes(*take(&mut octets)?));
                    elements.teid.get_or_insert(teid);
                }
                // The only one with a length of one octet (TS 29.281 §8.5).
                EXTENSION_HEADER_TYPES => {
                    let [length] = *take(&mut octets)?;
                    let types;
                    (types, octets) = octets.split_at_checked(length.into())?;
                    elements.types.get_or_insert(types);
                }
                // The highest bit says that there is a length (TS 29.281 §8.1).
                128.. => {
                    let length = u16::from_be_bytes(*take(&mut octets)?);
                    let content;
                    (content, octets) = octets.split_at_checked(length.into())?;
                    if *element == PEER_ADDRESS {
                        let v4 = <[u8; 4]>::try_from(content).map(IpAddr::from);
                        let address = v4.or(<[u8; 16]>::try_from(content).map(IpAddr::from));
                        elements.address.get_or_insert(address.ok()?);
                    }
                }
                _ => return None,
            }
        }
        Some(elements)
    }
}

impl<'a> Packet<'a> {
    /// Reads the packet in a datagram.
    ///
    /// # Errors
    ///
    /// If the packet has to be discarded. The error knows whether to tell the sender.
    pub fn decode(octets: &'a [u8]) -> Result<Self, DecodeError> {
        let frame = Frame::decode(octets)?;
        let mut container = None;
        for (extension, content) in frame.extensions.clone() {
            // Of several, the first counts. The highest bit says that an endpoint has to
            // understand the header (TS 29.281 §5.2.1).
            if extension == PduSessionContainer::TYPE {
                if container.is_none() {
                    let read = PduSessionContainer::decode(content);
                    container = Some(read.ok_or(DecodeError::Container)?);
                }
            } else if extension & 0x80 != 0 {
                return Err(DecodeError::NotUnderstood {
                    extension,
                    // Answers get no answer.
                    answered: matches!(frame.message_type, 1 | 255),
                });
            }
        }
        Ok(Self {
            teid: frame.teid,
            sequence: frame.sequence,
            container,
            message: Self::message(&frame)?,
        })
    }

    fn message(frame: &Frame<'a>) -> Result<Message<'a>, DecodeError> {
        let read = || Elements::decode(frame.payload).ok_or(DecodeError::Element);
        let there = |there: bool| there.then_some(()).ok_or(DecodeError::Element);
        Ok(match frame.message_type {
            255 => Message::Data(frame.payload),
            1 => {
                read()?;
                Message::EchoRequest
            }
            2 => {
                there(read()?.recovery)?;
                Message::EchoResponse
            }
            26 => {
                let elements = read()?;
                Message::ErrorIndication {
                    teid: elements.teid.ok_or(DecodeError::Element)?,
                    address: elements.address.ok_or(DecodeError::Element)?,
                }
            }
            31 => Message::SupportedExtensionHeaders(read()?.types.ok_or(DecodeError::Element)?),
            254 => {
                read()?;
                Message::EndMarker
            }
            other => return Err(DecodeError::MessageType(other)),
        })
    }

    /// Writes the packet as a datagram.
    ///
    /// # Errors
    ///
    /// If it breaks a rule of the protocol, or is too long.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        // Which messages are for a tunnel and which have a number (TS 29.281 §5.1).
        let (for_tunnel, numbered) = match self.message {
            Message::Data(_) => (true, self.sequence.is_some()),
            Message::EndMarker => (true, false),
            _ => (false, true),
        };
        if self.sequence.is_some() != numbered {
            return Err(EncodeError::Sequence);
        }
        if !for_tunnel && self.teid != Teid(0) {
            return Err(EncodeError::Teid);
        }
        if !for_tunnel && self.container.is_some() {
            return Err(EncodeError::Container);
        }

        let mut flags = VERSION_1 | GTP;
        if self.sequence.is_some() {
            flags |= SEQUENCE;
        }
        if self.container.is_some() {
            flags |= EXTENSION;
        }
        let mut octets = Vec::from([flags, self.message.message_type(), 0, 0]);
        octets.extend(self.teid.0.to_be_bytes());
        if flags & (EXTENSION | SEQUENCE) != 0 {
            octets.extend(self.sequence.unwrap_or(0).to_be_bytes());
            octets.push(0);
            octets.push(self.container.map_or(0, |_| PduSessionContainer::TYPE));
        }
        if let Some(container) = self.container {
            let mut content = Vec::new();
            container.encode(&mut content)?;
            // Before the content is the length of it all, after it that no further
            // extension header follows.
            let units = (content.len() + 2) / 4;
            octets.push(u8::try_from(units).map_err(|_| EncodeError::TooLong)?);
            octets.extend(content);
            octets.push(0);
        }
        self.message.encode(&mut octets)?;
        let length = u16::try_from(octets.len() - 8).map_err(|_| EncodeError::TooLong)?;
        octets.splice(2..4, length.to_be_bytes());
        Ok(octets)
    }
}

/// Why a packet is discarded. The protocol has no causes to tell the sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum DecodeError {
    /// It is shorter than its header.
    TooShort,
    /// It is not of version 1 of the protocol (TS 29.281 §5.1).
    Version,
    /// Its length is not what the header says.
    Length,
    /// The length of an extension header is 0 or too long (TS 29.281 §5.2.1).
    ExtensionHeader,
    /// It has an extension header that the receiver should understand, and does not
    /// (TS 29.281 §5.2.1).
    NotUnderstood {
        /// Type of the extension header.
        extension: u8,
        /// Whether the message is one to answer.
        answered: bool,
    },
    /// The PDU session container is cut off or of an unknown kind (TS 38.415 §5.5.2).
    Container,
    /// It is of an unknown type (TS 29.281 §6.1).
    MessageType(u8),
    /// An information element is missing or cannot be read (TS 29.281 §8).
    Element,
}

impl DecodeError {
    /// The packet to send back, with a number of the sender's choice. `None` for a
    /// packet that is discarded silently.
    #[must_use]
    pub fn answer(&self, sequence: u16) -> Option<Packet<'static>> {
        matches!(self, Self::NotUnderstood { answered: true, .. }).then_some(Packet {
            teid: Teid(0),
            sequence: Some(sequence),
            container: None,
            message: Message::SupportedExtensionHeaders(UNDERSTOOD),
        })
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid GTP-U packet: ")?;
        f.write_str(match self {
            Self::TooShort => "it is shorter than its header",
            Self::Version => "it is not of version 1 of the protocol",
            Self::Length => "its length is not what its header says",
            Self::ExtensionHeader => "an extension header has a wrong length",
            Self::NotUnderstood { extension, .. } => {
                return write!(f, "it needs extension header {extension}, which is unknown");
            }
            Self::Container => "its PDU session container is cut off or of an unknown kind",
            Self::MessageType(kind) => return write!(f, "its type {kind} is unknown"),
            Self::Element => "an element is missing or cannot be read",
        })
    }
}

impl Error for DecodeError {}

/// Why a packet cannot be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// A sequence number is missing, is there although the message has none, or is too
    /// large.
    Sequence,
    /// The message is not for a tunnel, but has the number of one.
    Teid,
    /// The message is not for a tunnel, but has a PDU session container.
    Container,
    /// The packet or a list in it is too long.
    TooLong,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sequence => "GTP-U packet with a wrong or missing sequence number",
            Self::Teid => "GTP-U message about no tunnel with the number of one",
            Self::Container => "GTP-U message about no tunnel with a PDU session container",
            Self::TooLong => "GTP-U packet that is too long",
        })
    }
}

impl Error for EncodeError {}
