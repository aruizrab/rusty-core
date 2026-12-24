//! Any octets that claim to be a PFCP message.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::pfcp::Message;
use rusty_core_fuzz::bounded;

#[path = "../../crates/pure/codec/tests/common/pfcp_oracle.rs"]
#[allow(dead_code, reason = "shared with the tests")]
mod pfcp_oracle;

fuzz_target!(|octets: &[u8]| {
    // The same factor as in tests/user_traffic_memory.rs, which says what needs it.
    drop(bounded(90, octets, Message::decode));
    pfcp_oracle::check(octets);
});
