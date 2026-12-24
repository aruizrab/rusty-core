//! User traffic in tunnels between nodes (GTP-U, TS 29.281), and what nodes tell each
//! other about its flows (TS 38.415).
//!
//! [`Packet::decode`] reads a datagram and [`Packet::encode`] writes one. Reading
//! allocates nothing: user data stays in the datagram that it arrived in. [`Frame`] is
//! the layer below, which splits a datagram without a look at what the parts mean.
//!
//! The only extension header with a meaning here is the [`PduSessionContainer`]. A
//! packet with another one is refused if its sender says that the receiver has to
//! understand it. Otherwise the header is skipped (TS 29.281 §5.2.1).

mod container;
mod frame;
mod packet;

pub use self::{
    container::{Downlink, PagingPolicyIndicator, PduSessionContainer, Times, Uplink},
    frame::{Extensions, Frame},
    packet::{DecodeError, EncodeError, Message, Packet},
};

/// The UDP port that packets go to (TS 29.281 §4.4.2).
pub const PORT: u16 = 2152;

/// Takes the first octets away from a slice.
fn take<'a, const N: usize>(octets: &mut &'a [u8]) -> Option<&'a [u8; N]> {
    let (first, rest) = octets.split_first_chunk()?;
    *octets = rest;
    Some(first)
}
