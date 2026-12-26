//! Calls of the core to phones without a connection (TS 38.413 §8.5.1).

mod common;

use common::{AMF, Bench, Did, OTHER_PHONE, PHONE, connect};
use rusty_core_codec::ngap::{Paging, PagingAreas, PagingIdentity};
use rusty_core_gnb::{Downlink, Event, Uplink};

fn page(identity: &str, areas: &[&str]) -> Paging {
    let areas = areas.iter().map(|area| area.parse().expect("a valid area"));
    Paging {
        identity: PagingIdentity(identity.parse().expect("a valid identity")),
        drx: None,
        tracking_areas: PagingAreas(areas.collect()),
    }
}

const HERE: &str = "999-70-000001";
const ELSEWHERE: &str = "999-70-000002";
const FIRST: &str = "004100000001";
const SECOND: &str = "004100000002";

#[test]
fn calls_the_phone_that_listens() {
    let mut bench = Bench::ready();
    let (first, second) = (FIRST.parse().unwrap(), SECOND.parse().unwrap());
    assert_eq!(bench.phone(PHONE, Uplink::Listen(first)), []);
    assert_eq!(bench.phone(OTHER_PHONE, Uplink::Listen(second)), []);
    bench.save_and_load();
    let called = |phone, identity| {
        [
            Did::ToPhone(phone, Downlink::Page(identity)),
            Did::Reported(Event::PhonePaged { phone }),
        ]
    };
    assert_eq!(bench.amf(page(FIRST, &[HERE])), called(PHONE, first));
    let both = page(SECOND, &[ELSEWHERE, HERE]);
    assert_eq!(bench.amf(both), called(OTHER_PHONE, second));
    assert_eq!(bench.amf(page(FIRST, &[ELSEWHERE])), []);
    assert_eq!(bench.amf(page("004100000003", &[HERE])), []);

    bench.phone(PHONE, connect());
    assert_eq!(bench.phone(PHONE, Uplink::StopListening(first)), []);
    assert_eq!(bench.amf(page(FIRST, &[HERE])), []);
}

/// TS 38.413 §10.4.
#[test]
fn calls_nobody_before_the_setup() {
    let mut bench = Bench::new();
    bench.run_until(rusty_core_node::Time::ZERO);
    let did = bench.amf(page(FIRST, &[HERE]));
    let [
        Did::ToAmf(answer),
        Did::Reported(Event::Unexpected { from: AMF }),
    ] = &did[..]
    else {
        panic!("unexpected {did:?}");
    };
    assert_eq!(answer.name(), "ErrorIndication");
}
