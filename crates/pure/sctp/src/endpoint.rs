//! One port with its addresses, and what arrives there.

use alloc::vec::Vec;
use core::fmt;
use core::net::{IpAddr, SocketAddr};
use core::ops::ControlFlow;

use rand_core::Rng;
use rusty_core_node::Time;
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};

use crate::association::Association;
use crate::config::{Config, InvalidConfig};
use crate::cookie::{Cookie, Signer};
use crate::event::{Action, AssociationId, CloseReason, Ctx, Datagram, Event, Message};
use crate::packet::cause::{self, Code};
use crate::packet::{Builder, Chunk, Init, Packet, Parameter, ParameterKind};

/// The least room for messages that a peer may offer (RFC 9260 §3.3.2).
pub(crate) const MIN_WINDOW: u32 = 1500;
/// How many addresses of a peer to use. A stranger can list addresses of others, and each
/// one gets a heartbeat.
const MAX_PEER_ADDRESSES: usize = 8;

/// One port on one or more addresses, with all its associations.
///
/// See the [crate](crate) for how to run it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Endpoint {
    local: Local,
    signer: Signer,
    associations: BTreeMap<AssociationId, Association>,
    /// Finds associations by any address and port of their peer. Several can name the same
    /// one, because a peer can list addresses that are not its own.
    by_peer: BTreeSet<(SocketAddr, AssociationId)>,
    next_id: AssociationId,
}

/// What the endpoint is by itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Local {
    pub(crate) config: Config,
    pub(crate) addresses: Vec<IpAddr>,
    pub(crate) port: u16,
}

/// Why an association cannot be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectError {
    /// There is no address of the peer, or one that is not for a single host, or of a
    /// family of which the endpoint has none.
    Address,
    /// The port is zero.
    Port,
    /// There already is an association with one of the addresses.
    Exists,
    /// There are as many associations as the endpoint can have.
    TooMany,
}

/// Why a message cannot be sent. Nothing of it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    /// The association is not open, or is closing.
    NotOpen,
    /// The association does not have this stream.
    Stream,
    /// The message is empty.
    Empty,
    /// The message is longer than [`Config::max_message`].
    TooLong,
    /// Too much waits for an acknowledgement. Try again later.
    Full,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Address => "the peer has no address that this endpoint can reach",
            Self::Port => "the peer needs a port",
            Self::Exists => "there already is an association with this peer",
            Self::TooMany => "there are too many associations",
        })
    }
}

impl core::error::Error for ConnectError {}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotOpen => "the association is not open",
            Self::Stream => "the association does not have this stream",
            Self::Empty => "the message is empty",
            Self::TooLong => "the message is too long",
            Self::Full => "too much waits for an acknowledgement",
        })
    }
}

impl core::error::Error for SendError {}

impl Endpoint {
    /// Makes an endpoint. `addresses` are all of ours that peers may use. The key that signs
    /// cookies comes from `rng`.
    ///
    /// # Errors
    ///
    /// If there is no address or one is there twice, or something in `config` is out of range.
    pub fn new(
        addresses: Vec<IpAddr>,
        port: u16,
        config: Config,
        rng: &mut dyn Rng,
    ) -> Result<Self, InvalidConfig> {
        config.check()?;
        let different: BTreeSet<_> = addresses.iter().collect();
        if addresses.is_empty()
            || different.len() < addresses.len()
            || !addresses.iter().all(is_host)
        {
            return Err(InvalidConfig::Address);
        }
        if port == 0 {
            return Err(InvalidConfig::Port);
        }
        Ok(Self {
            local: Local {
                config,
                addresses,
                port,
            },
            signer: Signer::new(rng),
            associations: BTreeMap::new(),
            by_peer: BTreeSet::new(),
            next_id: AssociationId::default(),
        })
    }

    /// The port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.local.port
    }

    /// Our addresses.
    #[must_use]
    pub fn addresses(&self) -> &[IpAddr] {
        &self.local.addresses
    }

    /// All associations, also those that are not open yet or are closing.
    pub fn associations(&self) -> impl Iterator<Item = AssociationId> {
        self.associations.keys().copied()
    }

    /// Opens an association. [`Event::Opened`] or [`Event::Closed`] says what came of it.
    /// `peers` are addresses of one peer, the preferred one first.
    ///
    /// # Errors
    ///
    /// If the addresses or the port are of no use, or already in use.
    pub fn connect(
        &mut self,
        peers: &[IpAddr],
        port: u16,
        ctx: &mut Ctx<'_>,
    ) -> Result<AssociationId, ConnectError> {
        let is_reachable = |peer: &IpAddr| is_host(peer) && self.local.has_family_of(*peer);
        if peers.is_empty() || !peers.iter().all(is_reachable) {
            return Err(ConnectError::Address);
        }
        if port == 0 {
            return Err(ConnectError::Port);
        }
        if self.find_confirmed(peers, port).is_some() {
            return Err(ConnectError::Exists);
        }
        if self.associations.len() >= self.local.config.max_associations {
            return Err(ConnectError::TooMany);
        }
        let id = self.take_id();
        let association = Association::connect(id, peers, port, &self.local, ctx);
        self.insert(association);
        Ok(id)
    }

    /// Sends a message.
    ///
    /// # Errors
    ///
    /// If the association cannot take it.
    pub fn send(
        &mut self,
        association: AssociationId,
        message: Message,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), SendError> {
        let config = &self.local.config;
        let association = self.associations.get_mut(&association);
        let association = association
            .filter(|association| association.is_established())
            .ok_or(SendError::NotOpen)?;
        if message.stream >= association.outbound().streams() {
            return Err(SendError::Stream);
        }
        if message.payload.is_empty() {
            return Err(SendError::Empty);
        }
        if message.payload.len() > config.max_message {
            return Err(SendError::TooLong);
        }
        if !association
            .outbound()
            .has_room(message.payload.len(), config)
        {
            return Err(SendError::Full);
        }
        association.send(message, &self.local, ctx);
        Ok(())
    }

    /// Closes an association once both sides have everything that was sent.
    /// [`Event::Closed`] says when. One that is not open yet ends at once, without an event.
    pub fn shut_down(&mut self, association: AssociationId, ctx: &mut Ctx<'_>) {
        if let Some(found) = self.associations.get_mut(&association) {
            if found.is_opening() {
                self.abort(association, ctx);
            } else {
                found.shut_down(&self.local, ctx);
            }
        }
    }

    /// Ends an association at once, without an event. Messages on their way may be lost.
    pub fn abort(&mut self, association: AssociationId, ctx: &mut Ctx<'_>) {
        if let Some(association) = self.remove(association) {
            association.abort_for_user(&self.local, ctx);
        }
    }

    /// When to call [`expire`](Self::expire), if nothing else happens before.
    #[must_use]
    pub fn next_timeout(&self) -> Option<Time> {
        let associations = self.associations.values();
        associations.map(Association::next_timeout).min()
    }

    /// Does what is due at the current time.
    pub fn expire(&mut self, ctx: &mut Ctx<'_>) {
        let mut closed = Vec::new();
        for (&id, association) in &mut self.associations {
            if association.next_timeout() <= ctx.now
                && let ControlFlow::Break(reason) = association.expire(&self.local, ctx)
            {
                closed.push((id, reason));
            }
        }
        for (id, reason) in closed {
            self.close(id, reason, ctx);
        }
    }

    /// Takes a packet that arrived at one of our addresses, `to`. `octets` start after the
    /// header of IP. Packets for other addresses and ports are ignored, because a raw socket
    /// gets those too.
    pub fn receive(&mut self, from: IpAddr, to: IpAddr, octets: &[u8], ctx: &mut Ctx<'_>) {
        if !is_host(&from) || !self.local.addresses.contains(&to) {
            return;
        }
        let Some(packet) = Packet::decode(octets) else {
            return;
        };
        if packet.destination_port != self.local.port || packet.source_port == 0 {
            return;
        }
        let arrival = Arrival { from, to, packet };
        let mut known = self.find_for(from, &packet);
        match packet.chunks().next() {
            None => return,
            Some(Chunk::Init(init)) => {
                // It has to be alone, and has no tag yet (RFC 9260 §8.5.1, rule A).
                if packet.verification_tag == 0 && packet.chunks().nth(1).is_none() {
                    self.receive_init(&arrival, &init, ctx);
                }
                return;
            }
            Some(_) if packet.verification_tag == 0 => return,
            Some(Chunk::CookieEcho(cookie)) => {
                known = self.receive_cookie(&arrival, cookie, ctx);
                if known.is_none() {
                    return;
                }
            }
            Some(Chunk::ShutdownAck)
                if known.is_none_or(|id| self.associations[&id].is_opening()) =>
            {
                // RFC 9260 §8.5.1, rule E.
                self.answer_stranger(&arrival, ctx);
                return;
            }
            Some(_) => {}
        }

        let Some(id) = known else {
            self.answer_stranger(&arrival, ctx);
            return;
        };
        let Some(association) = self.associations.get_mut(&id) else {
            return;
        };
        if !association.accepts(&packet) {
            return;
        }
        let flow = association.receive(from, to, &packet, &self.local, ctx);
        let has_more = association.addresses().any(|address| {
            let peer = SocketAddr::new(address, packet.source_port);
            !self.by_peer.contains(&(peer, id))
        });
        if let ControlFlow::Break(reason) = flow {
            self.close(id, reason, ctx);
        } else if has_more {
            self.index(id); // INIT ACK lists all addresses of the peer.
        }
    }

    /// Answers INIT without remembering anything (RFC 9260 §5.1, step B, and §5.2).
    fn receive_init(&mut self, arrival: &Arrival<'_>, init: &Init<'_>, ctx: &mut Ctx<'_>) {
        if init.tag == 0 {
            return; // RFC 9260 §3.3.2.
        }
        let answer = Answer {
            arrival,
            local_port: self.local.port,
            tag: init.tag,
        };
        if let Err(causes) = check_init(init) {
            answer.abort(&causes, ctx);
            return;
        }
        let port = arrival.packet.source_port;
        let addresses = self.local.peer_addresses(arrival.from, init);
        let existing = self.find_confirmed(&addresses, port);
        let existing = existing.map(|id| &self.associations[&id]);

        let mut tag = ctx.tag();
        let mut first_number = ctx.rng.next_u32();
        let mut tie_tag = None;
        if let Some(existing) = existing {
            if existing.is_acknowledging_shutdown() {
                existing.insist_on_shutdown(&[], &self.local, ctx); // RFC 9260 §9.2.
                return;
            }
            // Nobody may join an association by claiming to be its peer.
            let known: Vec<_> = existing.addresses().collect();
            if existing.is_waiting_for_cookie() && !known.contains(&arrival.from) {
                return; // Only the user says who the peer is (RFC 9260 §5.2.1).
            }
            let new = addresses.iter().filter(|address| !known.contains(address));
            let new: Vec<_> = new.copied().collect();
            if !new.is_empty() && !existing.is_waiting_for_cookie() {
                answer.abort(&cause::new_addresses(&new), ctx);
                return;
            }
            if existing.is_opening() {
                // Both sides started at once (RFC 9260 §5.2.1).
                tag = existing.local_tag();
                first_number = existing.outbound().next();
            }
            if !existing.is_waiting_for_cookie() {
                tie_tag = Some(existing.tie_tag());
            }
        } else if !self.local.config.accepts {
            answer.abort(&[], ctx);
            return;
        }

        let config = &self.local.config;
        let cookie = Cookie {
            created: ctx.now,
            local_tag: tag,
            peer_tag: init.tag,
            local_first: first_number,
            peer_first: init.first_number,
            peer_window: init.window,
            outbound_streams: config.streams.min(init.inbound_streams),
            peer_port: port,
            tie_tag,
            addresses,
        };
        let cookie = self.signer.seal(&cookie, ctx);
        let mut parameters = self.local.address_parameters();
        Parameter::write_cookie(&mut parameters, &cookie);
        // Tell what we do not know, as far as it fits (RFC 9260 §3.2.2).
        let room = usize::from(config.max_packet) - 32;
        for parameter in Parameter::list(init.parameters) {
            if matches!(parameter.kind, ParameterKind::Unknown { report: true, .. })
                && parameters.len() + 8 + parameter.whole.len() <= room
            {
                Parameter::write_unrecognized(&mut parameters, parameter.whole);
            }
        }
        let init_ack = Chunk::InitAck(Init {
            tag,
            window: config.receive_window,
            // No more than the peer accepts (RFC 9260 §3.3.3).
            outbound_streams: config.streams.min(init.inbound_streams),
            inbound_streams: config.streams,
            first_number,
            parameters: &parameters,
        });
        answer.send(&init_ack, ctx);
    }

    /// Takes the cookie of a peer. Returns the association that the packet belongs to, if it
    /// is to be read further (RFC 9260 §5.1.5 and §5.2.4).
    fn receive_cookie(
        &mut self,
        arrival: &Arrival<'_>,
        cookie: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> Option<AssociationId> {
        let packet = &arrival.packet;
        let cookie = self.signer.open(cookie)?;
        if cookie.peer_port != packet.source_port || cookie.local_tag != packet.verification_tag {
            return None;
        }
        let answer = Answer {
            arrival,
            local_port: self.local.port,
            tag: cookie.peer_tag,
        };
        let existing = self.find_confirmed(&[arrival.from], cookie.peer_port);
        let existing =
            existing.or_else(|| self.find_confirmed(&cookie.addresses, cookie.peer_port));
        let association = existing.and_then(|id| self.associations.get_mut(&id));

        let matches = association.as_ref().map(|association| {
            let local = cookie.local_tag == association.local_tag();
            (local, cookie.peer_tag == association.peer_tag())
        });
        // An old cookie still confirms what exists (RFC 9260 §5.2.4, step 3).
        let age = ctx.now.since(cookie.created);
        if let Some(late) = age.checked_sub(self.local.config.cookie_lifetime)
            && !late.is_zero()
            && matches != Some((true, true))
        {
            let late = u32::try_from(late.as_micros()).unwrap_or(u32::MAX);
            let causes = cause::one(Code::StaleCookie, &late.to_be_bytes());
            answer.send(&Chunk::Error { causes: &causes }, ctx);
            return None;
        }

        let Some(association) = association else {
            if self.associations.len() >= self.local.config.max_associations {
                answer.abort(&cause::one(Code::OutOfResource, &[]), ctx);
                return None;
            }
            let id = self.take_id();
            let association = Association::accept(id, &cookie, &self.local, ctx);
            ctx.report(Event::Opened {
                association: id,
                peer: cookie.addresses[0],
                peer_port: cookie.peer_port,
                streams: cookie.outbound_streams,
            });
            self.insert(association);
            self.acknowledge_cookie(id, arrival, ctx);
            return Some(id);
        };

        let id = association.id();
        // The rows of RFC 9260 §5.2.4, table 12.
        match matches {
            // Actions B and D.
            Some((true, _)) => association.take_cookie(&cookie, &self.local, ctx),
            // Action A.
            Some((false, false)) if cookie.tie_tag == Some(association.tie_tag()) => {
                if association.is_acknowledging_shutdown() {
                    let causes = cause::one(Code::CookieWhileShuttingDown, &[]);
                    association.insist_on_shutdown(&causes, &self.local, ctx);
                    return None;
                }
                association.restart(&cookie, &self.local, ctx);
            }
            // Action C, and what the table does not have.
            _ => return None,
        }
        self.index(id);
        self.acknowledge_cookie(id, arrival, ctx);
        Some(id)
    }

    fn acknowledge_cookie(&mut self, id: AssociationId, arrival: &Arrival<'_>, ctx: &mut Ctx<'_>) {
        if let Some(association) = self.associations.get_mut(&id) {
            association.acknowledge_cookie(arrival.from, arrival.to, &self.local, ctx);
        }
    }

    /// Answers a packet that belongs to no association (RFC 9260 §8.4).
    fn answer_stranger(&self, arrival: &Arrival<'_>, ctx: &mut Ctx<'_>) {
        let packet = &arrival.packet;
        let answer = Answer {
            arrival,
            local_port: self.local.port,
            tag: packet.verification_tag,
        };
        let mut has_shutdown_ack = false;
        for chunk in packet.chunks() {
            match chunk {
                Chunk::Abort { .. } | Chunk::ShutdownComplete { .. } | Chunk::CookieAck => return,
                Chunk::Error { causes }
                    if cause::list(causes).any(|(code, _)| code == Code::StaleCookie as u16) =>
                {
                    return;
                }
                Chunk::ShutdownAck => has_shutdown_ack = true,
                _ => {}
            }
        }
        let reflected = true;
        let chunk = if has_shutdown_ack {
            Chunk::ShutdownComplete { reflected }
        } else {
            let causes = &[];
            Chunk::Abort { reflected, causes }
        };
        answer.send(&chunk, ctx);
    }

    /// The associations whose peer has this address, or claims to.
    fn claimants(&self, address: IpAddr, port: u16) -> impl Iterator<Item = &Association> {
        let peer = SocketAddr::new(address, port);
        let all = (peer, AssociationId(0))..=(peer, AssociationId(u64::MAX));
        self.by_peer
            .range(all)
            .map(|(_, id)| &self.associations[id])
    }

    /// The association that a packet belongs to: the one that accepts it, or else one whose
    /// peer surely has the address, and which will ignore it.
    fn find_for(&self, from: IpAddr, packet: &Packet<'_>) -> Option<AssociationId> {
        let mut claimants = self.claimants(from, packet.source_port);
        let accepting = claimants.find(|association| association.accepts(packet));
        accepting
            .map(Association::id)
            .or_else(|| self.find_confirmed(&[from], packet.source_port))
    }

    /// The association with a peer that surely has one of the addresses. If claiming one was
    /// enough, a stranger could keep a gNB away by listing its address as one of its own.
    fn find_confirmed(&self, addresses: &[IpAddr], port: u16) -> Option<AssociationId> {
        addresses.iter().find_map(|&address| {
            let mut claimants = self.claimants(address, port);
            let owner = claimants.find(|association| association.is_confirmed(address));
            owner.map(Association::id)
        })
    }

    fn take_id(&mut self) -> AssociationId {
        let id = self.next_id;
        self.next_id.0 += 1;
        id
    }

    fn insert(&mut self, association: Association) {
        let id = association.id();
        self.associations.insert(id, association);
        self.index(id);
    }

    /// Updates which addresses belong to an association.
    fn index(&mut self, id: AssociationId) {
        self.by_peer.retain(|(_, other)| *other != id);
        if let Some(association) = self.associations.get(&id) {
            let port = association.peer_port();
            for address in association.addresses() {
                let peer = SocketAddr::new(address, port);
                self.by_peer.insert((peer, id));
            }
        }
    }

    fn remove(&mut self, id: AssociationId) -> Option<Association> {
        let association = self.associations.remove(&id);
        self.index(id);
        association
    }

    fn close(&mut self, id: AssociationId, reason: CloseReason, ctx: &mut Ctx<'_>) {
        self.remove(id);
        ctx.report(Event::Closed {
            association: id,
            reason,
        });
    }
}

impl Local {
    fn has_family_of(&self, peer: IpAddr) -> bool {
        let mut own = self.addresses.iter();
        own.any(|own| own.is_ipv4() == peer.is_ipv4())
    }

    /// The addresses of a peer: where its INIT or INIT ACK came from, and those that it
    /// lists, as far as they can be of use (RFC 9260 §5.1.2).
    pub(crate) fn peer_addresses(&self, from: IpAddr, init: &Init<'_>) -> Vec<IpAddr> {
        let mut addresses = alloc::vec![from];
        for parameter in Parameter::list(init.parameters) {
            let ParameterKind::Address(address) = parameter.kind else {
                continue;
            };
            let is_of_use = is_host(&address)
                && self.has_family_of(address)
                && address.is_loopback() == from.is_loopback()
                // A peer lists all of its networks, and one can look like ours.
                && !self.addresses.contains(&address);
            if is_of_use && !addresses.contains(&address) && addresses.len() < MAX_PEER_ADDRESSES {
                addresses.push(address);
            }
        }
        addresses
    }

    /// Our addresses for INIT and INIT ACK. A single one is known from the header of IP.
    pub(crate) fn address_parameters(&self) -> Vec<u8> {
        let mut parameters = Vec::new();
        if self.addresses.len() > 1 {
            for &address in &self.addresses {
                Parameter::write_address(&mut parameters, address);
            }
        }
        parameters
    }
}

/// Whether what INIT and INIT ACK must have is valid. If not, returns the causes for ABORT
/// (RFC 9260 §3.3.2 and §3.3.3).
pub(crate) fn check_init(init: &Init<'_>) -> Result<(), Vec<u8>> {
    let is_valid = init.tag != 0
        && init.window >= MIN_WINDOW
        && init.outbound_streams > 0
        && init.inbound_streams > 0;
    if !is_valid {
        return Err(cause::one(Code::InvalidParameter, &[]));
    }
    let mut parameters = Parameter::list(init.parameters);
    if let Some(name) = parameters.find(|parameter| parameter.kind == ParameterKind::HostName) {
        // Repeating a name is of no use if it is long.
        let name = name.whole.get(..256).unwrap_or(name.whole);
        return Err(cause::one(Code::UnresolvableAddress, name));
    }
    Ok(())
}

/// Whether the address can be that of a single host that packets reach without naming an
/// interface.
fn is_host(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            !(address.is_unspecified() || address.is_multicast() || address.is_broadcast())
        }
        IpAddr::V6(address) => {
            !(address.is_unspecified()
                || address.is_multicast()
                || address.is_unicast_link_local()
                || address.to_ipv4_mapped().is_some())
        }
    }
}

/// A packet with its addresses.
struct Arrival<'a> {
    from: IpAddr,
    to: IpAddr,
    packet: Packet<'a>,
}

/// Sends chunks back where a packet came from, without an association.
struct Answer<'a> {
    arrival: &'a Arrival<'a>,
    local_port: u16,
    tag: u32,
}

impl Answer<'_> {
    fn send(&self, chunk: &Chunk<'_>, ctx: &mut Ctx<'_>) {
        let packet = Builder::new(self.local_port, self.arrival.packet.source_port, self.tag);
        ctx.actions.push(Action::Send(Datagram {
            source: Some(self.arrival.to),
            destination: self.arrival.from,
            octets: packet.with(chunk).finish(),
        }));
    }

    fn abort(&self, causes: &[u8], ctx: &mut Ctx<'_>) {
        let reflected = false;
        self.send(&Chunk::Abort { reflected, causes }, ctx);
    }
}
