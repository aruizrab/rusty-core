//! Tells phones their IPv6 prefix, like a router (TS 23.501 §5.8.2.2.3). The question and the answer
//! go through the UPF at the data network (TS 29.244 §5.3.1).

use alloc::{boxed::Box, vec::Vec};
use core::net::{Ipv4Addr, Ipv6Addr};

use rusty_core_codec::{
    gtpu::{Message as TunnelMessage, Packet},
    pfcp::{Addresses, Seid, Tunnel},
    router::{Advertisement, Solicitation, link_local},
    session::SessionType,
    traffic::TunnelDatagram,
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::Teid;
use serde::{Deserialize, Serialize};

use super::UserPlane;
use crate::{Event, Message, Smf, policy::Terms, rules::PHONE_INTERFACE};

/// The interface identifier of the SMF, for its link-local address.
const INTERFACE: u64 = 1;

/// What a session with IPv6 needs besides the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Router {
    /// The first address of the prefix of the phone.
    pub(super) prefix: Ipv6Addr,
    /// Whether the phone has no IPv4 address.
    pub(super) is_only_ipv6: bool,
    /// The tunnel of the UPF for the answers, once it is known.
    pub(super) answers: Option<Teid>,
    /// The phone asked before the UPF knew the way to it. It gets the answer as soon as it does.
    pub(super) is_owed: bool,
}

impl UserPlane {
    /// The addresses of the phone, if this is the UPF at the data network.
    pub(super) fn addresses(&self) -> Option<Addresses> {
        let address = self.address?;
        Some(match self.router.as_deref() {
            None => Addresses::V4(address),
            Some(router) if router.is_only_ipv6 => Addresses::V6(router.prefix),
            Some(router) => Addresses::Both(address, router.prefix),
        })
    }
}

impl Smf {
    /// What a session with this address needs for its type.
    pub(super) fn router_for(&self, terms: &Terms, address: Ipv4Addr) -> Option<Box<Router>> {
        let is_only_ipv6 = match terms.session_type {
            SessionType::Ipv6 => true,
            SessionType::Ipv4v6 => false,
            _ => return None,
        };
        let prefix = self.config.prefixes.to_bits() >> 96 << 96;
        let prefix = prefix | u128::from(address.to_bits()) << 64;
        Some(Box::new(Router {
            prefix: Ipv6Addr::from_bits(prefix),
            is_only_ipv6,
            answers: None,
            is_owed: false,
        }))
    }

    /// The tunnel in which the UPF passes on what the phone of this session asks. Its number is the
    /// last part of the name of the session. The first part is the time of the start, so sessions
    /// share a number only if there are 2^32 between them.
    pub(super) fn tunnel_for_questions(&self, session: Seid) -> Tunnel {
        let [_, _, _, _, a, b, c, d] = session.0.to_be_bytes();
        Tunnel {
            teid: Teid(u32::from_be_bytes([a, b, c, d])),
            addresses: Addresses::V4(self.config.address),
        }
    }

    /// The session that has this tunnel.
    fn session_of_tunnel(&self, teid: Teid) -> Seid {
        Seid(u64::from(self.started.0) << 32 | u64::from(teid.0))
    }

    /// A UPF passes on what a phone sent to all routers. Phones ask again if nobody answers.
    pub(crate) fn receive_from_phone(
        &mut self,
        upf: NodeId,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.who_asks(upf, datagram);
        let plane = session.and_then(|id| Some((id, self.data_sessions.user_planes.get_mut(&id)?)));
        let Some((session, router, context)) =
            plane.and_then(|(id, plane)| Some((id, plane.router.as_deref_mut()?, plane.context?)))
        else {
            return ctx.emit(|| Event::Ignored);
        };
        let data = self.data_sessions.contexts.get(&context);
        router.is_owed = data.is_some_and(|data| !data.is_registered);
        if !router.is_owed {
            self.advertise(session, ctx);
        }
    }

    /// The UPF at the data network knows the way to the phone now.
    pub(super) fn advertise_if_owed(&mut self, session: Seid, ctx: &mut Ctx<'_, Self>) {
        let plane = self.data_sessions.user_planes.get_mut(&session);
        let router = plane.and_then(|plane| plane.router.as_deref_mut());
        if router.is_some_and(|router| core::mem::take(&mut router.is_owed)) {
            self.advertise(session, ctx);
        }
    }

    /// The session of a phone that asks for its prefix.
    fn who_asks(&self, upf: NodeId, datagram: &TunnelDatagram) -> Option<Seid> {
        let packet = Packet::decode(&datagram.octets).ok()?;
        let TunnelMessage::Data(question) = packet.message else {
            return None;
        };
        let session = self.session_of_tunnel(packet.teid);
        self.sessions.get(&session).filter(|it| it.upf == upf)?;
        Solicitation::decode(question).map(|_| session)
    }

    /// Tells the phone of this session its prefix.
    fn advertise(&self, session: Seid, ctx: &mut Ctx<'_, Self>) {
        let upf = self.sessions.get(&session).map(|session| session.upf);
        let plane = self.data_sessions.user_planes.get(&session);
        let answer = plane.and_then(|plane| plane.router.as_deref()?.answer());
        if let (Some(upf), Some(answer)) = (upf, answer) {
            ctx.send(upf, Message::N4u(TunnelDatagram::new(answer)));
        }
    }
}

impl Router {
    /// The prefix, in the tunnel of the UPF.
    fn answer(&self) -> Option<Vec<u8>> {
        let answer = Advertisement {
            source: link_local(INTERFACE),
            // Nobody else is on this link.
            destination: link_local(PHONE_INTERFACE),
            prefix: self.prefix,
        };
        let packet = Packet {
            teid: self.answers?,
            sequence: None,
            container: None,
            message: TunnelMessage::Data(&answer.encode()?),
        };
        packet.encode().ok()
    }
}
