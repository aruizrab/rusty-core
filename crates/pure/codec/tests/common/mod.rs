//! What several tests of this crate need.
#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]
#![allow(
    clippy::allow_attributes,
    dead_code,
    reason = "every test file uses a part of it"
)]

pub(crate) mod any;
pub(crate) mod gtpu_oracle;
pub(crate) mod pfcp_oracle;
pub(crate) mod samples;
pub(crate) mod user_traffic;

/// Reads octets that are written in hexadecimal, with spaces or without.
pub(crate) fn octets(hex: &str) -> Vec<u8> {
    let digits: String = hex.split_whitespace().collect();
    assert!(
        digits.len().is_multiple_of(2),
        "odd number of digits: {hex}"
    );
    (0..digits.len())
        .step_by(2)
        .map(|place| u8::from_str_radix(&digits[place..place + 2], 16).unwrap())
        .collect()
}

/// The rows of a table with tabs between its columns.
pub(crate) fn rows<const COLUMNS: usize>(table: &'static str) -> Vec<[&'static str; COLUMNS]> {
    let lines = table.lines().filter(|line| !line.starts_with('#'));
    lines
        .map(|line| {
            let columns: Vec<_> = line.split('\t').collect();
            columns.try_into().expect(line)
        })
        .collect()
}
