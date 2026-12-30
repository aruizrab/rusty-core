//! Types that state machines keep in their state survive saving, and a saved
//! state cannot smuggle in a value that does not exist.

use std::fmt::Debug;

use rusty_core_codec::{
    nas::sm::{
        Direction, FlowDescription, Matches, PacketFilter, PduAddress, QosRule, Transaction,
    },
    ngap::{AmfUeNgapId, Cause, CauseNas, NasPdu, NodeName, RanUeNgapId, RrcEstablishmentCause},
    session::{Ambr, BitRate, FiveQi, FlowRates},
};
use rusty_core_types::Qfi;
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
    check(&Cause::Nas(CauseNas::Deregister), r#"{"Nas":"Deregister"}"#);
    check(&Transaction::new(254).unwrap(), "254");
    check(
        &PduAddress::V4v6([10, 0, 0, 1].into(), [1; 8]),
        r#"{"V4v6":["10.0.0.1",[1,1,1,1,1,1,1,1]]}"#,
    );
    let filters = [Matches::All, Matches::Components(vec![0x30, 17])];
    let filters = filters
        .into_iter()
        .zip(0..)
        .map(|(matches, id)| PacketFilter {
            id,
            direction: Direction::Both,
            matches,
        });
    check(
        &QosRule {
            id: 1,
            default: true,
            filters: filters.collect(),
            precedence: 255,
            flow: Qfi::new(9).unwrap(),
        },
        concat!(
            r#"{"id":1,"default":true,"filters":[{"id":0,"direction":"Both","matches":"All"},"#,
            r#"{"id":1,"direction":"Both","matches":{"Components":[48,17]}}],"#,
            r#""precedence":255,"flow":9}"#
        ),
    );
    check(
        &FlowDescription {
            flow: Qfi::new(1).unwrap(),
            five_qi: FiveQi::new(9).unwrap(),
            rates: None,
        },
        r#"{"flow":1,"five_qi":9}"#,
    );
    let rate = |rate| BitRate::new(rate).unwrap();
    check(
        &FlowDescription {
            flow: Qfi::new(1).unwrap(),
            five_qi: FiveQi::new(1).unwrap(),
            rates: Some(FlowRates {
                guaranteed_downlink: rate(1),
                guaranteed_uplink: rate(2),
                maximum_downlink: rate(3),
                maximum_uplink: rate(4),
            }),
        },
        concat!(
            r#"{"flow":1,"five_qi":1,"rates":{"guaranteed_downlink":1,"#,
            r#""guaranteed_uplink":2,"maximum_downlink":3,"maximum_uplink":4}}"#
        ),
    );
}

#[test]
fn invalid_values_are_refused() {
    assert!(serde_json::from_str::<AmfUeNgapId>("1099511627776").is_err());
    assert!(serde_json::from_str::<NodeName>(r#""""#).is_err());
    assert!(serde_json::from_str::<NodeName>(r#""under_score""#).is_err());
    for number in ["0", "255", "256"] {
        assert!(serde_json::from_str::<Transaction>(number).is_err());
    }
}

/// Each phone has one, so nothing should be added if it may be missing.
#[test]
fn a_rate_keeps_its_value_in_few_octets() {
    for bits_per_second in [0, 1, BitRate::MAX.get()] {
        let rate = BitRate::new(bits_per_second).unwrap();
        assert_eq!(rate.get(), bits_per_second);
        assert_eq!(format!("{rate:?}"), format!("BitRate({bits_per_second})"));
    }
    assert_eq!(BitRate::MAX.get(), 4_000_000_000_000);
    assert_eq!(BitRate::new(4_000_000_000_001), None);
    assert_eq!(size_of::<Option<Ambr>>(), 16);
}
