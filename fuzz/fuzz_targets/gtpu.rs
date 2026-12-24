//! Any octets that claim to be a GTP-U packet.
#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../crates/pure/codec/tests/common/gtpu_oracle.rs"]
mod gtpu_oracle;

// Without a look at memory, because decoding takes none. A test makes sure of that.
fuzz_target!(|octets: &[u8]| {
    gtpu_oracle::check(octets);
});
