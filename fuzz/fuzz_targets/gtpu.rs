//! Any octets that claim to be a GTP-U packet, or the IPv4 packet or ping in one.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::{icmp::Echo, traffic::Ipv4Header};

#[path = "../../crates/pure/codec/tests/common/gtpu_oracle.rs"]
mod gtpu_oracle;

// Without a look at memory, because decoding takes none. A test makes sure of that.
fuzz_target!(|octets: &[u8]| {
    gtpu_oracle::check(octets);
    let _ = Ipv4Header::decode(octets);
    if let Some(echo) = Echo::decode(octets) {
        let again = echo.encode().expect("it was in a packet before");
        assert_eq!(Echo::decode(&again), Some(echo));
    }
});
