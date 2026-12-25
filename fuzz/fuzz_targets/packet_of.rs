use rusty_core_sctp::packet::{Builder, COMMON_HEADER_LEN};

/// An SCTP packet with any octets as its chunks, and the right checksum: that of RFC 9260
/// Appendix A, in the plainest way there is.
pub(crate) fn packet_of(chunks: &[u8]) -> Vec<u8> {
    let mut packet = Builder::new(1, 2, 3).finish();
    packet[8..COMMON_HEADER_LEN].fill(0);
    packet.extend(chunks);
    let crc = packet.iter().fold(u32::MAX, |crc, octet| {
        (0..8).fold(crc ^ u32::from(*octet), |crc, _| {
            (crc >> 1) ^ (0x82F6_3B78 * (crc & 1))
        })
    });
    packet[8..COMMON_HEADER_LEN].copy_from_slice(&(!crc).to_le_bytes());
    packet
}
