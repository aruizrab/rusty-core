//! Phones whose contract includes an amount of data.

use rusty_core_codec::sbi::npcf::{FailureCode, Monitoring};
use rusty_core_pcf::{Allowance, Then};

use super::*;

const HOUR: Duration = Duration::from_secs(3600);
const NANO: Duration = Duration::from_nanos(1);

const LIMIT: Limit = Limit {
    uplink: None,
    downlink: BitRate::new(3000),
};

const SLOWER: Then = Then::SlowDown {
    session: SLOW,
    phone: LIMIT,
};

/// 1000 octets for the whole run.
const fn allowance(then: Then) -> Allowance {
    Allowance {
        included: 1000,
        used_before: 0,
        renews_every: None,
        first_renewal: None,
        then,
    }
}

/// What a notice says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Told {
    phone: u32,
    session: u8,
    /// Whether it has the rate after the included data.
    is_slow: bool,
    is_stopped: bool,
    key: u32,
    threshold: u64,
}

/// The session goes on as before, but is counted in another way.
const fn counted(session: u8, key: u32, threshold: u64) -> Told {
    Told {
        phone: 1,
        session,
        is_slow: false,
        is_stopped: false,
        key,
        threshold,
    }
}

const fn stopped(session: u8, key: u32) -> Told {
    Told {
        is_stopped: true,
        ..counted(session, key, 0)
    }
}

const fn slow(session: u8, key: u32) -> Told {
    Told {
        is_slow: true,
        ..counted(session, key, 0)
    }
}

fn monitoring(key: u32, threshold: u64) -> Counting {
    let monitoring = Monitoring {
        key,
        threshold,
        number: 0,
    };
    Counting {
        monitoring: Some(monitoring),
    }
}

/// Without the number of the decision, which `the_latest_decision_has_the_highest_number` is about.
fn without_number(monitoring: Option<Monitoring>) -> Option<Monitoring> {
    monitoring.map(|monitoring| Monitoring {
        number: 0,
        ..monitoring
    })
}

fn is_slow(decision: SessionRule) -> bool {
    let slow = rule(5000, 2000, 9);
    assert!([slow, subscribed()].contains(&decision), "{decision:?}");
    decision == slow
}

impl Network {
    /// The first phone has this contract, and others none.
    fn allowing(allowance: Allowance) -> Self {
        let mut network = Self::with(Pcf::with_allowances([(supi(1), allowance)]));
        assert_eq!(network.wait(Duration::ZERO).sent, []);
        network
    }

    /// Opens a session, and returns what the others hear.
    fn open(&mut self, number: u8) -> (SmPolicy, Vec<Told>) {
        let id = self.next();
        // Each time, the SMF has another context.
        let operation = CreateSmPolicy {
            notify: SmContextRef(id.0),
            ..self.question(1, number)
        };
        let mut log = self.send(
            SMF,
            npcf::Message::CreateSmPolicy(Request { id, operation }),
        );
        let answer = log.sent.pop();
        let Some((SMF, npcf::Message::CreateSmPolicyResponse(response))) = answer else {
            panic!("{answer:?}");
        };
        let mut policy = response.result.unwrap();
        policy.monitoring = without_number(policy.monitoring);
        (policy, self.heard(log).0)
    }

    fn question(&self, phone: u32, number: u8) -> CreateSmPolicy {
        CreateSmPolicy {
            supi: supi(phone),
            session: session(number),
            session_type: SessionType::Ipv4,
            slice: slice(1),
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            subscribed: subscribed(),
            notify: context(phone, number),
            originated: self.0.now().since(Time::ZERO),
            recovery_time: RecoveryTime::ZERO,
        }
    }

    /// What the SMF heard. It answers all of it.
    fn heard(&mut self, log: Log) -> (Vec<Told>, Vec<Event>) {
        let mut heard = Vec::new();
        for (to, notice) in told(log_of(&log)) {
            assert_eq!(to, SMF);
            let UpdateNotify {
                policy,
                decision,
                is_stopped,
                counting,
                ..
            } = notice.operation;
            let Monitoring { key, threshold, .. } = counting.unwrap().monitoring.unwrap();
            heard.push(Told {
                phone: if policy.supi == supi(1) { 1 } else { 2 },
                session: policy.session.get(),
                is_slow: is_slow(decision),
                is_stopped,
                key,
                threshold,
            });
            assert_eq!(self.answer(SMF, notice.id, Ok(())), []);
        }
        (heard, log.reported)
    }

    /// The SMF reports so many octets under a key. Returns the answer, and what all heard.
    fn report(
        &mut self,
        policy: SmPolicyRef,
        key: u32,
        octets: u64,
    ) -> (Result<Counting, Error>, Vec<Told>, Vec<Event>) {
        let id = self.next();
        self.report_as(id, policy, key, octets)
    }

    fn report_as(
        &mut self,
        id: RequestId,
        policy: SmPolicyRef,
        key: u32,
        octets: u64,
    ) -> (Result<Counting, Error>, Vec<Told>, Vec<Event>) {
        let operation = UpdateSmPolicy {
            policy,
            used: vec![used(key, octets)],
            failed: None,
        };
        let mut log = self.send(
            SMF,
            npcf::Message::UpdateSmPolicy(Request { id, operation }),
        );
        let answer = log.sent.pop();
        let Some((SMF, npcf::Message::UpdateSmPolicyResponse(response))) = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(response.id, id);
        let (told, reported) = self.heard(log);
        let result = response.result.map(|counting| Counting {
            monitoring: without_number(counting.monitoring),
        });
        (result, told, reported)
    }

    /// The session ends, after so many octets more.
    fn end(
        &mut self,
        policy: SmPolicyRef,
        key: u32,
        octets: u64,
    ) -> (Result<(), Error>, Vec<Told>, Vec<Event>) {
        let id = self.next();
        let operation = DeleteSmPolicy {
            policy,
            used: vec![used(key, octets)],
        };
        let mut log = self.send(
            SMF,
            npcf::Message::DeleteSmPolicy(Request { id, operation }),
        );
        let answer = log.sent.pop();
        let Some((SMF, npcf::Message::DeleteSmPolicyResponse(response))) = answer else {
            panic!("{answer:?}");
        };
        let (told, reported) = self.heard(log);
        (response.result, told, reported)
    }

    fn command(&mut self, command: Command) -> (Vec<Told>, Vec<Event>) {
        let log = self.send(OPERATOR, command);
        self.heard(log)
    }

    fn pass(&mut self, time: Duration) -> (Vec<Told>, Vec<Event>) {
        let log = self.wait(time);
        self.heard(log)
    }

    /// How many associations it counts for.
    fn reporting(&self) -> usize {
        let state = serde_json::to_value(self.0.node(PCF).unwrap()).unwrap();
        let account = &state["accounts"][supi(1).to_string()];
        let reporting = &account["reporting"];
        let of_object = reporting.as_object().map(serde_json::Map::len);
        of_object.unwrap_or_else(|| reporting.as_array().unwrap().len())
    }
}

/// Only the messages.
fn log_of(log: &Log) -> Log {
    Log {
        sent: log.sent.clone(),
        reported: vec![],
    }
}

/// Uneven, so that both directions count.
fn used(key: u32, octets: u64) -> Used {
    Used {
        key,
        uplink: octets / 3,
        downlink: octets - octets / 3,
    }
}

const USED_UP: fn() -> Event = || Event::DataUsedUp { supi: supi(1) };

/// TS 23.503 §6.2.1.7: the PCF subtracts what is reported, and decides anew when nothing is left.
#[test]
fn a_phone_that_used_up_its_data_is_stopped_or_slower() {
    for (then, after) in [(Then::Stop, stopped(5, 1)), (SLOWER, slow(5, 1))] {
        let mut network = Network::allowing(allowance(then));
        let (policy, _) = network.open(5);
        assert_eq!(policy.monitoring, monitoring(1, 1000).monitoring);
        assert_eq!((policy.decision, policy.is_stopped), (subscribed(), false));
        let policy = policy.reference;

        let answer = network.report(policy, 1, 999);
        assert_eq!(answer, (Ok(monitoring(1, 1)), vec![], vec![]));
        let answer = network.report(policy, 1, 1400);
        let expected = (Ok(monitoring(1, 0)), vec![after], vec![USED_UP()]);
        assert_eq!(answer, expected);
        // It says so once.
        let answer = network.report(policy, 1, 50);
        assert_eq!(answer, (Ok(monitoring(1, 0)), vec![], vec![]));

        // So it is for the next session.
        let (next, others) = network.open(6);
        assert_eq!(others, []);
        assert_eq!(is_slow(next.decision), after.is_slow);
        assert_eq!(next.is_stopped, after.is_stopped);
        assert_eq!(next.monitoring, monitoring(1, 0).monitoring);
    }
}

/// Nothing changes for a phone without an amount.
#[test]
fn other_phones_are_not_counted() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let policy = network.create(2, 5, 1);
    assert_eq!((policy.monitoring, policy.is_stopped), (None, false));
    for command in [
        Command::AddData {
            supi: supi(2),
            amount: 5,
        },
        Command::UseUpData {
            supi: supi(2),
            amount: None,
        },
        Command::RenewData { supi: supi(2) },
    ] {
        assert_eq!(network.command(command), (vec![], vec![]));
    }
    assert_eq!(network.delete(policy.reference), Ok(()));
}

/// The sessions of a phone share the amount, and none may use more than its part before all hear of it.
#[test]
fn sessions_share_what_is_left() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let (first, _) = network.open(5);
    let (second, others) = network.open(6);
    assert_eq!(second.monitoring, monitoring(1, 500).monitoring);
    assert_eq!(others, [counted(5, 1, 500)]);
    let (third, others) = network.open(7);
    assert_eq!(third.monitoring, monitoring(1, 334).monitoring);
    assert_eq!(others, [counted(5, 1, 334), counted(6, 1, 334)]);

    let answer = network.report(second.reference, 1, 400);
    let others = vec![counted(5, 1, 200), counted(7, 1, 200)];
    assert_eq!(answer, (Ok(monitoring(1, 200)), others, vec![]));
    // One leaves. The others hear of what is left with their next report, or because of what it used.
    assert_eq!(network.end(third.reference, 1, 0), (Ok(()), vec![], vec![]));
    let answer = network.report(first.reference, 1, 200);
    let others = vec![counted(6, 1, 200)];
    assert_eq!(answer, (Ok(monitoring(1, 200)), others, vec![]));
    let answer = network.end(second.reference, 1, 100);
    assert_eq!(answer, (Ok(()), vec![counted(5, 1, 300)], vec![]));
    let answer = network.report(first.reference, 1, 300);
    let expected = (Ok(monitoring(1, 0)), vec![stopped(5, 1)], vec![USED_UP()]);
    assert_eq!(answer, expected);
}

/// The last session can use up the rest when it ends, and then the others hear of it.
#[test]
fn the_end_of_a_session_can_use_up_the_data() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let (first, _) = network.open(5);
    let (second, _) = network.open(6);
    let answer = network.end(second.reference, 1, 1000);
    assert_eq!(answer, (Ok(()), vec![stopped(5, 1)], vec![USED_UP()]));
    assert_eq!(network.end(first.reference, 1, 7), (Ok(()), vec![], vec![]));
    assert_eq!((network.sessions(), network.reporting()), (0, 0));
    assert!(network.open(5).0.is_stopped);
}

/// An SMF says that a rule has no effect while it repeats a report whose number is lower.
#[test]
fn a_report_about_a_rule_does_not_hide_one_about_usage() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let policy = network.open(5).0.reference;
    let operation = UpdateSmPolicy {
        policy,
        used: Vec::new(),
        failed: Some(FailureCode::DnaiSteeringError),
    };
    let id = RequestId(2);
    let request = npcf::Message::UpdateSmPolicy(Request { id, operation });
    let log = network.send(SMF, request);
    let expected = Some(Monitoring {
        key: 1,
        threshold: 1000,
        number: 2,
    });
    let answer = Response {
        id,
        result: Ok(Counting {
            monitoring: expected,
        }),
    };
    let answer = npcf::Message::UpdateSmPolicyResponse(answer);
    assert_eq!((log.sent, log.reported), (vec![(SMF, answer)], vec![]));
    let used = network.report_as(RequestId(1), policy, 1, 300);
    assert_eq!(used, (Ok(monitoring(1, 700)), vec![], vec![]));
}

/// The SMF repeats a report if the answer is lost. A late copy of an older one counts just as little.
#[test]
fn a_repeated_report_counts_once() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let policy = network.open(5).0.reference;
    let first = network.report_as(RequestId(1), policy, 1, 300);
    assert_eq!(first, (Ok(monitoring(1, 700)), vec![], vec![]));
    for _ in 0..2 {
        assert_eq!(network.report_as(RequestId(1), policy, 1, 300), first);
    }
    let second = network.report_as(RequestId(2), policy, 1, 300);
    assert_eq!(second, (Ok(monitoring(1, 400)), vec![], vec![]));
    // The SMF asks for its session again, because it got no answer. That is the same one.
    let id = RequestId(network.1);
    let operation = CreateSmPolicy {
        notify: SmContextRef(id.0),
        ..network.question(1, 5)
    };
    let again = npcf::Message::CreateSmPolicy(Request { id, operation });
    assert_eq!(network.send(SMF, again).sent.len(), 1);
    // It says what counts now.
    assert_eq!(network.report_as(RequestId(1), policy, 1, 300), second);
    // The end can come twice too.
    let error = Error::PolicyAssociationNotFound;
    assert_eq!(network.end(policy, 1, 100), (Ok(()), vec![], vec![]));
    let refused = (Err(error), vec![], vec![Event::Refused(error)]);
    assert_eq!(network.end(policy, 1, 100), refused);
    let left = network.open(5).0.monitoring;
    assert_eq!(left, monitoring(1, 300).monitoring);
}

/// The phone opened its session anew before the SMF could say what the one before used.
#[test]
fn a_session_that_was_replaced_still_counts() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let before = network.open(5).0.reference;
    network
        .0
        .run_until(Time::from_nanos(1), &mut Log::default());
    let (now, others) = network.open(5);
    assert_ne!(now.reference, before);
    assert_eq!(others, []);
    assert_eq!((network.sessions(), network.reporting()), (1, 2));

    let answer = network.report(before, 1, 300);
    let others = vec![counted(5, 1, 700)];
    assert_eq!(answer, (Ok(monitoring(1, 700)), others, vec![]));
    let answer = network.end(before, 1, 700);
    assert_eq!(answer, (Ok(()), vec![stopped(5, 1)], vec![USED_UP()]));
    // It ended the old session, not the new one.
    assert_eq!((network.sessions(), network.reporting()), (1, 1));
}

/// An SMF that gives up never says that a session ended. That must not add up.
#[test]
fn few_ended_sessions_are_known() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let stays = network.open(1).0.reference;
    for _ in 1..50 {
        network.open(5);
    }
    assert_eq!((network.sessions(), network.reporting()), (2, 18));
    // The oldest is still open, so it still counts.
    assert_eq!(network.report(stays, 1, 1000).2, [USED_UP()]);
}

/// TS 29.512 §4.2.2.16: nothing of an SMF that restarted can report any more.
#[test]
fn a_restarted_smf_reports_nothing_of_before() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let before = network.open(5).0.reference;
    let operation = CreateSmPolicy {
        recovery_time: RecoveryTime(HOUR),
        ..network.question(1, 6)
    };
    let request = Request {
        id: RequestId(1),
        operation,
    };
    let log = network.send(SMF, npcf::Message::CreateSmPolicy(request));
    assert_eq!(log.reported, [Event::PeerRestarted(SMF)]);
    assert_eq!(network.reporting(), 1);
    let error = Error::PolicyAssociationNotFound;
    assert_eq!(network.report(before, 1, 300).0, Err(error));
}

/// More data after the end undoes it, and counts under a new key, so that what was used before does not
/// count for it.
#[test]
fn added_data_undoes_the_end() {
    let mut network = Network::allowing(allowance(SLOWER));
    let policy = network.open(5).0.reference;
    let add = |amount| Command::AddData {
        supi: supi(1),
        amount,
    };
    let added = |amount, left| Event::DataAdded {
        supi: supi(1),
        amount,
        left,
    };
    // Before the end, the next report tells.
    assert_eq!(network.command(add(500)), (vec![], vec![added(500, 1500)]));
    let answer = network.report(policy, 1, 1000);
    assert_eq!(answer, (Ok(monitoring(1, 500)), vec![], vec![]));
    assert_eq!(network.report(policy, 1, 600).2, [USED_UP()]);
    assert_eq!(network.command(add(0)), (vec![], vec![added(0, 0)]));
    let told = network.command(add(200));
    assert_eq!(told, (vec![counted(5, 2, 200)], vec![added(200, 200)]));
    let answer = network.report(policy, 1, 5000);
    assert_eq!(answer, (Ok(monitoring(2, 200)), vec![], vec![]));
    let answer = network.report(policy, 2, 200);
    let expected = (Ok(monitoring(2, 0)), vec![slow(5, 2)], vec![USED_UP()]);
    assert_eq!(answer, expected);
}

/// A step can take data away, so that a short run can show the end.
#[test]
fn data_can_be_used_up_by_a_step() {
    let mut network = Network::allowing(allowance(Then::Stop));
    network.open(5);
    let take = |amount| Command::UseUpData {
        supi: supi(1),
        amount,
    };
    let taken = |amount, left| Event::DataTaken {
        supi: supi(1),
        amount,
        left,
    };
    let told = network.command(take(Some(300)));
    assert_eq!(told, (vec![counted(5, 1, 700)], vec![taken(300, 700)]));
    assert_eq!(
        network.command(take(Some(0))),
        (vec![], vec![taken(0, 700)])
    );
    let told = network.command(take(None));
    assert_eq!(told, (vec![stopped(5, 1)], vec![taken(700, 0), USED_UP()]));
    assert_eq!(network.command(take(Some(9))), (vec![], vec![taken(0, 0)]));
}

/// A new period begins with the full amount, also without an open session, and at the same times
/// whatever a step did.
#[test]
fn a_new_period_begins() {
    let began = || Event::PeriodBegan {
        supi: supi(1),
        included: 1000,
    };
    for (first, until_first) in [(None, HOUR * 3), (Some(HOUR), HOUR)] {
        let mut network = Network::allowing(Allowance {
            used_before: 400,
            renews_every: Some(HOUR * 3),
            first_renewal: first,
            ..allowance(Then::Stop)
        });
        let (policy, _) = network.open(5);
        assert_eq!(policy.monitoring, monitoring(1, 600).monitoring);
        network.report(policy.reference, 1, 600).0.unwrap();
        let almost = until_first.saturating_sub(NANO);
        assert_eq!(network.pass(almost), (vec![], vec![]));
        let renewed = network.pass(NANO);
        assert_eq!(renewed, (vec![counted(5, 2, 1000)], vec![began()]));
        // What was not used does not stay, and what was used before does not count.
        assert_eq!(network.report(policy.reference, 1, 77).1, []);
        network.pass(HOUR);
        let renewed = network.command(Command::RenewData { supi: supi(1) });
        assert_eq!(renewed, (vec![counted(5, 3, 1000)], vec![began()]));
        assert_eq!(network.end(policy.reference, 3, 500).0, Ok(()));
        assert_eq!(network.pass(HOUR * 2), (vec![], vec![began()]));
        assert_eq!(network.pass(HOUR * 6), (vec![], vec![began(); 2]));
        let (next, _) = network.open(5);
        assert_eq!(next.monitoring, monitoring(6, 1000).monitoring);
    }
}

/// Without a time after which the next one follows, there is only one.
#[test]
fn a_period_can_begin_once() {
    for renews_every in [None, Some(Duration::ZERO)] {
        let mut network = Network::allowing(Allowance {
            first_renewal: Some(HOUR),
            renews_every,
            ..allowance(Then::Stop)
        });
        assert_eq!(network.pass(HOUR).1.len(), 1);
        assert_eq!(network.pass(HOUR * 1000).1.len(), 0);
    }
}

/// A contract can include nothing, or all of it can be gone at the start.
#[test]
fn a_phone_can_start_without_data() {
    let renewing = Allowance {
        renews_every: Some(HOUR),
        ..allowance(Then::Stop)
    };
    let nothing = Allowance {
        included: 0,
        ..renewing
    };
    let gone = Allowance {
        used_before: 1000,
        ..renewing
    };
    for (allowance, is_stopped) in [(nothing, true), (gone, false)] {
        let mut network = Network::with(Pcf::with_allowances([(supi(1), allowance)]));
        assert_eq!(network.wait(Duration::ZERO).reported, [USED_UP()]);
        let (policy, _) = network.open(5);
        assert!(policy.is_stopped);
        let (told, reported) = network.pass(HOUR);
        assert_eq!(told[0].is_stopped, is_stopped);
        assert_eq!(reported.len(), if is_stopped { 2 } else { 1 });
    }
}

/// ADR 23: a policy counts before the slower rate, each value alone, but does not undo a stop.
#[test]
fn a_policy_counts_before_the_slower_rate() {
    let faster = Change {
        uplink: BitRate::new(7000),
        ..Change::default()
    };
    let mut network = Network::allowing(allowance(SLOWER));
    let policy = network.open(5).0.reference;
    network.change(1, faster);
    let id = network.next();
    let operation = UpdateSmPolicy {
        policy,
        used: vec![used(1, 1000)],
        failed: None,
    };
    let request = Request { id, operation };
    let mut log = network.send(SMF, npcf::Message::UpdateSmPolicy(request));
    log.sent.pop();
    assert_eq!(told(log)[0].1.operation.decision, rule(7000, 2000, 9));
    // One that says nothing else than the slower rate does not concern the phone.
    assert_eq!(network.revert(1).len(), 1);
    assert_eq!(network.change(1, SLOW).len(), 0);

    let mut network = Network::allowing(allowance(Then::Stop));
    let policy = network.open(5).0.reference;
    network.report(policy, 1, 1000).0.unwrap();
    let told = network.change(1, faster);
    assert!(told[0].1.operation.is_stopped);
}

/// The rate of the whole phone follows too, if the AMF asks about it.
#[test]
fn the_whole_phone_gets_slower() {
    let mut network = Network::allowing(allowance(SLOWER));
    let ask = |network: &mut Network, ambr| {
        let about = (1, ambr);
        let id = network.next();
        let answer = super::phones::ask_with(network, id, 0, OTHER_SMF, about, id.0);
        answer.0.unwrap().ue_ambr
    };
    let slower = Ambr {
        downlink: BitRate::new(3000).unwrap(),
        ..subscribed().ambr
    };
    let limits = |log: Log| {
        let limits = log
            .sent
            .into_iter()
            .filter_map(|(to, message)| match message {
                npcf::Message::UpdateAmPolicy(request) => Some((to, request.operation.ue_ambr)),
                _ => None,
            });
        limits.collect::<Vec<_>>()
    };
    let take = Command::UseUpData {
        supi: supi(1),
        amount: None,
    };
    let subscribed = Some(subscribed().ambr);
    assert_eq!(ask(&mut network, subscribed), subscribed);
    let log = network.send(OPERATOR, take.clone());
    assert_eq!(limits(log), [(OTHER_SMF, Some(slower))]);
    assert_eq!(ask(&mut network, subscribed), Some(slower));
    // The limit for all phones counts before it.
    let limit = Limit {
        uplink: None,
        downlink: BitRate::new(4000),
    };
    let log = network.send(OPERATOR, Command::LimitPhones(limit));
    let between = Ambr {
        downlink: BitRate::new(4000).unwrap(),
        ..slower
    };
    assert_eq!(limits(log), [(OTHER_SMF, Some(between))]);
    let log = network.send(OPERATOR, Command::EndLimit);
    assert_eq!(limits(log), [(OTHER_SMF, Some(slower))]);
    // One that says the same changes nothing.
    for command in [Command::LimitPhones(LIMIT), Command::EndLimit] {
        assert_eq!(limits(network.send(OPERATOR, command)), []);
    }
    let log = network.send(OPERATOR, Command::RenewData { supi: supi(1) });
    assert_eq!(limits(log), [(OTHER_SMF, subscribed)]);
    let log = network.send(OPERATOR, Command::RenewData { supi: supi(1) });
    assert_eq!(limits(log), []);
    // Without a limit there is nothing to decide.
    assert_eq!(ask(&mut network, None), None);
    assert_eq!(limits(network.send(OPERATOR, take.clone())), []);

    // Only the sessions get slower.
    let mut network = Network::allowing(allowance(Then::SlowDown {
        session: SLOW,
        phone: Limit::default(),
    }));
    ask(&mut network, subscribed);
    assert_eq!(limits(network.send(OPERATOR, take)), []);
}

/// The amount is on a disk. Periods that began meanwhile are made up for as one, and the next keeps its
/// time.
#[test]
fn a_restart_keeps_the_amount_and_the_periods() {
    let mut network = Network::allowing(Allowance {
        renews_every: Some(HOUR),
        ..allowance(Then::Stop)
    });
    let policy = network.open(5).0.reference;
    network.report(policy, 1, 600).0.unwrap();
    let (mut network, log) = network.restarted_after(HOUR / 2);
    assert_eq!(log.reported, []);
    let answer = network.report(policy, 1, 100);
    assert_eq!(answer, (Ok(monitoring(1, 300)), vec![], vec![]));
    let (mut network, log) = network.restarted_after(HOUR * 2);
    let (told, reported) = network.heard(log);
    assert_eq!(told, [counted(5, 2, 1000)]);
    assert_eq!(reported.len(), 1);
    assert_eq!(network.pass((HOUR / 2).saturating_sub(NANO)).1, []);
    assert_eq!(network.pass(NANO).1.len(), 1);

    // The end is reported once.
    network.report(policy, 3, 1000).0.unwrap();
    assert_eq!(network.restarted_after(NANO).1.reported, []);
}

/// A lost notice says what counts when it is repeated.
#[test]
fn a_repeated_notice_says_what_is_left_by_then() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let first = network.open(5).0.reference;
    let operation = network.question(1, 6);
    let id = network.next();
    let request = Request { id, operation };
    network.send(SMF, npcf::Message::CreateSmPolicy(request));
    network.report(first, 1, 200).0.unwrap();
    let (told, _) = network.pass(Duration::from_secs(2));
    assert_eq!(told, [counted(5, 1, 400)]);
}

/// Its periods count from the moment at which it is added.
#[test]
fn a_new_phone_can_be_added() {
    let mut network = Network::allowing(allowance(Then::Stop));
    network.pass(HOUR);
    let add = |phone, included| Command::AddAllowance {
        supi: supi(phone),
        allowance: Allowance {
            included,
            renews_every: Some(HOUR),
            ..allowance(Then::Stop)
        },
    };
    assert_eq!(network.command(add(2, 500)), (vec![], vec![]));
    let question = network.question(2, 5);
    let id = network.next();
    let request = Request {
        id,
        operation: question,
    };
    let answer = network.send(SMF, npcf::Message::CreateSmPolicy(request));
    let Some((_, npcf::Message::CreateSmPolicyResponse(answer))) = answer.sent.first() else {
        panic!("{:?}", answer.sent);
    };
    let policy = answer.result.as_ref().unwrap();
    assert_eq!(
        without_number(policy.monitoring),
        monitoring(1, 500).monitoring
    );
    assert_eq!(network.pass(HOUR.saturating_sub(NANO)).1, []);
    let began = Event::PeriodBegan {
        supi: supi(2),
        included: 500,
    };
    assert_eq!(network.pass(NANO).1, [began]);

    // Who has a contract already keeps it.
    network.command(add(1, 7));
    let (policy, _) = network.open(5);
    assert_eq!(policy.monitoring, monitoring(1, 1000).monitoring);

    let (told, reported) = network.command(add(3, 0));
    assert_eq!(told, []);
    assert_eq!(reported, [Event::DataUsedUp { supi: supi(3) }]);
}

/// A notice and the answer to a report can cross, so the SMF has to see which one the PCF decided later. Each copy
/// says what counts by then.
#[test]
fn the_latest_decision_has_the_highest_number() {
    let mut network = Network::allowing(allowance(Then::Stop));
    let numbers = |log: &Log| -> Vec<(u64, u64)> {
        let sent = log.sent.iter().map(|(_, message)| match message {
            npcf::Message::CreateSmPolicyResponse(response) => {
                response.result.as_ref().unwrap().monitoring
            }
            npcf::Message::UpdateNotify(notice) => notice.operation.counting.unwrap().monitoring,
            npcf::Message::UpdateSmPolicyResponse(response) => response.result.unwrap().monitoring,
            other => panic!("{other:?}"),
        });
        let sent = sent.map(Option::unwrap);
        sent.map(|it| (it.threshold, it.number)).collect()
    };
    let operation = network.question(1, 5);
    let question = npcf::Message::CreateSmPolicy(Request {
        id: RequestId(50),
        operation,
    });
    let log = network.send(SMF, question);
    let npcf::Message::CreateSmPolicyResponse(answer) = &log.sent[0].1 else {
        panic!("{:?}", log.sent);
    };
    let policy = answer.result.as_ref().unwrap().reference;
    let mut decided = numbers(&log);
    let change = Command::Change {
        slice: slice(1),
        change: SLOW,
    };
    decided.extend(numbers(&network.send(OPERATOR, change)));
    let operation = UpdateSmPolicy {
        policy,
        used: vec![used(1, 400)],
        failed: None,
    };
    let report = npcf::Message::UpdateSmPolicy(Request {
        id: RequestId(51),
        operation,
    });
    decided.extend(numbers(&network.send(SMF, report.clone())));
    decided.extend(numbers(&network.wait(Duration::from_secs(2))));
    decided.extend(numbers(&network.send(SMF, report)));
    let expected = [(1000, 1), (1000, 2), (600, 3), (600, 4), (600, 5)];
    assert_eq!(decided, expected);
}
