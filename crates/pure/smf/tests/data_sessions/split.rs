use std::collections::BTreeSet;

use rusty_core_codec::{
    nas::sm::ModificationComplete,
    pfcp::{SdfFilter, UrrId},
    sbi::npcf::{
        self, Counting, Dnai, FailureCode, Monitoring, SessionRule, SteeringRule, UpdateNotify,
        UpdateSmPolicy, Used,
    },
};
use rusty_core_smf::NotSplit;

use super::{
    chain::{Chain, UPFS, is_offer, policy, until},
    common::SMF,
    policy::{PCF, gnb_changed, rule},
    usage::SERVER,
    *,
};

const OTHER_SERVER: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 2);

/// All packets to a server leave at this place.
fn leaves_at(place: &str, server: Ipv4Addr) -> SteeringRule {
    SteeringRule {
        flows: vec![format!("permit out ip from {server} to assigned")],
        place: Dnai(place.to_owned()),
    }
}

impl Chain {
    /// The PCF says all that counts from now on. Returns what the SMF sent after its answer.
    fn want(
        &mut self,
        context: SmContextRef,
        id: u64,
        decision: SessionRule,
        steering: Option<Box<SteeringRule>>,
    ) -> Vec<Message> {
        self.notify(
            id,
            UpdateNotify {
                policy: policy(),
                context,
                decision,
                is_stopped: false,
                counting: None,
                steering,
            },
        )
    }

    fn notify(&mut self, id: u64, operation: UpdateNotify) -> Vec<Message> {
        let id = RequestId(id);
        let request = npcf::Message::UpdateNotify(Request { id, operation });
        let mut sent = self.tell(PCF, request);
        let answer = npcf::Message::UpdateNotifyResponse(Response { id, result: Ok(()) });
        assert_eq!(sent.remove(0), Message::Npcf(answer));
        sent
    }

    fn split(&mut self, context: SmContextRef, id: u64, place: &str) -> Vec<Message> {
        self.want(
            context,
            id,
            rule(100, 9),
            Some(Box::new(leaves_at(place, SERVER))),
        )
    }

    /// How each UPF counts: what it reports under, after how many octets, and in how many detection
    /// rules.
    fn counters(&self) -> [Option<(u32, u64, usize)>; 3] {
        [0, 1, 2].map(|upf| {
            let (_, session) = self.upfs[upf].sessions().next().unwrap();
            let state = serde_json::to_value(session).unwrap();
            let meters = state["usage"]["meters"].as_object();
            let mut meters = meters.into_iter().flat_map(serde_json::Map::values);
            let meter = meters.next()?;
            assert_eq!(meters.next(), None);
            let id = meter["id"].as_u64().unwrap().try_into().unwrap();
            let pdrs = session.rules().pdrs.values();
            let counted = pdrs.filter(|pdr| pdr.urrs == [UrrId(id)]).count();
            let threshold = meter["threshold"]["total"].as_u64().unwrap();
            Some((id, threshold, counted))
        })
    }

    /// What the SMF tells the PCF about usage. The PCF answers with this.
    #[track_caller]
    fn reported(
        &mut self,
        sent: &[Message],
        next: Option<Monitoring>,
    ) -> (Vec<Used>, Vec<Message>) {
        let [Message::Npcf(npcf::Message::UpdateSmPolicy(report))] = sent else {
            panic!("{sent:?}");
        };
        let monitoring = self.latest(next);
        let answer = report.respond(Ok(Counting { monitoring }));
        let sent = self.tell(PCF, npcf::Message::UpdateSmPolicyResponse(answer));
        (report.operation.used.clone(), sent)
    }

    fn update(&mut self, context: SmContextRef, nas: Option<NasContainer>, gnb: Option<FromGnb>) {
        self.answer(context, None, nas, gnb);
    }

    /// What the phone or the gNB says to a message that the SMF sent with `after`.
    fn answer(
        &mut self,
        context: SmContextRef,
        after: Option<RequestId>,
        nas: Option<NasContainer>,
        gnb: Option<FromGnb>,
    ) {
        let operation = UpdateSmContext {
            context,
            nas,
            gnb,
            user_plane: None,
            handover: None,
            release: None,
            after,
        };
        self.answers += 1;
        let id = RequestId(100 + self.answers);
        let request = nsmf::Message::UpdateSmContext(Request { id, operation });
        self.tell(AMF, request);
    }

    /// What was reported about splits since the last time.
    fn splits(&mut self) -> Vec<Event> {
        let mut events = std::mem::take(&mut self.events);
        events.retain(|event| {
            matches!(
                event,
                Event::TrafficSplit { .. }
                    | Event::TrafficJoined { .. }
                    | Event::TrafficNotSplit { .. }
            )
        });
        events
    }

    /// What the SMF keeps about splits.
    fn kept(&self) -> serde_json::Value {
        let mut state = serde_json::to_value(&self.smf).unwrap();
        state["data_sessions"]["splits"].take()
    }

    /// Whether a packet of the phone to this server leaves the network at this UPF, and not only
    /// goes on in a tunnel.
    fn leaves(&self, upf: usize, server: Ipv4Addr) -> bool {
        let (_, session) = self.upfs[upf].sessions().next().unwrap();
        let rules = session.rules();
        let description = format!("permit out ip from {server} to assigned");
        let mut pdrs = rules.pdrs.values().filter(|pdr| {
            let filters = pdr.detection.filters.iter();
            let mut texts = filters.map(|filter: &SdfFilter| filter.flow_description.clone());
            texts.any(|text| text.as_ref() == Some(&description))
        });
        let Some(pdr) = pdrs.next() else {
            return false;
        };
        assert!(pdrs.next().is_none());
        // It comes in the same tunnel as all others, and before them.
        let all = &rules.pdrs[&PdrId(1)];
        assert!(matches!(pdr.detection.tunnel, Some(LocalTunnel::Given(_))));
        assert_eq!(pdr.detection.tunnel, all.detection.tunnel);
        assert!(pdr.precedence < all.precedence);
        let forwarding = rules.fars[&pdr.far.unwrap()].forwarding.as_ref();
        forwarding.unwrap().outer_header.is_none()
    }

    /// The UPFs that take packets for the phone from the data network, and what they limit the
    /// session to.
    fn receiving(&self) -> Vec<(usize, BitRates)> {
        let upfs = (0..3).filter_map(|upf| {
            let (_, session) = self.upfs[upf].sessions().next()?;
            let rules = session.rules();
            let mut pdrs = rules.pdrs.values();
            let pdr = pdrs.find(|pdr| {
                pdr.detection.source == pfcp::SourceInterface::Core
                    && pdr.detection.tunnel.is_none()
            })?;
            // Both go to the phone, or wait together.
            assert_eq!(pdr.far, Some(FarId(2)));
            // Everything counts for the limit, also what passes.
            assert!(rules.pdrs.values().all(|pdr| pdr.qers == [QerId(1)]));
            Some((upf, rules.qers[&QerId(1)].maximum.unwrap()))
        });
        upfs.collect()
    }
}

/// What the UPF makes of `rule`.
const fn rate(kilobits: u64) -> BitRates {
    BitRates {
        uplink: kilobits / 2,
        downlink: kilobits,
    }
}

fn split_at(upf: usize) -> Event {
    Event::TrafficSplit {
        supi: supi(1),
        session: number(),
        upf: UPFS[upf],
    }
}

fn joined() -> Event {
    Event::TrafficJoined {
        supi: supi(1),
        session: number(),
    }
}

/// An open session, and what the SMF calls it.
fn open() -> (Chain, SmContextRef) {
    open_and_count(None)
}

/// The PCF wants to hear each time that so much was used.
fn open_and_count(threshold: Option<u64>) -> (Chain, SmContextRef) {
    let mut chain = Chain::new();
    let question = chain.ask();
    let sent = chain.decide(&question, threshold, None);
    assert!(sent.iter().any(is_offer), "{sent:?}");
    let context = question.operation.notify;
    chain.update(context, None, Some(gnb_is_ready()));
    assert_eq!(chain.splits(), []);
    (chain, context)
}

/// Whether that UPF is at the gNB or between two others.
#[test]
fn only_the_upf_at_the_place_changes() {
    for (place, upf) in [("near", 2), ("middle", 1)] {
        let (mut chain, context) = open();
        let limit = rate(100_000);
        assert_eq!(chain.receiving(), [(0, limit)]);
        // Neither the gNB nor the phone hears of it.
        assert_eq!(chain.split(context, 1, place), []);
        assert_eq!(chain.splits(), [split_at(upf)]);
        for other in 0..3 {
            assert_eq!(chain.leaves(other, SERVER), other == upf, "{place}");
        }
        assert_eq!(chain.receiving(), [(0, limit), (upf, limit)]);

        // The same again changes nothing.
        assert_eq!(chain.split(context, 2, place), []);
        assert_eq!(chain.splits(), []);

        // Answers can still be on their way after the end, so they get through.
        assert_eq!(chain.want(context, 3, rule(100, 9), None), []);
        assert_eq!(chain.splits(), [joined()]);
        assert!(!chain.leaves(upf, SERVER));
        assert_eq!(chain.receiving(), [(0, limit), (upf, limit)]);

        // It can start again there.
        assert_eq!(chain.split(context, 4, place), []);
        assert_eq!(chain.splits(), [split_at(upf)]);
        assert!(chain.leaves(upf, SERVER));
        let kept = chain.kept();
        let split = kept.as_object().unwrap().values().next().unwrap();
        assert_eq!(split["receiving"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn another_rule_replaces_the_one_before() {
    let (mut chain, context) = open();
    chain.split(context, 1, "near");
    let other = Some(Box::new(leaves_at("near", OTHER_SERVER)));
    assert_eq!(chain.want(context, 2, rule(100, 9), other), []);
    assert!(chain.leaves(2, OTHER_SERVER) && !chain.leaves(2, SERVER));

    chain.split(context, 3, "middle");
    assert!(chain.leaves(1, SERVER) && !chain.leaves(2, OTHER_SERVER));
    assert_eq!(chain.splits(), [split_at(2), split_at(2), split_at(1)]);
    let upfs: BTreeSet<_> = chain.receiving().into_iter().map(|(upf, _)| upf).collect();
    assert_eq!(upfs, BTreeSet::from([0, 1, 2]));

    // One that took longer to arrive does not count any more.
    chain.want(context, 2, rule(100, 9), None);
    assert!(chain.leaves(1, SERVER));
    assert_eq!(chain.splits(), []);
}

/// TS 29.512 §4.2.4.15.
#[test]
fn the_pcf_hears_that_there_is_no_way() {
    for (place, reason) in [
        ("end", NotSplit::LeavesThere),
        ("nowhere", NotSplit::UnknownPlace),
    ] {
        let (mut chain, context) = open();
        chain.split(context, 1, "near");
        assert_eq!(chain.splits(), [split_at(2)]);
        let sent = chain.split(context, 2, place);
        let [Message::Npcf(npcf::Message::UpdateSmPolicy(report))] = &sent[..] else {
            panic!("{sent:?}");
        };
        let failed = UpdateSmPolicy {
            policy: policy(),
            used: Vec::new(),
            failed: Some(FailureCode::DnaiSteeringError),
        };
        assert_eq!(report.operation, failed);
        let not_split = Event::TrafficNotSplit {
            supi: supi(1),
            session: number(),
            reason,
        };
        assert_eq!(chain.splits(), [not_split]);
        // What counted before does not count any more either.
        assert!((0..3).all(|upf| !chain.leaves(upf, SERVER)));
        // Its end changes nothing then.
        assert_eq!(chain.want(context, 3, rule(100, 9), None), []);
        assert_eq!(chain.splits(), []);
    }
}

/// The gNB hears of the session only when each UPF knows the next one, and its UPF then hears of the
/// tunnel to it. The rules for the split come after all that, because each change of a UPF waits for
/// the one before.
#[test]
fn a_new_session_is_split_once_it_is_complete() {
    for comes_later in [false, true] {
        let mut chain = Chain::new();
        chain.held = Some(Vec::new());
        let question = chain.ask();
        let steering = (!comes_later).then(|| Box::new(leaves_at("near", SERVER)));
        let sent = chain.decide(&question, None, steering);
        assert!(!sent.iter().any(is_offer), "{sent:?}");
        if comes_later {
            assert_eq!(chain.split(question.operation.notify, 1, "near"), []);
        }
        assert!(!chain.leaves(2, SERVER));
        assert_eq!(chain.splits(), []);

        let held = chain.held.take().unwrap();
        let held = held.into_iter().map(|datagram| (SMF, UPFS[1], datagram));
        chain.due.extend(held);
        let sent = chain.go_on();
        assert!(sent.iter().any(is_offer), "{sent:?}");
        assert!(!chain.leaves(2, SERVER));
        assert_eq!(chain.splits(), []);

        let context = question.operation.notify;
        chain.update(context, None, Some(gnb_is_ready()));
        assert!(chain.leaves(2, SERVER));
        assert_eq!(chain.splits(), [split_at(2)]);
    }
}

/// The PCF decides twice, and its first decision arrives last.
#[test]
fn a_notice_about_a_split_can_overtake_the_answer() {
    for (first, then) in [
        (None, Some(Box::new(leaves_at("near", SERVER)))),
        (Some(Box::new(leaves_at("near", SERVER))), None),
    ] {
        let mut chain = Chain::new();
        let question = chain.ask();
        let context = question.operation.notify;
        assert_eq!(chain.want(context, 1, rule(100, 9), then.clone()), []);
        chain.decide(&question, None, first);
        chain.update(context, None, Some(gnb_is_ready()));
        assert_eq!(chain.leaves(2, SERVER), then.is_some());
    }
}

/// TS 23.501 §5.7.1.8.
#[test]
fn new_limits_count_for_all_upfs_where_packets_leave() {
    let (mut chain, context) = open();
    chain.split(context, 1, "middle");
    let sent = chain.want(
        context,
        2,
        rule(20, 9),
        Some(Box::new(leaves_at("middle", SERVER))),
    );
    let [Message::Namf(namf::Message::N1N2MessageTransfer(offer))] = &sent[..] else {
        panic!("unexpected {sent:?}");
    };
    let after = Some(offer.id);
    chain.answer(context, after, None, Some(gnb_changed()));
    let done = sm::Message {
        session: Some(number()),
        transaction: None,
        body: ModificationComplete.into(),
    };
    let done = NasContainer(done.encode().unwrap());
    chain.answer(context, after, Some(done), None);
    let limit = rate(20_000);
    assert_eq!(chain.receiving(), [(0, limit), (1, limit)]);
    assert!(chain.leaves(1, SERVER));
}

const fn used(key: u32, uplink: u64, downlink: u64) -> Used {
    Used {
        key,
        uplink,
        downlink,
    }
}

/// Each packet counts once: where it leaves the network or comes in. Both UPFs together do not use much
/// more than the PCF allows before it hears of it.
#[test]
fn what_leaves_early_counts_too() {
    let (mut chain, context) = open_and_count(Some(1000));
    assert_eq!(chain.counters(), [Some((1, 1000, 2)), None, None]);
    chain.split(context, 1, "near");
    assert_eq!(
        chain.counters(),
        [Some((1, 500, 2)), None, Some((1, 500, 2))]
    );

    chain.uplink(300, SERVER);
    chain.uplink(400, OTHER_SERVER);
    assert_eq!(chain.go_on(), []);
    chain.downlink(2, 200, SERVER);
    let sent = chain.go_on();
    let (first, sent) = chain.reported(&sent, until(Some(500)));
    // There is less for the other one now, so it says at once what it has counted.
    assert_eq!(first, [used(1, 300, 200)]);
    assert_eq!(
        chain.counters(),
        [Some((1, 250, 2)), None, Some((1, 250, 2))]
    );

    // One report at a time. What another UPF says meanwhile goes with the next one.
    chain.uplink(250, SERVER);
    assert_eq!(chain.go_on(), []);
    let (second, sent) = chain.reported(&sent, until(Some(100)));
    assert_eq!(second, [used(1, 400, 0)]);
    let (third, sent) = chain.reported(&sent, until(Some(300)));
    assert_eq!((third, sent), (vec![used(1, 250, 0)], vec![]));

    // Late answers count after the end of the split too.
    chain.want(context, 2, rule(100, 9), None);
    assert_eq!(
        chain.counters(),
        [Some((1, 150, 2)), None, Some((1, 150, 1))]
    );
    chain.downlink(2, 150, SERVER);
    let sent = chain.go_on();
    let next = Monitoring {
        key: 2,
        threshold: 800,
        number: 0,
    };
    let (late, sent) = chain.reported(&sent, Some(next));
    assert_eq!((late, sent), (vec![used(1, 0, 150)], vec![]));
    // With a new key, both begin anew, and again when the packets take the short way again.
    assert_eq!(
        chain.counters(),
        [Some((2, 400, 2)), None, Some((2, 400, 1))]
    );
    chain.split(context, 3, "near");
    assert_eq!(
        chain.counters(),
        [Some((2, 400, 2)), None, Some((2, 400, 2))]
    );

    // The rest of all UPFs comes with the end.
    chain.uplink(100, SERVER);
    chain.uplink(50, OTHER_SERVER);
    let operation = ReleaseSmContext { context };
    let id = RequestId(9);
    let request = nsmf::Message::ReleaseSmContext(Request { id, operation });
    let sent = chain.tell(AMF, request);
    let ends: Vec<_> = sent
        .into_iter()
        .filter_map(|sent| match sent {
            Message::Npcf(npcf::Message::DeleteSmPolicy(end)) => Some(end.operation.used),
            _ => None,
        })
        .collect();
    assert_eq!(ends, [[used(2, 150, 0)]]);
    let state = serde_json::to_value(&chain.smf).unwrap();
    let counting = &state["data_sessions"]["counting"];
    for part in ["meters", "of_plane", "reports"] {
        assert_eq!(counting[part], serde_json::json!({}), "{part}");
    }
}

/// The PCF begins and ends to count while packets take a short way.
#[test]
fn counting_can_begin_and_end_during_a_split() {
    let (mut chain, context) = open();
    chain.split(context, 1, "middle");
    assert_eq!(chain.counters(), [None; 3]);
    let mut count = |id, threshold| {
        let monitoring = chain.latest(until(threshold));
        let operation = UpdateNotify {
            policy: policy(),
            context,
            decision: rule(100, 9),
            is_stopped: false,
            counting: Some(Counting { monitoring }),
            steering: Some(Box::new(leaves_at("middle", SERVER))),
        };
        assert_eq!(chain.notify(id, operation), []);
        chain.counters()
    };
    let both = [Some((1, 500, 2)), Some((1, 500, 2)), None];
    assert_eq!(count(2, Some(1000)), both);
    assert_eq!(count(3, None), [None; 3]);
    assert_eq!(count(4, Some(1000)), both);
}

/// Nothing gets past a stop on the short way, whichever of them came first.
#[test]
fn a_stop_holds_for_the_short_way_too() {
    for split_first in [false, true] {
        let (mut chain, context) = open();
        let mut stop = |id, is_stopped, is_split: bool| {
            let steering = is_split.then(|| Box::new(leaves_at("near", SERVER)));
            let operation = UpdateNotify {
                policy: policy(),
                context,
                decision: rule(100, 9),
                is_stopped,
                counting: None,
                steering,
            };
            chain.notify(id, operation);
            [0, 2].map(|upf| {
                let (_, session) = chain.upfs[upf].sessions().next().unwrap();
                let gate = session.rules().qers.get(&QerId(1)).map(|qer| qer.gate);
                gate.map(|gate| (gate.uplink_open, gate.downlink_open))
            })
        };
        stop(1, !split_first, split_first);
        let closed = Some((false, false));
        assert_eq!(stop(2, true, true), [closed; 2]);
        let open = Some((true, true));
        assert_eq!(stop(3, false, true), [open; 2]);
    }
}

#[test]
fn nothing_is_left_of_a_session_that_ends() {
    let (mut chain, context) = open();
    // One without a split has nothing to begin with.
    chain.want(context, 1, rule(100, 9), None);
    assert_eq!(chain.kept(), serde_json::json!({}));
    chain.split(context, 2, "near");
    assert_ne!(chain.kept(), serde_json::json!({}));
    let operation = ReleaseSmContext { context };
    let id = RequestId(9);
    chain.tell(
        AMF,
        nsmf::Message::ReleaseSmContext(Request { id, operation }),
    );
    assert_eq!(chain.kept(), serde_json::json!({}));
    assert!((0..3).all(|upf| chain.upfs[upf].sessions().next().is_none()));
}
