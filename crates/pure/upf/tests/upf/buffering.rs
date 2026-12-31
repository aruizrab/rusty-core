//! Packets wait for a phone that no gNB serves.

use std::net::Ipv4Addr;

use rusty_core_codec::{
    gtpu::Downlink,
    pfcp::{
        ApplyAction, AssociationReleaseRequest, BarId, Body, Cause, CreateBar, DownlinkDataReport,
        DownlinkDataServiceInformation, FailedRuleId, FarId, GateStatus, Message as Pfcp,
        ModificationFlags, NodeId as Name, PdrId, QerId, RemoveBar, ReportResponseFlags,
        ReportType, Seid, SessionDeletionRequest, SessionModificationRequest, SessionReportRequest,
        SessionReportResponse, UpdateBar, UpdateFar, UpdateQer, delivery::Datagram,
    },
    traffic::{Amount, Example, IpPacket},
};
use rusty_core_node::{Input, NodeId};
use rusty_core_types::Qfi;
use rusty_core_upf::{DropReason, Event, Message};

use crate::{bench::*, forwarding::*};

/// A packet to the phone, which is as long as its number says.
fn packet(number: u16) -> Vec<u8> {
    let mut packet = to_phone();
    packet.resize(packet.len() + usize::from(number), 0);
    let length = u16::try_from(packet.len()).unwrap();
    packet[2..4].copy_from_slice(&length.to_be_bytes());
    packet
}

fn one(packet: &[u8]) -> Amount {
    Amount {
        packets: 1,
        octets: packet.len() as u64,
    }
}

fn wait(action: ApplyAction) -> SessionModificationRequest {
    with(modification(), |request| {
        request.update_fars = vec![UpdateFar {
            action: Some(action),
            ..update_far(DOWNLINK.into(), None)
        }];
    })
}

fn forward() -> SessionModificationRequest {
    wait(ApplyAction::FORW)
}

/// What the UPF tells the SMF about a flow.
fn report(pdr: u16, flow: u8) -> SessionReportRequest {
    SessionReportRequest {
        kind: ReportType::DLDR,
        downlink_data: Some(DownlinkDataReport {
            pdrs: vec![PdrId(pdr)],
            information: vec![DownlinkDataServiceInformation {
                code_point: None,
                qfi: Some(Qfi::new(flow).unwrap()),
            }],
        }),
        usage: Vec::new(),
        error_indication: None,
        more_reports: None,
        overload: None,
    }
}

impl Running {
    /// The gNB does not serve the phone any more.
    pub(crate) fn waiting(action: ApplyAction) -> Self {
        let mut upf = Self::with(|_| {});
        assert_eq!(upf.change(wait(action)), []);
        upf
    }

    /// Returns what the UPF sends after the answer to the request.
    pub(crate) fn change(&mut self, request: SessionModificationRequest) -> Vec<(NodeId, Message)> {
        let octets = self.bench.encoded(Some(self.id), request);
        let mut sent = self.n4(octets);
        let (to, Message::N4(answer)) = sent.remove(0) else {
            panic!("no answer");
        };
        assert_eq!(to, SMF);
        match Pfcp::decode(&answer.0).unwrap().message.body {
            Body::SessionModificationResponse(answer) => {
                assert_eq!(answer.cause, Cause::RequestAccepted);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(self.bench.events.remove(0), Event::SessionModified(self.id));
        sent
    }

    fn n4(&mut self, octets: Vec<u8>) -> Vec<(NodeId, Message)> {
        let (from, message) = (SMF, Message::N4(Datagram(octets)));
        self.bench.input(Input::Message { from, message })
    }

    /// The packet waits, and the SMF does not hear about it.
    #[track_caller]
    fn keeps(&mut self, octets: Vec<u8>) {
        let (session, amount) = (self.id, one(&octets));
        assert_eq!(self.downlink(octets), []);
        assert_eq!(self.bench.events, [Event::Buffered { session, amount }]);
    }

    /// The packet waits, and the SMF hears about it. Returns the number of the report.
    #[track_caller]
    fn reports(&mut self, octets: Vec<u8>) -> u32 {
        self.reports_flow(octets, report(DOWNLINK, 9))
    }

    #[track_caller]
    fn reports_flow(&mut self, octets: Vec<u8>, report: SessionReportRequest) -> u32 {
        let (session, amount) = (self.id, one(&octets));
        let sent = self.downlink(octets);
        assert_eq!(self.bench.events, [Event::Buffered { session, amount }]);
        let [(SMF, Message::N4(datagram))] = &sent[..] else {
            panic!("{sent:?}");
        };
        let message = Pfcp::decode(&datagram.0).unwrap().message;
        assert_eq!(message.header.session, Some(REMOTE));
        assert_eq!(message.body, report.into());
        message.header.sequence
    }

    fn answer(&mut self, sequence: u32, cause: Cause, flags: ReportResponseFlags) {
        let response = SessionReportResponse {
            cause,
            offending_element: None,
            update_bar: None,
            flags,
        };
        let octets = Pfcp::session(self.id, sequence, response).encode().unwrap();
        assert_eq!(self.n4(octets), []);
    }

    fn gave_up(&self, packet: &[u8], reason: DropReason) -> Event {
        Event::Dropped {
            session: Some(self.id),
            reason,
            amount: one(packet),
        }
    }
}

fn at_gnb(octets: &[u8]) -> (NodeId, Message) {
    on_n3(AT_GNB, Downlink::new(Qfi::new(9).unwrap()), octets)
}

#[test]
fn packets_wait_and_go_out_in_their_order() {
    let mut upf = Running::waiting(ApplyAction::BUFF);
    upf.keeps(packet(1));
    upf.keeps(packet(2));
    // An example for several packets stays one.
    let amount = Amount {
        packets: 5,
        octets: 500,
    };
    let example = IpPacket {
        octets: packet(3),
        stands_for: Some(Example {
            over_ns: 1000,
            ..amount.into()
        }),
    };
    let message = Message::N6(example);
    let from = INTERNET;
    assert_eq!(upf.bench.input(Input::Message { from, message }), []);
    assert_eq!(upf.traffic().downlink, Amount::default());

    let sent = upf.change(forward());
    assert_eq!(sent[..2], [at_gnb(&packet(1)), at_gnb(&packet(2))]);
    let [_, _, (GNB, Message::N3(last))] = &sent[..] else {
        panic!("{sent:?}");
    };
    // Its packets came one after the other, and go on together.
    assert_eq!(last.stands_for, Some(amount.into()));
    assert_eq!(upf.bench.events, []);
    let traffic = upf.traffic();
    assert_eq!(traffic.downlink.packets, 7);
    assert_eq!(traffic.dropped, Amount::default());
    // Once.
    assert_eq!(upf.change(forward()), []);
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
}

#[test]
fn the_smf_hears_once_that_packets_wait() {
    let mut upf = Running::waiting(ApplyAction::BUFF | ApplyAction::NOCP);
    let sequence = upf.reports(packet(1));
    upf.keeps(packet(2));
    upf.answer(
        sequence,
        Cause::RequestAccepted,
        ReportResponseFlags::default(),
    );
    assert_eq!(upf.bench.events, []);
    upf.keeps(packet(3));

    // It asks again to be told.
    let again = wait(ApplyAction::BUFF | ApplyAction::NOCP);
    assert_eq!(upf.change(again), []);
    upf.reports(packet(4));
    let sent = [1, 2, 3, 4].map(|number| at_gnb(&packet(number)));
    assert_eq!(upf.change(forward()), sent);
}

#[test]
fn a_report_that_is_not_accepted_is_repeated_with_the_next_packet() {
    let mut upf = Running::waiting(ApplyAction::BUFF | ApplyAction::NOCP);
    let sequence = upf.reports(packet(1));
    let nothing = ReportResponseFlags::default();
    upf.answer(sequence, Cause::NoResourcesAvailable, nothing);
    assert_eq!(upf.bench.events, [Event::NotReported(upf.id)]);
    let sequence = upf.reports(packet(2));

    // The SMF gives up what waits.
    upf.answer(sequence, Cause::RequestAccepted, ReportResponseFlags::DROBU);
    let dropped = [1, 2].map(|number| upf.gave_up(&packet(number), DropReason::NotWanted));
    assert_eq!(upf.bench.events, dropped);
    assert_eq!(upf.change(forward()), []);
}

/// Issue #424.
#[test]
fn an_answer_from_before_a_change_of_the_rule_means_nothing() {
    let answers = [
        (Cause::NoResourcesAvailable, ReportResponseFlags::default()),
        (Cause::RequestAccepted, ReportResponseFlags::DROBU),
    ];
    for (cause, flags) in answers {
        let mut upf = Running::waiting(ApplyAction::BUFF | ApplyAction::NOCP);
        let old = upf.reports(packet(1));
        assert_eq!(upf.change(forward()), [at_gnb(&packet(1))]);
        let again = wait(ApplyAction::BUFF | ApplyAction::NOCP);
        assert_eq!(upf.change(again), []);
        let new = upf.reports(packet(2));

        upf.answer(old, cause, flags);
        assert_eq!(upf.bench.events, []);
        // The new report is still open, and what waits stays.
        upf.keeps(packet(3));
        upf.answer(
            new,
            Cause::NoResourcesAvailable,
            ReportResponseFlags::default(),
        );
        assert_eq!(upf.bench.events, [Event::NotReported(upf.id)]);
        upf.reports(packet(4));
        let sent = [2, 3, 4].map(|number| at_gnb(&packet(number)));
        assert_eq!(upf.change(forward()), sent);
    }
}

/// After the last repetition, nobody waits for an answer any more.
#[test]
fn a_report_without_an_answer_is_repeated_with_the_next_packet() {
    let mut upf = Running::waiting(ApplyAction::BUFF | ApplyAction::NOCP);
    upf.reports(packet(1));
    let repeated = |upf: &mut Running| {
        let timer = upf.bench.timers.pop().expect("the UPF waits for an answer");
        upf.bench.input(Input::Timer(timer)).len()
    };
    while repeated(&mut upf) == 1 {
        assert_eq!(upf.bench.events, []);
    }
    assert_eq!(upf.bench.events, [Event::NotReported(upf.id)]);
    upf.reports(packet(2));
}

/// TS 29.244 §5.2.3.1.
#[test]
fn the_smf_hears_once_about_each_flow() {
    let action = ApplyAction::BUFF | ApplyAction::NOCP;
    let web = |number: u16| {
        let mut web = udp((SERVER, HTTPS), (PHONE, 40_000));
        web.resize(web.len() + usize::from(number), 0);
        let length = u16::try_from(web.len()).unwrap();
        web[2..4].copy_from_slice(&length.to_be_bytes());
        web
    };
    let mut upf = Running::with(with_web_flow);
    let both = with(wait(action), |request| {
        let mut other = request.update_fars[0].clone();
        other.id = FarId(12);
        request.update_fars.push(other);
    });
    assert_eq!(upf.change(both), []);
    upf.reports(packet(1));
    upf.reports_flow(web(1), report(12, 5));
    upf.keeps(packet(2));
    upf.keeps(web(2));

    // Only the rule of the first flow changes.
    assert_eq!(upf.change(wait(action)), []);
    upf.reports(packet(3));
    upf.keeps(web(3));
}

#[test]
fn only_so_many_packets_wait() {
    let mut upf = Running::waiting(ApplyAction::BUFF);
    for _ in 0..32 {
        upf.keeps(to_phone());
    }
    assert_eq!(upf.downlink(to_phone()), []);
    let full = upf.gave_up(&to_phone(), DropReason::BufferFull);
    assert_eq!(upf.bench.events, [full]);
    let no_room = one(&to_phone());
    assert_eq!([upf.traffic().no_room, upf.traffic().dropped], [no_room; 2]);
    assert_eq!(upf.change(forward()).len(), 32);
}

/// Sends packets of 65,000 octets to phones that nobody serves, a new one for every 32 packets, until
/// there is no room for one. Returns the sessions, and how many packets wait.
fn fill(bench: &mut Bench, first: u32) -> (Vec<Seid>, usize) {
    let (mut sessions, mut kept) = (Vec::new(), 0);
    loop {
        let phone = Ipv4Addr::from_bits(PHONE.to_bits() + first + kept / 32);
        if kept % 32 == 0 {
            let response = bench.establish(session(phone));
            assert_eq!(response.cause, Cause::RequestAccepted);
            let id = response.up_seid.unwrap().seid;
            bench.modify(id, wait(ApplyAction::BUFF));
            sessions.push(id);
        }
        let mut octets = udp((SERVER, 53), (phone, 40_000));
        octets.resize(65_000, 0);
        octets[2..4].copy_from_slice(&65_000_u16.to_be_bytes());
        let (from, amount) = (INTERNET, one(&octets));
        let packet = IpPacket {
            octets,
            stands_for: None,
        };
        let message = Message::N6(packet);
        bench.input(Input::Message { from, message });
        let id = sessions[sessions.len() - 1];
        if bench.events
            == [(Event::Buffered {
                session: id,
                amount,
            })]
        {
            kept += 1;
            continue;
        }
        let full = Event::Dropped {
            session: Some(id),
            reason: DropReason::AllBuffersFull,
            amount,
        };
        assert_eq!(bench.events, [full]);
        let mut found = bench.upf.sessions().filter(|(it, _)| *it == id);
        assert_eq!(found.next().unwrap().1.traffic().no_room, amount);
        return (sessions, kept as usize);
    }
}

/// 64 MiB, and each packet counts for 100 octets more than it has. Whatever way packets stop
/// waiting, there is room again for exactly as many.
#[test]
fn the_packets_of_all_sessions_have_a_limit() {
    let mut bench = Bench::associated();
    bench.saves = false;
    let (sessions, kept) = fill(&mut bench, 0);
    assert_eq!(kept, (64 << 20) / 65_100);

    let octets = bench.encoded(Some(sessions[0]), forward());
    let (from, message) = (SMF, Message::N4(Datagram(octets)));
    // The answer comes first.
    assert_eq!(bench.input(Input::Message { from, message }).len(), 1 + 32);
    assert_eq!(fill(&mut bench, 1000).1, 32);

    bench.modify(sessions[1], wait(ApplyAction::DROP));
    assert_eq!(fill(&mut bench, 2000).1, 32);

    let flags = |it: &mut SessionModificationRequest| it.flags = ModificationFlags::DROBU;
    bench.modify(sessions[2], with(modification(), flags));
    assert_eq!(fill(&mut bench, 3000).1, 32);

    bench.ask(SMF, Some(sessions[3]), SessionDeletionRequest {});
    assert_eq!(fill(&mut bench, 4000).1, 32);

    // A change of something else frees nothing.
    bench.modify(sessions[4], wait(ApplyAction::BUFF));
    assert_eq!(fill(&mut bench, 5000).1, 0);
}

#[test]
fn what_waits_is_dropped_if_the_smf_says_so() {
    let ends: [(SessionModificationRequest, DropReason); 2] = [
        (wait(ApplyAction::DROP), DropReason::Rule),
        (
            with(modification(), |it| it.flags = ModificationFlags::DROBU),
            DropReason::NotWanted,
        ),
    ];
    for (request, reason) in ends {
        let mut upf = Running::waiting(ApplyAction::BUFF);
        upf.keeps(packet(1));
        assert_eq!(upf.change(request), []);
        assert_eq!(upf.bench.events, [upf.gave_up(&packet(1), reason)]);
        assert_eq!(upf.traffic().dropped, one(&packet(1)));
        let is_not_wanted = reason == DropReason::NotWanted;
        let not_wanted = is_not_wanted.then(|| one(&packet(1)));
        assert_eq!(upf.traffic().not_wanted, not_wanted.unwrap_or_default());
        assert_eq!(upf.change(forward()), []);
    }

    let mut upf = Running::waiting(ApplyAction::BUFF);
    upf.keeps(packet(1));
    let dropped = upf.gave_up(&packet(1), DropReason::NotWanted);
    upf.bench.ask(SMF, Some(upf.id), SessionDeletionRequest {});
    assert_eq!(upf.bench.events, [dropped, Event::SessionDeleted(upf.id)]);

    let mut upf = Running::waiting(ApplyAction::BUFF);
    upf.keeps(packet(1));
    let dropped = upf.gave_up(&packet(1), DropReason::NotWanted);
    let release = AssociationReleaseRequest {
        node: Name::Name("smf.example".into()),
    };
    upf.bench.ask(SMF, None, release);
    assert_eq!(upf.bench.events[0], dropped);
    assert_eq!(upf.bench.upf.sessions().count(), 0);
}

/// A closed gate drops packets before they could wait, and also those that wait already.
#[test]
fn a_gate_also_counts_for_packets_that_wait() {
    let mut upf = Running::waiting(ApplyAction::BUFF);
    upf.keeps(packet(1));
    let close = with(modification(), |request| {
        request.update_qers = vec![UpdateQer {
            id: QerId(1),
            correlation: None,
            gate: Some(GateStatus {
                uplink_open: true,
                downlink_open: false,
            }),
            maximum: None,
            guaranteed: None,
            qfi: None,
            reflective: None,
            paging_policy: None,
            averaging_window: None,
        }];
    });
    assert_eq!(upf.change(close), []);
    let dropped = [upf.gave_up(&packet(1), DropReason::GateClosed)];
    assert_eq!(upf.bench.events, dropped);
    assert_eq!(upf.downlink(packet(1)), []);
    assert_eq!(upf.bench.events, dropped);
}

#[test]
fn a_session_has_at_most_one_empty_buffering_rule() {
    let bar = |id| CreateBar {
        id: BarId(id),
        packets: None,
    };
    let why = |id| (FAILURE, Some(FailedRuleId::Bar(BarId(id))));
    let mut upf = Running::with(|request| {
        request.bar = Some(bar(1));
        request.fars[1].bar = Some(BarId(1));
    });
    let id = upf.id;
    let refused: [(SessionModificationRequest, u8); 4] = [
        (with(modification(), |it| it.create_bar = Some(bar(2))), 2),
        (
            with(modification(), |it| {
                it.remove_bar = Some(RemoveBar { id: BarId(2) });
            }),
            2,
        ),
        (
            with(modification(), |it| {
                let (id, packets) = (BarId(2), None);
                it.update_bar = Some(UpdateBar { id, packets });
            }),
            2,
        ),
        (
            with(modification(), |it| {
                let (id, packets) = (BarId(1), Some(9));
                it.update_bar = Some(UpdateBar { id, packets });
            }),
            1,
        ),
    ];
    for (request, number) in refused {
        upf.bench.refuses_to_modify(id, request, why(number));
    }
    let replaced = with(modification(), |it| {
        it.remove_bar = Some(RemoveBar { id: BarId(1) });
        it.create_bar = Some(bar(2));
    });
    assert_eq!(upf.change(replaced), []);
    let (_, session) = upf.bench.upf.sessions().next().unwrap();
    assert_eq!(session.rules().bar, Some(BarId(2)));
    assert_eq!(session.rules().fars[&FarId(DOWNLINK.into())].bar, None);
}
