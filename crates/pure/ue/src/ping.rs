//! Pings to hosts in data networks (IETF RFC 792).

use core::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::{
    icmp::{Echo, EchoKind, ICMP},
    nas::sm::{Direction, PduAddress, QosRule},
    traffic::{Amount, IpPacket, Ipv4Header},
};
use rusty_core_node::{Time, TimerId};
use rusty_core_types::{PduSessionId, Qfi, collections::BTreeMap};
use serde::{Deserialize, Serialize};

use crate::{Ctx, DataSession, Event, Message, Phone, SendFailure, State, Timer, Uplink};

/// How long the phone waits for an answer. This is our choice.
pub const PING_TIMEOUT: Duration = Duration::from_secs(10);
/// What a ping carries, as many octets as is usual.
const DATA: [u8; 56] = [0xA5; 56];

/// The pings of a phone.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Pings {
    /// The number of the last one.
    last: u16,
    /// Those without an answer so far, by their number.
    waiting: BTreeMap<u16, Waiting>,
    answered: u64,
    #[serde(default)]
    not_sent: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Waiting {
    session: PduSessionId,
    /// The address of the phone in that session.
    from: Ipv4Addr,
    to: Ipv4Addr,
    /// When the phone was told to send it.
    asked: Time,
    answer_due: TimerId,
}

impl Pings {
    pub(crate) const fn answered(&self) -> u64 {
        self.answered
    }

    pub(crate) const fn not_sent(&self) -> u64 {
        self.not_sent
    }

    pub(crate) const fn count_not_sent(&mut self) {
        self.not_sent = self.not_sent.saturating_add(1);
    }

    pub(crate) fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// The phone does not wait for any answer more.
    pub(crate) fn forget(&mut self, ctx: &mut Ctx<'_>) {
        for (_, ping) in core::mem::take(&mut self.waiting) {
            ctx.cancel_timer(ping.answer_due);
        }
    }
}

/// The flow for a packet of a session with IP packets (TS 24.501 §6.2.5.1.3): that of the
/// first rule that matches, if any does. One filter that matches is enough.
fn flow_of(rules: &[QosRule], packet: &Ipv4Header) -> Option<Qfi> {
    let matching = rules.iter().filter(|rule| {
        let mut filters = rule.filters.iter();
        filters.any(|filter| {
            filter.direction != Direction::Downlink && filter.matches.fit_from_phone(packet)
        })
    });
    let first = matching.min_by_key(|rule| rule.precedence)?;
    Some(first.flow)
}

/// What a flow is chosen by for a ping to this host.
pub(crate) const fn header(to: Ipv4Addr) -> Ipv4Header {
    Ipv4Header {
        traffic_class: 0,
        protocol: ICMP,
        source: Ipv4Addr::UNSPECIFIED,
        destination: to,
        ports: None,
    }
}

impl DataSession {
    const fn ipv4_address(&self) -> Option<Ipv4Addr> {
        match self.address {
            Some(PduAddress::V4(address) | PduAddress::V4v6(address, _)) => Some(address),
            Some(PduAddress::V6(_)) | None => None,
        }
    }
}

impl Phone {
    /// An open session that can carry packets.
    fn usable_session(&self, id: PduSessionId) -> Result<&DataSession, SendFailure> {
        let State::Registered(registered) = &self.state else {
            return Err(SendFailure::NotRegistered);
        };
        let mut sessions = registered.sessions.open();
        let found = sessions.find(|(other, _)| *other == id);
        let (_, session) = found.ok_or(SendFailure::NotOpen)?;
        (registered.sessions.has_user_plane(id) && !self.is_resting())
            .then_some(session)
            .ok_or(SendFailure::NoUserPlane)
    }

    /// The address for IPv4 packets that the phone sends in a session.
    pub(crate) fn way_out(&self, session: PduSessionId) -> Result<Ipv4Addr, SendFailure> {
        let open = self.usable_session(session)?;
        open.ipv4_address().ok_or(SendFailure::NoIpv4Address)
    }

    /// The address and the flow for packets with this header, whatever it says about who sends them.
    pub(crate) fn way_of(
        &self,
        session: PduSessionId,
        packet: Ipv4Header,
    ) -> Result<(Ipv4Addr, Qfi), SendFailure> {
        let open = self.usable_session(session)?;
        let source = open.ipv4_address().ok_or(SendFailure::NoIpv4Address)?;
        let packet = Ipv4Header { source, ..packet };
        let flow = flow_of(&open.qos_rules, &packet).ok_or(SendFailure::NoFlow)?;
        Ok((source, flow))
    }

    /// The flow for packets that no other rule is about (TS 24.501 §6.2.5.1.1.2).
    pub(crate) fn default_flow(&self, session: PduSessionId) -> Option<Qfi> {
        let open = self.usable_session(session).ok()?;
        let rule = open.qos_rules.iter().find(|rule| rule.default)?;
        Some(rule.flow)
    }

    /// Sends a ping, which the phone was told to send at `asked`.
    pub(crate) fn ping(
        &mut self,
        (session, to): (PduSessionId, Ipv4Addr),
        asked: Time,
        (from, flow): (Ipv4Addr, Qfi),
        ctx: &mut Ctx<'_>,
    ) {
        self.pings.last = self.pings.last.wrapping_add(1);
        let number = self.pings.last;
        let ping = Echo {
            kind: EchoKind::Request,
            source: from,
            destination: to,
            identifier: u16::from(session.get()),
            sequence: number,
            data: &DATA,
        };
        let packet = IpPacket {
            octets: ping.encode().expect("a ping is short"),
            stands_for: None,
            departure: None,
        };
        let waiting = Waiting {
            session,
            from,
            to,
            asked,
            answer_due: ctx.set_timer(PING_TIMEOUT, Timer::PingAnswer(number)),
        };
        // After 65,536 pings, the numbers start again.
        if let Some(old) = self.pings.waiting.insert(number, waiting) {
            ctx.cancel_timer(old.answer_due);
            old.report_silence(ctx);
        }
        self.send_packet(session, flow, packet, ctx);
    }

    /// From now on, it sends no more than its data sessions may.
    pub const fn enforce_rates(&mut self) {
        self.enforces_rates = true;
    }

    /// Sends a packet in a session that can carry packets, or as much of what it stands for as the session may
    /// send now. Returns how much that was, which can be nothing.
    pub(crate) fn send_packet(
        &mut self,
        session: PduSessionId,
        flow: Qfi,
        mut packet: IpPacket,
        ctx: &mut Ctx<'_>,
    ) -> Amount {
        let mut amount = packet.amount();
        if self.enforces_rates
            && let State::Registered(registered) = &mut self.state
            && let Some((limit, sent, slice)) = registered.sessions.rate(session, flow)
        {
            let all = packet.traffic();
            amount = sent.pass(limit, ctx.now(), all);
            let rest = all.amount.minus(amount);
            if rest.packets > 0 {
                ctx.emit(|| Event::AboveRate {
                    session,
                    slice,
                    amount: rest,
                });
            }
            if amount.packets == 0 {
                return amount;
            }
            packet.stands_for = packet.stands_for.map(|all| all.first(amount));
        }
        let uplink = Uplink::Data {
            session,
            flow,
            packet,
        };
        ctx.send(self.gnb_for(session), Message::Uplink(uplink));
        amount
    }

    /// A packet arrived in a session. The phone only understands answers to its pings, and
    /// traffic that it asked for.
    pub(crate) fn receive_packet(
        &mut self,
        session: PduSessionId,
        packet: &IpPacket,
        ctx: &mut Ctx<'_>,
    ) {
        let answered = match (self.usable_session(session), Echo::decode(&packet.octets)) {
            (Ok(_), Some(echo)) => self.pings.take_answered(session, &echo),
            _ => None,
        };
        let Some(ping) = answered else {
            let is_ours = self.receive_traffic(session, packet, ctx);
            self.end_again(session, packet, is_ours, ctx);
            if !is_ours {
                ctx.emit(|| Event::PacketDropped { session });
            }
            return;
        };
        ctx.cancel_timer(ping.answer_due);
        let after = ctx.now().since(ping.asked);
        ctx.emit(|| Event::PingAnswered {
            session,
            by: ping.to,
            after,
        });
    }

    /// No answer came in time.
    pub(crate) fn give_up_ping(&mut self, number: u16, ctx: &mut Ctx<'_>) {
        if let Some(ping) = self.pings.waiting.remove(&number) {
            ping.report_silence(ctx);
        }
    }
}

impl Pings {
    /// Takes out the ping that this is the answer to, and counts it.
    fn take_answered(&mut self, session: PduSessionId, echo: &Echo<'_>) -> Option<Waiting> {
        let ping = self.waiting.get(&echo.sequence)?;
        let fits = echo.kind == EchoKind::Reply
            && session == ping.session
            && echo.identifier == u16::from(session.get())
            && (echo.source, echo.destination) == (ping.to, ping.from)
            && echo.data == DATA;
        if !fits {
            return None;
        }
        self.answered += 1;
        self.waiting.remove(&echo.sequence)
    }
}

impl Waiting {
    fn report_silence(&self, ctx: &mut Ctx<'_>) {
        ctx.emit(|| Event::PingNotAnswered {
            session: self.session,
            by: self.to,
        });
    }
}

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};

    use rusty_core_codec::nas::sm::{Matches, PacketFilter};

    use super::*;

    fn rule(precedence: u8, flow: u8, filters: Vec<(Direction, Matches)>) -> QosRule {
        let filters = filters.into_iter().zip(0..);
        QosRule {
            id: precedence,
            default: false,
            filters: filters
                .map(|((direction, matches), id)| PacketFilter {
                    id,
                    direction,
                    matches,
                })
                .collect(),
            precedence,
            flow: Qfi::new(flow).unwrap(),
        }
    }

    #[test]
    fn the_rule_with_the_lowest_precedence_gives_the_flow() {
        use Direction::{Both, Downlink, Uplink};
        // A packet of UDP to port 53.
        let packet = Ipv4Header {
            traffic_class: 0,
            protocol: 17,
            source: Ipv4Addr::new(10, 0, 0, 1),
            destination: Ipv4Addr::new(198, 51, 100, 1),
            ports: Some((40_000, 53)),
        };
        let udp = || Matches::Components(vec![0x30, 17]);
        let tcp = || Matches::Components(vec![0x30, 6]);
        let last = rule(255, 1, vec![(Both, Matches::All)]);
        let first = rule(3, 2, vec![(Uplink, udp())]);
        let other_way = rule(1, 3, vec![(Downlink, udp())]);
        let other = rule(2, 4, vec![(Both, tcp())]);
        let one_of_two = rule(2, 5, vec![(Both, tcp()), (Uplink, udp())]);
        for (rules, flow) in [
            (vec![last.clone()], Some(1)),
            (vec![last.clone(), first.clone()], Some(2)),
            (
                vec![last.clone(), other_way.clone(), first.clone()],
                Some(2),
            ),
            (vec![last.clone(), other.clone(), first], Some(2)),
            (vec![last, other.clone()], Some(1)),
            (vec![other_way.clone(), one_of_two], Some(5)),
            (vec![other_way, other], None),
            (vec![], None),
        ] {
            let found = flow_of(&rules, &packet);
            assert_eq!(found.map(Qfi::get), flow, "{rules:?}");
        }
    }
}
