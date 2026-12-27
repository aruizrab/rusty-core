//! From a scenario file to signaling that can be read without keys, or not.

use rusty_core_codec::nas::{GmmCause, Message, RegistrationReject, SecurityContext, Side};
use rusty_core_crypto::key::KAmf;
use rusty_core_scenario::Scenario;
use rusty_core_setup::nas_ciphering;

const EXAMPLE: &str = include_str!("../../../../scenarios/one-phone.yaml");

/// Whether a protected message of this scenario contains the message as it is.
fn readable(yaml: &str) -> bool {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let k_amf = KAmf::from_bytes([1; 32]);
    let mut network = SecurityContext::new(Side::Network, &k_amf, nas_ciphering(&scenario));
    let cause = GmmCause::PlmnNotAllowed;
    let message = Message::from(RegistrationReject::new(cause));
    let sent = network.protect(&message).expect("a valid message");
    sent.ends_with(&message.encode().expect("a valid message"))
}

#[test]
fn the_scenario_decides_whether_signaling_is_readable() {
    let with = |ciphering| {
        let security = format!("network:\n  security: {{ciphering: {ciphering}}}\n");
        assert!(EXAMPLE.contains("network:\n"));
        EXAMPLE.replacen("network:\n", &security, 1)
    };
    assert!(readable(&with("nea0")));
    assert!(!readable(&with("nea2")));
    assert!(!readable(EXAMPLE));
}
