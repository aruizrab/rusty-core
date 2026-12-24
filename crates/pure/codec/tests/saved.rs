//! Types that state machines keep in their state survive saving, and a saved
//! state cannot smuggle in a value that does not exist.

use std::fmt::Debug;

use rusty_core_codec::ngap::{AmfUeNgapId, NasPdu, NodeName, RanUeNgapId, RrcEstablishmentCause};
use serde::{Serialize, de::DeserializeOwned};

fn check<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T, json: &str) {
    assert_eq!(serde_json::to_string(value).expect("can be saved"), json);
    assert_eq!(
        &serde_json::from_str::<T>(json).expect("can be read"),
        value
    );
}

#[test]
fn values_survive() {
    let largest = AmfUeNgapId::try_from((1 << 40) - 1).unwrap();
    check(&largest, "1099511627775");
    check(&RanUeNgapId(u32::MAX), "4294967295");
    check(
        &NodeName::try_from("amf.example").unwrap(),
        r#""amf.example""#,
    );
    check(&NasPdu(vec![0x7E, 0]), "[126,0]");
    check(&RrcEstablishmentCause::MoSignalling, r#""MoSignalling""#);
}

#[test]
fn invalid_values_are_refused() {
    assert!(serde_json::from_str::<AmfUeNgapId>("1099511627776").is_err());
    assert!(serde_json::from_str::<NodeName>(r#""""#).is_err());
    assert!(serde_json::from_str::<NodeName>(r#""under_score""#).is_err());
}
