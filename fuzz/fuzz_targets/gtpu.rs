//! Any octets that claim to be a GTP-U packet, or the IPv4 packet in one, and
//! pings with any content.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::LoadPacket,
    traffic::Ipv4Header,
};

#[path = "../../crates/pure/codec/tests/common/gtpu_oracle.rs"]
mod gtpu_oracle;

// Without a look at memory, because decoding takes none. A test makes sure of that.
fuzz_target!(|octets: &[u8]| {
    gtpu_oracle::check(octets);
    let _ = Ipv4Header::decode(octets);
    let _ = Echo::decode(octets);
    let _ = LoadPacket::decode(octets);
    check_ping(octets);
});

/// Makes a ping of the octets, because hardly any octets have the right checksums.
fn check_ping(octets: &[u8]) {
    let Some(([s1, s2, s3, s4, d1, d2, d3, d4, i1, i2, n1, n2], data)) = octets.split_first_chunk()
    else {
        return;
    };
    let ping = Echo {
        kind: EchoKind::Request,
        source: [*s1, *s2, *s3, *s4].into(),
        destination: [*d1, *d2, *d3, *d4].into(),
        identifier: u16::from_be_bytes([*i1, *i2]),
        sequence: u16::from_be_bytes([*n1, *n2]),
        data,
    };
    for echo in [ping, ping.reply()] {
        let packet = echo.encode().expect("the input is short");
        assert_eq!(Echo::decode(&packet), Some(echo));
    }
}
