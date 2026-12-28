//! How a phone gets its IPv6 address in a session (TS 23.501 §5.8.2.2.3): it asks for the prefix, and
//! puts the interface identifier behind it that it got with the session.

use alloc::boxed::Box;
use core::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};

use rusty_core_codec::{
    nas::sm::PduAddress,
    router::{Advertisement, Solicitation, address_in, link_local},
    session::SessionType,
    traffic::IpPacket,
};
use rusty_core_node::TimerId;
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, DataSession, Event, Host, Message, Phone, Registered, State, Timer, Uplink, ping::flow_of,
};

/// How long the phone waits for the first answer (`RTR_SOLICITATION_INTERVAL` of IETF RFC 4861 §10).
const FIRST_PAUSE: Duration = Duration::from_secs(4);
/// It waits twice as long each time, up to this (IETF RFC 7559 §2), but without the random part.
const LONGEST_PAUSE: Duration = Duration::from_secs(3600);

/// The IPv6 side of a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ipv6 {
    /// The interface identifier that the network gave to the phone.
    interface: u64,
    /// The address, once the phone knows its prefix.
    address: Option<Ipv6Addr>,
    /// The question, until it is answered.
    question: Option<Question>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Question {
    /// Whether the phone still waits for the answer to the first one.
    is_first: bool,
    pause: Duration,
    again: TimerId,
}

impl Ipv6 {
    /// What a session of this type needs. `None` if it has no IPv6.
    pub(crate) fn new(session_type: SessionType, address: Option<PduAddress>) -> Option<Box<Self>> {
        let has_ipv6 = matches!(session_type, SessionType::Ipv6 | SessionType::Ipv4v6);
        let (PduAddress::V6(interface) | PduAddress::V4v6(_, interface)) =
            address.filter(|_| has_ipv6)?
        else {
            return None;
        };
        Some(Box::new(Self {
            interface: u64::from_be_bytes(interface),
            address: None,
            question: None,
        }))
    }

    pub(crate) fn stop(&self, ctx: &mut Ctx<'_>) {
        if let Some(question) = self.question {
            ctx.cancel_timer(question.again);
        }
    }
}

impl DataSession {
    /// The IPv4 address of the phone, if it has one.
    #[must_use]
    pub const fn ipv4_address(&self) -> Option<Ipv4Addr> {
        match self.address {
            Some(PduAddress::V4(address) | PduAddress::V4v6(address, _)) => Some(address),
            Some(PduAddress::V6(_)) | None => None,
        }
    }

    /// The IPv6 address of the phone, if it has one and knows its prefix.
    #[must_use]
    pub fn ipv6_address(&self) -> Option<Ipv6Addr> {
        self.ipv6.as_deref()?.address
    }

    /// Which address of a host the phone uses: IPv6 if it can (IETF RFC 6724 §2.1), also if it does
    /// not know its own yet.
    pub(crate) const fn choose(&self, host: Host) -> IpAddr {
        match host {
            Host::One(address) => address,
            Host::Either { ipv6, .. } if self.ipv6.is_some() => IpAddr::V6(ipv6),
            Host::Either { ipv4, .. } => IpAddr::V4(ipv4),
        }
    }

    /// Whether the phone still waits for the answer to its first question. What it wants to send
    /// waits only for that one, so that it does not wait forever.
    pub(crate) fn waits_for_prefix(&self) -> bool {
        let question = self.ipv6.as_deref().and_then(|ipv6| ipv6.question);
        question.is_some_and(|question| question.is_first)
    }
}

impl Phone {
    /// Asks for the prefix of a session that has a user plane since now, if the phone needs one.
    pub(crate) fn ask_for_prefix(
        &self,
        registered: &mut Registered,
        id: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) {
        self.ask(registered, id, (true, FIRST_PAUSE), ctx);
    }

    /// Nobody answered. A phone without a user plane does not ask for one only because of this.
    pub(crate) fn ask_for_prefix_again(
        &self,
        mut registered: Registered,
        id: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) -> State {
        let session = registered.sessions.kept_mut(id);
        let question = session.and_then(|session| session.ipv6.as_deref()?.question);
        if let Some(Question { pause, .. }) = question {
            let pause = pause.saturating_mul(2).min(LONGEST_PAUSE);
            self.ask(&mut registered, id, (false, pause), ctx);
        }
        State::Registered(registered)
    }

    fn ask(
        &self,
        registered: &mut Registered,
        id: PduSessionId,
        (is_first, pause): (bool, Duration),
        ctx: &mut Ctx<'_>,
    ) {
        let can_send = registered.sessions.is_open_with_user_plane(id);
        let Some(session) = registered.sessions.kept_mut(id) else {
            return;
        };
        let flow = flow_of(&session.qos_rules);
        let Some(ipv6) = session.ipv6.as_deref_mut() else {
            return;
        };
        if ipv6.address.is_some() {
            return;
        }
        ipv6.stop(ctx);
        ipv6.question = Some(Question {
            is_first,
            pause,
            again: ctx.set_timer(pause, Timer::PrefixAnswer(id)),
        });
        let question = Solicitation {
            source: link_local(ipv6.interface),
        };
        if can_send
            && let Some(flow) = flow
            && let Some(octets) = question.encode()
        {
            let packet = IpPacket {
                octets,
                stands_for: None,
            };
            let uplink = Uplink::Data {
                session: id,
                flow,
                packet,
            };
            ctx.send(self.gnb, Message::Uplink(uplink));
        }
    }

    /// Takes a packet if it is the answer that the phone waits for.
    pub(crate) fn receive_prefix(
        &mut self,
        id: PduSessionId,
        packet: &IpPacket,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some(answer) = Advertisement::decode(&packet.octets) else {
            return false;
        };
        let State::Registered(registered) = &mut self.state else {
            return false;
        };
        let can_receive = registered.sessions.is_open_with_user_plane(id);
        let session = registered.sessions.kept_mut(id).filter(|_| can_receive);
        let Some(ipv6) = session.and_then(|session| session.ipv6.as_deref_mut()) else {
            return false;
        };
        if ipv6.question.is_none() || answer.destination != link_local(ipv6.interface) {
            return false;
        }
        ipv6.stop(ctx);
        ipv6.question = None;
        // The phone may choose another identifier here, but does not need to.
        let address = address_in(answer.prefix, ipv6.interface);
        ipv6.address = Some(address);
        ctx.emit(|| Event::AddressConfigured {
            session: id,
            address,
        });
        true
    }
}
