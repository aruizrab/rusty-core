//! Scripted SMFs ask the PCF.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use core::slice::from_ref;
use core::time::Duration;

use rusty_core_codec::{
    sbi::{
        RecoveryTime, Request, RequestId, Response,
        npcf::{
            self, AmError, AmPolicy, AmPolicyRef, Counting, CreateAmPolicy, CreateSmPolicy,
            DeleteAmPolicy, DeleteSmPolicy, Error, FlowRule, SessionRule, SmPolicy, SmPolicyRef,
            UpdateAmPolicy, UpdateNotify, UpdateSmPolicy, Used,
        },
        nsmf::SmContextRef,
        nudm::DefaultQos,
    },
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, PacketsOf, PriorityLevel, SessionType},
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_pcf::{
    Allowance, Change, Command, Event, FlowsOfKind, FlowsOfPhones, FlowsOfSessions, Limit, Message,
    Pcf, Then, Timer,
};
use rusty_core_sim::Sim;
use rusty_core_types::{PduSessionId, SmallMap, Snssai, Supi, collections::BTreeMap};

#[path = "pcf/allowance.rs"]
mod allowance;
#[path = "pcf/notices.rs"]
mod notices;

const PCF: NodeId = NodeId::new(1, 0);
const SMF: NodeId = NodeId::new(2, 0);
const OTHER_SMF: NodeId = NodeId::new(2, 1);
const OPERATOR: NodeId = NodeId::new(3, 0);
const ID: RequestId = RequestId(7);

const SLOW: Change = Change {
    priority: None,
    uplink: None,
    downlink: BitRate::new(2000),
    five_qi: None,
};

fn slice(sst: u8) -> Snssai {
    Snssai::new(sst, None)
}

fn supi(number: u32) -> Supi {
    format!("imsi-99970000000000{number}").parse().unwrap()
}

fn session(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

fn rule(uplink: u64, downlink: u64, five_qi: u8) -> SessionRule {
    SessionRule {
        ambr: Ambr {
            downlink: BitRate::new(downlink).unwrap(),
            uplink: BitRate::new(uplink).unwrap(),
        },
        default_qos: DefaultQos {
            priority: None,
            five_qi: FiveQi::new(five_qi).unwrap(),
            arp: Arp {
                priority: ArpPriority::new(8).unwrap(),
                may_preempt: false,
                preemptable: true,
            },
        },
    }
}

/// What the subscription of every phone allows.
fn subscribed() -> SessionRule {
    rule(5000, 9000, 9)
}

#[derive(Default)]
struct Log {
    sent: Vec<(NodeId, npcf::Message)>,
    reported: Vec<Event>,
}

impl Observer<Pcf> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == PCF => match message.with_keys() {
                Message::Npcf(message) => self.sent.push((to, message.clone())),
                Message::Command(command) => panic!("the PCF sent {command:?}"),
            },
            EventKind::Reported(event) => self.reported.push(*event),
            _ => {}
        }
    }
}

struct Network(Sim<Pcf>, u64);

impl Network {
    fn new() -> Self {
        Self::with(Pcf::new())
    }

    fn with(pcf: Pcf) -> Self {
        let mut sim = Sim::new(1);
        sim.insert(PCF, pcf, Time::ZERO).unwrap();
        Self(sim, 100)
    }

    /// Time passes.
    fn wait(&mut self, time: Duration) -> Log {
        let mut log = Log::default();
        self.0.run_until(self.0.now().after(time), &mut log);
        log
    }

    /// The PCF starts again, and has what is on its disk.
    fn restarted_after(self, pause: Duration) -> (Self, Log) {
        let mut pcf = Pcf::new();
        rusty_core_node::Node::restart_after(&mut pcf, self.0.node(PCF).unwrap());
        let mut sim = Sim::new(1);
        let now = self.0.now().after(pause);
        sim.insert(PCF, pcf, now).unwrap();
        let mut log = Log::default();
        sim.run_until(now, &mut log);
        (Self(sim, self.1), log)
    }

    /// The number of the next question.
    fn next(&mut self) -> RequestId {
        self.1 += 1;
        RequestId(self.1)
    }

    fn send(&mut self, from: NodeId, message: impl Into<Sent>) -> Log {
        let Sent(message) = message.into();
        let mut log = Log::default();
        self.0.send(from, PCF, message, &mut log);
        self.0.run_until(self.0.now(), &mut log);
        log
    }

    /// The SMF names a session of a phone after both.
    fn create_from(&mut self, smf: NodeId, phone: u32, number: u8, sst: u8) -> SmPolicy {
        let (result, reported) = self.ask(smf, phone, number, sst, 0);
        assert_eq!(reported, []);
        result.unwrap()
    }

    /// The SMF asked at this second.
    fn ask(
        &mut self,
        smf: NodeId,
        phone: u32,
        number: u8,
        sst: u8,
        second: u64,
    ) -> (Result<SmPolicy, Error>, Vec<Event>) {
        self.ask_in_life(RecoveryTime::ZERO, (smf, phone, number, sst), second)
    }

    /// The same from an SMF that started then.
    fn ask_in_life(
        &mut self,
        recovery_time: RecoveryTime,
        about: (NodeId, u32, u8, u8),
        second: u64,
    ) -> (Result<SmPolicy, Error>, Vec<Event>) {
        let id = self.next();
        self.ask_with(id, recovery_time, about, second)
    }

    /// The same with this number of the request.
    fn ask_with(
        &mut self,
        id: RequestId,
        recovery_time: RecoveryTime,
        (smf, phone, number, sst): (NodeId, u32, u8, u8),
        second: u64,
    ) -> (Result<SmPolicy, Error>, Vec<Event>) {
        let operation = CreateSmPolicy {
            supi: supi(phone),
            session: session(number),
            session_type: SessionType::Ipv4,
            slice: slice(sst),
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            subscribed: subscribed(),
            notify: context(phone, number),
            originated: Duration::from_secs(second),
            recovery_time,
        };
        let request = npcf::Message::CreateSmPolicy(Request { id, operation });
        let log = self.send(smf, request);
        match &log.sent[..] {
            [(to, npcf::Message::CreateSmPolicyResponse(response))] => {
                assert_eq!((*to, response.id), (smf, id));
                (response.result.clone(), log.reported)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    fn create(&mut self, phone: u32, number: u8, sst: u8) -> SmPolicy {
        self.create_from(SMF, phone, number, sst)
    }

    fn delete(&mut self, policy: SmPolicyRef) -> Result<(), Error> {
        let operation = DeleteSmPolicy {
            policy,
            used: vec![],
        };
        let log = self.send(
            SMF,
            npcf::Message::DeleteSmPolicy(Request { id: ID, operation }),
        );
        let [(SMF, npcf::Message::DeleteSmPolicyResponse(response))] = &log.sent[..] else {
            panic!("unexpected {:?}", log.sent);
        };
        assert_eq!(response.id, ID);
        let refused = response.result.err().map(Event::Refused);
        assert_eq!(log.reported, Vec::from_iter(refused));
        response.result
    }

    fn change(&mut self, sst: u8, change: Change) -> Vec<(NodeId, Request<UpdateNotify>)> {
        let slice = slice(sst);
        let log = self.send(OPERATOR, Command::Change { slice, change });
        let sessions = u32::try_from(log.sent.len()).unwrap();
        let changed = Event::PolicyChanged {
            slice,
            change,
            sessions,
        };
        assert_eq!(log.reported, [changed]);
        told(log)
    }

    fn revert(&mut self, sst: u8) -> Vec<(NodeId, Request<UpdateNotify>)> {
        let slice = slice(sst);
        let log = self.send(OPERATOR, Command::Revert { slice });
        let sessions = u32::try_from(log.sent.len()).unwrap();
        let reverted = Event::PolicyReverted { slice, sessions };
        assert_eq!(log.reported, [reverted]);
        told(log)
    }

    fn answer(&mut self, smf: NodeId, id: RequestId, result: Result<(), Error>) -> Vec<Event> {
        let response = Response {
            overload: None,
            id,
            result,
        };
        let log = self.send(smf, npcf::Message::UpdateNotifyResponse(response));
        assert_eq!(log.sent, []);
        log.reported
    }

    fn sessions(&self) -> usize {
        self.0.node(PCF).unwrap().sessions()
    }
}

struct Sent(Message);

impl From<npcf::Message> for Sent {
    fn from(message: npcf::Message) -> Self {
        Self(Message::Npcf(message))
    }
}

impl From<Command> for Sent {
    fn from(command: Command) -> Self {
        Self(Message::Command(command))
    }
}

fn context(phone: u32, number: u8) -> SmContextRef {
    SmContextRef(u64::from(phone) * 100 + u64::from(number))
}

fn told(log: Log) -> Vec<(NodeId, Request<UpdateNotify>)> {
    let notices = log.sent.into_iter().map(|(to, message)| match message {
        npcf::Message::UpdateNotify(request) => (to, request),
        other => panic!("unexpected {other:?}"),
    });
    notices.collect()
}

#[test]
fn a_session_may_do_what_the_subscription_allows() {
    let mut network = Network::new();
    let policy = network.create(1, 5, 1);
    assert_eq!(policy.decision, subscribed());
    let SmPolicyRef {
        supi: of,
        session: number,
        ..
    } = policy.reference;
    assert_eq!((of, number), (supi(1), session(5)));
    assert_ne!(network.create(1, 6, 1).reference, policy.reference);
    assert_eq!(network.sessions(), 2);
}

/// Each part of a change counts by itself.
#[test]
fn a_new_session_follows_the_change_of_its_slice() {
    let five_qi = FiveQi::new(8);
    let rate = BitRate::new(1000);
    for (change, expected) in [
        (SLOW, rule(5000, 2000, 9)),
        (
            Change {
                uplink: rate,
                ..Change::default()
            },
            rule(1000, 9000, 9),
        ),
        (
            Change {
                five_qi,
                ..Change::default()
            },
            rule(5000, 9000, 8),
        ),
        (Change::default(), subscribed()),
    ] {
        let mut network = Network::new();
        assert_eq!(network.change(1, change), []);
        assert_eq!(network.create(1, 5, 1).decision, expected);
        assert_eq!(network.create(1, 6, 2).decision, subscribed());
        network.revert(1);
        assert_eq!(network.create(1, 7, 1).decision, subscribed());
    }
}

#[test]
fn a_change_can_make_sessions_go_first() {
    let mut network = Network::new();
    network.create(1, 5, 1);
    let first = Change {
        priority: PriorityLevel::new(3),
        ..Change::default()
    };
    let expected = |priority| {
        let mut rule = subscribed();
        rule.default_qos.priority = PriorityLevel::new(priority);
        rule
    };
    let notices = network.change(1, first);
    assert_eq!(notices[0].1.operation.decision, expected(3));
    assert_eq!(network.create(1, 6, 1).decision, expected(3));
}

/// TS 29.512 §4.2.3.2.
#[test]
fn open_sessions_follow_a_change_of_their_slice() {
    let mut network = Network::new();
    let first = network.create(1, 5, 1);
    network.create(1, 6, 2);
    let second = network.create_from(OTHER_SMF, 2, 5, 1);

    let notices = network.change(1, SLOW);
    let expected = |policy: &SmPolicy, phone, decision| UpdateNotify {
        policy: policy.reference,
        context: context(phone, 5),
        decision,
        is_stopped: false,
        counting: None,
        flows: vec![],
    };
    let of = |notices: &[(NodeId, Request<UpdateNotify>)]| -> Vec<_> {
        let each = notices.iter();
        each.map(|(to, notice)| (*to, notice.operation.clone()))
            .collect()
    };
    let slow = rule(5000, 2000, 9);
    let slowed = [
        (SMF, expected(&first, 1, slow)),
        (OTHER_SMF, expected(&second, 2, slow)),
    ];
    assert_eq!(of(&notices), slowed);
    assert_ne!(notices[0].1.id, notices[1].1.id);
    for (smf, notice) in notices {
        assert_eq!(network.answer(smf, notice.id, Ok(())), []);
    }

    // Nothing is different.
    assert_eq!(network.change(1, SLOW), []);
    let before = [
        (SMF, expected(&first, 1, subscribed())),
        (OTHER_SMF, expected(&second, 2, subscribed())),
    ];
    assert_eq!(of(&network.revert(1)), before);
    assert_eq!(network.revert(1), []);
}

/// A rule with this name, for packets of the phone from this port.
fn flow(name: &str, port: u16, five_qi: u8) -> FlowRule {
    FlowRule {
        id: name.into(),
        packets: vec![PacketsOf {
            protocol: Some(17),
            phone_port: Some(port),
            ..PacketsOf::default()
        }],
        qos: rule(1, 1, five_qi).default_qos,
        rates: None,
        notifies: false,
    }
}

/// These flows in session 5.
fn in_session(flows: &[&FlowRule]) -> FlowsOfSessions {
    let flows = flows.iter().copied().cloned().collect();
    SmallMap::from([(session(5), flows)])
}

/// These flows for each kind, whatever the slice, and the kind of each phone.
fn flows(kinds: &[(u32, &[&FlowRule])], phones: &[(u32, u32)]) -> FlowsOfPhones {
    let kinds = kinds.iter().map(|(kind, flows)| {
        let of_kind = FlowsOfKind {
            usual: in_session(flows),
            in_slices: BTreeMap::new(),
        };
        (*kind, of_kind)
    });
    let phones = phones.iter().map(|(phone, kind)| (supi(*phone), *kind));
    FlowsOfPhones {
        kinds: kinds.collect(),
        phones: phones.collect(),
    }
}

/// TS 29.512 §4.2.2.2 and §4.2.3.2.
#[test]
fn sessions_of_chosen_phones_have_flows_of_their_own() {
    let (call, game) = (flow("call", 7, 5), flow("game", 8, 3));
    let kinds: [(u32, &[&FlowRule]); 2] = [(0, &[&call]), (1, &[&call, &game])];
    // Nobody says what kind 2 has.
    let first = flows(&kinds, &[(1, 0), (2, 1), (5, 2)]);
    let mut network = Network::with(Pcf::with_flows(first));
    assert_eq!(network.create(1, 5, 1).flows, std::slice::from_ref(&call));
    assert_eq!(network.create(1, 6, 1).flows, []);
    assert_eq!(network.create(2, 5, 2).flows, [call.clone(), game.clone()]);
    assert_eq!(network.create(3, 5, 1).flows, []);
    assert_eq!(network.create(5, 5, 3).flows, []);

    // A change of a slice says all that counts, and leaves the flows as they are.
    let changed = network.change(1, SLOW);
    let of = |notices: Vec<(NodeId, Request<UpdateNotify>)>| -> Vec<_> {
        let each = notices.into_iter().map(|(_, notice)| notice.operation);
        let each = each.map(|it| (it.policy.supi, it.policy.session, it.decision, it.flows));
        each.collect()
    };
    let slow = rule(5000, 2000, 9);
    let slowed = [
        (supi(1), session(5), slow, vec![call.clone()]),
        (supi(1), session(6), slow, vec![]),
        (supi(3), session(5), slow, vec![]),
    ];
    assert_eq!(of(changed), slowed);

    let mut set = |flows: FlowsOfPhones| {
        let log = network.send(OPERATOR, Command::SetFlows(flows));
        let sessions = u32::try_from(log.sent.len()).unwrap();
        assert_eq!(log.reported, [Event::FlowsChanged { sessions }]);
        of(told(log))
    };
    // One loses its flow, one gets some, and phone 4 has no session yet.
    let expected = [
        (supi(1), session(5), slow, vec![]),
        (supi(3), session(5), slow, vec![call.clone(), game.clone()]),
    ];
    let second = flows(&kinds, &[(1, 2), (2, 1), (3, 1), (4, 0)]);
    assert_eq!(set(second.clone()), expected);
    assert_eq!(set(second), []);
    // One slice is different, for all phones of a kind.
    let better = flow("game", 8, 4);
    let mut third = flows(&kinds, &[]);
    let of_kind = third.kinds.get_mut(&1).unwrap();
    of_kind.in_slices.insert(slice(2), in_session(&[&better]));
    let expected = [(supi(2), session(5), subscribed(), vec![better])];
    assert_eq!(set(third), expected);
    assert_eq!(network.create(4, 5, 2).flows, from_ref(&call));

    // Its data is used up. The flows stay, so that they are there again when it gets more.
    let allowance = Allowance {
        included: 1000,
        used_before: 0,
        renews_every: None,
        first_renewal: None,
        then: Then::Stop,
    };
    let supi = supi(4);
    network.send(OPERATOR, Command::AddAllowance { supi, allowance });
    for (command, is_stopped) in [
        (Command::UseUpData { supi, amount: None }, true),
        (Command::AddData { supi, amount: 500 }, false),
    ] {
        let told = told(network.send(OPERATOR, command));
        let [(_, notice)] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(notice.operation.is_stopped, is_stopped);
        assert_eq!(notice.operation.flows, from_ref(&call));
    }
}

#[test]
fn a_session_that_is_gone_is_forgotten() {
    let mut network = Network::new();
    let first = network.create(1, 5, 1).reference;
    let other = network.create(1, 6, 1).reference;
    // The phone opens a new one with the same number, before its first SMF deletes the old one.
    let second = network.create_from(OTHER_SMF, 1, 5, 1).reference;
    assert_eq!(network.sessions(), 2);
    assert_eq!(network.delete(first), Err(Error::PolicyAssociationNotFound));
    assert_eq!(network.delete(second), Ok(()));
    assert_eq!(
        network.delete(second),
        Err(Error::PolicyAssociationNotFound)
    );
    let notices = network.change(1, SLOW);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].1.operation.policy, other);
    assert_eq!(network.delete(other), Ok(()));
    assert_eq!(network.delete(other), Err(Error::PolicyAssociationNotFound));
    assert_eq!(network.revert(1), []);
    // The answer comes after the end.
    assert_eq!(network.answer(SMF, notices[0].1.id, Ok(())), []);
}

/// It did not ask for this, so it wants no more of it.
#[test]
fn reports_of_used_data_stop() {
    let mut network = Network::new();
    let known = network.create(1, 5, 1).reference;
    let mut unknown = known;
    unknown.number += 1;
    let error = Error::PolicyAssociationNotFound;
    for (policy, result, reported) in [
        (known, Ok(Counting { monitoring: None }), vec![]),
        (unknown, Err(error), vec![Event::Refused(error)]),
    ] {
        let used = Used {
            key: 1,
            uplink: 1,
            downlink: 2,
        };
        let operation = UpdateSmPolicy {
            policy,
            used: vec![used],
        };
        let request = npcf::Message::UpdateSmPolicy(Request { id: ID, operation });
        let log = network.send(SMF, request);
        let answer = npcf::Message::UpdateSmPolicyResponse(Response {
            id: ID,
            result,
            overload: None,
        });
        assert_eq!((log.sent, log.reported), (vec![(SMF, answer)], reported));
    }
    assert_eq!(network.sessions(), 1);
}

/// Nothing stays behind of any of these, so it is as if they had never been.
#[test]
fn keeps_nothing_about_sessions_that_are_gone() {
    let state = |network: &Network| {
        let pcf = network.0.node(PCF).unwrap();
        let mut state = serde_json::to_value(pcf).unwrap();
        // How many there were, when their SMF started, and the questions of the last minute.
        let state_of = state.as_object_mut().unwrap();
        let others = ["peers", "questions"];
        state_of.retain(|key, _| !key.starts_with("next") && !others.contains(&key.as_str()));
        state["notices"].as_object_mut().unwrap().remove("next");
        state
    };
    let empty = state(&Network::new());
    let mut network = Network::new();
    network.create(1, 5, 1);
    network.change(1, SLOW);
    network.revert(1);
    // It replaces one that never answered.
    let last = network.create(1, 5, 1).reference;
    network.change(1, SLOW);
    network.revert(1);
    network.delete(last).unwrap();
    assert_eq!(state(&network), empty);
}

#[test]
fn an_smf_can_refuse_a_change() {
    let mut network = Network::new();
    network.create(1, 5, 1);
    let refused = |error| Event::ChangeRefused {
        supi: supi(1),
        session: session(5),
        error,
    };
    let old = network.change(1, SLOW).remove(0).1.id;
    let error = Error::RulePermanentError;
    let new = network.revert(1).remove(0).1.id;
    // Another one has replaced it, or it is not from the SMF of the session.
    assert_eq!(network.answer(SMF, old, Err(error)), []);
    assert_eq!(network.answer(OTHER_SMF, new, Err(error)), [Event::Ignored]);
    assert_eq!(network.answer(SMF, new, Err(error)), [refused(error)]);
    assert_eq!(network.answer(SMF, new, Err(error)), []);
    assert_eq!(network.sessions(), 1);

    // The SMF does not have the session any more.
    let last = network.change(1, SLOW).remove(0).1.id;
    let error = Error::ResourceContextNotFound;
    assert_eq!(network.answer(SMF, last, Err(error)), [refused(error)]);
    assert_eq!(network.sessions(), 0);
}

#[test]
fn drops_what_only_a_pcf_can_say() {
    let mut network = Network::new();
    let policy = network.create(1, 5, 1);
    let messages = [
        npcf::Message::CreateSmPolicyResponse(Response {
            overload: None,
            id: ID,
            result: Ok(policy.clone()),
        }),
        npcf::Message::UpdateNotify(Request {
            id: ID,
            operation: UpdateNotify {
                policy: policy.reference,
                context: context(1, 5),
                decision: subscribed(),
                is_stopped: false,
                counting: None,
                flows: vec![],
            },
        }),
        npcf::Message::UpdateSmPolicyResponse(Response {
            overload: None,
            id: ID,
            result: Ok(Counting::default()),
        }),
        npcf::Message::DeleteSmPolicyResponse(Response {
            overload: None,
            id: ID,
            result: Ok(()),
        }),
        npcf::Message::CreateAmPolicyResponse(Response {
            overload: None,
            id: ID,
            result: Err(AmError::UserUnknown),
        }),
        npcf::Message::UpdateAmPolicy(Request {
            id: ID,
            operation: UpdateAmPolicy {
                policy: AmPolicyRef {
                    supi: supi(1),
                    number: 1,
                },
                ue_ambr: None,
            },
        }),
        npcf::Message::DeleteAmPolicyResponse(Response {
            overload: None,
            id: ID,
            result: Ok(()),
        }),
    ];
    for message in messages {
        let log = network.send(SMF, message);
        assert_eq!((log.sent, log.reported), (vec![], vec![Event::Ignored]));
    }
}

#[test]
fn a_message_is_shown_as_what_it_carries() {
    let slice = slice(1);
    let command = Command::Revert { slice };
    let shown = format!("{:?}", Message::Command(command.clone()));
    assert_eq!(shown, format!("{command:?}"));
}

/// Open sessions still follow it after that.
#[test]
fn a_restart_changes_nothing() {
    let mut network = Network::new();
    network.create(1, 5, 1);
    network.change(1, SLOW);
    let before = network.0.node(PCF).unwrap().clone();
    let mut after = Pcf::new();
    rusty_core_node::Node::restart_after(&mut after, &before);
    assert_eq!(after, before);
}

/// TS 29.512 §4.2.7.1. The request for the session before arrives after the one for this session.
#[test]
fn a_late_request_does_not_replace_a_newer_session() {
    let mut network = Network::new();
    let open = network.ask(SMF, 1, 1, 1, 4).0.unwrap();
    let error = Error::LateOverlappingRequest;
    let refused = (Err(error), vec![Event::Refused(error)]);
    assert_eq!(network.ask(OTHER_SMF, 1, 1, 1, 2), refused);
    // It says nothing about other sessions.
    network.ask(OTHER_SMF, 1, 2, 2, 2).0.unwrap();
    let notices = network.change(1, SLOW);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].1.operation.policy, open.reference);
    // A newer one does, also in the same moment.
    let newer = network.ask(OTHER_SMF, 1, 1, 1, 4).0.unwrap();
    assert_ne!(newer.reference, open.reference);
    assert_eq!(network.sessions(), 2);
}

/// The SMF asked twice in the same moment, for a session that ended at once and for the next one.
#[test]
fn requests_of_the_same_moment_keep_their_order() {
    let mut network = Network::new();
    let mut ask = |smf, id| {
        let about = (smf, 1, 1, 1);
        network
            .ask_with(RequestId(id), RecoveryTime::ZERO, about, 4)
            .0
    };
    let open = ask(SMF, 8).unwrap();
    assert_eq!(ask(SMF, 7), Err(Error::LateOverlappingRequest));
    assert_eq!(ask(SMF, 8), Ok(open.clone()));
    // The numbers of another SMF say nothing.
    let other = ask(OTHER_SMF, 3).unwrap();
    assert_ne!(other.reference, open.reference);
    let notices = network.change(1, SLOW);
    assert_eq!(notices[0].1.operation.policy, other.reference);
}

/// An SMF repeats its question, and a copy can be slower than what ends the session.
#[test]
fn a_late_copy_does_not_bring_a_session_back() {
    let mut network = Network::new();
    let first = network.create(1, 1, 1);
    // The answer says what holds now.
    network.change(1, SLOW);
    network.1 -= 1;
    let again = network.create(1, 1, 1);
    assert_eq!(again.reference, first.reference);
    assert_ne!(again.decision, first.decision);
    assert_eq!(network.delete(first.reference), Ok(()));
    network.1 -= 1;
    let error = Error::LateOverlappingRequest;
    let refused = (Err(error), vec![Event::Refused(error)]);
    assert_eq!(network.ask(SMF, 1, 1, 1, 0), refused);
    assert_eq!(network.sessions(), 0);
    // Another SMF can use the same number.
    network.1 -= 1;
    network.create_from(OTHER_SMF, 1, 1, 1);
    assert_eq!(network.sessions(), 1);
}

/// The answer may have been lost, or the request arrived twice.
#[test]
fn the_same_request_again_gets_the_same_answer() {
    let mut network = Network::new();
    let first = network.create(1, 1, 1);
    network.1 -= 1;
    assert_eq!(network.create(1, 1, 1), first);
    assert_eq!(network.sessions(), 1);
    let notices = network.change(1, SLOW);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].1.operation.policy, first.reference);
    // A phone that comes to another SMF has a new session.
    let other = network.create_from(OTHER_SMF, 1, 1, 1);
    assert_ne!(other.reference, first.reference);
}

/// TS 29.512 §4.2.2.16.
#[test]
fn an_smf_that_restarted_loses_its_policies() {
    let started = |second| RecoveryTime(Duration::from_secs(second));
    let mut network = Network::new();
    let ask = |network: &mut Network, life, smf, phone, number| {
        network.ask_in_life(started(life), (smf, phone, number, 1), life)
    };
    for (phone, number) in [(1, 1), (1, 2), (2, 1)] {
        assert_eq!(ask(&mut network, 5, SMF, phone, number).1, []);
    }
    let other = ask(&mut network, 5, OTHER_SMF, 2, 2).0.unwrap();
    // It has not answered these two when it restarts.
    let open = network.change(1, SLOW);
    assert_eq!(open.len(), 4);

    let (policy, reported) = ask(&mut network, 9, SMF, 3, 1);
    let policy = policy.unwrap();
    assert_eq!(reported, [Event::PeerRestarted(SMF)]);
    assert_eq!(network.sessions(), 2);
    // It waits only for the answer of the other one.
    let state = serde_json::to_value(network.0.node(PCF).unwrap()).unwrap();
    assert_eq!(
        state["notices"]["waiting"].as_object().unwrap().len(),
        1,
        "{state}"
    );
    let told = network.revert(1);
    let told: Vec<_> = told
        .iter()
        .map(|(_, asked)| asked.operation.policy)
        .collect();
    assert_eq!(told, [other.reference, policy.reference]);
    // A request that it sent before it restarted, and one from after that.
    let error = Error::LateOverlappingRequest;
    let refused = (Err(error), vec![Event::Refused(error)]);
    assert_eq!(ask(&mut network, 5, SMF, 1, 1), refused);
    assert_eq!(network.sessions(), 2);
    assert_eq!(ask(&mut network, 9, SMF, 1, 1).1, []);
    assert_eq!(network.sessions(), 3);
}

/// What the PCF decides about whole phones (TS 29.507 §4.2).
mod phones {
    use super::*;

    const AMF: NodeId = NodeId::new(4, 0);
    const OTHER_AMF: NodeId = NodeId::new(4, 1);

    fn ambr(uplink: u64, downlink: u64) -> Ambr {
        rule(uplink, downlink, 9).ambr
    }

    fn slow() -> Limit {
        Limit {
            uplink: None,
            downlink: BitRate::new(2000),
        }
    }

    fn create(network: &mut Network, amf: NodeId, phone: u32, ue_ambr: Option<Ambr>) -> AmPolicy {
        let (result, reported) = ask(network, amf, phone, ue_ambr, 0);
        assert_eq!(reported, []);
        result.unwrap()
    }

    /// The AMF asked at this second.
    fn ask(
        network: &mut Network,
        amf: NodeId,
        phone: u32,
        ue_ambr: Option<Ambr>,
        second: u64,
    ) -> (Result<AmPolicy, AmError>, Vec<Event>) {
        ask_in_life(network, 0, amf, (phone, ue_ambr), second)
    }

    /// An AMF that started at the second `life`.
    fn ask_in_life(
        network: &mut Network,
        life: u64,
        amf: NodeId,
        about: (u32, Option<Ambr>),
        second: u64,
    ) -> (Result<AmPolicy, AmError>, Vec<Event>) {
        let id = network.next();
        ask_with(network, id, life, amf, about, second)
    }

    /// The same with this number of the request.
    pub(super) fn ask_with(
        network: &mut Network,
        id: RequestId,
        life: u64,
        amf: NodeId,
        (phone, ue_ambr): (u32, Option<Ambr>),
        second: u64,
    ) -> (Result<AmPolicy, AmError>, Vec<Event>) {
        let operation = CreateAmPolicy {
            supi: supi(phone),
            plmn: "999-70".parse().unwrap(),
            guami: "999-70-010041".parse().unwrap(),
            allowed_slices: vec![slice(1)],
            ue_ambr,
            originated: Duration::from_secs(second),
            recovery_time: RecoveryTime(Duration::from_secs(life)),
        };
        let request = npcf::Message::CreateAmPolicy(Request { id, operation });
        let log = network.send(amf, request);
        match &log.sent[..] {
            [(to, npcf::Message::CreateAmPolicyResponse(response))] => {
                assert_eq!((*to, response.id), (amf, id));
                (response.result, log.reported)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    fn delete(network: &mut Network, policy: AmPolicyRef) -> Result<(), AmError> {
        let operation = DeleteAmPolicy { policy };
        let request = npcf::Message::DeleteAmPolicy(Request { id: ID, operation });
        let log = network.send(AMF, request);
        let [(AMF, npcf::Message::DeleteAmPolicyResponse(response))] = &log.sent[..] else {
            panic!("unexpected {:?}", log.sent);
        };
        assert_eq!(response.id, ID);
        let refused = response.result.err().map(Event::AmfRefused);
        assert_eq!(log.reported, Vec::from_iter(refused));
        response.result
    }

    fn told(log: Log) -> Vec<(NodeId, Request<UpdateAmPolicy>)> {
        let notices = log.sent.into_iter().map(|(to, message)| match message {
            npcf::Message::UpdateAmPolicy(request) => (to, request),
            other => panic!("unexpected {other:?}"),
        });
        notices.collect()
    }

    fn limit(network: &mut Network, limit: Limit) -> Vec<(NodeId, Request<UpdateAmPolicy>)> {
        let log = network.send(OPERATOR, Command::LimitPhones(limit));
        let phones = u32::try_from(log.sent.len()).unwrap();
        assert_eq!(log.reported, [Event::PhonesLimited { limit, phones }]);
        told(log)
    }

    fn end(network: &mut Network) -> Vec<(NodeId, Request<UpdateAmPolicy>)> {
        let log = network.send(OPERATOR, Command::EndLimit);
        let phones = u32::try_from(log.sent.len()).unwrap();
        assert_eq!(log.reported, [Event::LimitEnded { phones }]);
        told(log)
    }

    fn count(network: &Network) -> usize {
        network.0.node(PCF).unwrap().phones()
    }

    #[test]
    fn registered_phones_follow_the_limit() {
        let mut network = Network::new();
        let subscribed = ambr(5000, 9000);
        let first = create(&mut network, AMF, 1, Some(subscribed));
        assert_eq!(first.ue_ambr, Some(subscribed));
        let second = create(&mut network, OTHER_AMF, 2, Some(ambr(6000, 2000)));
        // Nothing to limit.
        assert_eq!(create(&mut network, AMF, 3, None).ue_ambr, None);
        assert_eq!(count(&network), 3);

        let notice = |policy: AmPolicy, ue_ambr| UpdateAmPolicy {
            policy: policy.reference,
            ue_ambr: Some(ue_ambr),
        };
        let notices = |all: Vec<(NodeId, Request<UpdateAmPolicy>)>| {
            let all = all.into_iter().map(|(to, request)| (to, request.operation));
            all.collect::<Vec<_>>()
        };
        // The second one has no more than that anyway.
        let sent = notices(limit(&mut network, slow()));
        assert_eq!(sent, [(AMF, notice(first, ambr(5000, 2000)))]);
        let fourth = create(&mut network, AMF, 4, Some(subscribed));
        assert_eq!(fourth.ue_ambr, Some(ambr(5000, 2000)));

        let both = Limit {
            uplink: BitRate::new(1000),
            downlink: BitRate::new(2000),
        };
        let sent = notices(limit(&mut network, both));
        let expected = [
            (AMF, notice(first, ambr(1000, 2000))),
            (OTHER_AMF, notice(second, ambr(1000, 2000))),
            (AMF, notice(fourth, ambr(1000, 2000))),
        ];
        assert_eq!(sent, expected);

        let sent = notices(end(&mut network));
        let expected = [
            (AMF, notice(first, subscribed)),
            (OTHER_AMF, notice(second, ambr(6000, 2000))),
            (AMF, notice(fourth, subscribed)),
        ];
        assert_eq!(sent, expected);
        assert_eq!(end(&mut network), []);
    }

    #[test]
    fn keeps_nothing_about_phones_that_are_gone() {
        let mut network = Network::new();
        let policy = create(&mut network, AMF, 1, Some(ambr(5000, 9000))).reference;
        limit(&mut network, slow());
        let not_found = Err(AmError::PolicyAssociationNotFound);
        let other = AmPolicyRef {
            number: policy.number + 1,
            ..policy
        };
        assert_eq!(delete(&mut network, other), not_found);
        assert_eq!(count(&network), 1);
        assert_eq!(delete(&mut network, policy), Ok(()));
        assert_eq!(count(&network), 0);
        assert_eq!(delete(&mut network, policy), not_found);
        assert_eq!(end(&mut network), []);
        let state = serde_json::to_value(network.0.node(PCF).unwrap()).unwrap();
        assert_eq!(state["phones"]["known"], serde_json::json!({}));
        assert_eq!(state["notices"]["waiting"], serde_json::json!({}));
    }

    /// The answer may have been lost. A phone that is at another AMF has a new policy.
    #[test]
    fn the_same_request_again_gets_the_same_number() {
        let mut network = Network::new();
        let subscribed = Some(ambr(5000, 9000));
        let first = create(&mut network, AMF, 1, subscribed);
        network.1 -= 1;
        assert_eq!(create(&mut network, AMF, 1, subscribed), first);
        let moved = create(&mut network, OTHER_AMF, 1, subscribed);
        assert_ne!(moved.reference, first.reference);
        assert_eq!(count(&network), 1);
        let sent = limit(&mut network, slow());
        assert_eq!((sent.len(), sent[0].0), (1, OTHER_AMF));
    }

    /// The phone left and came back, and the messages of its last registration are late.
    #[test]
    fn late_messages_about_an_older_registration_change_nothing() {
        let mut network = Network::new();
        let (old, new) = (Some(ambr(3000, 3000)), Some(ambr(5000, 9000)));
        let before = ask(&mut network, AMF, 1, old, 1).0.unwrap();
        let now = ask(&mut network, AMF, 1, new, 2).0.unwrap();
        assert_ne!(now.reference, before.reference);

        let error = AmError::LateOverlappingRequest;
        let refused = (Err(error), vec![Event::AmfRefused(error)]);
        for amf in [AMF, OTHER_AMF] {
            assert_eq!(ask(&mut network, amf, 1, old, 1), refused);
        }
        // It says nothing about other phones.
        ask(&mut network, AMF, 2, None, 1).0.unwrap();
        let not_found = Err(AmError::PolicyAssociationNotFound);
        assert_eq!(delete(&mut network, before.reference), not_found);

        let sent = limit(&mut network, slow());
        assert_eq!(sent.len(), 1);
        let expected = UpdateAmPolicy {
            policy: now.reference,
            ue_ambr: Some(ambr(5000, 2000)),
        };
        assert_eq!(sent[0].1.operation, expected);
    }

    /// The same for a phone.
    #[test]
    fn a_late_copy_does_not_bring_a_phone_back() {
        let mut network = Network::new();
        let first = create(&mut network, AMF, 1, None);
        assert_eq!(delete(&mut network, first.reference), Ok(()));
        network.1 -= 1;
        let error = AmError::LateOverlappingRequest;
        let refused = (Err(error), vec![Event::AmfRefused(error)]);
        assert_eq!(ask(&mut network, AMF, 1, None, 0), refused);
        assert_eq!(count(&network), 0);
    }

    /// The phone came back in the moment in which it left.
    #[test]
    fn registrations_of_the_same_moment_keep_their_order() {
        let mut network = Network::new();
        let about = (1, Some(ambr(3000, 3000)));
        let mut ask = |amf, id| ask_with(&mut network, RequestId(id), 0, amf, about, 4).0;
        let first = ask(AMF, 7).unwrap();
        let second = ask(AMF, 8).unwrap();
        assert_ne!(first.reference, second.reference);
        assert_eq!(ask(AMF, 7), Err(AmError::LateOverlappingRequest));
        assert_eq!(ask(AMF, 8), Ok(second));
        // The numbers of another AMF say nothing.
        ask(OTHER_AMF, 3).unwrap();
        // The AMF still wants to delete the first one.
        assert_eq!(
            delete(&mut network, first.reference),
            Err(AmError::PolicyAssociationNotFound)
        );
        assert_eq!(count(&network), 1);
    }

    /// TS 23.527 §6.4.2.
    #[test]
    fn an_amf_that_restarted_loses_its_phones() {
        let mut network = Network::new();
        let subscribed = Some(ambr(5000, 9000));
        for phone in [1, 2] {
            ask(&mut network, AMF, phone, subscribed, 1).0.unwrap();
        }
        let other = ask(&mut network, OTHER_AMF, 3, subscribed, 1).0.unwrap();
        // Nobody has answered these when it restarts.
        assert_eq!(limit(&mut network, slow()).len(), 3);

        let (policy, reported) = ask_in_life(&mut network, 5, AMF, (4, subscribed), 6);
        assert_eq!(reported, [Event::PeerRestarted(AMF)]);
        assert_eq!(count(&network), 2);
        let state = serde_json::to_value(network.0.node(PCF).unwrap()).unwrap();
        let open = state["notices"]["waiting"].as_object().unwrap().len();
        assert_eq!(open, 1, "{state}");
        let told = end(&mut network);
        let told: Vec<_> = told.iter().map(|(_, it)| it.operation.policy).collect();
        assert_eq!(told, [other.reference, policy.unwrap().reference]);

        // A request that it sent before it restarted, and one from after that.
        let error = AmError::LateOverlappingRequest;
        let refused = (Err(error), vec![Event::AmfRefused(error)]);
        assert_eq!(ask(&mut network, AMF, 5, subscribed, 4), refused);
        assert_eq!(count(&network), 2);
        let (policy, reported) = ask_in_life(&mut network, 5, AMF, (1, subscribed), 7);
        assert!(policy.is_ok());
        assert_eq!(reported, []);
        assert_eq!(count(&network), 3);
    }

    #[test]
    fn an_amf_can_refuse_a_limit() {
        let mut network = Network::new();
        create(&mut network, AMF, 1, Some(ambr(5000, 9000)));
        let answer = |network: &mut Network, amf, id, result| {
            let response = Response {
                overload: None,
                id,
                result,
            };
            let log = network.send(amf, npcf::Message::UpdateAmPolicyResponse(response));
            assert_eq!(log.sent, []);
            log.reported
        };
        let refused = |error| Event::LimitRefused {
            supi: supi(1),
            error,
        };
        let old = limit(&mut network, slow()).remove(0).1.id;
        let new = end(&mut network).remove(0).1.id;
        let error = AmError::ErrorRequestParameters;
        // Another one has replaced it, or it is not from the AMF of the phone.
        assert_eq!(answer(&mut network, AMF, old, Err(error)), []);
        let ignored = answer(&mut network, OTHER_AMF, new, Err(error));
        assert_eq!(ignored, [Event::Ignored]);
        assert_eq!(answer(&mut network, AMF, new, Err(error)), [refused(error)]);
        assert_eq!(answer(&mut network, AMF, new, Err(error)), []);

        let last = limit(&mut network, slow()).remove(0).1.id;
        assert_eq!(answer(&mut network, AMF, last, Ok(())), []);
        assert_eq!(count(&network), 1);

        // The AMF does not have the phone any more.
        let last = end(&mut network).remove(0).1.id;
        let error = AmError::ResourceContextNotFound;
        let reported = answer(&mut network, AMF, last, Err(error));
        assert_eq!(reported, [refused(error)]);
        assert_eq!(count(&network), 0);
    }
}
