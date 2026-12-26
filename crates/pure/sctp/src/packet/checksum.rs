/// The checksum of SCTP over two parts (RFC 9260 Appendix A), sent with its lowest octet
/// first.
pub(super) fn crc32c(parts: [&[u8]; 2]) -> u32 {
    !parts.into_iter().fold(u32::MAX, add)
}

/// Adds octets to a checksum, four at a time, which takes much less time than one by one.
fn add(crc: u32, octets: &[u8]) -> u32 {
    let (groups, rest) = octets.as_chunks::<4>();
    let crc = groups.iter().fold(crc, |crc, group| {
        let octets = (crc ^ u32::from_le_bytes(*group)).to_le_bytes();
        // The first of them has the most octets after it.
        let tables = AFTER.iter().rev();
        let each = octets.iter().zip(tables);
        each.fold(0, |crc, (&octet, table)| crc ^ table[usize::from(octet)])
    });
    rest.iter().fold(crc, |crc, &octet| {
        let [low, ..] = crc.to_le_bytes();
        AFTER[0][usize::from(low ^ octet)] ^ (crc >> 8)
    })
}

/// What each value of an octet does to the checksum, with zero to three octets after it.
static AFTER: [[u32; 256]; 4] = {
    let mut tables = [[0; 256]; 4];
    let mut value = 0;
    while value < 256 {
        #[expect(clippy::cast_possible_truncation, reason = "less than 256")]
        let mut crc = value as u32;
        let mut octets = 0;
        while octets < tables.len() {
            let mut bit = 0;
            while bit < 8 {
                // The polynomial 0x1EDC6F41 with its bits reversed.
                crc = (crc >> 1) ^ (0x82F6_3B78 * (crc & 1));
                bit += 1;
            }
            tables[octets][value] = crc;
            octets += 1;
        }
        value += 1;
    }
    tables
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Test data of RFC 3720 §B.4, and the usual check value of this CRC.
    #[test]
    fn the_checksum_matches_published_values() {
        assert_eq!(crc32c([&[0; 32], &[]]), 0x8A91_36AA);
        assert_eq!(crc32c([&[0xFF; 32], &[]]), 0x62A8_AB43);
        for middle in 0..=9 {
            let (first, second) = b"123456789".split_at(middle);
            assert_eq!(crc32c([first, second]), 0xE306_9283);
        }
    }
}
