//! Phones that are quiet for so long that the gNB lets them go (TS 38.413 §8.3.2).

mod common;

use std::time::Duration;

use common::{Bench, Did, GNB, PHONE, amf_id, config, connect, downlink_nas, nas, setup_response};
use rusty_core_codec::ngap::{
    self, Cause, CauseRadioNetwork, UeContextReleaseCommand, UeContextReleaseRequest, UeNgapIds,
};
use rusty_core_gnb::{Gnb, Uplink};
use rusty_core_node::Time;
use rusty_core_sim::Sim;

fn at(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

/// A gNB that lets phones go after ten seconds, and a phone that connects at the start.
fn bench() -> Bench {
    let mut config = config();
    config.inactivity_timer = Some(Duration::from_secs(10));
    let mut sim = Sim::new(1);
    let gnb = Gnb::new(config).expect("a valid configuration");
    sim.insert(GNB, gnb, Time::ZERO).expect("the only node");
    let mut bench = Bench(sim);
    bench.run_until(Time::ZERO);
    bench.amf(setup_response());
    bench.phone(PHONE, connect());
    bench
}

fn request() -> Did {
    let request = UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: 0.into(),
        sessions: None,
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::UserInactivity)),
    };
    Did::ToAmf(ngap::Message::from(request))
}

#[test]
fn a_quiet_phone_is_let_go() {
    let mut bench = bench();
    bench.amf(downlink_nas(7, 0));
    assert_eq!(bench.run_until(at(6)), []);
    bench.phone(PHONE, Uplink::Nas(nas(1)));
    bench.save_and_load();
    assert_eq!(bench.run_until(at(12)), []);
    bench.amf(downlink_nas(7, 0));
    assert_eq!(bench.run_until(at(21)), []);
    assert_eq!(bench.run_until(at(22)), [request()]);

    // The AMF does not answer, and then it does.
    assert_eq!(bench.run_until(at(31)), []);
    assert_eq!(bench.run_until(at(32)), [request()]);
    assert_eq!(bench.gnb().known_phones(), 1);
    bench.amf(UeContextReleaseCommand {
        ue_ids: UeNgapIds::Pair {
            amf: amf_id(7),
            ran: 0.into(),
        },
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::UserInactivity)),
    });
    assert_eq!(bench.gnb().known_phones(), 0);
    assert_eq!(bench.run_until(at(100)), []);
}

/// There is no way to name it to the AMF.
#[test]
fn a_phone_without_an_answer_of_the_amf_stays() {
    let mut bench = bench();
    assert_eq!(bench.run_until(at(25)), []);
    bench.amf(downlink_nas(7, 0));
    assert_eq!(bench.run_until(at(34)), []);
    assert_eq!(bench.run_until(at(35)), [request()]);
}

/// The gNB asks for the end of its connection in another way.
#[test]
fn a_phone_that_is_gone_is_not_quiet() {
    let mut bench = bench();
    bench.amf(downlink_nas(7, 0));
    bench.phone(PHONE, Uplink::Release);
    let did = bench.run_until(at(20));
    assert!(!did.contains(&request()), "{did:?}");
}
