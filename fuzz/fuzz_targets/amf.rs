//! Messages to the AMF, in the middle of whatever phones and gNBs do.
#![no_main]

use std::sync::LazyLock;

use attack::{Core, Interface};
use libfuzzer_sys::fuzz_target;
use rusty_core_setup::{AMF, AnyNode};

mod attack;

/// How much the AMF can remember of a few phones some time after the attack, written as text. That
/// is about 5,000, and a flood is 1000 messages. The strangers that it allows below would need more,
/// but by then it has given them up.
const MAX_STATE: usize = 10_000;

/// How many connected phones the AMF lets in that never proved who they are.
const NEW_PHONES: usize = 10;
/// The phones of the scenario.
const PHONES: usize = 3;

/// The usual AMF of a simulation has no limits, because there are no strangers.
static CORE: LazyLock<Core> = LazyLock::new(|| {
    Core::new(|node| {
        let AnyNode::Amf(amf) = &node else {
            return node;
        };
        let mut state = serde_json::to_value(amf).expect("the state can be saved");
        state["config"]["limits"] =
            serde_json::json!({"gnbs": 4, "new_phones": NEW_PHONES, "new_phones_at_gnb": 8});
        let amf = serde_json::from_value(state).expect("the limits are right");
        AnyNode::Amf(amf)
    })
});

fuzz_target!(|octets: &[u8]| {
    let run = CORE.attack(AMF, Interface::N2, octets, |node| {
        let AnyNode::Amf(amf) = node else {
            unreachable!("the attacked node is the AMF")
        };
        // This also fails if the limits above do not reach the AMF.
        let connected = amf.connected_phones();
        assert!(
            connected <= PHONES + NEW_PHONES,
            "{connected} phones are connected"
        );
    });
    let Some(node) = run else {
        return;
    };
    let state = serde_json::to_vec(&node).expect("the state can be saved");
    assert!(
        state.len() <= MAX_STATE,
        "the state has {} octets",
        state.len()
    );
});
