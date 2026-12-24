//! Messages between core functions carry keys, which snapshots need and logs must
//! not show.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_codec::sbi::{
    Challenge, Request, RequestId, Response, Resynchronization,
    nausf::{self, Answer, AuthCtxId, Authentication, Confirm, Confirmation},
    nudm::{self, AuthData, HomeVector},
};
use rusty_core_crypto::key::{HresStar, KAusf, KSeaf, ResStar};
use rusty_core_node::HideKeys;
use serde::{Deserialize, Serialize};

const ID: RequestId = RequestId(1);
const CHALLENGE: Challenge = Challenge {
    rand: [1; 16],
    autn: [2; 16],
};

/// Every key in here consists of the octet 0xAB.
fn messages() -> (Vec<nausf::Message>, Vec<nudm::Message>) {
    let supi = "imsi-999700000000001".parse().unwrap();
    let vector = HomeVector {
        challenge: CHALLENGE,
        xres_star: ResStar::from_bytes([0xab; 16]),
        k_ausf: KAusf::from_bytes([0xab; 32]),
    };
    let authentication = Authentication {
        context: AuthCtxId(5),
        challenge: CHALLENGE,
        hxres_star: HresStar::from_bytes([0xab; 16]),
    };
    let confirm = Confirm {
        context: AuthCtxId(5),
        answer: Answer::ResStar(ResStar::from_bytes([0xab; 16])),
    };
    let success = Confirmation::Success {
        k_seaf: KSeaf::from_bytes([0xab; 32]),
        supi: Some(supi),
    };
    let nausf = vec![
        nausf::Message::AuthenticateResponse(Response {
            id: ID,
            result: Ok(authentication),
        }),
        nausf::Message::Confirm(Request {
            id: ID,
            operation: confirm,
        }),
        nausf::Message::ConfirmResponse(Response {
            id: ID,
            result: Ok(success),
        }),
    ];
    let nudm = vec![nudm::Message::GenerateAuthDataResponse(Response {
        id: ID,
        result: Ok(AuthData {
            vector,
            supi: Some(supi),
        }),
    })];
    (nausf, nudm)
}

fn check<M>(messages: Vec<M>)
where
    M: std::fmt::Debug + PartialEq + HideKeys + Serialize + for<'de> Deserialize<'de>,
{
    for message in messages {
        let shown = format!("{message:?}").to_lowercase();
        // In hexadecimal and decimal, and the subscriber.
        for secret in ["abab", "171", "0000000001"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        let saved = serde_json::to_string(&message).unwrap();
        assert!(saved.contains("abab"), "{saved}");
        assert_eq!(serde_json::from_str::<M>(&saved).unwrap(), message);
        // Only the keys, which are all that is made of this octet, become zeros.
        let without_keys = serde_json::to_string(&message.without_keys()).unwrap();
        assert_eq!(without_keys, saved.replace("ab", "00"));
    }
}

#[test]
fn keys_are_saved_and_can_be_left_out() {
    let (nausf, nudm) = messages();
    check(nausf);
    check(nudm);
}

#[test]
fn a_challenge_is_shown_as_it_is_sent() {
    let shown = format!("{CHALLENGE:?}");
    let rand = "01010101010101010101010101010101";
    let autn = "02020202020202020202020202020202";
    assert_eq!(shown, format!("Challenge {{ rand: {rand}, autn: {autn} }}"));
}

#[test]
fn a_resynchronization_is_shown_as_it_is_sent() {
    let request = Resynchronization {
        rand: [1; 16],
        auts: [0x0A; 14],
    };
    let rand = "01010101010101010101010101010101";
    let auts = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    let expected = format!("Resynchronization {{ rand: {rand}, auts: {auts} }}");
    assert_eq!(format!("{request:?}"), expected);
}
