/// The checksum of SCTP over two parts (RFC 9260 Appendix A), sent with its lowest octet
/// first.
pub(super) fn crc32c(parts: [&[u8]; 2]) -> u32 {
    let octets = parts.into_iter().flatten();
    let crc = octets.fold(u32::MAX, |crc, &octet| {
        let [low, ..] = crc.to_le_bytes();
        CRC32C[usize::from(low ^ octet)] ^ (crc >> 8)
    });
    !crc
}

/// What each value of an octet does to the checksum.
const CRC32C: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        #[expect(clippy::cast_possible_truncation, reason = "less than 256")]
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            // The polynomial 0x1EDC6F41 with its bits reversed.
            crc = (crc >> 1) ^ (0x82F6_3B78 * (crc & 1));
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Test data of RFC 3720 §B.4, and the usual check value of this CRC.
    #[test]
    fn the_checksum_matches_published_values() {
        assert_eq!(crc32c([&[0; 32], &[]]), 0x8A91_36AA);
        assert_eq!(crc32c([&[0xFF; 32], &[]]), 0x62A8_AB43);
        assert_eq!(crc32c([b"1234", b"56789"]), 0xE306_9283);
    }
}
