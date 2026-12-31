//! The UPF measures traffic and time, and reports them (TS 29.244 §5.2.2).

use std::time::Duration;

use rusty_core_codec::{
    pfcp::{
        ApplyAction, AssociationReleaseRequest, BitRates, Body, Cause, CreateUrr,
        DeletionResponseFlags, FailedRuleId, MeasurementInformation, MeasurementMethod,
        Message as Pfcp, ModificationFlags, NodeId as Name, PdrId, QueryUrr, RemovePdr, RemoveUrr,
        ReportResponseFlags, ReportType, ReportingTriggers, SessionDeletionRequest,
        SessionModificationRequest, SessionModificationResponse, SessionReportResponse, Timestamp,
        UpdateUrr, UrrId, UsageReport, UsageReportTrigger, Volume, delivery::Datagram,
    },
    rate::Way,
    traffic::{Amount, IpPacket},
};
use rusty_core_node::{Input, NodeId, Time};
use rusty_core_upf::{Event, Message, Timer};

use crate::{bench::*, forwarding::*};

const VOLUME: MeasurementMethod = MeasurementMethod::VOLUM;
const TIME: MeasurementMethod = MeasurementMethod::DURAT;
const FIRST: UrrId = UrrId(1);
const SECOND: UrrId = UrrId(2);

fn urr(id: UrrId, method: MeasurementMethod, triggers: ReportingTriggers) -> CreateUrr {
    CreateUrr {
        id,
        method,
        triggers,
        period: None,
        volume_threshold: None,
        volume_quota: None,
        time_threshold: None,
        time_quota: None,
        quota_holding_time: None,
        inactivity_detection_time: None,
        information: MeasurementInformation::default(),
    }
}

fn update(id: UrrId) -> UpdateUrr {
    UpdateUrr {
        id,
        method: None,
        triggers: None,
        period: None,
        volume_threshold: None,
        volume_quota: None,
        time_threshold: None,
        time_quota: None,
        quota_holding_time: None,
        inactivity_detection_time: None,
        information: MeasurementInformation::default(),
    }
}

fn total(octets: u64) -> Volume {
    Volume {
        total: Some(octets),
        ..Volume::default()
    }
}

/// A UPF with one session that is measured, and a clock.
struct Measuring {
    upf: Running,
    start: Time,
    /// The reports so far, with the second in which they came.
    reports: Vec<(u64, ReportType, Vec<UsageReport>)>,
}

impl Measuring {
    /// Both detection rules of the session name all these rules.
    fn new(urrs: Vec<CreateUrr>) -> Self {
        let upf = Running::with(|request| {
            let ids: Vec<_> = urrs.iter().map(|urr| urr.id).collect();
            for pdr in &mut request.pdrs {
                pdr.urrs.clone_from(&ids);
            }
            request.urrs = urrs;
        });
        Self::on(upf)
    }

    fn on(mut upf: Running) -> Self {
        // Heartbeats would only get in the way.
        let is_ours = |timer: &Timer| {
            matches!(
                timer,
                Timer::Period(..) | Timer::UsageTime(..) | Timer::Silence(_)
            )
        };
        upf.bench.running.retain(|(_, timer)| is_ours(timer));
        Self {
            start: upf.bench.now,
            upf,
            reports: Vec::new(),
        }
    }

    fn seconds(&self) -> u64 {
        self.upf.bench.now.since(self.start).as_secs()
    }

    /// Accepts reports, and returns everything else.
    fn hear(&mut self, sent: Vec<(NodeId, Message)>) -> Vec<(NodeId, Message)> {
        let mut others = Vec::new();
        for (to, message) in sent {
            let Message::N4(datagram) = &message else {
                others.push((to, message));
                continue;
            };
            let report = Pfcp::decode(&datagram.0).unwrap().message;
            let Body::SessionReportRequest(request) = report.body else {
                others.push((to, message));
                continue;
            };
            assert_eq!((to, report.header.session), (SMF, Some(REMOTE)));
            let now = self.seconds();
            self.reports.push((now, request.kind, request.usage));
            let response = SessionReportResponse {
                cause: Cause::RequestAccepted,
                offending_element: None,
                update_bar: None,
                flags: ReportResponseFlags::default(),
            };
            let answer = Pfcp::session(self.upf.id, report.header.sequence, response);
            let events = self.upf.bench.events.clone();
            assert_eq!(self.upf.bench.octets(SMF, answer.encode().unwrap()), None);
            assert_eq!(self.upf.bench.events, []);
            self.upf.bench.events = events;
        }
        others
    }

    /// Time passes until this second.
    fn wait_until(&mut self, second: u64) {
        let end = self.start.after(Duration::from_secs(second));
        loop {
            let timers = self.upf.bench.running.iter().map(|(id, _)| *id);
            let Some(next) = timers.min_by_key(|id| id.at()).filter(|id| id.at() <= end) else {
                break;
            };
            let running = &mut self.upf.bench.running;
            let place = running.iter().position(|(id, _)| *id == next).unwrap();
            let (_, timer) = running.remove(place);
            self.upf.bench.now = next.at();
            let sent = self.upf.bench.input(Input::Timer(timer));
            assert_eq!(self.hear(sent), []);
        }
        self.upf.bench.now = end;
    }

    /// The phone sends packets of 32 octets. Returns how many passed.
    fn uplink(&mut self, number: usize) -> usize {
        let pass = |_: &usize| {
            let sent = self.upf.uplink(&from_phone());
            !self.hear(sent).is_empty()
        };
        (0..number).filter(pass).count()
    }

    /// The phone gets packets of 32 octets. Returns how many passed.
    fn downlink(&mut self, number: usize) -> usize {
        let pass = |_: &usize| {
            let sent = self.upf.downlink(to_phone());
            !self.hear(sent).is_empty()
        };
        (0..number).filter(pass).count()
    }

    fn modify(&mut self, request: SessionModificationRequest) -> SessionModificationResponse {
        let octets = self.upf.bench.encoded(Some(self.upf.id), request);
        let message = Message::N4(Datagram(octets));
        let sent = (self.upf.bench).input(Input::Message { from: SMF, message });
        let mut others = self.hear(sent);
        let Some((SMF, Message::N4(answer))) = others.pop() else {
            panic!("no answer");
        };
        assert_eq!(others, []);
        match Pfcp::decode(&answer.0).unwrap().message.body {
            Body::SessionModificationResponse(answer) => *answer,
            other => panic!("{other:?}"),
        }
    }

    fn update(&mut self, update: UpdateUrr) {
        let request = with(modification(), |request| request.update_urrs = vec![update]);
        assert_eq!(self.modify(request).cause, Cause::RequestAccepted);
    }

    /// The reports since the last call: when, the trigger, and what was measured in octets, or in
    /// seconds if the volume was not.
    fn told(&mut self) -> Vec<(u64, UsageReportTrigger, u64)> {
        let reports = std::mem::take(&mut self.reports);
        let all = reports.into_iter().flat_map(|(second, kind, usage)| {
            assert_eq!(kind, ReportType::USAR);
            usage.into_iter().map(move |report| (second, report))
        });
        all.map(|(second, report)| (second, report.trigger, amount(&report)))
            .collect()
    }
}

/// The octets, or else the seconds.
fn amount(report: &UsageReport) -> u64 {
    let octets = report.volume.map(|volume| volume.octets.total.unwrap());
    octets.unwrap_or_else(|| report.duration.unwrap().into())
}

#[test]
fn reports_a_volume_whenever_it_is_reached() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(96));
    let mut upf = Measuring::new(vec![rule]);
    upf.wait_until(5);
    assert_eq!((upf.uplink(1), upf.downlink(1)), (1, 1));
    assert_eq!(upf.reports, []);
    upf.wait_until(7);
    assert_eq!(upf.downlink(1), 1);
    let date = |second: u64| Some(Timestamp::from_unix(1_800_000_000 + 1 + second));
    let volume = |total, uplink, downlink| Volume {
        total: Some(total),
        uplink: Some(uplink),
        downlink: Some(downlink),
    };
    let (_, _, reports) = upf.reports.pop().unwrap();
    let [report] = &reports[..] else {
        panic!("{reports:?}");
    };
    assert_eq!((report.id, report.sequence), (FIRST, 0));
    assert_eq!(report.trigger, UsageReportTrigger::VOLTH);
    assert_eq!((report.start, report.end), (date(0), date(7)));
    assert_eq!(
        (report.first_packet, report.last_packet),
        (date(5), date(7))
    );
    let measured = report.volume.unwrap();
    assert_eq!(measured.octets, volume(96, 32, 64));
    // The SMF did not ask for packets.
    assert_eq!(measured.packets, Volume::default());
    assert_eq!((report.duration, report.query), (None, None));

    // The same again, from zero.
    assert_eq!(upf.uplink(5), 5);
    let (_, _, reports) = upf.reports.pop().unwrap();
    assert_eq!((reports[0].sequence, reports[0].start), (1, date(7)));
    assert_eq!(amount(&reports[0]), 96);
    assert_eq!(upf.reports, []);
}

#[test]
fn each_direction_has_its_own_limit() {
    for (volume, up, down) in [
        (
            Volume {
                uplink: Some(64),
                ..Volume::default()
            },
            2,
            9,
        ),
        (
            Volume {
                downlink: Some(64),
                ..Volume::default()
            },
            9,
            2,
        ),
    ] {
        let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
        rule.volume_threshold = Some(volume);
        rule.information = MeasurementInformation::MNOP;
        let mut upf = Measuring::new(vec![rule]);
        if up < down {
            upf.downlink(down);
            upf.uplink(up - 1);
            assert_eq!(upf.reports, []);
            upf.uplink(1);
        } else {
            upf.uplink(up);
            upf.downlink(down - 1);
            assert_eq!(upf.reports, []);
            upf.downlink(1);
        }
        let [(_, _, reports)] = &upf.reports[..] else {
            panic!("{:?}", upf.reports);
        };
        let packets = Volume {
            total: Some(11),
            uplink: Some(up as u64),
            downlink: Some(down as u64),
        };
        assert_eq!(reports[0].volume.unwrap().packets, packets);
    }
}

/// An example counts for everything that it stands for, and leads to one report.
#[test]
fn counts_what_a_packet_stands_for() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(1000));
    let mut upf = Measuring::new(vec![rule]);
    let amount = Amount {
        packets: 100,
        octets: 3200,
    };
    let stands_for = Some(amount.into());
    let octets = to_phone();
    let message = Message::N6(IpPacket { octets, stands_for });
    let sent = (upf.upf.bench).input(Input::Message {
        from: INTERNET,
        message,
    });
    assert_eq!(upf.hear(sent).len(), 1);
    assert_eq!(upf.told(), [(0, UsageReportTrigger::VOLTH, 3200)]);
}

/// The volume is that after the rates were enforced (TS 29.244 §5.2.2.3.1), also of packets that
/// waited.
#[test]
fn what_is_above_a_rate_does_not_count() {
    // Two seconds have room for 15 packets of 32 octets from the phone, and for 23 to it.
    let rates = BitRates {
        uplink: 2,
        downlink: 3,
    };
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(38 * 32));
    let request = with(session(PHONE), |request| {
        request.qers = vec![with(qer(1, 9), |qer| qer.maximum = Some(rates))];
        request.fars[1].action = ApplyAction::BUFF;
        request
            .pdrs
            .iter_mut()
            .for_each(|pdr| pdr.urrs = vec![FIRST]);
        request.urrs = vec![rule];
    });
    let bench = Bench::associated_with(|config| config.enforces_rates = true);
    let mut upf = Measuring::on(Running::on(bench, request));
    assert_eq!(upf.uplink(20), 15);
    let message = Message::N6(IpPacket {
        octets: to_phone(),
        stands_for: Some(packets(100).into()),
    });
    let from = INTERNET;
    let sent = upf.upf.bench.input(Input::Message { from, message });
    assert_eq!(upf.hear(sent), []);
    assert_eq!(upf.reports, []);

    let request = with(modification(), |request| {
        request.update_fars = vec![update_far(DOWNLINK.into(), None)];
    });
    let octets = upf.upf.bench.encoded(Some(upf.upf.id), request);
    let message = Message::N4(Datagram(octets));
    let sent = upf.upf.bench.input(Input::Message { from: SMF, message });
    // The answer, and what passed.
    assert_eq!(upf.hear(sent).len(), 2);
    assert_eq!(upf.told(), [(0, UsageReportTrigger::VOLTH, 38 * 32)]);
}

/// Only the first packets of an example fit into what is left, and the one that uses it up is the last.
#[test]
fn an_example_ends_with_the_quota() {
    let volume = |total, uplink, downlink| Volume {
        total,
        uplink,
        downlink,
    };
    for (quota, first, second) in [
        (volume(Some(3200), None, None), 100, 0),
        (volume(Some(3201), None, None), 100, 1),
        (volume(Some(6399), None, None), 100, 100),
        (volume(None, None, Some(1000)), 32, 0),
        (volume(Some(3300), None, Some(3296)), 100, 3),
        (volume(Some(3232), None, Some(3296)), 100, 1),
        (volume(None, Some(32), None), 100, 100),
    ] {
        let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLQU);
        rule.volume_quota = Some(quota);
        let mut upf = Measuring::new(vec![rule]);
        for expected in [first, second] {
            let burst = Amount {
                packets: 100,
                octets: 3200,
            };
            let stands_for = Some(burst.into());
            let octets = to_phone();
            let message = Message::N6(IpPacket { octets, stands_for });
            upf.upf.bench.events.clear();
            let sent = (upf.upf.bench).input(Input::Message {
                from: INTERNET,
                message,
            });
            let sent = upf.hear(sent);
            let passed = sent.first().map_or(0, |(_, message)| match message {
                Message::N3(datagram) => datagram.stands_for.unwrap().amount.packets,
                message => panic!("{message:?}"),
            });
            assert_eq!(passed, expected, "{quota:?}");
            let rest = Amount {
                packets: 100 - expected,
                octets: (100 - expected) * 32,
            };
            let dropped = Event::AboveQuota {
                session: upf.upf.id,
                phone: Some(PHONE),
                way: Way::Downlink,
                amount: rest,
            };
            let dropped = (rest.packets > 0).then_some(dropped);
            assert_eq!(upf.upf.bench.events, dropped.as_slice(), "{quota:?}");
        }
    }
}

/// What waited for a phone counts when it goes on, so the quota can be used up by then.
#[test]
fn packets_that_waited_keep_to_the_quota() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLQU);
    rule.volume_quota = Some(total(64));
    let mut upf = Measuring::new(vec![rule]);
    let act = |action| {
        with(modification(), |request| {
            request.update_fars = vec![with(update_far(DOWNLINK.into(), None), |far| {
                far.action = Some(action);
            })];
        })
    };
    upf.modify(act(ApplyAction::BUFF));
    assert_eq!(upf.downlink(3), 0);
    let above = |upf: &Measuring, way| Event::AboveQuota {
        session: upf.upf.id,
        phone: Some(PHONE),
        way,
        amount: Amount {
            packets: 1,
            octets: 32,
        },
    };
    let octets = (upf.upf.bench).encoded(Some(upf.upf.id), act(ApplyAction::FORW));
    let message = Message::N4(Datagram(octets));
    let sent = (upf.upf.bench).input(Input::Message { from: SMF, message });
    // The answer and two packets.
    assert_eq!(upf.hear(sent).len(), 3);
    let expected = [
        Event::SessionModified(upf.upf.id),
        above(&upf, Way::Downlink),
    ];
    assert_eq!(upf.upf.bench.events, expected);
    assert_eq!(upf.told(), [(0, UsageReportTrigger::VOLQU, 64)]);
}

/// A quota of octets says nothing to a rule that measures time.
#[test]
fn a_quota_counts_only_for_what_is_measured() {
    let mut rule = urr(FIRST, MeasurementMethod::DURAT, ReportingTriggers::VOLQU);
    rule.volume_quota = Some(total(64));
    let mut upf = Measuring::new(vec![rule]);
    assert_eq!(upf.uplink(3), 3);
}

#[test]
fn nothing_passes_after_the_quota() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLQU);
    rule.volume_quota = Some(total(64));
    let mut upf = Measuring::new(vec![rule]);
    assert_eq!(upf.uplink(3), 2);
    let dropped = Event::AboveQuota {
        session: upf.upf.id,
        phone: Some(PHONE),
        way: Way::Uplink,
        amount: packets(1),
    };
    assert_eq!(upf.upf.bench.events, [dropped]);
    assert_eq!(upf.told(), [(0, UsageReportTrigger::VOLQU, 64)]);
    assert_eq!(upf.downlink(1), 0);
    assert_eq!(upf.reports, []);

    // The SMF gives more, and in the end nothing.
    let more = |quota| UpdateUrr {
        volume_quota: Some(total(quota)),
        ..update(FIRST)
    };
    upf.update(more(32));
    assert_eq!((upf.downlink(1), upf.uplink(1)), (1, 0));
    assert_eq!(upf.told(), [(0, UsageReportTrigger::VOLQU, 32)]);
    upf.update(more(0));
    assert_eq!((upf.uplink(1), upf.told()), (0, vec![]));
}

/// The threshold comes first, so that the SMF can give more in time.
#[test]
fn a_quota_can_follow_a_threshold() {
    let both = ReportingTriggers::VOLTH | ReportingTriggers::VOLQU;
    for (triggers, last) in [(both, true), (ReportingTriggers::VOLTH, false)] {
        let mut rule = urr(FIRST, VOLUME, triggers);
        rule.volume_threshold = Some(total(64));
        rule.volume_quota = Some(total(96));
        let mut upf = Measuring::new(vec![rule]);
        assert_eq!(upf.uplink(9), 3);
        let mut expected = vec![(0, UsageReportTrigger::VOLTH, 64)];
        // Without this trigger, the traffic just stops.
        expected.extend(last.then_some((0, UsageReportTrigger::VOLQU, 32)));
        assert_eq!(upf.told(), expected);
    }
}

#[test]
fn measures_time_from_the_first_packet() {
    let mut rule = urr(FIRST, TIME, ReportingTriggers::TIMTH);
    rule.time_threshold = Some(10);
    let mut upf = Measuring::new(vec![rule]);
    upf.wait_until(30);
    assert_eq!(upf.reports, []);
    upf.uplink(1);
    upf.wait_until(39);
    assert_eq!(upf.reports, []);
    // It goes on without packets.
    upf.wait_until(55);
    let due = UsageReportTrigger::TIMTH;
    assert_eq!(upf.told(), [(40, due, 10), (50, due, 10)]);

    // Or from the start.
    let mut rule = urr(FIRST, TIME, ReportingTriggers::TIMTH);
    rule.time_threshold = Some(10);
    rule.information = MeasurementInformation::ISTM;
    let mut upf = Measuring::new(vec![rule]);
    upf.wait_until(19);
    assert_eq!(upf.told(), [(10, due, 10)]);
}

#[test]
fn nothing_passes_after_the_time() {
    let mut rule = urr(FIRST, TIME, ReportingTriggers::TIMQU);
    rule.time_quota = Some(10);
    let mut upf = Measuring::new(vec![rule]);
    assert_eq!(upf.uplink(1), 1);
    upf.wait_until(9);
    assert_eq!(upf.uplink(1), 1);
    upf.wait_until(30);
    assert_eq!(upf.told(), [(10, UsageReportTrigger::TIMQU, 10)]);
    assert_eq!(upf.uplink(1), 0);
    // With more time, it counts from the next packet.
    upf.update(UpdateUrr {
        time_quota: Some(5),
        ..update(FIRST)
    });
    upf.wait_until(40);
    assert_eq!(upf.uplink(1), 1);
    upf.wait_until(50);
    assert_eq!(upf.told(), [(45, UsageReportTrigger::TIMQU, 5)]);
}

#[test]
fn reports_regularly() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::PERIO);
    rule.period = Some(10);
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(1);
    upf.wait_until(25);
    let due = UsageReportTrigger::PERIO;
    assert_eq!(upf.told(), [(10, due, 32), (20, due, 0)]);
    // A new period starts now.
    upf.update(UpdateUrr {
        period: Some(20),
        ..update(FIRST)
    });
    upf.wait_until(64);
    assert_eq!(upf.told(), [(45, due, 0)]);
    // The SMF does not want them any more.
    upf.update(UpdateUrr {
        triggers: Some(ReportingTriggers::VOLTH),
        ..update(FIRST)
    });
    upf.wait_until(200);
    assert_eq!(upf.reports, []);
}

/// A regular report leaves less until the threshold and the quota.
#[test]
fn other_reports_count_for_the_limits() {
    let triggers = ReportingTriggers::PERIO | ReportingTriggers::VOLTH | ReportingTriggers::VOLQU;
    let mut rule = urr(FIRST, VOLUME, triggers);
    rule.period = Some(10);
    rule.volume_threshold = Some(total(96));
    rule.volume_quota = Some(total(160));
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(2);
    upf.wait_until(11);
    assert_eq!(upf.uplink(9), 3);
    let expected = [
        (10, UsageReportTrigger::PERIO, 64),
        (11, UsageReportTrigger::VOLTH, 32),
        (11, UsageReportTrigger::VOLQU, 64),
    ];
    assert_eq!(upf.told(), expected);
}

/// TS 29.244 §5.2.2.3.1: the SMF should wait for what it has not answered.
#[test]
fn says_that_a_report_is_still_under_way() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(32));
    for is_answered in [true, false] {
        let mut upf = Measuring::new(vec![rule.clone()]);
        if is_answered {
            upf.uplink(1);
        } else {
            upf.upf.uplink(&from_phone());
        }
        let id = upf.upf.id;
        let answer = (upf.upf.bench).ask(SMF, Some(id), SessionDeletionRequest {});
        let Body::SessionDeletionResponse(response) = answer else {
            panic!("not deleted");
        };
        let is_waiting = response.flags.contains(DeletionResponseFlags::PURU);
        assert_eq!(is_waiting, !is_answered);
    }
}

/// What was measured already counts for a new limit.
#[test]
fn a_new_threshold_counts_from_the_last_report() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(1000));
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(3);
    let lower = |threshold| UpdateUrr {
        volume_threshold: Some(total(threshold)),
        ..update(FIRST)
    };
    upf.update(lower(128));
    assert_eq!(upf.reports, []);
    // Reached at once.
    upf.update(lower(64));
    assert_eq!(upf.told(), [(0, UsageReportTrigger::VOLTH, 96)]);
}

#[test]
fn answers_queries() {
    let rules = vec![
        urr(FIRST, VOLUME | TIME, ReportingTriggers::VOLTH),
        urr(SECOND, VOLUME, ReportingTriggers::VOLTH),
    ];
    let rules: Vec<_> = rules
        .into_iter()
        .map(|rule| CreateUrr {
            volume_threshold: Some(total(1000)),
            ..rule
        })
        .collect();
    let mut upf = Measuring::new(rules);
    let one = with(modification(), |request| {
        request.query_urrs = vec![QueryUrr { id: FIRST }];
        request.query = Some(7);
    });
    // Nothing to report.
    assert_eq!(upf.modify(one.clone()).usage, []);
    upf.uplink(2);
    upf.wait_until(3);
    let [report] = &upf.modify(one).usage[..] else {
        panic!("not one report");
    };
    assert_eq!((report.id, report.query), (FIRST, Some(7)));
    assert_eq!(report.trigger, UsageReportTrigger::IMMER);
    assert_eq!((amount(report), report.duration), (64, Some(3)));

    let all = with(modification(), |request| {
        request.flags = ModificationFlags::QAURR;
    });
    upf.wait_until(4);
    let usage = upf.modify(all).usage;
    let usage: Vec<_> = usage.iter().map(|it| (it.id, amount(it))).collect();
    // The time of the first one went on.
    assert_eq!(usage, [(FIRST, 0), (SECOND, 64)]);
}

/// A limit of time can end together with a regular report. Then one report is about both.
#[test]
fn a_regular_report_can_reach_a_limit() {
    let mut rule = urr(
        FIRST,
        TIME,
        ReportingTriggers::PERIO | ReportingTriggers::TIMTH,
    );
    rule.period = Some(10);
    rule.time_threshold = Some(20);
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(1);
    upf.wait_until(45);
    let due = UsageReportTrigger::PERIO;
    let both = due | UsageReportTrigger::TIMTH;
    let expected = [(10, due, 10), (20, both, 10), (30, due, 10), (40, both, 10)];
    assert_eq!(upf.told(), expected);

    let quota = ReportingTriggers::PERIO | ReportingTriggers::TIMQU;
    let mut rule = urr(FIRST, TIME, quota);
    rule.period = Some(10);
    rule.time_quota = Some(20);
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(1);
    upf.wait_until(35);
    let both = due | UsageReportTrigger::TIMQU;
    let expected = [(10, due, 10), (20, both, 10), (30, due, 0)];
    assert_eq!(upf.told(), expected);
    assert_eq!(upf.uplink(1), 0);

    // The same with a report that the SMF asks for.
    let limits = ReportingTriggers::TIMTH | ReportingTriggers::TIMQU;
    let mut rule = urr(FIRST, TIME, limits);
    rule.time_threshold = Some(20);
    rule.time_quota = Some(20);
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(1);
    upf.upf.bench.now = upf.start.after(Duration::from_secs(20));
    let request = with(modification(), |request| {
        request.query_urrs = vec![QueryUrr { id: FIRST }];
    });
    let usage = upf.modify(request).usage;
    let all = UsageReportTrigger::IMMER | UsageReportTrigger::TIMTH | UsageReportTrigger::TIMQU;
    let [report] = &usage[..] else {
        panic!("{usage:?}");
    };
    assert_eq!((report.trigger, amount(report)), (all, 20));
    assert_eq!(upf.uplink(1), 0);
    upf.wait_until(60);
    assert_eq!(upf.told(), []);
}

/// The SMF can ask to hear of a threshold after other reports have used it up.
#[test]
fn a_threshold_that_nobody_wanted_starts_again() {
    let mut rule = urr(FIRST, TIME, ReportingTriggers::PERIO);
    rule.period = Some(10);
    rule.time_threshold = Some(10);
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(1);
    upf.wait_until(10);
    let request = with(modification(), |request| {
        request.update_urrs = vec![with(update(FIRST), |urr| {
            urr.triggers = Some(ReportingTriggers::TIMTH);
        })];
    });
    upf.modify(request);
    upf.wait_until(25);
    let expected = [
        (10, UsageReportTrigger::PERIO, 10),
        (20, UsageReportTrigger::TIMTH, 10),
    ];
    assert_eq!(upf.told(), expected);
}

#[test]
fn reports_for_the_last_time() {
    let rule = |id| CreateUrr {
        volume_threshold: Some(total(1000)),
        ..urr(id, VOLUME, ReportingTriggers::VOLTH)
    };
    // The rule goes, also from the detection rules.
    let mut upf = Measuring::new(vec![rule(FIRST), rule(SECOND)]);
    upf.uplink(1);
    let request = with(modification(), |request| {
        request.remove_urrs = vec![RemoveUrr { id: FIRST }];
    });
    let usage = upf.modify(request).usage;
    let last = UsageReportTrigger::TERMR;
    let seen = |usage: &[UsageReport]| -> Vec<_> {
        let usage = usage.iter();
        usage.map(|it| (it.id, it.trigger, amount(it))).collect()
    };
    assert_eq!(seen(&usage), [(FIRST, last, 32)]);
    assert_eq!(upf.uplink(1), 1);

    // No detection rule names it any more, but it stays for later.
    let request = with(modification(), |request| {
        let ids = [UPLINK, DOWNLINK].map(PdrId);
        request.remove_pdrs = ids.map(|id| RemovePdr { id }).into();
    });
    assert_eq!(seen(&upf.modify(request).usage), [(SECOND, last, 64)]);
    let request = with(modification(), |request| {
        request.remove_urrs = vec![RemoveUrr { id: SECOND }];
    });
    assert_eq!(seen(&upf.modify(request).usage), []);

    // The session ends.
    let mut rule = rule(FIRST);
    rule.period = Some(10);
    rule.triggers = ReportingTriggers::PERIO;
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(1);
    let id = upf.upf.id;
    let Body::SessionDeletionResponse(response) =
        (upf.upf.bench).ask(SMF, Some(id), SessionDeletionRequest {})
    else {
        panic!("not deleted");
    };
    let [report] = &response.usage[..] else {
        panic!("{:?}", response.usage);
    };
    assert_eq!((report.id, report.trigger), (FIRST, last));
    assert_eq!(report.volume.unwrap().octets.total, Some(32));
    assert_eq!(upf.upf.bench.running, []);
}

/// TS 29.244 §5.2.2.3.1, note 5: a rule that no detection rule names starts over, with its whole quota.
#[test]
fn a_rule_that_is_named_again_has_its_whole_quota() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLQU);
    rule.volume_quota = Some(total(64));
    let mut upf = Measuring::new(vec![rule]);
    assert_eq!(upf.downlink(3), 2);
    // It goes, and comes back.
    let request = with(modification(), |request| {
        let ids = [UPLINK, DOWNLINK].map(PdrId);
        request.remove_pdrs = ids.map(|id| RemovePdr { id }).into();
    });
    upf.modify(request);
    let request = with(modification(), |request| {
        let mut downlink = session(PHONE).pdrs.remove(1);
        downlink.urrs = vec![FIRST];
        request.create_pdrs = vec![downlink];
    });
    assert_eq!(upf.modify(request).cause, Cause::RequestAccepted);
    assert_eq!(upf.downlink(3), 2);
}

#[test]
fn stops_with_the_association() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::PERIO);
    rule.period = Some(10);
    let mut upf = Measuring::new(vec![rule]);
    let node = Name::Name("smf.example".into());
    (upf.upf.bench).ask(SMF, None, AssociationReleaseRequest { node });
    assert_eq!(upf.upf.bench.running, []);
}

/// Only packets that pass count.
#[test]
fn does_not_count_what_it_drops() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(1));
    let mut upf = Measuring::new(vec![rule]);
    let request = with(modification(), |request| {
        request.update_fars = vec![with(update_far(DOWNLINK.into(), None), |far| {
            far.action = Some(ApplyAction::DROP);
        })];
    });
    assert_eq!(upf.modify(request).cause, Cause::RequestAccepted);
    assert_eq!(upf.downlink(1), 0);
    assert_eq!(upf.reports, []);
}

/// Packets that wait are measured when they pass.
#[test]
fn counts_buffered_packets_later() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(64));
    let mut upf = Measuring::new(vec![rule]);
    let act = |action| {
        with(modification(), |request| {
            request.update_fars = vec![with(update_far(DOWNLINK.into(), None), |far| {
                far.action = Some(action);
            })];
        })
    };
    upf.modify(act(ApplyAction::BUFF));
    assert_eq!(upf.downlink(2), 0);
    assert_eq!(upf.reports, []);
    let octets = (upf.upf.bench).encoded(Some(upf.upf.id), act(ApplyAction::FORW));
    let message = Message::N4(Datagram(octets));
    let sent = (upf.upf.bench).input(Input::Message { from: SMF, message });
    // The answer and two packets.
    assert_eq!(upf.hear(sent).len(), 3);
    assert_eq!(upf.told(), [(0, UsageReportTrigger::VOLTH, 64)]);
}

#[test]
fn notices_a_silent_session() {
    let upf = Running::with(|request| request.inactivity_timer = Some(10));
    let mut upf = Measuring::on(upf);
    let silent = |second| (second, ReportType::UPIR, Vec::new());
    upf.wait_until(4);
    upf.uplink(1);
    upf.wait_until(13);
    assert_eq!(upf.reports, []);
    // Once, until a packet comes, whatever else changes.
    upf.wait_until(50);
    upf.modify(modification());
    upf.wait_until(100);
    assert_eq!(upf.reports, [silent(14)]);
    upf.downlink(1);
    upf.wait_until(115);
    assert_eq!(upf.reports, [silent(14), silent(110)]);

    // The SMF changes the time, and stops it with zero.
    upf.reports.clear();
    let watch = |seconds| with(modification(), |it| it.inactivity_timer = Some(seconds));
    upf.modify(watch(20));
    upf.wait_until(134);
    assert_eq!(upf.reports, []);
    upf.wait_until(135);
    assert_eq!(upf.reports, [silent(135)]);
    upf.uplink(1);
    upf.modify(watch(0));
    upf.wait_until(200);
    assert_eq!(upf.reports.len(), 1);
    assert_eq!(upf.upf.bench.running, []);
}

#[test]
fn refuses_what_it_cannot_measure() {
    let volume = |change: fn(&mut CreateUrr)| {
        let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
        rule.volume_threshold = Some(total(9));
        change(&mut rule);
        vec![rule]
    };
    let why = (FAILURE, Some(FailedRuleId::Urr(FIRST)));
    let mut bench = Bench::associated();
    for urrs in [
        volume(|rule| rule.information = MeasurementInformation::MBQE),
        volume(|rule| rule.information = MeasurementInformation::INAM),
        volume(|rule| rule.quota_holding_time = Some(1)),
        volume(|rule| rule.inactivity_detection_time = Some(1)),
        [volume(|_| {}), volume(|_| {})].concat(),
    ] {
        bench.refuses_to_establish(with(establishment(), |it| it.urrs = urrs), why);
    }

    let rules = volume(|rule| rule.id = SECOND);
    let request = with(establishment(), |it| it.urrs = rules);
    let id = bench.establish(request).up_seid.unwrap().seid;
    let cases: [fn(&mut SessionModificationRequest); 5] = [
        |it| it.query_urrs = vec![QueryUrr { id: FIRST }],
        |it| it.remove_urrs = vec![RemoveUrr { id: FIRST }],
        |it| it.update_urrs = vec![update(FIRST)],
        |it| {
            // The change before that does not count either.
            let good = UpdateUrr {
                volume_quota: Some(total(0)),
                ..update(SECOND)
            };
            it.update_urrs = vec![good, update(FIRST)];
        },
        |it| {
            let first = urr(FIRST, VOLUME, ReportingTriggers::VOLQU);
            let information = MeasurementInformation::INAM;
            it.create_urrs = vec![CreateUrr {
                information,
                ..first
            }];
        },
    ];
    for change in cases {
        bench.refuses_to_modify(id, with(modification(), change), why);
    }
    for change in [
        (|it| it.quota_holding_time = Some(1)) as fn(&mut UpdateUrr),
        |it| it.inactivity_detection_time = Some(1),
        |it| it.information = MeasurementInformation::MBQE,
        |it| it.triggers = Some(ReportingTriggers::QUHTI),
    ] {
        let request = with(modification(), |it| {
            it.update_urrs = vec![with(update(SECOND), change)];
        });
        let why = (FAILURE, Some(FailedRuleId::Urr(SECOND)));
        bench.refuses_to_modify(id, request, why);
    }
    // A detection rule cannot name a rule that does not exist.
    let request = with(modification(), |it| {
        it.update_pdrs = vec![with(update_pdr(1), |pdr| pdr.urrs = vec![FIRST])];
    });
    bench.refuses_to_modify(id, request, (FAILURE, Some(FailedRuleId::Pdr(PdrId(1)))));
}

/// Limits of zero would make reports without end.
#[test]
fn zero_is_no_threshold() {
    let triggers = ReportingTriggers::VOLTH | ReportingTriggers::TIMTH | ReportingTriggers::PERIO;
    let mut rule = urr(FIRST, VOLUME | TIME, triggers);
    (rule.volume_threshold, rule.time_threshold, rule.period) = (Some(total(0)), Some(0), Some(0));
    let mut upf = Measuring::new(vec![rule]);
    upf.uplink(1);
    upf.wait_until(100);
    assert_eq!(upf.reports, []);
    let zero = UpdateUrr {
        volume_threshold: Some(total(0)),
        time_threshold: Some(0),
        period: Some(0),
        ..update(FIRST)
    };
    upf.update(zero);
    upf.uplink(1);
    upf.wait_until(200);
    assert_eq!(upf.reports, []);
}

/// The SMF does not answer a report. The UPF repeats it as long as it has the session, because without
/// an answer nothing more may pass. After that, it tries once more and gives up.
#[test]
fn a_report_is_repeated_as_long_as_the_session_lasts() {
    let mut rule = urr(FIRST, VOLUME, ReportingTriggers::VOLTH);
    rule.volume_threshold = Some(total(32));
    let mut upf = Measuring::new(vec![rule]);
    upf.upf.uplink(&from_phone());
    let expire = |upf: &mut Measuring| {
        let (id, timer) = upf.upf.bench.running.pop().unwrap();
        let pause = id.at().since(upf.upf.bench.now);
        upf.upf.bench.now = id.at();
        let sent = upf.upf.bench.input(Input::Timer(timer));
        (pause, sent)
    };
    let first = (0..6).map(|_| expire(&mut upf).1).last().unwrap();
    for _ in 0..50 {
        assert_eq!(expire(&mut upf), (Duration::from_secs(3), first.clone()));
    }
    assert_eq!(upf.upf.bench.events, []);
    let id = upf.upf.id;
    upf.upf.bench.ask(SMF, Some(id), SessionDeletionRequest {});
    upf.upf.bench.events.clear();
    assert_eq!(expire(&mut upf).1, first);
    assert_eq!(upf.upf.bench.events, []);
    assert_eq!(expire(&mut upf).1, []);
    assert_eq!(upf.upf.bench.events, [Event::NotReported(id)]);
    assert_eq!(upf.upf.bench.running, []);
}
