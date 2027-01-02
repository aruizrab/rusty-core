//! What is written can be read again, and anything may be read without a panic.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use proptest::{prelude::*, strategy::ValueTree, test_runner::TestRunner};
use rusty_core_codec::{
    nas::{self, sm},
    ngap,
};
use rusty_core_types::collections::BTreeSet;

/// Decodes any octets. What was accepted has to survive a round trip.
#[expect(
    clippy::let_underscore_must_use,
    reason = "any result is fine, as long as it is not a panic"
)]
fn read(octets: &[u8]) {
    if let Ok(received) = ngap::Message::decode(octets) {
        match received.message.encode() {
            Ok(again) => {
                let again = ngap::Message::decode(&again).unwrap();
                assert_eq!(again.message, received.message);
            }
            // A receiver may do without some mandatory elements.
            Err(error) => assert!(matches!(error, ngap::EncodeError::Missing(_)), "{error}"),
        }
    }
    if let Ok(message) = nas::Message::decode(octets) {
        let again = message.encode().unwrap();
        assert_eq!(nas::Message::decode(&again), Ok(message));
    }
    let _ = nas::Pdu::decode(octets);
    if let Ok(message) = sm::Message::decode(octets) {
        let again = message.encode().unwrap();
        assert_eq!(sm::Message::decode(&again), Ok(message));
    }
}

/// The same for the parts that only the SMF and the gNB read.
fn read_transfer(octets: &[u8]) {
    macro_rules! read_as {
        ($($transfer:ident)*) => {$(
            if let Ok(value) = ngap::$transfer::decode(octets) {
                let ngap::Transfer(again) = value.encode().unwrap();
                assert_eq!(ngap::$transfer::decode(&again), Ok(value));
            }
        )*};
    }
    read_as! {
        SetupRequestTransfer SetupResponseTransfer SetupFailureTransfer
        ModifyRequestTransfer ModifyResponseTransfer NotifyTransfer ModifyIndicationTransfer ModifyConfirmTransfer
        ReleaseCommandTransfer ReleaseResponseTransfer HandoverRequiredTransfer HandoverAcceptedTransfer
        HandoverCommandTransfer HandoverRefusedTransfer SourceContainer TargetContainer
        PathSwitchTransfer PathSwitchedTransfer PathNotSwitchedTransfer
    }
}

/// One encoded part of every kind.
fn transfers() -> Vec<Vec<u8>> {
    [
        common::samples::setup_request_transfer().encode(),
        common::samples::setup_response_transfer().encode(),
        common::samples::setup_failure_transfer().encode(),
        common::samples::modify_request_transfer().encode(),
        common::samples::modify_response_transfer().encode(),
        common::samples::notify_transfer().encode(),
        common::samples::release_command_transfer().encode(),
        ngap::ReleaseResponseTransfer.encode(),
        common::samples::handover_required_transfer().encode(),
        common::samples::handover_accepted_transfer().encode(),
        common::samples::handover_command_transfer().encode(),
        common::samples::handover_refused_transfer().encode(),
        common::samples::source_container().encode(),
        common::samples::target_container().encode(),
        common::samples::path_switch_transfer().encode(),
        common::samples::path_switched_transfer().encode(),
        common::samples::path_not_switched_transfer().encode(),
        common::samples::modify_indication_transfer().encode(),
        common::samples::modify_confirm_transfer().encode(),
    ]
    .map(|transfer| transfer.unwrap().0)
    .into()
}

#[test]
fn samples() {
    for message in common::samples::ngap() {
        let received = ngap::Message::decode(&message.encode().unwrap()).unwrap();
        assert_eq!(received.message, message);
        assert_eq!(received.ignored, None);
    }
    for message in common::samples::nas() {
        assert_eq!(
            nas::Message::decode(&message.encode().unwrap()),
            Ok(message)
        );
    }
    for message in common::samples::sm() {
        assert_eq!(sm::Message::decode(&message.encode().unwrap()), Ok(message));
    }
}

/// The messages that the AMF and a gNB send about themselves, and the page.
#[test]
fn messages_about_one_phone() {
    let about_none: Vec<_> = common::samples::ngap()
        .iter()
        .filter(|message| !message.is_ue_associated())
        .map(ngap::Message::name)
        .collect();
    // A page names a phone, but not a connection.
    let whole_node = |name: &&str| {
        ["NgSetup", "NgReset", "Overload", "Paging"]
            .iter()
            .any(|start| name.starts_with(start))
    };
    assert!(about_none.iter().all(whole_node), "{about_none:?}");
    assert!(about_none.len() >= 5, "{about_none:?}");

    let mut error = ngap::ErrorIndication {
        amf_ue_id: None,
        ran_ue_id: None,
        cause: None,
        diagnostics: None,
        s_tmsi: None,
    };
    assert!(!ngap::Message::from(error.clone()).is_ue_associated());
    error.ran_ue_id = Some(1.into());
    assert!(ngap::Message::from(error).is_ue_associated());
}

#[test]
fn sample_transfers() {
    macro_rules! survives {
        ($transfer:ident, $sample:expr) => {
            let sample = $sample;
            let ngap::Transfer(octets) = sample.encode().unwrap();
            assert_eq!(ngap::$transfer::decode(&octets), Ok(sample));
        };
    }
    use common::samples;
    survives!(SetupRequestTransfer, samples::setup_request_transfer());
    survives!(SetupResponseTransfer, samples::setup_response_transfer());
    survives!(SetupFailureTransfer, samples::setup_failure_transfer());
    survives!(ModifyRequestTransfer, samples::modify_request_transfer());
    survives!(
        ModifyRequestTransfer,
        ngap::ModifyRequestTransfer::default()
    );
    survives!(ModifyResponseTransfer, samples::modify_response_transfer());
    survives!(
        ModifyResponseTransfer,
        ngap::ModifyResponseTransfer::default()
    );
    survives!(NotifyTransfer, samples::notify_transfer());
    survives!(NotifyTransfer, ngap::NotifyTransfer::default());
    survives!(ReleaseCommandTransfer, samples::release_command_transfer());
    survives!(ReleaseResponseTransfer, ngap::ReleaseResponseTransfer);
    survives!(
        HandoverRequiredTransfer,
        samples::handover_required_transfer()
    );
    survives!(
        HandoverRequiredTransfer,
        ngap::HandoverRequiredTransfer::default()
    );
    survives!(
        HandoverAcceptedTransfer,
        samples::handover_accepted_transfer()
    );
    survives!(
        HandoverCommandTransfer,
        samples::handover_command_transfer()
    );
    survives!(
        HandoverCommandTransfer,
        ngap::HandoverCommandTransfer::default()
    );
    survives!(
        HandoverRefusedTransfer,
        samples::handover_refused_transfer()
    );
    survives!(SourceContainer, samples::source_container());
    survives!(TargetContainer, samples::target_container());
    survives!(
        ModifyIndicationTransfer,
        samples::modify_indication_transfer()
    );
    survives!(ModifyConfirmTransfer, samples::modify_confirm_transfer());
    survives!(PathSwitchTransfer, samples::path_switch_transfer());
    survives!(PathSwitchedTransfer, samples::path_switched_transfer());
    survives!(PathSwitchedTransfer, ngap::PathSwitchedTransfer::default());
    survives!(
        PathNotSwitchedTransfer,
        samples::path_not_switched_transfer()
    );
}

/// Cuts a message at every place, and changes every one of its octets.
fn damage(octets: &[u8], read: impl Fn(&[u8])) {
    for place in 0..octets.len() {
        read(&octets[..place]);
        for change in [0x01, 0x08, 0x40, 0x80, 0xFF] {
            let mut octets = octets.to_vec();
            octets[place] ^= change;
            read(&octets);
        }
    }
}

#[test]
fn damaged_samples() {
    let ngap = common::samples::ngap();
    let nas = common::samples::nas();
    let ngap = ngap.iter().map(|message| message.encode().unwrap());
    let nas = nas.iter().map(|message| message.encode().unwrap());
    let sm = common::samples::sm();
    let sm = sm.iter().map(|message| message.encode().unwrap());
    for octets in ngap.chain(nas).chain(sm) {
        damage(&octets, read);
    }
    for octets in transfers() {
        damage(&octets, read_transfer);
    }
}

/// Found by fuzzing. An extended list whose only slice has an unknown cause says nothing, so the other list counts
/// (TS 24.501 §9.11.3.75).
#[test]
fn an_extended_list_without_a_known_cause_counts_as_absent() {
    let extended = [0x68, 0x03, 0x00, 0x1f, 0x01];
    let plain = [0x11, 0x02, 0x10, 0x01];
    let refused = |octets: &[u8]| match nas::Message::decode(octets).unwrap() {
        nas::Message::RegistrationAccept(it) => (it.refused_slices.len(), it.extended_refusals),
        other => panic!("{other:?}"),
    };
    let accept = [0x7e, 0x00, 0x42, 0x01, 0x01];
    let only_extended = [&accept[..], &extended].concat();
    let both = [&accept[..], &plain, &extended].concat();
    read(&only_extended);
    read(&both);
    assert_eq!(refused(&only_extended), (0, false));
    assert_eq!(refused(&both), (1, false));
}

/// Otherwise the tests with any message would not try the new one.
#[test]
fn any_ngap_message_can_be_each_of_them() {
    let mut missing: BTreeSet<_> = common::samples::ngap()
        .iter()
        .map(ngap::Message::name)
        .collect();
    let mut runner = TestRunner::deterministic();
    let messages = common::any::ngap_message();
    for _ in 0..5000 {
        let message = messages.new_tree(&mut runner).unwrap().current();
        missing.remove(message.name());
        if missing.is_empty() {
            return;
        }
    }
    panic!("never made: {missing:?}");
}

proptest! {
    #[test]
    fn ngap_messages(message in common::any::ngap_message()) {
        let received = ngap::Message::decode(&message.encode().unwrap()).unwrap();
        prop_assert_eq!(received.message, message);
        prop_assert_eq!(received.ignored, None);
    }

    #[test]
    fn nas_messages(message in common::any::nas_message()) {
        prop_assert_eq!(nas::Message::decode(&message.encode().unwrap()), Ok(message));
    }

    #[test]
    fn any_octets(octets in prop::collection::vec(any::<u8>(), 0..200)) {
        read(&octets);
        read_transfer(&octets);
    }

    #[test]
    fn session_messages(message in common::any::sm_message()) {
        prop_assert_eq!(sm::Message::decode(&message.encode().unwrap()), Ok(message));
    }

    /// Octets with the right start get further than any others.
    #[test]
    fn any_session_message(
        code in 193..=214_u8,
        rest in prop::collection::vec(any::<u8>(), 0..100),
    ) {
        read(&[&[0x2E, 5, 1, code], &rest[..]].concat());
    }

    #[test]
    fn setup_request_transfers(transfer in common::any::setup_request_transfer()) {
        let octets = transfer.encode().unwrap().0;
        prop_assert_eq!(ngap::SetupRequestTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn setup_response_transfers(transfer in common::any::setup_response_transfer()) {
        let octets = transfer.encode().unwrap().0;
        prop_assert_eq!(ngap::SetupResponseTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn modify_request_transfers(transfer in common::any::modify_request_transfer()) {
        let ngap::Transfer(octets) = transfer.encode().unwrap();
        prop_assert_eq!(ngap::ModifyRequestTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn modify_response_transfers(transfer in common::any::modify_response_transfer()) {
        let ngap::Transfer(octets) = transfer.encode().unwrap();
        prop_assert_eq!(ngap::ModifyResponseTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn notify_transfers(transfer in common::any::notify_transfer()) {
        let ngap::Transfer(octets) = transfer.encode().unwrap();
        prop_assert_eq!(ngap::NotifyTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn setup_failure_transfers(transfer in common::any::setup_failure_transfer()) {
        let octets = transfer.encode().unwrap().0;
        prop_assert_eq!(ngap::SetupFailureTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn handover_accepted_transfers(transfer in common::any::handover_accepted_transfer()) {
        let octets = transfer.encode().unwrap().0;
        prop_assert_eq!(ngap::HandoverAcceptedTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn modify_indication_transfers(transfer in common::any::modify_indication_transfer()) {
        let octets = transfer.encode().unwrap().0;
        prop_assert_eq!(ngap::ModifyIndicationTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn modify_confirm_transfers(transfer in common::any::modify_confirm_transfer()) {
        let octets = transfer.encode().unwrap().0;
        prop_assert_eq!(ngap::ModifyConfirmTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn handover_command_transfer(transfer in common::any::handover_command_transfer()) {
        let ngap::Transfer(octets) = transfer.encode().unwrap();
        prop_assert_eq!(ngap::HandoverCommandTransfer::decode(&octets), Ok(transfer));
    }

    #[test]
    fn source_containers(container in common::any::source_container()) {
        let octets = container.encode().unwrap().0;
        prop_assert_eq!(ngap::SourceContainer::decode(&octets), Ok(container));
    }

    #[test]
    fn release_command_transfers(cause in common::any::cause()) {
        let transfer = ngap::ReleaseCommandTransfer { cause };
        let octets = transfer.encode().unwrap().0;
        prop_assert_eq!(ngap::ReleaseCommandTransfer::decode(&octets), Ok(transfer));
    }
}
