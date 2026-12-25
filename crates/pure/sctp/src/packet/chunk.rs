use alloc::vec::Vec;

use super::{TLV_HEADER_LEN, Tlv, write_tlv};

/// One chunk of a packet (RFC 9260 §3.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chunk<'a> {
    /// A user message or a part of one.
    Data(Data<'a>),
    /// Asks for an association.
    Init(Init<'a>),
    /// Answers INIT.
    InitAck(Init<'a>),
    /// Acknowledges DATA.
    Sack(Sack),
    /// Asks whether a path works. The octets come back unchanged.
    Heartbeat(&'a [u8]),
    /// Answers HEARTBEAT.
    HeartbeatAck(&'a [u8]),
    /// Ends the association at once.
    Abort {
        /// Whether the packet has the tag of the packet that it answers, because its
        /// sender does not know the right one.
        reflected: bool,
        /// Why, as a list of [causes](super::cause).
        causes: &'a [u8],
    },
    /// Asks to end the association once everything has arrived.
    Shutdown {
        /// The last chunk that arrived without a gap before it.
        cumulative: u32,
    },
    /// Answers SHUTDOWN.
    ShutdownAck,
    /// Reports an error that does not end the association.
    Error {
        /// A list of [causes](super::cause).
        causes: &'a [u8],
    },
    /// Returns the cookie of INIT ACK.
    CookieEcho(&'a [u8]),
    /// Answers COOKIE ECHO.
    CookieAck,
    /// Answers SHUTDOWN ACK. The association is over.
    ShutdownComplete {
        /// The same as in [`Chunk::Abort`].
        reflected: bool,
    },
    /// A chunk that this implementation does not know.
    Unknown {
        /// Its type. The two highest bits say what to do with it (RFC 9260 §3.2).
        kind: u8,
        /// All of it, without padding.
        whole: &'a [u8],
    },
}

/// RFC 9260 §3.3.1.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the four flags of the chunk, which are independent"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Data<'a> {
    /// Whether the receiver should acknowledge it at once.
    pub immediate: bool,
    /// Whether the message can overtake others of its stream.
    pub unordered: bool,
    /// Whether the message begins here.
    pub begins: bool,
    /// Whether the message ends here.
    pub ends: bool,
    /// The number of this chunk, the TSN.
    pub number: u32,
    /// The stream.
    pub stream: u16,
    /// The number of the message within its stream.
    pub sequence: u16,
    /// Which protocol the message belongs to.
    pub protocol: u32,
    /// The message or a part of it.
    pub payload: &'a [u8],
}

impl Data<'_> {
    /// Octets before the payload.
    pub const HEADER_LEN: usize = 16;

    /// Octets that a chunk with this much payload takes in a packet, with padding.
    #[must_use]
    pub const fn encoded_len(payload: usize) -> usize {
        (Self::HEADER_LEN + payload).next_multiple_of(4)
    }
}

/// INIT and INIT ACK (RFC 9260 §3.3.2 and §3.3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Init<'a> {
    /// What the receiver has to put in the header of each packet.
    pub tag: u32,
    /// Octets of messages that the sender has room for.
    pub window: u32,
    /// How many streams the sender wants to use.
    pub outbound_streams: u16,
    /// How many streams the receiver may use.
    pub inbound_streams: u16,
    /// The number of the sender's first DATA chunk.
    pub first_number: u32,
    /// A list of [parameters](super::Parameter).
    pub parameters: &'a [u8],
}

/// RFC 9260 §3.3.4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sack {
    /// The last chunk that arrived without a gap before it.
    pub cumulative: u32,
    /// Octets of messages that the sender still has room for.
    pub window: u32,
    /// The first and the last chunk of each run that arrived after a gap, counted from
    /// `cumulative`.
    pub runs: Vec<(u16, u16)>,
    /// Chunks that arrived more than once.
    pub duplicates: Vec<u32>,
}

impl Sack {
    /// Octets of a chunk with this many runs and duplicates together.
    pub(crate) const fn encoded_len(items: usize) -> usize {
        16 + 4 * items
    }
}

const DATA: u8 = 0;
const INIT: u8 = 1;
const INIT_ACK: u8 = 2;
const SACK: u8 = 3;
const HEARTBEAT: u8 = 4;
const HEARTBEAT_ACK: u8 = 5;
const ABORT: u8 = 6;
const SHUTDOWN: u8 = 7;
const SHUTDOWN_ACK: u8 = 8;
const ERROR: u8 = 9;
const COOKIE_ECHO: u8 = 10;
const COOKIE_ACK: u8 = 11;
const SHUTDOWN_COMPLETE: u8 = 14;

const IMMEDIATE: u8 = 8;
const UNORDERED: u8 = 4;
const BEGINS: u8 = 2;
const ENDS: u8 = 1;
const REFLECTED: u8 = 1;

impl<'a> Chunk<'a> {
    /// Returns nothing if the chunk is shorter than its type needs.
    pub(super) fn decode(tlv: Tlv<'a>) -> Option<Self> {
        let [kind, flags] = tlv.head;
        let value = tlv.value;
        Some(match kind {
            DATA => Self::Data(Data::decode(flags, value)?),
            INIT => Self::Init(Init::decode(value)?),
            INIT_ACK => Self::InitAck(Init::decode(value)?),
            SACK => Self::Sack(Sack::decode(value)?),
            HEARTBEAT => Self::Heartbeat(value),
            HEARTBEAT_ACK => Self::HeartbeatAck(value),
            ABORT => Self::Abort {
                reflected: flags & REFLECTED != 0,
                causes: value,
            },
            SHUTDOWN => Self::Shutdown {
                cumulative: u32::from_be_bytes(*value.first_chunk()?),
            },
            SHUTDOWN_ACK => Self::ShutdownAck,
            ERROR => Self::Error { causes: value },
            COOKIE_ECHO => Self::CookieEcho(value),
            COOKIE_ACK => Self::CookieAck,
            SHUTDOWN_COMPLETE => Self::ShutdownComplete {
                reflected: flags & REFLECTED != 0,
            },
            _ => Self::Unknown {
                kind,
                whole: tlv.whole,
            },
        })
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        let flag = |set: bool, flag: u8| if set { flag } else { 0 };
        match self {
            Self::Data(data) => {
                let flags = flag(data.immediate, IMMEDIATE)
                    | flag(data.unordered, UNORDERED)
                    | flag(data.begins, BEGINS)
                    | flag(data.ends, ENDS);
                write_tlv(out, [DATA, flags], |out| {
                    out.extend(data.number.to_be_bytes());
                    out.extend(data.stream.to_be_bytes());
                    out.extend(data.sequence.to_be_bytes());
                    out.extend(data.protocol.to_be_bytes());
                    out.extend(data.payload);
                });
            }
            Self::Init(init) => write_tlv(out, [INIT, 0], |out| init.encode(out)),
            Self::InitAck(init) => write_tlv(out, [INIT_ACK, 0], |out| init.encode(out)),
            Self::Sack(sack) => write_tlv(out, [SACK, 0], |out| sack.encode(out)),
            Self::Heartbeat(info) => write_tlv(out, [HEARTBEAT, 0], |out| out.extend(*info)),
            Self::HeartbeatAck(info) => {
                write_tlv(out, [HEARTBEAT_ACK, 0], |out| out.extend(*info));
            }
            Self::Abort { reflected, causes } => {
                let flags = flag(*reflected, REFLECTED);
                write_tlv(out, [ABORT, flags], |out| out.extend(*causes));
            }
            Self::Shutdown { cumulative } => {
                write_tlv(out, [SHUTDOWN, 0], |out| {
                    out.extend(cumulative.to_be_bytes());
                });
            }
            Self::ShutdownAck => write_tlv(out, [SHUTDOWN_ACK, 0], |_| {}),
            Self::Error { causes } => write_tlv(out, [ERROR, 0], |out| out.extend(*causes)),
            Self::CookieEcho(cookie) => {
                write_tlv(out, [COOKIE_ECHO, 0], |out| out.extend(*cookie));
            }
            Self::CookieAck => write_tlv(out, [COOKIE_ACK, 0], |_| {}),
            Self::ShutdownComplete { reflected } => {
                write_tlv(
                    out,
                    [SHUTDOWN_COMPLETE, flag(*reflected, REFLECTED)],
                    |_| {},
                );
            }
            Self::Unknown { kind, whole } => {
                // Its flags have no meaning here, but a copy has to be the same.
                let flags = whole.get(1).copied().unwrap_or_default();
                let value = whole.get(TLV_HEADER_LEN..).unwrap_or_default();
                write_tlv(out, [*kind, flags], |out| out.extend(value));
            }
        }
    }
}

impl<'a> Data<'a> {
    fn decode(flags: u8, value: &'a [u8]) -> Option<Self> {
        let (header, payload) = value.split_first_chunk::<12>()?;
        let [n0, n1, n2, n3, s0, s1, q0, q1, protocol @ ..] = *header;
        Some(Self {
            immediate: flags & IMMEDIATE != 0,
            unordered: flags & UNORDERED != 0,
            begins: flags & BEGINS != 0,
            ends: flags & ENDS != 0,
            number: u32::from_be_bytes([n0, n1, n2, n3]),
            stream: u16::from_be_bytes([s0, s1]),
            sequence: u16::from_be_bytes([q0, q1]),
            protocol: u32::from_be_bytes(protocol),
            payload,
        })
    }
}

impl<'a> Init<'a> {
    fn decode(value: &'a [u8]) -> Option<Self> {
        let (header, parameters) = value.split_first_chunk::<16>()?;
        let [
            t0,
            t1,
            t2,
            t3,
            w0,
            w1,
            w2,
            w3,
            o0,
            o1,
            i0,
            i1,
            first_number @ ..,
        ] = *header;
        Some(Self {
            tag: u32::from_be_bytes([t0, t1, t2, t3]),
            window: u32::from_be_bytes([w0, w1, w2, w3]),
            outbound_streams: u16::from_be_bytes([o0, o1]),
            inbound_streams: u16::from_be_bytes([i0, i1]),
            first_number: u32::from_be_bytes(first_number),
            parameters,
        })
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.tag.to_be_bytes());
        out.extend(self.window.to_be_bytes());
        out.extend(self.outbound_streams.to_be_bytes());
        out.extend(self.inbound_streams.to_be_bytes());
        out.extend(self.first_number.to_be_bytes());
        out.extend(self.parameters);
    }
}

impl Sack {
    fn decode(value: &[u8]) -> Option<Self> {
        let (header, lists) = value.split_first_chunk::<12>()?;
        let [c0, c1, c2, c3, w0, w1, w2, w3, r0, r1, duplicates @ ..] = *header;
        let runs = 4 * usize::from(u16::from_be_bytes([r0, r1]));
        let duplicates = 4 * usize::from(u16::from_be_bytes(duplicates));
        // Both lists have to be there before any memory is reserved for them.
        let (runs, lists) = lists.split_at_checked(runs)?;
        let (duplicates, _) = lists.split_at_checked(duplicates)?;
        let (runs, _) = runs.as_chunks::<4>();
        let (duplicates, _) = duplicates.as_chunks::<4>();
        Some(Self {
            cumulative: u32::from_be_bytes([c0, c1, c2, c3]),
            window: u32::from_be_bytes([w0, w1, w2, w3]),
            runs: runs
                .iter()
                .map(|&[a, b, c, d]| (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])))
                .collect(),
            duplicates: duplicates.iter().copied().map(u32::from_be_bytes).collect(),
        })
    }

    fn encode(&self, out: &mut Vec<u8>) {
        let count = |length: usize| {
            u16::try_from(length)
                .expect("more would not fit in a chunk")
                .to_be_bytes()
        };
        out.extend(self.cumulative.to_be_bytes());
        out.extend(self.window.to_be_bytes());
        out.extend(count(self.runs.len()));
        out.extend(count(self.duplicates.len()));
        for (first, last) in &self.runs {
            out.extend(first.to_be_bytes());
            out.extend(last.to_be_bytes());
        }
        for number in &self.duplicates {
            out.extend(number.to_be_bytes());
        }
    }
}
