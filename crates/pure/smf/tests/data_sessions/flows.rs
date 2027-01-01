//! Flows for some packets of a session, which the PCF asks for.

use std::slice::from_ref;

use rusty_core_codec::{
    nas::sm::{
        Direction, FlowChange, FlowDescription, Matches, ModificationCommandReject, PacketFilter,
        QosRule, RuleChange,
    },
    ngap::{
        CauseNas, ModifyRequestTransfer, ModifyResponseTransfer, NotifyTransfer, QosFlow,
        SetupRequestTransfer, SetupResponseTransfer,
    },
    pfcp::{CreatePdr, SourceInterface, UrrId},
    sbi::npcf::{self, Counting, CreateSmPolicy, FlowRule, Monitoring, SmPolicy, UpdateNotify},
    session::{BitRate, FlowRates, PacketsOf},
};
use rusty_core_types::collections::BTreeSet;

use super::{
    policy::{PCF, gnb_did_not, reference, rule, with_pcf},
    *,
};

/// T3591 (TS 24.501 §10.3).
const PHONE_TIMEOUT: Duration = Duration::from_secs(16);

fn packets(port: u16) -> PacketsOf {
    PacketsOf {
        protocol: Some(17),
        phone_port: Some(port),
        ..PacketsOf::default()
    }
}

/// A rule for packets on this port, which is also its name.
fn game(port: u16) -> FlowRule {
    FlowRule {
        id: port.to_string().into(),
        packets: vec![packets(port)],
        qos: qos(7),
        rates: None,
        notifies: false,
    }
}

/// The same with a guaranteed rate, and twice of that as the most, in kbit/s.
fn call(port: u16, kbps: u64) -> FlowRule {
    let rate = |kbps| BitRate::new(kbps * 1000).unwrap();
    FlowRule {
        qos: qos(1),
        rates: Some(FlowRates {
            guaranteed_downlink: rate(kbps),
            guaranteed_uplink: rate(kbps),
            maximum_downlink: rate(kbps * 2),
            maximum_uplink: rate(kbps * 2),
        }),
        notifies: true,
        ..game(port)
    }
}

/// The PCF counts under this key, and decides this for the so-manieth time.
fn until(number: u64, key: u32, threshold: u64) -> Monitoring {
    Monitoring {
        key,
        threshold,
        number,
    }
}

/// How the UPF treats some packets.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Treatment {
    is_uplink: bool,
    /// The filters. The ordinary flow has none.
    packets: Vec<String>,
    /// Whether the rate of the session, in megabits, counts for them.
    session: Option<u64>,
    /// The rates of their own, in kbit/s.
    own: Option<(u64, u64)>,
}

fn treatment(rules: &rusty_core_upf::Rules, pdr: &CreatePdr) -> (u8, Treatment) {
    let is_uplink = pdr.detection.source == SourceInterface::Access;
    let qers: Vec<_> = pdr.qers.iter().map(|id| &rules.qers[id]).collect();
    let marks: Vec<_> = qers.iter().filter_map(|qer| qer.qfi).collect();
    let [mark] = marks[..] else {
        panic!("{marks:?}");
    };
    if is_uplink {
        assert_eq!(pdr.detection.flows, [mark]);
    }
    let own = qers.iter().filter(|qer| qer.guaranteed.is_some());
    let own = own.map(|qer| (qer.guaranteed.unwrap(), qer.maximum.unwrap()));
    let own: Vec<_> = own
        .map(|(least, most)| (least.uplink, most.uplink))
        .collect();
    let mut limits = qers.iter().filter(|qer| qer.guaranteed.is_none());
    let session = limits.find_map(|qer| Some(qer.maximum?.downlink / 1000));
    let filters = pdr.detection.filters.iter();
    let filters = filters.map(|filter| filter.flow_description.clone().unwrap());
    let treatment = Treatment {
        is_uplink,
        packets: filters.collect(),
        session,
        own: own.first().copied(),
    };
    (mark.get(), treatment)
}

impl Core {
    /// What the UPF does, by flow, in the order in which it looks.
    fn treatments(&self) -> Vec<(u8, Treatment)> {
        let rules = self.rules();
        let mut pdrs: Vec<_> = rules.pdrs.values().collect();
        pdrs.sort_by_key(|pdr| (pdr.precedence, pdr.id));
        let used: BTreeSet<_> = pdrs.iter().flat_map(|pdr| &pdr.qers).copied().collect();
        assert!(rules.qers.keys().copied().eq(used), "{:?}", rules.qers);
        pdrs.iter().map(|pdr| treatment(rules, pdr)).collect()
    }

    /// The flows that the UPF uses for packets from the phone, and for those to it.
    fn directions(&self) -> (Vec<u8>, Vec<u8>) {
        let of = |is_uplink| {
            let all = self.treatments().into_iter();
            let all = all.filter(|(_, treatment)| treatment.is_uplink == is_uplink);
            all.map(|(flow, _)| flow).collect()
        };
        (of(true), of(false))
    }

    fn decide_flows(&mut self, request: &Request<CreateSmPolicy>, flows: Vec<FlowRule>) {
        self.decide_all(request, flows, None, false);
    }

    fn decide_all(
        &mut self,
        request: &Request<CreateSmPolicy>,
        flows: Vec<FlowRule>,
        monitoring: Option<Monitoring>,
        is_stopped: bool,
    ) {
        let answer = npcf::Message::CreateSmPolicyResponse(request.respond(Ok(SmPolicy {
            reference: reference(),
            decision: rule(100, 9),
            is_stopped,
            monitoring,
            flows,
        })));
        self.network.arrive_at_smf(PCF, answer);
    }

    /// A session that works. Returns what the phone and the gNB were told too.
    fn opened_with(flows: Vec<FlowRule>) -> (Self, SmContextRef, Request<N1N2MessageTransfer>) {
        Self::opened_as(flows, None, false)
    }

    fn opened_as(
        flows: Vec<FlowRule>,
        monitoring: Option<Monitoring>,
        is_stopped: bool,
    ) -> (Self, SmContextRef, Request<N1N2MessageTransfer>) {
        let mut core = with_pcf();
        let request = core.asked();
        core.decide_all(&request, flows, monitoring, is_stopped);
        let [created, transfer] = <[_; 2]>::try_from(core.sent()).unwrap();
        let Message::Nsmf(nsmf::Message::CreateSmContextResponse(created)) = created.1 else {
            panic!("{created:?}");
        };
        let context = created.result.unwrap().context;
        let transfer = transfer_in(transfer.1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        core.gnb_says(context, gnb_is_ready()).0.unwrap();
        core.reported();
        (core, context, transfer)
    }

    /// The PCF wants these flows. Returns what the phone and the gNB are told.
    #[track_caller]
    fn want_flows(
        &mut self,
        context: SmContextRef,
        megabits: u64,
        flows: Vec<FlowRule>,
    ) -> Option<Told> {
        let (answer, sent) = self.notify(UpdateNotify {
            policy: reference(),
            context,
            decision: rule(megabits, 9),
            is_stopped: false,
            counting: None,
            flows,
        });
        assert_eq!(answer, Ok(()));
        self.network.run(Duration::ZERO);
        sent.into_iter().next().map(told)
    }
}

/// What a change does with the flows that are not the ordinary one.
#[derive(Debug, PartialEq, Eq)]
struct Told {
    /// The rules that end, and the new ones with their filters.
    phone: (Vec<u8>, Vec<(u8, Vec<Matches>)>),
    /// The flows that end, and the others.
    gnb: (Vec<u8>, Vec<QosFlow>),
}

#[track_caller]
fn told(sent: Message) -> Told {
    let transfer = transfer_in(sent).operation;
    let (_, body) = read(transfer.nas.as_ref());
    let Body::ModificationCommand(command) = body else {
        panic!("{body:?}");
    };
    let Some(ToGnb::Modify(for_gnb)) = transfer.gnb else {
        panic!("{:?}", transfer.gnb);
    };
    let for_gnb = ModifyRequestTransfer::decode(&for_gnb.0).unwrap();
    assert!(matches!(command.flows[0], FlowChange::Modify(it) if it.flow == flow(1)));
    assert_eq!(for_gnb.flows[0].id, flow(1));

    let (mut gone, mut new) = (Vec::new(), Vec::new());
    for change in &command.rules {
        match change {
            RuleChange::Delete(id) => gone.push(*id),
            RuleChange::Create(rule) => {
                assert_eq!(
                    (rule.id, rule.precedence),
                    (rule.flow.get(), rule.flow.get())
                );
                let filters = rule.filters.iter().map(|filter| filter.matches.clone());
                new.push((rule.id, filters.collect()));
            }
        }
    }
    // The phone hears the same about the flows as the gNB.
    let mut deleted = Vec::new();
    let mut described = Vec::new();
    for change in &command.flows[1..] {
        match change {
            FlowChange::Delete(flow) => deleted.push(flow.get()),
            FlowChange::Create(it) => described.push((it.flow, it.five_qi, it.rates)),
            other => panic!("{other:?}"),
        }
    }
    let flows = for_gnb.flows[1..].to_vec();
    let of_gnb = flows.iter().map(|it| (it.id, it.five_qi, it.rates));
    assert!(of_gnb.eq(described));
    let released = for_gnb.released.iter().map(|(flow, cause)| {
        assert_eq!(*cause, Cause::Nas(CauseNas::NormalRelease));
        flow.get()
    });
    let released: Vec<_> = released.collect();
    assert_eq!(released, deleted);
    Told {
        phone: (gone, new),
        gnb: (released, flows),
    }
}

fn gnb_flow(number: u8, rule: &FlowRule) -> QosFlow {
    QosFlow {
        priority: None,
        id: flow(number),
        five_qi: rule.qos.five_qi,
        rates: rule.rates,
        notifies: rule.notifies,
        arp: rule.qos.arp,
    }
}

fn text(port: u16) -> Vec<String> {
    vec![format!("permit out 17 from any to assigned {port}")]
}

/// TS 23.501 §5.7.1: the phone, the gNB and the UPF learn which packets are in which flow.
#[test]
fn a_new_session_has_the_flows_that_the_pcf_wants() {
    let (call, game) = (call(500, 64), game(600));
    let (core, _, transfer) = Core::opened_with(vec![call.clone(), game.clone()]);
    let transfer = transfer.operation;
    let (_, body) = read(transfer.nas.as_ref());
    let Body::EstablishmentAccept(accept) = body else {
        panic!("{body:?}");
    };
    let filter = |matches| PacketFilter {
        id: 0,
        direction: Direction::Both,
        matches,
    };
    let own = |id: u8, port| QosRule {
        id,
        default: false,
        filters: vec![filter(packets(port).into())],
        precedence: id,
        flow: flow(id),
    };
    let ordinary = QosRule {
        default: true,
        filters: vec![filter(Matches::All)],
        precedence: 255,
        ..own(1, 0)
    };
    assert_eq!(accept.qos_rules, [ordinary, own(2, 500), own(3, 600)]);
    let described = |id, rule: &FlowRule| FlowDescription {
        flow: flow(id),
        five_qi: rule.qos.five_qi,
        rates: rule.rates,
    };
    assert_eq!(
        accept.flows[1..],
        [described(2, &call), described(3, &game)]
    );

    let Some(ToGnb::SetUp(for_gnb)) = transfer.gnb else {
        panic!("{:?}", transfer.gnb);
    };
    let for_gnb = SetupRequestTransfer::decode(&for_gnb.0).unwrap();
    let expected = [gnb_flow(2, &call), gnb_flow(3, &game)];
    assert_eq!(for_gnb.flows[1..], expected);

    // The rate of the session does not count for the call (TS 23.501 §5.7.2.6).
    let each = |is_uplink| {
        let treatment = |packets, session, own| Treatment {
            is_uplink,
            packets,
            session,
            own,
        };
        [
            (2, treatment(text(500), None, Some((64, 128)))),
            (3, treatment(text(600), Some(100), None)),
            (1, treatment(vec![], Some(100), None)),
        ]
    };
    let mut treatments = core.treatments();
    treatments.sort_by_key(|(_, treatment)| !treatment.is_uplink);
    let expected: Vec<_> = [true, false].into_iter().flat_map(each).collect();
    assert_eq!(treatments, expected);
    // All packets from the phone take the same tunnel.
    let tunnels = core.rules().pdrs.values();
    let tunnels = tunnels.filter_map(|pdr| match pdr.detection.tunnel {
        Some(pfcp::LocalTunnel::Given(tunnel)) => Some(tunnel.teid),
        _ => None,
    });
    let tunnels: Vec<_> = tunnels.collect();
    assert_eq!(tunnels, [for_gnb.uplink.teid; 3]);
}

/// TS 23.502 §4.3.3.2, steps 2a and 12a.
#[test]
fn no_packet_is_lost_while_flows_come_and_go() {
    let (mut core, context, _) = Core::opened_with(vec![]);
    assert_eq!(core.directions(), (vec![1], vec![1]));

    let first = call(500, 64);
    let told = core.want_flows(context, 100, vec![first.clone()]);
    let expected = Told {
        phone: (vec![], vec![(2, vec![packets(500).into()])]),
        gnb: (vec![], vec![gnb_flow(2, &first)]),
    };
    assert_eq!(told, Some(expected));
    // The phone may use it from now on. The gNB does not know it yet.
    assert_eq!(core.directions(), (vec![2, 1], vec![1]));
    assert_eq!(core.both_change(context), []);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![2, 1], vec![2, 1]));

    // The next one gets a number of its own, so that nobody takes one for the other.
    let second = game(600);
    let told = core.want_flows(context, 100, vec![second.clone()]);
    let expected = Told {
        phone: (vec![2], vec![(3, vec![packets(600).into()])]),
        gnb: (vec![2], vec![gnb_flow(3, &second)]),
    };
    assert_eq!(told, Some(expected));
    assert_eq!(core.directions(), (vec![2, 3, 1], vec![1]));
    assert_eq!(core.both_change(context), []);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![3, 1], vec![3, 1]));

    // Nothing is new.
    assert_eq!(core.want_flows(context, 100, vec![second.clone()]), None);

    // The same rule for other packets is another flow, or the UPF would not take these yet.
    let both = FlowRule {
        packets: vec![packets(600), packets(601)],
        ..second
    };
    let told = core.want_flows(context, 100, vec![both.clone()]);
    let expected = Told {
        phone: (
            vec![3],
            vec![(2, vec![packets(600).into(), packets(601).into()])],
        ),
        gnb: (vec![3], vec![gnb_flow(2, &both)]),
    };
    assert_eq!(told, Some(expected));
    assert_eq!(core.directions(), (vec![2, 3, 1], vec![1]));
}

/// Whatever flows a session had before, the UPF treats its packets as if it had been set up with
/// those that it has now.
#[test]
fn a_change_of_flows_leaves_nothing_behind() {
    let two_ports = FlowRule {
        packets: vec![packets(500), packets(501)],
        ..game(500)
    };
    let sets = [
        vec![],
        vec![game(500)],
        vec![call(500, 64)],
        vec![call(500, 32), game(600)],
        vec![game(600), call(700, 8), two_ports],
    ];
    let of = |core: &Core| {
        let all = core.treatments().into_iter().map(|(_, it)| it);
        all.collect::<BTreeSet<_>>()
    };
    for before in &sets {
        for (after, megabits) in sets.iter().flat_map(|set| [(set, 100), (set, 20)]) {
            let (mut core, context, _) = Core::opened_with(before.clone());
            let is_told = core.want_flows(context, megabits, after.clone()).is_some();
            assert_eq!(is_told, (before, 100) != (after, megabits));
            if is_told {
                // Until all know it, the UPF takes the packets of before and those of after.
                let now = core.treatments().into_iter();
                let now = now.filter(|(_, it)| it.is_uplink);
                let now: BTreeSet<_> = now
                    .flat_map(|(flow, it)| {
                        it.packets.into_iter().map(move |packets| (flow, packets))
                    })
                    .collect();
                let filters = |rules: &[FlowRule]| -> BTreeSet<String> {
                    let packets = rules.iter().flat_map(|rule| &rule.packets);
                    packets.map(PacketsOf::description).collect()
                };
                let taken: BTreeSet<_> = now.iter().map(|(_, packets)| packets.clone()).collect();
                let wanted = &filters(before) | &filters(after);
                assert_eq!(taken, wanted, "{before:?} to {after:?}");
                assert_eq!(core.both_change(context), []);
            }
            core.network.run(Duration::ZERO);

            let (mut fresh, context, _) = Core::opened_with(after.clone());
            if fresh.want_flows(context, megabits, after.clone()).is_some() {
                assert_eq!(fresh.both_change(context), []);
                fresh.network.run(Duration::ZERO);
            }
            assert_eq!(of(&core), of(&fresh), "{before:?} to {after:?}");
        }
    }
}

/// TS 24.501 §6.3.2.4 and §6.3.2.5.
#[test]
fn a_flow_that_was_not_accepted_does_not_stay() {
    // The gNB refuses, so the phone never hears of it.
    let (mut core, context, _) = Core::opened_with(vec![game(600)]);
    core.want_flows(context, 100, vec![game(600), call(500, 64)])
        .unwrap();
    assert_eq!(core.directions(), (vec![2, 3, 1], vec![2, 1]));
    let refusal = gnb_did_not(CauseRadioNetwork::RadioResourcesNotAvailable);
    assert_eq!(core.gnb_answers(context, refusal), []);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![2, 1], vec![2, 1]));

    // The phone refuses. The gNB may have it already, so it is told to give it up.
    let (mut core, context, _) = Core::opened_with(vec![game(600)]);
    core.want_flows(context, 100, vec![call(500, 64)]).unwrap();
    let reject = ModificationCommandReject {
        cause: SmCause::SemanticQosError,
    };
    let (_, sent) = core.phone_says(context, None, reject);
    let [sent] = <[_; 1]>::try_from(sent).unwrap();
    let back = told(sent);
    assert_eq!(back.gnb, (vec![3], vec![gnb_flow(2, &game(600))]));
    core.both_change(context);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![2, 1], vec![2, 1]));

    // Nobody says anything, and then the PCF does not want it any more.
    let (mut core, context, _) = Core::opened_with(vec![]);
    core.want_flows(context, 100, vec![call(500, 64)]).unwrap();
    core.network.run(PHONE_TIMEOUT * 5);
    core.sent();
    let back = core.want_flows(context, 100, vec![]).unwrap();
    assert_eq!(back.phone, (vec![2], vec![]));
    assert_eq!(back.gnb, (vec![2], vec![]));
    core.both_change(context);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![1], vec![1]));
}

/// The gNB of a phone that comes back sets up the flows that it has now.
#[test]
fn a_phone_that_comes_back_still_has_its_flows() {
    let (mut core, context, _) = Core::opened_with(vec![]);
    core.want_flows(context, 100, vec![game(600)]).unwrap();
    core.both_change(context);
    core.suspend(context);
    core.sent();
    core.activate(context);
    let Some(ToGnb::SetUp(for_gnb)) = core.updated().0.unwrap().gnb else {
        panic!("no tunnel");
    };
    let for_gnb = SetupRequestTransfer::decode(&for_gnb.0).unwrap();
    assert_eq!(for_gnb.flows[1..], [gnb_flow(2, &game(600))]);
}

#[test]
fn rules_that_the_smf_cannot_follow_are_refused() {
    let without_rates = FlowRule {
        rates: None,
        ..call(500, 64)
    };
    let with_rates = FlowRule {
        rates: call(500, 64).rates,
        ..game(500)
    };
    let of = |packets| FlowRule {
        packets,
        ..game(500)
    };
    // The phone has no room for these and the filter of the ordinary flow (TS 24.501 §6.4.1.3).
    let sixteen = (0..16).map(packets).collect();
    let cases = [
        vec![without_rates],
        vec![with_rates],
        vec![call(500, 0)],
        vec![of(vec![])],
        vec![of(vec![packets(1), PacketsOf::default()])],
        vec![of(sixteen)],
        vec![game(500), game(500)],
        (0..16).map(game).collect(),
    ];
    for flows in cases {
        let (mut core, context, _) = Core::opened_with(vec![game(600)]);
        let update = UpdateNotify {
            policy: reference(),
            context,
            decision: rule(20, 9),
            is_stopped: false,
            counting: None,
            flows: flows.clone(),
        };
        let refused = (Err(npcf::Error::RulePermanentError), vec![]);
        assert_eq!(core.notify(update), refused, "{flows:?}");
        assert_eq!(core.directions(), (vec![2, 1], vec![2, 1]));

        let mut core = with_pcf();
        let request = core.asked();
        core.decide_flows(&request, flows);
        core.reported();
        assert_eq!(core.network.upf.sessions().count(), 0);
    }
    // One less is possible.
    let (core, ..) = Core::opened_with((0..15).map(game).collect());
    assert_eq!(core.directions().0.len(), 16);
}

/// What the phone uses in any flow counts, whatever comes first.
#[test]
fn all_flows_are_counted() {
    let counted_under = |core: &Core, key| {
        let pdrs: Vec<_> = core.rules().pdrs.values().collect();
        let counted = pdrs.iter().filter(|pdr| pdr.urrs == [UrrId(key)]);
        (counted.count(), pdrs.len())
    };
    let counted = |core: &Core| counted_under(core, 1);
    let count = |core: &mut Core, context, monitoring| {
        let update = UpdateNotify {
            policy: reference(),
            context,
            decision: rule(100, 9),
            is_stopped: false,
            counting: Some(Counting { monitoring }),
            flows: vec![game(500), call(600, 64)],
        };
        assert_eq!(core.notify(update).0, Ok(()));
        core.network.run(Duration::ZERO);
    };

    // From the start, and then with one flow more.
    let (mut core, context, _) = Core::opened_as(vec![game(500)], Some(until(1, 1, 1000)), false);
    assert_eq!(counted(&core), (4, 4));
    core.want_flows(context, 100, vec![game(500), call(600, 64)]);
    // Nobody sends in the new flow to the phone until it knows it.
    assert_eq!(counted(&core), (5, 5));
    count(&mut core, context, None);
    assert_eq!(counted(&core), (0, 5));

    // Only later.
    let (mut core, context, _) = Core::opened_with(vec![game(500), call(600, 64)]);
    assert_eq!(counted(&core), (0, 6));
    count(&mut core, context, Some(until(1, 1, 1000)));
    assert_eq!(counted(&core), (6, 6));
    count(&mut core, context, Some(until(2, 1, 2000)));
    assert_eq!(counted(&core), (6, 6));
    // A new period.
    count(&mut core, context, Some(until(3, 2, 2000)));
    assert_eq!(counted_under(&core, 2), (6, 6));
    core.want_flows(context, 100, vec![game(500), call(600, 64), game(700)]);
    assert_eq!(counted_under(&core, 2), (7, 7));
}

/// Included data that is used up stops all flows, also those with a guaranteed rate, for which the rule with
/// the rate of the session does not count.
#[test]
fn nothing_passes_in_any_flow_once_the_pcf_stops_it() {
    /// For how many of the detection rules packets pass, and how many there are.
    fn open(core: &Core) -> (usize, usize) {
        let rules = core.rules();
        let passes = |pdr: &&CreatePdr| {
            let mut gates = pdr.qers.iter().map(|id| rules.qers[id].gate);
            gates.all(|gate| {
                assert_eq!(gate.uplink_open, gate.downlink_open);
                gate.uplink_open
            })
        };
        let all = rules.pdrs.len();
        (rules.pdrs.values().filter(passes).count(), all)
    }
    let change = |core: &mut Core, context, is_stopped, flows: &[FlowRule]| {
        let update = UpdateNotify {
            policy: reference(),
            context,
            decision: rule(100, 9),
            is_stopped,
            counting: None,
            flows: flows.to_vec(),
        };
        let (answer, sent) = core.notify(update);
        assert_eq!(answer, Ok(()));
        core.network.run(Duration::ZERO);
        sent.len()
    };
    let flows = [game(500), call(600, 64)];

    let (mut core, context, _) = Core::opened_with(flows.to_vec());
    assert_eq!(open(&core), (6, 6));
    // Neither the phone nor the gNB hears of it.
    assert_eq!(change(&mut core, context, true, &flows), 0);
    assert_eq!(open(&core), (0, 6));
    assert_eq!(change(&mut core, context, false, &flows), 0);
    assert_eq!(open(&core), (6, 6));

    // Flows come while nothing passes, and with the end of that.
    for flow in [game(500), call(600, 64)] {
        for from_the_start in [true, false] {
            let (mut core, context, _) = Core::opened_as(vec![], None, from_the_start);
            assert_eq!(open(&core), if from_the_start { (0, 2) } else { (2, 2) });
            assert_eq!(change(&mut core, context, true, from_ref(&flow)), 1);
            assert_eq!(open(&core), (0, 3), "{flow:?}");
            change(&mut core, context, false, from_ref(&flow));
            assert_eq!(open(&core), (3, 3), "{flow:?}");
        }
        // They go meanwhile.
        let (mut core, context, _) = Core::opened_as(vec![flow], None, true);
        assert_eq!(open(&core), (0, 4));
        change(&mut core, context, true, &[]);
        assert_eq!(open(&core), (0, 3));
        change(&mut core, context, false, &[]);
        assert_eq!(open(&core), (3, 3));
    }
}

/// Why a gNB does not serve these flows.
fn no_room(flows: &[u8]) -> Vec<(Qfi, Cause)> {
    let cause = Cause::RadioNetwork(CauseRadioNetwork::RadioResourcesNotAvailable);
    let flows = flows.iter().map(|flow| Qfi::new(*flow).unwrap());
    flows.map(|flow| (flow, cause)).collect()
}

fn gnb_let_go(flows: &[u8]) -> FromGnb {
    let notice = NotifyTransfer {
        kept: vec![(Qfi::new(1).unwrap(), false)],
        released: no_room(flows),
    };
    FromGnb::Notified(notice.encode().unwrap())
}

/// TS 23.502 §4.3.3.2, step 1e. The packets go in the ordinary flow then.
#[test]
fn a_flow_that_the_gnb_lets_go_ends_everywhere() {
    let flows = vec![call(500, 64), game(600)];
    let (mut core, context, _) = Core::opened_with(flows.clone());
    let sent = core.gnb_answers(context, gnb_let_go(&[2]));
    let [sent] = <[_; 1]>::try_from(sent).unwrap();
    let told = told(sent);
    assert_eq!(told.phone.0, [2]);
    assert_eq!(told.gnb, (vec![2], vec![gnb_flow(3, &game(600))]));
    // Nothing more goes to the phone in it, but what is on its way from there still counts.
    assert_eq!(core.directions(), (vec![2, 3, 1], vec![3, 1]));
    assert_eq!(core.both_change(context), []);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![3, 1], vec![3, 1]));
    let reported = core.reported();
    let [Event::DataSessionChanged { flows: left, .. }] = &reported[..] else {
        panic!("{reported:?}");
    };
    assert_eq!(left.len(), 1);
    // The gNB says it again, or something about a flow that is not there.
    assert_eq!(core.gnb_answers(context, gnb_let_go(&[2, 9])), []);

    // When the PCF decides anew, the SMF tries again.
    let told = core.want_flows(context, 50, flows).unwrap();
    assert_eq!(told.gnb.1.len(), 2);
}

/// The rest of a change goes on, and a phone that comes back gets another chance.
#[test]
fn a_flow_without_room_does_not_hold_up_the_rest() {
    let (mut core, context, _) = Core::opened_with(vec![]);
    let flows = vec![call(500, 64), game(600)];
    core.want_flows(context, 100, flows).unwrap();
    let half = ModifyResponseTransfer {
        flows: vec![Qfi::new(1).unwrap(), Qfi::new(3).unwrap()],
        failed_flows: no_room(&[2]),
    };
    let half = FromGnb::Modified(half.encode().unwrap());
    let sent = core.gnb_answers(context, half);
    let [sent] = <[_; 1]>::try_from(sent).unwrap();
    let left = told(sent);
    assert_eq!(left.phone.0, [2]);
    assert_eq!(left.gnb, (vec![2], vec![gnb_flow(3, &game(600))]));
    assert!(matches!(
        core.reported()[..],
        [Event::DataSessionNotChanged {
            reason: rusty_core_smf::ChangeFailure::Gnb(Some(_)),
            ..
        }]
    ));
    // The phone answers the first command too, which says nothing about the second one.
    assert_eq!(core.phone_changed(context), []);
    assert_eq!(core.reported(), []);
    assert_eq!(core.both_change(context), []);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![3, 1], vec![3, 1]));

    core.suspend(context);
    core.sent();
    core.activate(context);
    let Some(ToGnb::SetUp(for_gnb)) = core.updated().0.unwrap().gnb else {
        panic!("no tunnel");
    };
    let for_gnb = SetupRequestTransfer::decode(&for_gnb.0).unwrap();
    assert_eq!(for_gnb.flows[1..], [gnb_flow(3, &game(600))]);
    core.sent();
    let sent = core.gnb_answers(context, gnb_is_ready());
    let [again] = <[_; 1]>::try_from(sent).unwrap();
    let again = told(again);
    assert_eq!(again.gnb.1.len(), 2);
}

/// The phone never got a command that the gNB refused because of a handover. So its next answer is for the next
/// command.
#[test]
fn a_command_that_a_handover_held_up_gets_no_answer_of_the_phone() {
    let one = || vec![call(500, 64)];
    let (mut core, context, _) = Core::opened_with(one());
    let two = vec![call(500, 64), game(600)];
    core.want_flows(context, 50, two).unwrap();
    let moving = CauseRadioNetwork::NgIntraSystemHandoverTriggered;
    let refusal = gnb_did_not(moving);
    assert_eq!(core.gnb_answers(context, refusal), []);
    let sent = core.gnb_answers(context, gnb_let_go(&[2]));
    let [sent] = <[_; 1]>::try_from(sent).unwrap();
    let told = told(sent);
    assert_eq!(told.gnb, (vec![2], vec![gnb_flow(3, &game(600))]));
    core.reported();
    assert_eq!(core.both_change(context), []);
    let reported = core.reported();
    assert!(
        matches!(&reported[..], [Event::DataSessionChanged { .. }]),
        "{reported:?}"
    );
}

/// The phone has not confirmed yet that the flow ended, but the gNB has ended it.
#[test]
fn a_flow_that_the_gnb_has_ended_already_can_be_refused() {
    let one = || vec![call(500, 64)];
    let (mut core, context, _) = Core::opened_with(one());
    let other = core.want_flows(context, 50, vec![call(600, 64)]).unwrap();
    assert_eq!(other.gnb.0, [2]);
    assert_eq!(core.gnb_answers(context, super::policy::gnb_changed()), []);
    // The PCF wants the first one again, and the gNB lets the other one go.
    assert_eq!(core.want_flows(context, 50, one()), None);
    let sent = core.gnb_answers(context, gnb_let_go(&[3]));
    let [sent] = <[_; 1]>::try_from(sent).unwrap();
    assert_eq!(told(sent).gnb, (vec![3], vec![gnb_flow(2, &call(500, 64))]));
    let refusal = ModifyResponseTransfer {
        flows: vec![Qfi::new(1).unwrap()],
        failed_flows: no_room(&[2]),
    };
    let sent = core.gnb_answers(context, FromGnb::Modified(refusal.encode().unwrap()));
    let [sent] = <[_; 1]>::try_from(sent).unwrap();
    assert_eq!(told(sent).gnb, (vec![2, 3], vec![]));
    // The phone answers all three commands.
    core.phone_changed(context);
    core.phone_changed(context);
    assert_eq!(core.both_change(context), []);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![1], vec![1]));
}

/// Also if the gNB says so when it sets the session up (TS 38.413 §8.2.1.2).
#[test]
fn a_new_session_does_without_a_flow_that_finds_no_room() {
    let (mut core, context, _) = Core::opened_with(vec![call(500, 64)]);
    core.suspend(context);
    core.activate(context);
    core.sent();
    let FromGnb::SetUp(ready) = gnb_is_ready() else {
        panic!("not ready");
    };
    let mut ready = SetupResponseTransfer::decode(&ready.0).unwrap();
    ready.failed_flows = no_room(&[2]);
    let ready = FromGnb::SetUp(ready.encode().unwrap());
    let sent = core.gnb_answers(context, ready);
    let [sent] = <[_; 1]>::try_from(sent).unwrap();
    let told = told(sent);
    assert_eq!((told.phone.0, told.gnb), (vec![2], (vec![2], vec![])));
    assert_eq!(core.both_change(context), []);
    core.network.run(Duration::ZERO);
    assert_eq!(core.directions(), (vec![1], vec![1]));
}

/// TS 23.501 §5.7.2.4.1a. The flow stays as it is.
#[test]
fn an_operator_learns_which_rates_a_gnb_keeps() {
    let (mut core, context, _) = Core::opened_with(vec![call(500, 64), game(600)]);
    core.reported();
    for is_kept in [false, true] {
        let notice = NotifyTransfer {
            // The others have no guaranteed rate, or do not exist.
            kept: [2, 3, 9]
                .map(|it| (Qfi::new(it).unwrap(), is_kept))
                .to_vec(),
            released: vec![],
        };
        let notice = FromGnb::Notified(notice.encode().unwrap());
        assert_eq!(core.gnb_answers(context, notice), []);
        let reported = core.reported();
        let [
            Event::GuaranteeChanged {
                name,
                flow,
                is_kept: reported,
                ..
            },
        ] = &reported[..]
        else {
            panic!("{reported:?}");
        };
        assert_eq!((&**name, flow.get(), *reported), ("500", 2, is_kept));
    }
}

/// A gNB that takes a flow keeps its rate, whatever was before.
#[test]
fn a_rate_is_kept_again_once_a_gnb_takes_the_flow_anew() {
    let news = |core: &mut Core| {
        let reported = core.reported().into_iter();
        let news = reported.filter_map(|event| match event {
            Event::GuaranteeChanged { flow, is_kept, .. } => Some((flow.get(), is_kept)),
            _ => None,
        });
        news.collect::<Vec<_>>()
    };
    let (mut core, context, _) = Core::opened_with(vec![call(500, 64), call(600, 64)]);
    let notice = NotifyTransfer {
        kept: vec![(Qfi::new(2).unwrap(), false)],
        released: vec![],
    };
    core.gnb_answers(context, FromGnb::Notified(notice.encode().unwrap()));
    assert_eq!(news(&mut core), [(2, false)]);
    for expected in [vec![(2, true)], vec![]] {
        core.suspend(context);
        core.activate(context);
        core.sent();
        core.gnb_answers(context, gnb_is_ready());
        assert_eq!(news(&mut core), expected);
    }
}
