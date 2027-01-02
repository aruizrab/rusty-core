//! What has to hold for any octets that claim to be a PFCP message. The tests and the
//! fuzz target share it.
//!
//! `oxirush-pfcp` gives a second opinion. It follows Release 19 and has tables of its
//! own, which this crate does not use.

use oxirush_pfcp::{self as wire, DeviationKind, Interfaces};
use rusty_core_codec::pfcp::{Cause, DecodeFault, EncodeError, Message, NodeId, Received};

/// Decodes the octets, checks the result, and gives it back.
pub(crate) fn check(octets: &[u8]) -> Option<Received> {
    let result = Message::decode(octets);
    let theirs = wire::Message::decode(octets);
    let received = match result {
        Ok(received) => received,
        Err(error) => {
            let node = NodeId::Name("upf.example".into());
            if let Some(answer) = error.answer(&node) {
                let answer = answer.encode().expect("an answer can be sent");
                assert_eq!(deviations(&answer), [""; 0]);
            }
            if let (DecodeFault::Element { cause, element }, Ok(theirs)) = (error.fault(), theirs) {
                assert_refused(&theirs, cause, element);
            }
            return None;
        }
    };

    match received.message.encode() {
        Ok(again) => {
            let read = Message::decode(&again).expect("what we write can be read");
            assert_eq!(read.message, received.message);
            assert_eq!(read.ignored, []);
            if received.ignored.is_empty() {
                assert_eq!(elements(&again), elements(octets), "something is lost");
            }
        }
        // A usage report for a reason that we do not have.
        Err(EncodeError::Invalid("trigger")) => assert_ne!(received.ignored, []),
        // A receiver can do without these.
        Err(error) => assert!(
            matches!(
                error,
                EncodeError::Invalid("session" | "priority")
                    | EncodeError::Missing("start" | "end" | "offending_element" | "failed_rule")
            ),
            "{error}"
        ),
    }

    // What is ignored may be what the other finds.
    if received.ignored.is_empty() {
        let theirs = theirs.expect("both can read it");
        for found in theirs.check(Interfaces::N4) {
            // The times of a usage report, which some peers leave out, and quotas, which
            // may come later than the trigger that needs them. The table asks for a
            // quota if there is one to set (TS 29.244 table 7.5.2.4-1).
            let known = matches!(
                found.kind,
                DeviationKind::ConditionalMissing { ie_type: 73..=76 }
            );
            assert!(found.cause.is_none() || known, "they refuse it: {found}");
        }
    }
    Some(received)
}

/// Checks that the other implementation would refuse a message too.
fn assert_refused(theirs: &wire::Message, cause: Cause, element: u16) {
    let found = theirs.check(Interfaces::N4);
    // They have no cause for responses, which nobody answers. Where a length is wrong
    // they look no further, while this crate tells the first fault.
    let refused = found.iter().any(|deviation| {
        let theirs = deviation.cause.map(wire::CauseValue::value);
        theirs.is_none_or(|theirs| {
            [cause, Cause::InvalidLength]
                .map(Cause::code)
                .contains(&theirs)
        }) && !matches!(deviation.kind, DeviationKind::SpareBits)
    });
    assert!(
        refused || only_ours(element),
        "they accept what we refuse with {cause:?} because of {element}: {found:?}"
    );
}

/// Elements that this crate can refuse although the standard allows them: it does not
/// support all values, and wants text to be UTF-8.
fn only_ours(element: u16) -> bool {
    const NODE_ID: u16 = 60;
    const UE_IP_ADDRESS: u16 = 93;
    const OUTER_HEADER_CREATION: u16 = 84;
    const DESTINATION_INTERFACE: u16 = 42;
    // Has a destination interface in it (TS 29.244 §8.2.70).
    const REMOTE_GTP_U_PEER: u16 = 103;
    const APPLY_ACTION: u16 = 44;
    const FAILED_RULE_ID: u16 = 114;
    const MEASUREMENT_METHOD: u16 = 62;
    const REPORTING_TRIGGERS: u16 = 37;
    const REPORT_TYPE: u16 = 39;
    const NODE_REPORT_TYPE: u16 = 101;
    matches!(
        element,
        NODE_ID
            | UE_IP_ADDRESS
            | OUTER_HEADER_CREATION
            | DESTINATION_INTERFACE
            | REMOTE_GTP_U_PEER
            | APPLY_ACTION
            | FAILED_RULE_ID
            | MEASUREMENT_METHOD
            | REPORTING_TRIGGERS
            | REPORT_TYPE
            | NODE_REPORT_TYPE
    )
}

/// What the other implementation finds wrong with a message that we wrote.
pub(crate) fn deviations(octets: &[u8]) -> Vec<String> {
    let message = wire::Message::decode(octets).expect("both can read it");
    let found = message.check(Interfaces::N4);
    found.iter().map(ToString::to_string).collect()
}

/// Groups of elements (TS 29.244, table 8.1.2-1).
pub(crate) const GROUPS: &[u16] = &[
    1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 54, 77, 78, 79, 80, 83, 85, 86, 87,
    99, 102, 187,
];

/// Sets of flags, which say as much without a flag as if they were not there.
const FLAGS: &[u16] = &[43, 49, 50, 89, 90, 110, 111, 162, 318];

/// Every element of a message with the groups around it, sorted, because the order is
/// free (TS 29.244 §8.1.2).
pub(crate) fn elements(message: &[u8]) -> Vec<(Vec<u16>, Vec<u8>)> {
    fn collect(octets: &[u8], within: &[u16], all: &mut Vec<(Vec<u16>, Vec<u8>)>) {
        for element in wire::framing::ies(octets).flatten() {
            let path = [within, &[element.ie_type]].concat();
            if GROUPS.contains(&element.ie_type) {
                let before = all.len();
                collect(element.content(), &path, all);
                // Neither does a group without anything in it say more than none.
                if all.len() > before {
                    all.push((path, Vec::new()));
                }
                continue;
            }
            let mut content = element.content().to_vec();
            // A set of flags may have octets without a flag at its end.
            while content.last() == Some(&0) {
                content.pop();
            }
            if !content.is_empty() || !FLAGS.contains(&element.ie_type) {
                all.push((path, content));
            }
        }
    }
    let header = if message[0] & 1 == 1 { 16 } else { 8 };
    let mut all = Vec::new();
    collect(&message[header..], &[], &mut all);
    all.sort();
    all
}
