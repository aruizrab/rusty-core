use rusty_core_codec::{
    pfcp::{
        QerId, ReportType, Seid, SessionReportRequest, Timestamp, UrrId, UsageInformation,
        UsageReport, UsageReportTrigger, Volume, VolumeMeasurement,
    },
    sbi::npcf::{
        self, Counting, CreateSmPolicy, DeleteSmPolicy, Monitoring, SmPolicy, SmPolicyRef,
        UpdateNotify, UpdateSmPolicy, Used,
    },
    traffic::{Amount, Example},
};

use super::{
    policy::{PCF, rule},
    *,
};

type Report = Request<UpdateSmPolicy>;

const fn used(uplink: u64, downlink: u64) -> Used {
    Used {
        key: 1,
        uplink,
        downlink,
    }
}

/// Reports each time that so much was used, always under the same key.
fn until(threshold: Option<u64>) -> Counting {
    let monitoring = threshold.map(|threshold| decision(0, 1, threshold));
    Counting { monitoring }
}

/// With the number 0, it is later than all before. [`Core::numbered`] sees to that.
const fn decision(number: u64, key: u32, threshold: u64) -> Monitoring {
    Monitoring {
        key,
        threshold,
        number,
    }
}

fn policy() -> SmPolicyRef {
    SmPolicyRef {
        supi: supi(1),
        session: number(),
        number: 5,
    }
}

fn data_used(uplink: u64, downlink: u64) -> Event {
    Event::DataUsed {
        supi: supi(1),
        session: number(),
        uplink,
        downlink,
    }
}

/// An echo in an IP packet of so many octets.
fn echo(length: usize, source: Ipv4Addr, destination: Ipv4Addr) -> Vec<u8> {
    let echo = Echo {
        kind: EchoKind::Request,
        source,
        destination,
        identifier: 1,
        sequence: 1,
        data: &vec![0; length - 28],
    };
    echo.encode().unwrap()
}

const NOW: Timestamp = Timestamp::from_unix(1_800_000_000);

const SERVER: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 1);

impl Core {
    /// The PCF decides about a session that the UDM allows.
    fn asked_about(&mut self) -> Request<CreateSmPolicy> {
        self.create(1);
        self.answer_question(Ok(subscription()));
        let (_, sent) = self.sent_one();
        let Message::Npcf(npcf::Message::CreateSmPolicy(request)) = sent else {
            panic!("{sent:?}");
        };
        request
    }

    fn decide_to_count(&mut self, request: &Request<CreateSmPolicy>, threshold: Option<u64>) {
        let decided = SmPolicy {
            reference: policy(),
            decision: rule(100, 9),
            is_stopped: false,
            monitoring: self.numbered(until(threshold)).monitoring,
            flows: vec![],
        };
        let answer = npcf::Message::CreateSmPolicyResponse(request.respond(Ok(decided)));
        self.network.arrive_at_smf(PCF, answer);
    }

    fn numbered(&mut self, counting: Counting) -> Counting {
        let number = self.next().0;
        let monitoring = counting.monitoring.map(|decided| Monitoring {
            number: if decided.number == 0 {
                number
            } else {
                decided.number
            },
            ..decided
        });
        Counting { monitoring }
    }

    /// The phone hears of its session, and the gNB sets it up.
    fn finish_opening(&mut self) -> SmContextRef {
        let mut sent = self.sent().into_iter().map(|(_, message)| message);
        let Some(Message::Nsmf(nsmf::Message::CreateSmContextResponse(created))) = sent.next()
        else {
            panic!("not created");
        };
        let context = created.result.unwrap().context;
        let transfer = transfer_in(sent.next().unwrap());
        self.answer_transfer(&transfer, Ok(Transferred::Initiated));
        self.gnb_says(context, gnb_is_ready()).0.unwrap();
        self.reported();
        context
    }

    /// The first phone has a session, and the PCF wants to know when it used so much.
    fn counted(threshold: Option<u64>) -> (Self, SmContextRef) {
        let mut core = Self::with(smf::Config {
            pcf: Some(PCF),
            ..config()
        });
        let request = core.asked_about();
        core.decide_to_count(&request, threshold);
        let context = core.finish_opening();
        (core, context)
    }

    /// The same, but a notice changes the threshold while the UPF still creates the session.
    fn noted_at_creation(first: Option<u64>, then: u64) -> (Self, SmContextRef) {
        let mut core = Self::with(smf::Config {
            pcf: Some(PCF),
            ..config()
        });
        let request = core.asked_about();
        core.network.fate = Box::new(|_, octets| {
            let is_slow = octets[1] == common::ESTABLISHMENT;
            vec![if is_slow { SECONDS } else { Duration::ZERO }]
        });
        core.decide_to_count(&request, first);
        core.count_from_now(request.operation.notify, Some(until(Some(then))));
        core.network.run(SECONDS);
        core.network
            .outbox
            .retain(|(_, sent)| !matches!(sent, Message::Npcf(_)));
        let context = core.finish_opening();
        (core, context)
    }

    /// A packet of this size for the phone, which may stand for many.
    fn downlink(&mut self, length: usize, stands_for: Option<Amount>) {
        self.downlink_to(FIRST, length, stands_for);
    }

    fn downlink_to(&mut self, phone: Ipv4Addr, length: usize, stands_for: Option<Amount>) {
        let packet = IpPacket {
            octets: echo(length, SERVER, phone),
            stands_for: stands_for.map(Example::from),
            departure: None,
        };
        (self.network).arrive_at_upf(INTERNET, upf::Message::N6(packet));
    }

    /// The phone sends a packet of this size.
    fn uplink(&mut self, length: usize) {
        let Some(LocalTunnel::Given(tunnel)) = self.rules().pdrs[&PdrId(1)].detection.tunnel else {
            panic!("no tunnel");
        };
        let octets = gtpu::Packet {
            teid: tunnel.teid,
            sequence: None,
            container: Some(gtpu::PduSessionContainer::Uplink(gtpu::Uplink::new(
                Qfi::new(1).unwrap(),
            ))),
            message: gtpu::Message::Data(&echo(length, FIRST, SERVER)),
        };
        let datagram = TunnelDatagram::new(octets.encode().unwrap());
        (self.network).arrive_at_upf(common::GNB, upf::Message::N3(datagram));
    }

    /// What the SMF told the PCF, and nobody else anything.
    fn reports(&mut self) -> Vec<Report> {
        let sent = self.sent().into_iter();
        sent.filter_map(|sent| match sent {
            (PCF, Message::Npcf(npcf::Message::UpdateSmPolicy(report))) => {
                assert_eq!(report.operation.policy, policy());
                Some(report)
            }
            // Nobody answers that in these tests.
            (_, Message::Nudm(nudm::Message::RegisterSmf(_))) => None,
            other => panic!("{other:?}"),
        })
        .collect()
    }

    #[track_caller]
    fn report(&mut self, expected: Used) -> Report {
        let reports = self.reports();
        let [report] = &reports[..] else {
            panic!("{reports:?}");
        };
        assert_eq!(report.operation.used, [expected]);
        report.clone()
    }

    /// The same, and the PCF wants to hear after another 1000 octets.
    #[track_caller]
    fn answered_report(&mut self, expected: Used) {
        let report = self.report(expected);
        self.answer(&report, Ok(Some(1000)));
    }

    fn answer(&mut self, report: &Report, result: Result<Option<u64>, npcf::Error>) {
        let result = result.map(|threshold| self.numbered(until(threshold)));
        let answer = npcf::Message::UpdateSmPolicyResponse(report.respond(result));
        self.network.arrive_at_smf(PCF, answer);
        self.network.run(Duration::ZERO);
    }

    /// The PCF changes its mind by itself.
    fn count_from_now(&mut self, context: SmContextRef, counting: Option<Counting>) {
        self.decide_from_now(context, false, counting);
    }

    fn decide_from_now(
        &mut self,
        context: SmContextRef,
        is_stopped: bool,
        counting: Option<Counting>,
    ) {
        let operation = UpdateNotify {
            policy: policy(),
            context,
            decision: rule(100, 9),
            is_stopped,
            counting: counting.map(|counting| self.numbered(counting)),
            flows: vec![],
        };
        let id = self.next();
        let request = npcf::Message::UpdateNotify(Request { id, operation });
        self.network.arrive_at_smf(PCF, request);
    }

    /// The last notice arrives once more.
    fn count_again(&mut self, context: SmContextRef, counting: Counting) {
        self.last -= 2;
        self.count_from_now(context, Some(counting));
    }

    /// The SMF took that over, and told others nothing.
    #[track_caller]
    fn noted(&mut self) {
        let (_, sent) = self.sent_one();
        assert!(matches!(
            sent,
            Message::Npcf(npcf::Message::UpdateNotifyResponse(Response {
                result: Ok(()),
                ..
            }))
        ));
    }

    /// How the SMF tells the PCF that the session is over. Empty if it did not yet.
    fn deleted_policy(&mut self) -> Vec<Option<Used>> {
        let deleted = self.sent().into_iter().filter_map(|(_, sent)| match sent {
            Message::Npcf(npcf::Message::DeleteSmPolicy(Request { operation, .. })) => {
                let DeleteSmPolicy { policy, used } = operation;
                assert_eq!(policy, self::policy());
                assert!(used.len() < 2, "{used:?}");
                Some(used.first().copied())
            }
            Message::Npcf(other) => panic!("{other:?}"),
            _ => None,
        });
        deleted.collect()
    }

    /// The UPF says that this rule of a session measured 3 octets up and 4 down.
    fn upf_reports(&mut self, session: Seid, rule: UrrId) {
        let volume = VolumeMeasurement {
            octets: Volume {
                total: Some(7),
                uplink: Some(3),
                downlink: Some(4),
            },
            ..VolumeMeasurement::default()
        };
        let usage = UsageReport {
            id: rule,
            sequence: 0,
            trigger: UsageReportTrigger::VOLTH,
            start: Some(NOW),
            end: Some(NOW),
            volume: Some(volume),
            duration: None,
            first_packet: None,
            last_packet: None,
            information: UsageInformation::default(),
            query: None,
        };
        let request = SessionReportRequest {
            overload: None,
            kind: ReportType::USAR,
            downlink_data: None,
            usage: vec![usage],
            error_indication: None,
            more_reports: None,
        };
        let header = pfcp::Header {
            sequence: 1_000_000 + rule.0,
            session: Some(session),
            priority: None,
        };
        let body = request.into();
        let message = pfcp::Message { header, body };
        let datagram = Datagram(message.encode().unwrap());
        self.network.arrive_at_smf(UPF, datagram);
    }

    /// Whether the UPF counts.
    fn is_measured(&self) -> bool {
        let pdrs = &self.rules().pdrs;
        let named = [1, 2].map(|id| pdrs[&PdrId(id)].urrs.contains(&UrrId(1)));
        assert_eq!(named[0], named[1]);
        named[0]
    }

    /// What the SMF keeps for counting.
    fn kept(&self) -> usize {
        let state = serde_json::to_value(&self.network.smf).unwrap();
        let counting = state["data_sessions"]["counting"].as_object().unwrap();
        let sizes = counting.values().map(|part| {
            let object = part.as_object().map(serde_json::Map::len);
            object.or_else(|| part.as_array().map(Vec::len)).unwrap()
        });
        sizes.sum()
    }
}

/// TS 29.512 §4.2.4.10: a report for each time that the threshold is reached, in both directions
/// together, with what was used since the last one.
#[test]
fn the_pcf_hears_each_time_that_so_much_was_used() {
    let (mut core, _) = Core::counted(Some(1000));
    core.uplink(400);
    core.downlink(500, None);
    assert_eq!(core.reports(), []);
    core.uplink(100);
    let report = core.report(used(500, 500));
    assert!(core.network.settle().0.contains(&data_used(500, 500)));

    // It goes on before the PCF answers, and also if it wants the same.
    core.downlink(600, None);
    core.answer(&report, Ok(Some(1000)));
    core.downlink(600, None);
    let report = core.report(used(0, 1200));

    // Another threshold.
    core.answer(&report, Ok(Some(100)));
    core.downlink(99, None);
    assert_eq!(core.reports(), []);
    core.downlink(50, None);
    core.report(used(0, 149));
}

/// A message can stand for many packets.
#[test]
fn examples_count_for_all_that_they_stand_for() {
    let (mut core, _) = Core::counted(Some(1_000_000));
    let many = |octets| {
        let packets = 1000;
        Some(Amount { packets, octets })
    };
    core.downlink(100, many(999_999));
    assert_eq!(core.reports(), []);
    core.downlink(100, many(5_000_000));
    core.report(used(0, 5_999_999));
}

/// The UPF had restarted, so the session waits for it. The PCF may change its mind meanwhile.
#[test]
fn a_session_that_had_to_wait_for_the_upf_is_counted() {
    for (newer, almost) in [(None, 500), (Some(600), 100)] {
        let mut core = Core::with(smf::Config {
            pcf: Some(PCF),
            ..config()
        });
        let request = core.asked_about();
        core.network.restart_upf(Duration::from_secs(1));
        core.decide_to_count(&request, Some(1000));
        core.network.run(Duration::ZERO);
        let opened = core.sent();
        let [(_, Message::Nsmf(nsmf::Message::CreateSmContextResponse(created)))] = &opened[..]
        else {
            panic!("{opened:?}");
        };
        let context = created.result.as_ref().unwrap().context;
        if newer.is_some() {
            core.count_from_now(context, Some(until(newer)));
            core.noted();
        }
        core.network.run(Duration::from_secs(5));
        let transfer = core.transfer();
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        core.gnb_says(context, gnb_is_ready()).0.unwrap();

        assert!(core.is_measured(), "{newer:?}");
        let threshold = newer.unwrap_or(1000);
        // The first try had the first address.
        core.downlink_to(SECOND, 499, None);
        core.downlink_to(SECOND, almost, None);
        assert_eq!(core.reports(), []);
        core.downlink_to(SECOND, 40, None);
        core.answered_report(used(0, threshold + 39));
        core.downlink_to(SECOND, 44, None);
        core.release(context);
        assert_eq!(core.deleted_policy(), [Some(used(0, 44))]);
        assert_eq!(core.kept(), 0);
    }
}

/// Without a wish of the PCF, nothing is counted and nothing kept.
#[test]
fn a_session_without_a_threshold_costs_nothing() {
    let (mut core, context) = Core::counted(None);
    assert!(!core.is_measured());
    assert_eq!(core.kept(), 0);
    core.downlink(1000, None);
    assert_eq!(core.sent(), []);
    // The PCF hears of the end at once, before the UPF answers.
    core.network.fate = common::lose_first(common::DELETION, 1);
    core.release(context);
    assert_eq!(core.deleted_policy(), [None]);
}

/// TS 29.512 §4.2.5.3: the rest comes with the end of the session.
#[test]
fn the_rest_comes_with_the_end() {
    let (mut core, context) = Core::counted(Some(1000));
    core.uplink(300);
    core.downlink(1000, None);
    core.answered_report(used(300, 1000));
    core.uplink(200);
    core.downlink(44, None);
    // The UPF gets the first request, but its answer is lost.
    let mut losses = 1;
    core.network.fate = Box::new(move |from, octets| {
        if from == UPF && octets[1] == common::DELETION + 1 && losses > 0 {
            losses -= 1;
            return Vec::new();
        }
        deliver(from, octets)
    });
    core.release(context);
    assert_eq!(core.deleted_policy(), []);
    core.network.run(SECONDS * 5);
    assert_eq!(core.deleted_policy(), [Some(used(200, 44))]);
    assert!(core.network.settle().0.contains(&data_used(200, 44)));
    assert_eq!(core.kept(), 0);
}

/// The UPF is done long before the phone and the gNB are. All comes with the end.
#[test]
fn an_ordinary_release_tells_the_rest_at_the_end() {
    for by_phone in [true, false] {
        let (mut core, context) = Core::counted(Some(1000));
        core.uplink(200);
        core.downlink(44, None);
        let transaction = by_phone.then_some(CLOSING).flatten();
        if by_phone {
            let (_, sent) = core.phone_says(context, CLOSING, ReleaseRequest { cause: None });
            assert_eq!(sent, []);
        } else {
            core.command(SmCause::RegularDeactivation);
            core.transfer();
        }
        core.network.run(SECONDS);
        assert_eq!(core.sent(), []);
        assert!(core.network.settle().0.contains(&data_used(200, 44)));
        // The PCF does not change that any more.
        core.count_from_now(context, Some(until(None)));
        core.noted();

        core.update_from(AMF, context, None, Some(gnb_released()));
        assert_eq!(core.deleted_policy(), []);
        let complete = message(transaction, ReleaseComplete { cause: None });
        core.update_from(AMF, context, Some(complete), None);
        assert_eq!(core.deleted_policy(), [Some(used(200, 44))]);
        assert_eq!(core.kept(), 0);
    }
}

/// TS 29.244 §5.2.2.3.1: a report gets lost, and the UPF sends it again after the session is gone.
#[test]
fn waits_for_a_report_that_was_lost() {
    let (mut core, context) = Core::counted(Some(1000));
    core.network.fate = common::lose_first(56, 1);
    core.uplink(1500);
    core.downlink(70, None);
    core.release(context);
    core.network.run(Duration::from_millis(100));
    assert_eq!(core.deleted_policy(), []);
    assert_eq!(core.network.sessions_of_upf(), []);
    core.network.run(SECONDS);
    assert_eq!(core.deleted_policy(), [Some(used(1500, 70))]);
    assert_eq!(core.network.sessions_of_smf(), []);
    assert_eq!(core.kept(), 0);

    // Without the association no report comes any more. A heartbeat soon shows that it is gone.
    let (mut core, context) = Core::counted(Some(1000));
    core.network.run(SECONDS * 55);
    core.network.fate = common::lose_first(56, 100);
    core.uplink(1500);
    core.release(context);
    core.network.run(SECONDS);
    core.network.restart_upf(SECONDS);
    core.network.run(SECONDS * 300);
    assert_eq!(core.deleted_policy(), [None]);
    assert_eq!(core.kept(), 0);
    let (events, _) = core.network.settle();
    let is_deleted = |event: &Event| matches!(event, Event::SessionDeleted(_));
    assert!(!events.iter().any(is_deleted), "{events:?}");
}

/// The UPF numbers its reports, so the SMF knows when it has the last one. The next session of the phone
/// may be waiting for that.
#[test]
fn does_not_wait_when_all_reports_have_come() {
    let slow = Duration::from_millis(10);
    for (up, down, first) in [(1500, 1200, 4), (1500, 0, 4), (0, 1200, 4), (1500, 1200, 1)] {
        let (mut core, context) = Core::counted(Some(1000));
        // The UPF deletes the session before it gets the answers to its reports. One may come after that.
        let mut is_first = true;
        core.network.fate = Box::new(move |_, octets| {
            let is_late = octets[1] == 56 && std::mem::replace(&mut is_first, false);
            vec![if is_late { slow * first } else { slow }]
        });
        if up > 0 {
            core.uplink(up);
        }
        if down > 0 {
            core.downlink(down, None);
        }
        core.release(context);
        core.network
            .run(Duration::from_millis(u64::from(first).max(2) * 10 - 1));
        assert_eq!(core.deleted_policy(), []);
        core.network.run(slow);
        let total = used(up as u64, down as u64);
        assert_eq!(core.deleted_policy(), [Some(total)]);
        assert_eq!(core.network.sessions_of_smf(), []);
        assert_eq!(core.kept(), 0);
        core.network.run(SECONDS * 20);
        assert_eq!(core.deleted_policy(), []);
    }
}

/// The same for a session that is only counted since a notice, which can come before the UPF has it.
#[test]
fn does_not_wait_when_counting_began_later() {
    let threshold = Some(until(Some(1000)));
    let later = || {
        let (mut core, context) = Core::counted(None);
        core.count_from_now(context, threshold);
        core.noted();
        (core, context)
    };
    for (mut core, context) in [later(), Core::noted_at_creation(None, 1000)] {
        let slow = Duration::from_millis(10);
        core.network.fate = Box::new(move |_, _| vec![slow]);
        core.uplink(1500);
        core.release(context);
        core.network.run(slow * 3);
        assert_eq!(core.deleted_policy(), [Some(used(1500, 0))]);
        assert_eq!(core.kept(), 0);
    }
}

/// The numbers of a second rule start again, so they do not say whether all of the first have come.
#[test]
fn waits_for_reports_of_a_rule_that_is_gone() {
    let (mut core, context) = Core::counted(Some(1000));
    core.network.fate = common::lose_first(56, 1);
    core.uplink(1500);
    for threshold in [None, Some(1000)] {
        core.count_from_now(context, Some(until(threshold)));
        core.noted();
    }
    core.uplink(1100);
    core.answered_report(used(1100, 0));
    core.release(context);
    core.network.run(SECONDS * 12);
    assert_eq!(core.deleted_policy(), []);
    core.network.run(SECONDS);
    assert_eq!(core.deleted_policy(), [Some(used(1500, 0))]);
    assert_eq!(core.kept(), 0);
}

/// The PCF hears of the end also if there is no rest.
#[test]
fn a_session_can_end_without_a_rest() {
    let (mut core, context) = Core::counted(Some(1000));
    core.release(context);
    core.network.run(SECONDS);
    assert_eq!(core.deleted_policy(), [None]);
    assert_eq!(core.kept(), 0);
}

/// The UPF reports while the SMF asks it to delete the session.
#[test]
fn the_rest_can_come_in_parts() {
    let (mut core, context) = Core::counted(Some(1000));
    // The request to delete it takes a second.
    core.network.fate = Box::new(|_, octets| {
        let is_slow = octets[1] == common::DELETION;
        vec![if is_slow { SECONDS } else { Duration::ZERO }]
    });
    core.release(context);
    core.uplink(1500);
    assert_eq!(core.deleted_policy(), []);
    core.downlink(70, None);
    core.network.run(SECONDS * 2);
    assert_eq!(core.deleted_policy(), [Some(used(1500, 70))]);
    assert_eq!(core.kept(), 0);
}

/// An idle phone and one that moves have the same session at the same UPF.
#[test]
fn counting_goes_on_over_sleep_and_handover() {
    let (mut core, context) = Core::counted(Some(1000));
    core.uplink(300);
    core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
        .unwrap();
    core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)))
        .unwrap();
    core.downlink(100, None);
    let answer = core.hand_over(context, HandoverState::Completed, None);
    assert_eq!(answer, DONE);
    core.uplink(100);

    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    core.downlink(200, None);
    core.network.run(SECONDS);
    core.sent();
    core.activate(context);
    core.updated().0.unwrap();
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    assert_eq!(core.sent(), []);
    core.uplink(300);
    // The packet that waited counts once, although it was sent later.
    core.report(used(700, 300));
}

/// A repeated or late message of the UPF counts once.
#[test]
fn a_report_that_comes_twice_counts_once() {
    let (mut core, _) = Core::counted(Some(1000));
    core.network.fate = Box::new(|_, octets| {
        let copies = if octets[1] == REPORT { 2 } else { 1 };
        (0..copies).map(|n| SECONDS * n).collect()
    });
    core.downlink(1000, None);
    core.network.run(SECONDS * 5);
    core.answered_report(used(0, 1000));
    // The answer of the SMF is lost, so the UPF asks again.
    core.network.fate = common::lose_first(REPORT + 1, 1);
    core.downlink(1100, None);
    core.network.run(SECONDS * 30);
    core.report(used(0, 1100));
}

/// Types of PFCP messages (TS 29.244 §7.3).
const REPORT: u8 = 56;

/// Only one report is under way, and what is used meanwhile comes with the next one. So nothing can count
/// twice, and an answer that comes twice says nothing new.
#[test]
fn a_report_waits_for_the_answer_to_the_one_before() {
    let (mut core, _) = Core::counted(Some(1000));
    core.downlink(1000, None);
    let first = core.report(used(0, 1000));
    for _ in 0..2 {
        core.downlink(1000, None);
        assert_eq!(core.reports(), []);
    }
    core.answer(&first, Ok(Some(500)));
    let second = core.report(used(0, 2000));
    core.answer(&first, Ok(None));
    assert!(core.is_measured());
    core.answer(&second, Ok(Some(500)));
    assert_eq!(core.reports(), []);
    core.downlink(500, None);
    core.report(used(0, 500));
}

/// The SMF repeats a report as it was, until it is answered or it gives up.
#[test]
fn a_report_is_repeated_until_it_is_answered() {
    let (mut core, context) = Core::counted(Some(1000));
    core.downlink(1000, None);
    let first = core.report(used(0, 1000));
    core.downlink(1200, None);
    core.network.run(SECONDS * 2);
    assert_eq!(core.reports(), std::slice::from_ref(&first));
    core.network.run(SECONDS * 4);
    assert_eq!(core.reports(), std::slice::from_ref(&first));
    core.answer(&first, Ok(Some(1000)));
    let second = core.report(used(0, 1200));
    // After that, what comes next has its turn.
    for pause in [2, 4, 8, 16, 32, 64, 128] {
        core.network.run(SECONDS * pause);
        assert_eq!(core.reports(), std::slice::from_ref(&second));
    }
    core.network.run(SECONDS * 256);
    assert_eq!(core.reports(), []);
    core.downlink(1300, None);
    let third = core.report(used(0, 1300));
    core.uplink(40);
    core.release(context);
    assert_eq!(core.deleted_policy(), []);
    core.answer(&third, Ok(Some(1000)));
    assert_eq!(core.deleted_policy(), [Some(used(40, 0))]);
    assert_eq!(core.kept(), 0);
}

/// The PCF can also be out of reach at the end. The rest still follows when the SMF has given up the
/// report before.
#[test]
fn the_end_follows_a_report_that_nobody_answered() {
    let (mut core, context) = Core::counted(Some(1000));
    core.downlink(1000, None);
    core.report(used(0, 1000));
    core.uplink(40);
    core.release(context);
    core.sent();
    core.network.run(SECONDS * 509);
    let sent = core.sent();
    let is_end =
        |sent: &(_, Message)| matches!(sent.1, Message::Npcf(npcf::Message::DeleteSmPolicy(_)));
    assert!(!sent.iter().any(is_end));
    core.network.run(SECONDS * 2);
    assert_eq!(core.deleted_policy(), [Some(used(40, 0))]);
    assert_eq!(core.kept(), 0);
}

/// The PCF answers a report and changes its mind, or the other way round. Whichever arrives first, the
/// later decision counts.
#[test]
fn the_later_of_a_notice_and_an_answer_counts() {
    let decided = |number, key, threshold| Counting {
        monitoring: Some(decision(number, key, threshold)),
    };
    let notice = decided(102, 1, 300);
    let cases = [
        (decided(101, 1, 1000), 300, 1),
        (decided(103, 1, 200), 200, 1),
        (decided(103, 2, 200), 200, 2),
    ];
    for (answer, threshold, key) in cases {
        let (mut core, context) = Core::counted(Some(1000));
        core.downlink(1000, None);
        let report = core.report(used(0, 1000));
        core.count_from_now(context, Some(notice));
        core.noted();
        let message = npcf::Message::UpdateSmPolicyResponse(report.respond(Ok(answer)));
        core.network.arrive_at_smf(PCF, message);
        core.network.run(Duration::ZERO);
        // A copy of the notice arrives even later.
        core.count_again(context, notice);
        core.noted();
        core.downlink(threshold - 1, None);
        assert_eq!(core.reports(), [], "{answer:?}");
        core.downlink(40, None);
        let used = used(0, threshold as u64 + 39);
        let report = core.report(Used { key, ..used });

        // This one is newer than the notice.
        core.answer(&report, Ok(None));
        assert_eq!(core.rules().pdrs[&PdrId(1)].urrs, []);
    }
}

/// A notice about something else repeats how to count, and the UPF hears nothing of that.
#[test]
fn the_same_threshold_again_changes_nothing() {
    let (mut core, context) = Core::counted(Some(1000));
    let caught = core.catch(common::MODIFICATION);
    core.count_from_now(context, Some(until(Some(1000))));
    core.noted();
    assert_eq!(*caught.borrow(), [0; 0]);
    core.count_from_now(context, Some(until(Some(900))));
    core.noted();
    assert_ne!(*caught.borrow(), [0; 0]);
}

/// TS 29.512 §4.2.6.5.3: a new period begins. What was used before counts for the old one, also if it
/// arrives together with something of the new one.
#[test]
fn a_new_key_starts_a_new_count() {
    let next = |key| Counting {
        monitoring: Some(decision(0, key, 1000)),
    };
    let (mut core, context) = Core::counted(Some(1000));
    let older = core.numbered(until(Some(1)));
    core.downlink(900, None);
    core.count_from_now(context, Some(next(2)));
    let sent = core.sent();
    let [
        _,
        (PCF, Message::Npcf(npcf::Message::UpdateSmPolicy(first))),
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    assert_eq!(first.operation.used, [used(0, 900)]);
    // An older notice that arrives late changes nothing.
    core.count_from_now(context, Some(older));
    core.noted();
    core.downlink(50, None);
    core.count_from_now(context, Some(next(3)));
    core.noted();
    core.uplink(1000);
    assert_eq!(core.reports(), []);
    let answer = npcf::Message::UpdateSmPolicyResponse(first.respond(Ok(next(3))));
    core.network.arrive_at_smf(PCF, answer);
    let reports = core.reports();
    let of_two = Used {
        key: 2,
        ..used(0, 50)
    };
    let of_three = Used {
        key: 3,
        ..used(1000, 0)
    };
    assert_eq!(reports[0].operation.used, [of_two, of_three]);
    assert_eq!(core.rules().pdrs[&PdrId(1)].urrs, [UrrId(3)]);
}

/// Without a threshold in its answer, the PCF does not want more. What was used until then still
/// comes.
#[test]
fn the_pcf_can_have_enough() {
    for enough in [Ok(None), Err(npcf::Error::PolicyAssociationNotFound)] {
        let (mut core, context) = Core::counted(Some(1000));
        core.downlink(1000, None);
        let report = core.report(used(0, 1000));
        core.uplink(77);
        core.answer(&report, enough);
        let rest = core.report(used(77, 0));
        assert!(!core.is_measured());
        core.downlink(5000, None);
        core.answer(&rest, enough);
        assert_eq!(core.sent(), []);
        core.release(context);
        core.network.run(SECONDS);
        assert_eq!(core.deleted_policy(), [None]);
        assert_eq!(core.kept(), 0);
    }
}

/// TS 29.512 §4.2.6.5.3: the PCF can start, change and stop this at any time.
#[test]
fn the_pcf_changes_what_is_counted() {
    let (mut core, context) = Core::counted(None);
    core.downlink(5000, None);
    let counting = |threshold| Some(until(threshold));
    core.count_from_now(context, counting(Some(1000)));
    core.noted();
    assert!(core.is_measured());
    core.uplink(600);
    // A notice about something else.
    core.count_from_now(context, None);
    core.noted();
    core.uplink(300);
    // This is reached already.
    core.count_from_now(context, counting(Some(800)));
    let mut sent = core.sent().into_iter().map(|(_, message)| message);
    assert!(matches!(
        sent.next(),
        Some(Message::Npcf(npcf::Message::UpdateNotifyResponse(_)))
    ));
    core.network.arrive_at_smf(PCF, sent_back(sent.next()));
    core.uplink(50);
    core.count_from_now(context, counting(None));
    let sent: Vec<_> = core
        .sent()
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    let [_, Message::Npcf(npcf::Message::UpdateSmPolicy(rest))] = &sent[..] else {
        panic!("{sent:?}");
    };
    core.answer(rest, Ok(None));
    assert_eq!(rest.operation.used, [used(50, 0)]);
    assert!(!core.is_measured());
    // And again.
    core.count_from_now(context, counting(Some(100)));
    core.noted();
    core.downlink(100, None);
    core.report(used(0, 100));
}

/// The first report of 900 octets, which the PCF answers with the same threshold.
fn sent_back(sent: Option<Message>) -> npcf::Message {
    let Some(Message::Npcf(npcf::Message::UpdateSmPolicy(report))) = sent else {
        panic!("{sent:?}");
    };
    assert_eq!(report.operation.used, [used(900, 0)]);
    let threshold = Some(800);
    npcf::Message::UpdateSmPolicyResponse(report.respond(Ok(until(threshold))))
}

/// The PCF changes its mind before the SMF has its first answer. A later notice about something else
/// does not undo that.
#[test]
fn a_new_threshold_can_overtake_the_first() {
    let mut core = Core::with(smf::Config {
        pcf: Some(PCF),
        ..config()
    });
    let request = core.asked_about();
    let context = request.operation.notify;
    let threshold = Some(300);
    core.count_from_now(context, Some(until(threshold)));
    core.noted();
    core.count_from_now(context, None);
    core.noted();
    core.decide_to_count(&request, None);
    core.finish_opening();
    core.downlink(300, None);
    core.report(used(0, 300));
}

/// The answer is later than the notice, because it is the one to a question that the SMF repeated.
#[test]
fn the_first_answer_can_be_later_than_a_notice() {
    let mut core = Core::with(smf::Config {
        pcf: Some(PCF),
        ..config()
    });
    let request = core.asked_about();
    let earlier = core.numbered(until(Some(5000)));
    let later = core.numbered(until(Some(300)));
    core.count_from_now(request.operation.notify, Some(earlier));
    core.noted();
    let decided = SmPolicy {
        reference: policy(),
        decision: rule(100, 9),
        is_stopped: false,
        monitoring: later.monitoring,
        flows: vec![],
    };
    let answer = npcf::Message::CreateSmPolicyResponse(request.respond(Ok(decided)));
    core.network.arrive_at_smf(PCF, answer);
    core.finish_opening();
    core.downlink(300, None);
    core.report(used(0, 300));
}

/// The same while the UPF still creates the session.
#[test]
fn a_new_threshold_waits_for_the_upf() {
    for first in [None, Some(5000)] {
        let (mut core, _) = Core::noted_at_creation(first, 300);
        core.downlink(300, None);
        core.report(used(0, 300));
    }
}

/// What the UPF had not reported is lost with it, and the PCF still hears of the end.
#[test]
fn a_restart_of_the_upf_loses_only_what_was_not_reported() {
    let (mut core, _) = Core::counted(Some(1000));
    core.downlink(1000, None);
    let report = core.report(used(0, 1000));
    core.answer(&report, Ok(Some(1000)));
    core.downlink(900, None);
    core.network.restart_upf(SECONDS * 5);
    let mut deleted = Vec::new();
    for _ in 0..60 {
        core.network.run(SECONDS * 5);
        deleted.extend(core.deleted_policy());
    }
    assert_eq!(deleted, [None]);
    assert_eq!(core.kept(), 0);
    core.answer(&report, Ok(Some(5)));
    assert_eq!(core.sent(), []);
    assert_eq!(core.kept(), 0);
}

/// The UPF refuses to create the session, or loses it while the SMF ends it.
#[test]
fn nothing_is_kept_of_a_session_that_the_upf_does_not_have() {
    let mut core = Core::with(smf::Config {
        pcf: Some(PCF),
        ..config()
    });
    let request = core.asked_about();
    let caught = core.catch(common::ESTABLISHMENT);
    core.decide_to_count(&request, Some(10));
    core.upf_refuses(&caught, pfcp::Cause::NoResourcesAvailable);
    assert_eq!(core.deleted_policy(), [None]);
    assert_eq!(core.kept(), 0);

    let (mut core, context) = Core::counted(Some(1000));
    core.downlink(50, None);
    core.catch(common::DELETION);
    core.release(context);
    core.sent();
    core.network.restart_upf(SECONDS * 5);
    core.network.fate = Box::new(deliver);
    core.network.run(SECONDS * 300);
    assert_eq!(core.deleted_policy(), [None]);
    assert_eq!(core.kept(), 0);
}

/// Other sessions are not about the policy.
#[test]
fn only_reports_about_the_session_count() {
    let (mut core, _) = Core::counted(Some(1000));
    core.upf_reports(Seid(999), UrrId(1));
    assert_eq!(core.reports(), []);
    let known = core.network.sessions_of_smf()[0];
    core.upf_reports(known, UrrId(1));
    core.report(used(3, 4));
}

/// TS 29.512 §5.6.2.10, `flowStatus`: nothing passes, in no direction. Only the UPF hears of it, so it
/// holds at once, also for a phone that sleeps.
#[test]
fn the_pcf_can_stop_a_session() {
    let (mut core, context) = Core::counted(Some(1000));
    let is_open = |core: &Core| {
        let gate = core.rules().qers[&QerId(1)].gate;
        assert_eq!(gate.uplink_open, gate.downlink_open);
        gate.uplink_open
    };
    assert!(is_open(&core));
    for sleeps in [false, true] {
        if sleeps {
            core.suspend(context);
            core.sent();
        }
        for (is_stopped, counting) in [(true, Some(until(Some(0)))), (true, None), (false, None)] {
            core.decide_from_now(context, is_stopped, counting);
            core.noted();
            assert_eq!(is_open(&core), !is_stopped, "{sleeps}");
        }
    }
    // An older notice that arrives late does not count, and the UPF hears nothing twice.
    let id = core.next();
    core.decide_from_now(context, true, None);
    core.noted();
    let messages = Rc::new(RefCell::new(0));
    let counted = Rc::clone(&messages);
    core.network.fate = Box::new(move |from, octets| {
        *counted.borrow_mut() += 1;
        deliver(from, octets)
    });
    let operation = UpdateNotify {
        policy: policy(),
        context,
        decision: rule(100, 9),
        is_stopped: false,
        counting: None,
        flows: vec![],
    };
    let late = npcf::Message::UpdateNotify(Request { id, operation });
    core.network.arrive_at_smf(PCF, late);
    core.noted();
    core.decide_from_now(context, true, None);
    core.noted();
    assert!(!is_open(&core));
    assert_eq!(*messages.borrow(), 0);
    // Nothing that was dropped counts.
    core.downlink(5000, None);
    core.release(context);
    core.network.run(SECONDS);
    assert_eq!(core.deleted_policy(), [None]);
}

/// The PCF decides that before the UPF has the session: with its answer, before it, or while the UPF
/// creates it.
#[test]
fn a_new_session_can_be_stopped() {
    for (first, before, after) in [
        (true, None, None),
        (false, Some(true), None),
        (true, Some(false), None),
        (false, None, Some(true)),
        (true, None, Some(false)),
    ] {
        let mut core = Core::with(smf::Config {
            pcf: Some(PCF),
            ..config()
        });
        let request = core.asked_about();
        let context = request.operation.notify;
        core.network.fate = Box::new(|_, octets| {
            let is_slow = octets[1] == common::ESTABLISHMENT;
            vec![if is_slow { SECONDS } else { Duration::ZERO }]
        });
        if let Some(is_stopped) = before {
            core.decide_from_now(context, is_stopped, None);
            core.noted();
        }
        let decided = SmPolicy {
            reference: policy(),
            decision: rule(100, 9),
            is_stopped: first,
            monitoring: None,
            flows: vec![],
        };
        let answer = npcf::Message::CreateSmPolicyResponse(request.respond(Ok(decided)));
        core.network.arrive_at_smf(PCF, answer);
        if let Some(is_stopped) = after {
            core.decide_from_now(context, is_stopped, None);
        }
        core.network.run(SECONDS * 2);
        let is_stopped = after.or(before).unwrap_or(first);
        let gate = core.rules().qers[&QerId(1)].gate;
        assert_eq!(
            (gate.uplink_open, gate.downlink_open),
            (!is_stopped, !is_stopped)
        );
    }
}

/// Such a threshold would be reached all the time, so only the end is reported.
#[test]
fn a_threshold_of_nothing_reports_only_the_end() {
    let (mut core, context) = Core::counted(Some(0));
    core.uplink(400);
    assert_eq!(core.sent(), []);
    core.release(context);
    core.network.run(SECONDS);
    assert_eq!(core.deleted_policy(), [Some(used(400, 0))]);
}
