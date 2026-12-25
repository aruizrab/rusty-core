//! The octets of an SCTP packet.
//!
//! [`Packet`] reads a packet without copying it, and [`Builder`] writes one. Neither
//! knows about associations.

mod checksum;
mod chunk;
mod parameter;

use alloc::vec::Vec;

pub use chunk::{Chunk, Data, Init, Sack};
pub use parameter::{Parameter, ParameterKind, cause};

use checksum::crc32c;

/// Octets of the header that all chunks of a packet share.
pub const COMMON_HEADER_LEN: usize = 12;

/// A packet whose checksum is right. Its chunks may still be malformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    /// The port of the sender.
    pub source_port: u16,
    /// The port of the receiver.
    pub destination_port: u16,
    /// Shows that the sender belongs to the association. Zero in a packet with INIT.
    pub verification_tag: u32,
    chunks: &'a [u8],
}

impl<'a> Packet<'a> {
    /// Reads the header and compares the checksum (RFC 9260 §6.8). `octets` start after
    /// the header of IP. Returns nothing if they are not an SCTP packet.
    #[must_use]
    pub fn decode(octets: &'a [u8]) -> Option<Self> {
        let (header, chunks) = octets.split_first_chunk::<COMMON_HEADER_LEN>()?;
        let [s0, s1, d0, d1, t0, t1, t2, t3, checksum @ ..] = *header;
        // The checksum counts itself as zero.
        let expected = crc32c([&[s0, s1, d0, d1, t0, t1, t2, t3, 0, 0, 0, 0], chunks]);
        (expected.to_le_bytes() == checksum).then_some(Self {
            source_port: u16::from_be_bytes([s0, s1]),
            destination_port: u16::from_be_bytes([d0, d1]),
            verification_tag: u32::from_be_bytes([t0, t1, t2, t3]),
            chunks,
        })
    }

    /// The chunks in their order, up to the first one that is cut off or malformed
    /// (RFC 9260 §6.10).
    pub fn chunks(&self) -> impl Iterator<Item = Chunk<'a>> + use<'a> {
        tlvs(self.chunks).map_while(Chunk::decode)
    }
}

/// Collects chunks into one packet.
#[derive(Clone, Debug)]
pub struct Builder {
    octets: Vec<u8>,
}

impl Builder {
    /// A packet without chunks.
    #[must_use]
    pub fn new(source_port: u16, destination_port: u16, verification_tag: u32) -> Self {
        let mut octets = Vec::with_capacity(128);
        octets.extend(source_port.to_be_bytes());
        octets.extend(destination_port.to_be_bytes());
        octets.extend(verification_tag.to_be_bytes());
        octets.extend([0; 4]); // The checksum, once everything else is there.
        Self { octets }
    }

    /// Adds a chunk after the others.
    ///
    /// # Panics
    ///
    /// If the chunk is longer than the 65,535 octets that its length field can express.
    #[must_use]
    pub fn with(mut self, chunk: &Chunk<'_>) -> Self {
        self.push(chunk);
        self
    }

    /// Adds a chunk after the others.
    ///
    /// # Panics
    ///
    /// If the chunk is longer than the 65,535 octets that its length field can express.
    pub fn push(&mut self, chunk: &Chunk<'_>) {
        chunk.encode(&mut self.octets);
    }

    /// Octets of the packet so far.
    #[must_use]
    pub fn len(&self) -> usize {
        self.octets.len()
    }

    /// Whether the packet has no chunk yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.octets.len() == COMMON_HEADER_LEN
    }

    /// The finished packet, with its checksum.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        let checksum = crc32c([&self.octets, &[]]).to_le_bytes();
        self.octets[8..COMMON_HEADER_LEN].copy_from_slice(&checksum);
        self.octets
    }
}

/// Something with a length in its third and fourth octet: a chunk, a parameter or an
/// error cause.
#[derive(Clone, Copy)]
struct Tlv<'a> {
    /// The type of a chunk and its flags, or the type of anything else.
    head: [u8; 2],
    value: &'a [u8],
    /// Head, length and value, without padding.
    whole: &'a [u8],
}

const TLV_HEADER_LEN: usize = 4;

/// Splits a list, up to the first item that is cut off. Each starts at a multiple of 4
/// octets. The last one may lack its padding.
fn tlvs(mut rest: &[u8]) -> impl Iterator<Item = Tlv<'_>> {
    core::iter::from_fn(move || {
        let &[a, b, length @ ..] = rest.first_chunk::<TLV_HEADER_LEN>()?;
        let length = usize::from(u16::from_be_bytes(length));
        let whole = rest.get(..length)?;
        let value = whole.get(TLV_HEADER_LEN..)?;
        rest = rest.get(length.next_multiple_of(4)..).unwrap_or_default();
        Some(Tlv {
            head: [a, b],
            value,
            whole,
        })
    })
}

/// Writes an item: its head, its length, its value and the padding.
fn write_tlv(out: &mut Vec<u8>, head: [u8; 2], write_value: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend(head);
    out.extend([0; 2]);
    write_value(out);
    let length = u16::try_from(out.len() - start).expect("nothing longer than its length field");
    out[start + 2..start + TLV_HEADER_LEN].copy_from_slice(&length.to_be_bytes());
    out.resize(start + usize::from(length).next_multiple_of(4), 0);
}
