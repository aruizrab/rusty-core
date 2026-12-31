//! Any octets that claim to be an NGAP message.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::ngap::{
    EncodeError, HandoverRequest, HandoverRequired, InitialContextSetupRequest, Message, NasPdu,
    NgReset, NgResetAcknowledge, PathSwitchRequestAcknowledge, ResetType, SourceContainer,
    with_other_identities, without_keys,
};
use rusty_core_fuzz::bounded;
use rusty_core_types::{Msin, Plmn};

/// Whether a list of connections is empty, because no item in it had a number. Such a list
/// can be read, but not written.
fn resets_nothing(message: &Message) -> bool {
    match message {
        Message::NgReset(NgReset {
            reset: ResetType::Connections(connections),
            ..
        })
        | Message::NgResetAcknowledge(NgResetAcknowledge {
            connections: Some(connections),
            ..
        }) => connections.is_empty(),
        _ => false,
    }
}

/// Whether a message has no key, and no radio message, which can have one too.
fn has_no_key(message: &Message) -> bool {
    let (key, container) = match message {
        Message::InitialContextSetupRequest(InitialContextSetupRequest { key, .. }) => {
            (Some(key), None)
        }
        Message::HandoverRequest(HandoverRequest {
            security_context,
            container,
            ..
        }) => (Some(&security_context.next_hop), Some(container)),
        Message::PathSwitchRequestAcknowledge(PathSwitchRequestAcknowledge {
            security_context,
            ..
        }) => (Some(&security_context.next_hop), None),
        Message::HandoverRequired(HandoverRequired { container, .. }) => (None, Some(container)),
        _ => (None, None),
    };
    // If it cannot be read, nobody knows where a key is, so nothing may be left.
    let is_hidden = |octets: &[u8]| match SourceContainer::decode(octets) {
        Ok(SourceContainer {
            rrc: NasPdu(rrc), ..
        }) => rrc.iter().all(|octet| *octet == 0),
        Err(_) => octets.iter().all(|octet| *octet == 0),
    };
    key.is_none_or(|key| *key.as_bytes() == [0; 32])
        && container.is_none_or(|container| is_hidden(&container.0))
}

/// Another identity, with as many digits.
fn nines(_: Plmn, msin: Msin) -> Msin {
    Msin::from_digits(msin.digits().map(|_| 9)).expect("the length is the same")
}

/// What a recording leaves out is gone, and nothing moves.
fn hide(octets: &[u8]) {
    let hidden = bounded(64, octets, without_keys);
    assert_eq!(hidden.len(), octets.len());
    if let Ok(received) = Message::decode(&hidden) {
        assert!(has_no_key(&received.message), "a key is left");
    }
    let renamed = bounded(64, octets, |octets| {
        with_other_identities(octets, &mut nines)
    });
    assert_eq!(renamed.len(), octets.len());
    let again = with_other_identities(&renamed, &mut |_, msin| {
        // What could not be read became zero, which can look like an identity.
        let is_gone = [0, 9]
            .iter()
            .any(|other| msin.digits().all(|digit| digit == *other));
        assert!(is_gone, "an identity is left");
        msin
    });
    assert_eq!(again.len(), octets.len());
}

fuzz_target!(|octets: &[u8]| {
    hide(octets);
    match bounded(64, octets, Message::decode) {
        Ok(received) => {
            match received.message.encode() {
                Ok(again) => {
                    let again = Message::decode(&again).expect("what we write can be read");
                    assert_eq!(again.message, received.message);
                }
                // A receiver may do without some mandatory elements.
                Err(EncodeError::Missing(_)) => {}
                Err(error) => assert!(resets_nothing(&received.message), "{error}"),
            }
        }
        Err(error) => {
            if let Some(answer) = error.answer() {
                answer.encode().expect("an answer can be sent");
            }
        }
    }
});
