//! Phones whose contract leaves out areas do not go to a gNB there (TS 23.501 §5.3.4.1).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{
    Bench, Did, GNB, OTHER_GNB, PHONE, amf_id, arrive_with, config, connect, downlink_nas, good,
    handover_request, session, set_up, wanted,
    xn::{
        BETTER, CAPABILITIES, FIRST_KEY, HERE, NEXT_HOP, after, arrive, connected, request_of_amf,
        switched, with_session, xn,
    },
};
use rusty_core_codec::{
    ngap::{InitialContextSetupRequest, KGnb, MobilityRestrictions, SessionToTakeOver},
    rrc,
    xnap::{self, CauseRadioNetwork},
};
use rusty_core_crypto::{TargetCell, key};
use rusty_core_gnb::{Command, Event, Message, WhyNoHandover};
use rusty_core_node::NodeId;
use rusty_core_types::{ServiceArea, Tai};

/// The phone may not go to the other gNBs, or everywhere.
fn restrictions(is_left_out: bool) -> MobilityRestrictions {
    let plmn = config().plmn;
    let tac = if is_left_out { "000002" } else { "000009" };
    let tac = tac.parse().unwrap();
    MobilityRestrictions::new(plmn, &ServiceArea::NotIn(vec![Tai { plmn, tac }]))
}

/// The AMF says something to the phone, and to the gNB where it may go.
fn tell(bench: &mut Bench, restrictions: Option<MobilityRestrictions>) {
    let mut message = downlink_nas(7, 0);
    message.restrictions = restrictions.map(Box::new);
    bench.amf(message);
}

fn stays() -> [Did; 1] {
    let (phone, to) = (PHONE, OTHER_GNB);
    [Did::Reported(Event::HandoverNotAllowed { phone, to })]
}

/// Whether the gNB asks another one to take the phone.
fn goes(done: &[Did]) -> bool {
    let requested = |did: &Did| matches!(did, Did::Reported(Event::HandoverRequested { .. }));
    done.iter().any(requested)
}

#[test]
fn a_phone_does_not_go_where_it_is_left_out() {
    let mut bench = with_session();
    tell(&mut bench, Some(restrictions(true)));
    bench.save_and_load();
    // It says so again and again, and the answer comes less and less often.
    let mut now = 0;
    for pause in [1, 2, 4] {
        assert_eq!(bench.phone(PHONE, BETTER), stays());
        bench.run_until(after(now + pause - 1));
        assert_eq!(bench.phone(PHONE, BETTER), []);
        now += pause;
        bench.run_until(after(now));
    }
    // Without a list, the old one counts (TS 38.413 §8.6.2.2).
    tell(&mut bench, None);
    bench.run_until(after(100));
    assert_eq!(bench.phone(PHONE, BETTER), stays());
    // A new one replaces it.
    tell(&mut bench, Some(restrictions(false)));
    bench.run_until(after(200));
    assert!(goes(&bench.phone(PHONE, BETTER)));
}

/// An operator cannot send it there either, and hears why.
#[test]
fn nobody_hands_a_phone_over_to_where_it_is_left_out() {
    for is_left_out in [true, false] {
        let mut bench = with_session();
        tell(&mut bench, Some(restrictions(is_left_out)));
        let command = Command::HandOver {
            phone: PHONE,
            to: OTHER_GNB,
            hears: true,
        };
        let done = bench.send(NodeId::new(0, 0), Message::Command(command));
        let refused = Did::Reported(Event::HandoverNotStarted {
            phone: PHONE,
            to: OTHER_GNB,
            why: WhyNoHandover::NotAllowed,
        });
        assert_eq!(done == [refused], is_left_out);
        assert_eq!(goes(&done), !is_left_out);
    }
}

/// A new context without a list lets the phone go everywhere (TS 38.413 §8.3.1.2).
#[test]
fn a_new_context_brings_the_rule_or_none() {
    for (before, now) in [(false, true), (true, false)] {
        let mut bench = connected();
        bench.phone(PHONE, connect());
        tell(&mut bench, before.then(|| restrictions(true)));
        bench.amf(InitialContextSetupRequest {
            assistance: None,
            reports: None,
            amf_ue_id: amf_id(7),
            ran_ue_id: HERE,
            guami: "999-70-010041".parse().unwrap(),
            allowed_slices: config().slices,
            security_capabilities: CAPABILITIES,
            key: KGnb::from_bytes(FIRST_KEY),
            nas: None,
            restrictions: now.then(|| Box::new(restrictions(true))),
        });
        bench.amf(set_up(vec![good(5)]));
        assert_eq!(goes(&bench.phone(PHONE, BETTER)), !now);
    }
}

/// The gNB forgets the rule with the phone.
#[test]
fn the_rule_ends_with_the_connection() {
    let mut bench = with_session();
    let knows = |bench: &Bench| {
        let saved = serde_json::to_string(bench.gnb()).unwrap();
        saved.contains("not_allowed")
    };
    tell(&mut bench, Some(restrictions(true)));
    assert!(knows(&bench));
    bench.phone(PHONE, connect());
    assert!(!knows(&bench));
}

/// The rule goes with the phone, whoever brings it (TS 38.423 §8.2.1.2).
#[test]
fn the_next_gnb_learns_it() {
    let mut bench = with_session();
    for list in [None, Some(restrictions(false))] {
        tell(&mut bench, list.clone());
        let done = bench.phone(PHONE, BETTER);
        let [
            Did::ToGnb(OTHER_GNB, xnap::Message::HandoverRequest(request)),
            _,
        ] = &done[..]
        else {
            panic!("{done:?}");
        };
        assert_eq!(request.context.restrictions.as_deref(), list.as_ref());
        let refusal = xnap::HandoverPreparationFailure {
            source_id: request.source_id,
            cause: Some(xnap::Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
            diagnostics: None,
        };
        xn(&mut bench, OTHER_GNB, refusal);
        bench.run_until(after(100));
    }

    for is_left_out in [true, false] {
        let mut request = handover_request();
        request.context.restrictions = Some(Box::new(restrictions(is_left_out)));
        let mut bench = connected();
        let done = xn(&mut bench, OTHER_GNB, request);
        let [
            Did::ToGnb(_, xnap::Message::HandoverRequestAcknowledge(answer)),
            _,
        ] = &done[..]
        else {
            panic!("{done:?}");
        };
        let command = answer.container.as_ref().unwrap();
        let command = rrc::HandoverCommand::decode(&command.0).unwrap();
        bench.phone(PHONE, arrive(command.identity));
        bench.amf(switched());
        assert_eq!(goes(&bench.phone(PHONE, BETTER)), !is_left_out);
    }
}

/// The AMF brings it too (TS 38.413 §9.2.3.4).
#[test]
fn a_gnb_learns_it_from_the_amf() {
    for is_left_out in [true, false] {
        let mut bench = connected();
        let transfer = wanted().encode().unwrap();
        let mut request = request_of_amf(vec![SessionToTakeOver {
            session: session(5),
            slice: config().slices[0],
            transfer,
        }]);
        request.restrictions = Some(Box::new(restrictions(is_left_out)));
        bench.amf(request);
        // The identity is the number of the try.
        let there = TargetCell::new(1, 632_628).unwrap();
        let key = key::NextHop::from_bytes(NEXT_HOP).for_target(there);
        bench.phone(PHONE, arrive_with(1, &key));
        assert_eq!(goes(&bench.phone(PHONE, BETTER)), !is_left_out);
    }
}

/// Nor may a gNB there serve the phone together with this one.
#[test]
fn a_gnb_where_the_phone_is_left_out_is_no_second_one() {
    for is_left_out in [true, false] {
        let mut bench = with_session();
        tell(&mut bench, Some(restrictions(is_left_out)));
        let command = Command::AddSecond {
            phone: PHONE,
            gnb: OTHER_GNB,
            sessions: vec![session(5)],
        };
        let done = bench.send(GNB, Message::Command(command));
        let cause = Some(xnap::Cause::RadioNetwork(
            CauseRadioNetwork::TargetNotAllowed,
        ));
        let refused = Did::Reported(Event::SecondGnbNotAdded {
            phone: PHONE,
            gnb: OTHER_GNB,
            cause,
        });
        assert_eq!(done == [refused], is_left_out);
    }
}
