//! Messages to the UPF, in the middle of whatever phones, gNBs and the SMF do.
#![no_main]

use std::sync::LazyLock;

use attack::{Core, Interface};
use libfuzzer_sys::fuzz_target;
use rusty_core_setup::UPF;

mod attack;

/// How much the UPF can remember of a few phones, written as text. That is about 4,000 without an
/// attack, and a flood is 1000 messages.
const MAX_STATE: usize = 10_000;

static CORE: LazyLock<Core> = LazyLock::new(|| Core::new(|node| node));

fuzz_target!(|octets: &[u8]| {
    let Some((first, steps)) = octets.split_first() else {
        return;
    };
    let interface = if first & 1 == 0 {
        Interface::N3
    } else {
        Interface::N4
    };
    let Some(node) = CORE.attack(UPF, interface, steps, |_| ()) else {
        return;
    };
    // An SMF is trusted, and can open as many sessions as it likes.
    if interface == Interface::N4 {
        return;
    }
    let state = serde_json::to_vec(&node).expect("the state can be saved");
    assert!(
        state.len() <= MAX_STATE,
        "the state has {} octets",
        state.len()
    );
});
