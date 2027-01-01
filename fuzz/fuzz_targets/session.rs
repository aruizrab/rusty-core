//! Any octets that claim to be a session message, or a part of an NGAP message that
//! only the SMF and the gNB read.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::{
    nas::{Side, sm::Message},
    ngap,
    rrc::HandoverCommand,
};
use rusty_core_fuzz::bounded;

fuzz_target!(|octets: &[u8]| {
    match bounded(64, octets, Message::decode) {
        Ok(message) => {
            let again = message.encode().expect("what was read can be written");
            assert_eq!(Message::decode(&again), Ok(message));
        }
        Err(error) => {
            for side in [Side::Phone, Side::Network] {
                if let Some(answer) = error.answer(side) {
                    answer.encode().expect("an answer can be sent");
                }
            }
        }
    }

    macro_rules! transfers {
        ($($name:ident)*) => {$(
            match bounded(64, octets, ngap::$name::decode) {
                Ok(value) => {
                    let ngap::Transfer(again) =
                        value.encode().expect("what was read can be written");
                    assert_eq!(ngap::$name::decode(&again), Ok(value));
                }
                Err(error) => {
                    error.setup_failure().encode().expect("an answer can be sent");
                }
            }
        )*};
    }
    transfers! {
        SetupRequestTransfer SetupResponseTransfer SetupFailureTransfer
        ModifyRequestTransfer ModifyResponseTransfer NotifyTransfer
        ReleaseCommandTransfer ReleaseResponseTransfer HandoverRequiredTransfer HandoverAcceptedTransfer
        HandoverCommandTransfer HandoverRefusedTransfer SourceContainer TargetContainer
        PathSwitchTransfer PathSwitchedTransfer PathNotSwitchedTransfer
    }

    if let Some(command) = bounded(64, octets, HandoverCommand::decode) {
        assert_eq!(command.encode(), octets);
    }
});
