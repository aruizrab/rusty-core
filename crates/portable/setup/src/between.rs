//! What stands between the nodes of a run.

use rusty_core_codec::traffic::Departure;
use rusty_core_gnb::{self as gnb, Uplink};
use rusty_core_node::{EventKind, Input, NodeId, RunEvent, Time};
use rusty_core_nsacf as nsacf;
use rusty_core_sim::{
    Action, Carried, Hook, Interference, Nodes, Released, Report, Reports, Sending, Tampering,
};
use rusty_core_ue as ue;
use serde::{Deserialize, Serialize};

use crate::{
    AnyNode, Event, Expected, Faults, Message, Timer,
    limits::Limits,
    measurements::Measurements,
    timeline::{Links, Timeline},
};

/// Makes the steps of a scenario happen, lets messages wait where the network is full, and measures the nodes. It is
/// saved with the run.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Between {
    /// What should come out of what the phones were told so far.
    pub expected: Expected,
    pub(crate) timeline: Timeline,
    pub(crate) faults: Faults,
    pub(crate) limits: Limits,
    pub(crate) measurements: Measurements,
}

impl Hook<AnyNode> for Between {
    fn sending(&mut self, sending: &Sending<'_, Message>) -> Vec<Interference<Message>> {
        if let Some(fault) = self.timeline.cut_by(sending.from, sending.to) {
            let tampering = Tampering::Drop;
            return vec![Interference { fault, tampering }];
        }
        self.faults.sending(sending)
    }

    fn next_time(&self) -> Option<Time> {
        self.timeline.next_time()
    }

    fn gives_way(&self) -> bool {
        self.timeline.gives_way()
    }

    fn act(&mut self, now: Time, nodes: &dyn Nodes<AnyNode>) -> Option<Action<AnyNode>> {
        let links = &mut Links {
            faults: &mut self.faults,
            limits: &mut self.limits,
        };
        self.timeline.act(now, nodes, links, &mut self.expected)
    }

    fn leave(
        &mut self,
        now: Time,
        at: Time,
        mut carried: Carried<Message>,
        nodes: &dyn Nodes<AnyNode>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<(Time, Carried<Message>)> {
        note_departure(now, carried.from, &mut carried.message);
        self.limits.leave(now, at, carried, nodes, reports)
    }

    fn arrive(
        &mut self,
        now: Time,
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        self.limits.arrive(now, carried, reports)
    }

    fn next_release(&self) -> Option<Time> {
        self.limits.next_release()
    }

    fn release(
        &mut self,
        now: Time,
        nodes: &dyn Nodes<AnyNode>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Released<Message>> {
        self.limits.release(now, nodes, reports)
    }

    fn restarted(
        &mut self,
        now: Time,
        node: NodeId,
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        self.limits.restarted(now, node, reports)
    }

    fn give_up(
        &mut self,
        now: Time,
        between: [NodeId; 2],
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        self.limits.give_up(now, between, reports)
    }

    fn last_kept(&self, now: Time, node: NodeId, peer: NodeId) -> Option<Time> {
        self.limits.last_kept(now, node, peer)
    }

    fn is_silent(&self, node: NodeId) -> bool {
        self.timeline.is_starting(node)
    }

    fn weaker_by(&self, now: Time, node: NodeId) -> u16 {
        self.timeline.weaker_by(now, node)
    }

    fn keeps(&self) -> usize {
        self.limits.keeps()
    }

    fn observes(&self) -> bool {
        true
    }

    fn observe(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> bool {
        self.timeline.observe(event);
        let is_excused = self.expected.observe(event);
        match &event.kind {
            EventKind::Reported(Event::Phone(ue::Event::Measured { sinr, second, .. })) => {
                let second = second.map(|second| (second.gnb, second.sinr));
                self.limits.heard(event.node, *sinr, second);
            }
            EventKind::Reported(Event::Phone(ue::Event::RadioLinkFailed { .. })) => {
                self.expected.loses_link(event.node, event.time);
            }
            EventKind::Reported(Event::Phone(ue::Event::Registered { .. })) => {
                self.expected.registered(event.node, event.time);
            }
            EventKind::Reported(Event::Phone(ue::Event::NoCell)) => {
                self.expected.goes_away(event.node);
            }
            EventKind::Reported(Event::Phone(ue::Event::CellFound { .. })) => {
                self.expected.absences.end(event.node, event.time);
            }
            EventKind::Reported(Event::Phone(
                report @ (ue::Event::PingNotAnswered { .. } | ue::Event::PingNotSent { .. }),
            )) => {
                let is_sent = matches!(report, ue::Event::PingNotAnswered { .. });
                let absences = &mut self.expected.absences;
                absences.ping_failed(event.node, is_sent, event.time);
            }
            EventKind::Reported(Event::Gnb(
                gnb::Event::PhoneConnected { phone, .. } | gnb::Event::PhoneRejected { phone, .. },
            )) => {
                self.expected.reaches_gnb(*phone);
            }
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneReleased {
                phone,
                reason: gnb::ReleaseReason::PhoneSilent,
                ..
            })) => self.limits.lost(event.time, event.node, *phone),
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneReleased { phone, .. }))
                if self.timeline.is_leaving(event.node) =>
            {
                // What was on its way then is lost, and what the phone was told may come to nothing.
                self.expected.uncount(*phone);
                self.expected.absences.end(*phone, event.time);
            }
            EventKind::Reported(report) if report.is_above_rate() => {
                self.expected.has_dropped = true;
            }
            EventKind::Reported(Event::Nsacf(nsacf::Event::Full { member, .. })) => {
                self.expected.turned_away(member.supi);
            }
            EventKind::Input(Input::Message { from, message }) => {
                let message = message.with_keys();
                (self.limits).received(event.time, *from, event.node, message);
            }
            _ => {}
        }
        self.measurements.add(event);
        is_excused
    }

    fn next_report(&self) -> Option<Time> {
        self.measurements.next_report()
    }

    fn report(&mut self) -> Vec<Report<Event>> {
        self.measurements.report(&mut self.limits)
    }
}

/// Notes when user packets begin their way between a UPF and a phone, so that the measurements know how long it took.
fn note_departure(now: Time, from: NodeId, message: &mut Message) {
    let (departure, session, stands_for) = match message {
        // One that a gNB or a UPF only passes on has set out before.
        Message::N3(datagram) => (&mut datagram.departure, None, datagram.stands_for),
        Message::Uplink(Uplink::Data {
            session, packet, ..
        }) => (&mut packet.departure, Some(*session), packet.stands_for),
        _ => return,
    };
    departure.get_or_insert_with(|| Box::new(Departure::new(from, session, now, stands_for)));
}
