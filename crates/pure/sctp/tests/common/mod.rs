//! Two endpoints and the network between them, in virtual time.
#![allow(
    dead_code,
    clippy::allow_attributes,
    reason = "each test file uses its own part of this"
)]
#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

use rand_chacha::ChaCha8Rng;
use rand_core::{Rng, SeedableRng};
use rusty_core_node::{Time, random_below};
use rusty_core_sctp::packet::{Builder, Chunk, Init, Packet, Parameter, ParameterKind};
use rusty_core_sctp::{
    Action, AssociationId, CloseReason, Config, Ctx, Datagram, Endpoint, Event, Message,
};

pub(crate) const NGAP: u32 = 60;
pub(crate) const AMF_PORT: u16 = 38412;
pub(crate) const GNB_PORT: u16 = 9487;

pub(crate) fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

pub(crate) fn millis(count: u64) -> Duration {
    Duration::from_millis(count)
}

pub(crate) fn message(stream: u16, payload: &[u8]) -> Message {
    Message {
        stream,
        protocol: NGAP,
        unordered: false,
        payload: payload.into(),
    }
}

/// One endpoint with its random numbers, and what it reported.
pub(crate) struct Host {
    pub(crate) endpoint: Endpoint,
    pub(crate) rng: ChaCha8Rng,
    pub(crate) events: Vec<Event>,
}

impl Host {
    pub(crate) fn new(addresses: &[&str], port: u16, config: Config, seed: u64) -> Self {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let addresses = addresses.iter().map(|text| ip(text)).collect();
        Self {
            endpoint: Endpoint::new(addresses, port, config, &mut rng).unwrap(),
            rng,
            events: Vec::new(),
        }
    }

    /// Calls the endpoint, keeps its events and returns its packets.
    pub(crate) fn call<R>(
        &mut self,
        now: Time,
        call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R,
    ) -> (R, Vec<Datagram>) {
        let mut actions = Vec::new();
        let result = call(
            &mut self.endpoint,
            &mut Ctx {
                now,
                rng: &mut self.rng,
                actions: &mut actions,
            },
        );
        let mut datagrams = Vec::new();
        for action in actions {
            match action {
                Action::Send(datagram) => datagrams.push(datagram),
                Action::Report(event) => self.events.push(event),
            }
        }
        (result, datagrams)
    }

    pub(crate) fn messages(&self) -> Vec<Message> {
        let messages = self.events.iter().filter_map(|event| match event {
            Event::Received { message, .. } => Some(message.clone()),
            _ => None,
        });
        messages.collect()
    }

    pub(crate) fn closed(&self) -> Option<CloseReason> {
        self.events.iter().find_map(|event| match event {
            Event::Closed { reason, .. } => Some(*reason),
            _ => None,
        })
    }

    pub(crate) fn opened(&self) -> Option<AssociationId> {
        self.events.iter().find_map(|event| match event {
            Event::Opened { association, .. } => Some(*association),
            _ => None,
        })
    }

    pub(crate) fn path_changes(&self) -> Vec<(IpAddr, bool)> {
        let changes = self.events.iter().filter_map(|event| match event {
            Event::PathChanged {
                address, reachable, ..
            } => Some((*address, *reachable)),
            _ => None,
        });
        changes.collect()
    }

    pub(crate) fn saved(&self) -> String {
        serde_json::to_string(&self.endpoint).unwrap()
    }
}

/// A packet on its way.
#[derive(Clone, Debug)]
pub(crate) struct Flying {
    pub(crate) from: IpAddr,
    pub(crate) to: IpAddr,
    pub(crate) octets: Vec<u8>,
}

/// A simulated gNB and AMF, and what is between them.
pub(crate) struct Net {
    pub(crate) now: Time,
    pub(crate) gnb: Host,
    pub(crate) amf: Host,
    /// By arrival, then in the order of sending.
    flying: BTreeMap<(Time, u64), Flying>,
    sent: u64,
    rng: ChaCha8Rng,
    /// Percentages of packets.
    pub(crate) loss: u64,
    pub(crate) duplicates: u64,
    /// Up to this much more than the 10 ms that each packet takes.
    pub(crate) jitter: Duration,
    /// Addresses that packets neither reach nor leave.
    pub(crate) down: Vec<IpAddr>,
    /// Everything that was sent, also what got lost.
    pub(crate) log: Vec<(Time, Flying)>,
    /// Save and restore both endpoints before each step.
    pub(crate) restores: bool,
}

pub(crate) const DELAY: Duration = Duration::from_millis(10);

impl Net {
    pub(crate) fn new(gnb: &[&str], amf: &[&str], config: &Config, seed: u64) -> Self {
        Self {
            now: Time::from_nanos(1_000_000_000),
            gnb: Host::new(gnb, GNB_PORT, config.clone(), 3 * seed),
            amf: Host::new(amf, AMF_PORT, config.clone(), 3 * seed + 1),
            flying: BTreeMap::new(),
            sent: 0,
            rng: ChaCha8Rng::seed_from_u64(3 * seed + 2),
            loss: 0,
            duplicates: 0,
            jitter: Duration::ZERO,
            down: Vec::new(),
            log: Vec::new(),
            restores: false,
        }
    }

    /// One address on each side.
    pub(crate) fn simple(seed: u64) -> Self {
        Self::new(&["192.0.2.1"], &["192.0.2.2"], &Config::default(), seed)
    }

    /// Opens an association from the gNB to all addresses of the AMF.
    pub(crate) fn connect(&mut self) -> AssociationId {
        let peers = self.amf.endpoint.addresses().to_vec();
        let id = self.on_gnb(|gnb, ctx| gnb.connect(&peers, AMF_PORT, ctx));
        id.unwrap()
    }

    /// Opens an association and waits until both sides know.
    pub(crate) fn open(&mut self) -> (AssociationId, AssociationId) {
        self.connect();
        self.run_until(|net| net.gnb.opened().is_some() && net.amf.opened().is_some());
        (self.gnb.opened().unwrap(), self.amf.opened().unwrap())
    }

    pub(crate) fn on_gnb<R>(&mut self, call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R) -> R {
        let (result, datagrams) = self.gnb.call(self.now, call);
        self.transmit(true, datagrams);
        result
    }

    pub(crate) fn on_amf<R>(&mut self, call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R) -> R {
        let (result, datagrams) = self.amf.call(self.now, call);
        self.transmit(false, datagrams);
        result
    }

    fn transmit(&mut self, from_gnb: bool, datagrams: Vec<Datagram>) {
        for datagram in datagrams {
            let (own, peer) = if from_gnb {
                (&self.gnb.endpoint, &self.amf.endpoint)
            } else {
                (&self.amf.endpoint, &self.gnb.endpoint)
            };
            let to = datagram.destination;
            // As if each pair of addresses had a network of its own.
            let route = || {
                let peers = peer.addresses().iter();
                let index = peers.clone().position(|&address| address == to);
                let own = own.addresses();
                own[index.unwrap_or_default().min(own.len() - 1)]
            };
            let from = datagram.source.unwrap_or_else(route);
            let octets = datagram.octets;
            self.fly(&Flying { from, to, octets });
        }
    }

    /// Sends a packet that nobody else has sent.
    pub(crate) fn fly(&mut self, packet: &Flying) {
        self.log.push((self.now, packet.clone()));
        if self.down.contains(&packet.from) || self.down.contains(&packet.to) {
            return;
        }
        if random_below(&mut self.rng, 100) < self.loss {
            return;
        }
        let copies = 1 + u64::from(random_below(&mut self.rng, 100) < self.duplicates);
        for _ in 0..copies {
            let jitter = u64::try_from(self.jitter.as_nanos()).unwrap();
            let jitter = Duration::from_nanos(random_below(&mut self.rng, jitter));
            let at = self.now.after(DELAY + jitter);
            self.flying.insert((at, self.sent), packet.clone());
            self.sent += 1;
        }
    }

    /// Goes to the next thing that happens, but not beyond `end`. Returns whether there was
    /// one.
    pub(crate) fn step(&mut self, end: Time) -> bool {
        if self.restores {
            for host in [&mut self.gnb, &mut self.amf] {
                host.endpoint = serde_json::from_str(&host.saved()).unwrap();
            }
        }
        let arrival = self.flying.keys().next().map(|(at, _)| *at);
        let timeouts = [&self.gnb, &self.amf].map(|host| host.endpoint.next_timeout());
        let next = timeouts.into_iter().chain([arrival]).flatten().min();
        let Some(next) = next.filter(|&next| next <= end) else {
            self.now = self.now.max(end);
            return false;
        };
        self.now = self.now.max(next);
        if arrival == Some(next) {
            let (_, packet) = self.flying.pop_first().unwrap();
            let Flying { from, to, octets } = packet;
            if self.amf.endpoint.addresses().contains(&to) {
                self.on_amf(|amf, ctx| amf.receive(from, to, &octets, ctx));
            } else {
                self.on_gnb(|gnb, ctx| gnb.receive(from, to, &octets, ctx));
            }
        } else if timeouts[0] == Some(next) {
            self.on_gnb(Endpoint::expire);
        } else {
            self.on_amf(Endpoint::expire);
        }
        true
    }

    pub(crate) fn run(&mut self, duration: Duration) {
        let end = self.now.after(duration);
        while self.step(end) {}
    }

    /// Fails if it takes longer than an hour.
    pub(crate) fn run_until(&mut self, is_done: impl Fn(&Self) -> bool) {
        let end = self.now.after(Duration::from_hours(1));
        while !is_done(self) {
            assert!(self.step(end), "nothing happens any more at {}", self.now);
        }
    }

    /// The types of the chunks that were sent since a time, by sender.
    pub(crate) fn chunks_since(&self, since: Time) -> Vec<(IpAddr, IpAddr, &'static str)> {
        let sent = self.log.iter().filter(|(at, _)| *at >= since);
        sent.flat_map(|(_, packet)| {
            let chunks = Packet::decode(&packet.octets).unwrap().chunks();
            chunks.map(|chunk| (packet.from, packet.to, name(&chunk)))
        })
        .collect()
    }
}

pub(crate) fn name(chunk: &Chunk<'_>) -> &'static str {
    match chunk {
        Chunk::Data(_) => "DATA",
        Chunk::Init(_) => "INIT",
        Chunk::InitAck(_) => "INIT ACK",
        Chunk::Sack(_) => "SACK",
        Chunk::Heartbeat(_) => "HEARTBEAT",
        Chunk::HeartbeatAck(_) => "HEARTBEAT ACK",
        Chunk::Abort { .. } => "ABORT",
        Chunk::Shutdown { .. } => "SHUTDOWN",
        Chunk::ShutdownAck => "SHUTDOWN ACK",
        Chunk::Error { .. } => "ERROR",
        Chunk::CookieEcho(_) => "COOKIE ECHO",
        Chunk::CookieAck => "COOKIE ACK",
        Chunk::ShutdownComplete { .. } => "SHUTDOWN COMPLETE",
        Chunk::Unknown { .. } => "unknown",
    }
}

/// A peer that a test plays by hand, against an AMF.
pub(crate) struct Script {
    pub(crate) amf: Host,
    pub(crate) now: Time,
    pub(crate) from: IpAddr,
    pub(crate) to: IpAddr,
    /// The tag that the AMF chose.
    pub(crate) amf_tag: u32,
    /// The number of the AMF's first DATA chunk.
    pub(crate) amf_first: u32,
}

/// The tag of the peer in a [`Script`].
pub(crate) const TAG: u32 = 0x1234_5678;
/// The number of its first DATA chunk.
pub(crate) const FIRST: u32 = 1000;

impl Script {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            amf: Host::new(&["192.0.2.2"], AMF_PORT, config, 1),
            now: Time::from_nanos(1),
            from: ip("192.0.2.1"),
            to: ip("192.0.2.2"),
            amf_tag: 0,
            amf_first: 0,
        }
    }

    /// Opens an association.
    pub(crate) fn open(config: Config) -> Self {
        let mut script = Self::new(config);
        let cookie = script.cookie(&init(&[]));
        let answer = script.send(&[Chunk::CookieEcho(&cookie)]);
        assert_eq!(names(&answer), ["COOKIE ACK"]);
        script
    }

    /// Sends INIT, and returns the cookie of the answer.
    pub(crate) fn cookie(&mut self, init: &Init<'_>) -> Vec<u8> {
        self.amf_tag = 0;
        let answer = self.send(&[Chunk::Init(*init)]);
        let Some(Chunk::InitAck(init_ack)) = chunks(&answer).next() else {
            panic!("{:?}", names(&answer));
        };
        self.amf_tag = init_ack.tag;
        self.amf_first = init_ack.first_number;
        let mut parameters = Parameter::list(init_ack.parameters);
        let cookie = parameters.find_map(|parameter| match parameter.kind {
            ParameterKind::Cookie(cookie) => Some(cookie.to_vec()),
            _ => None,
        });
        cookie.unwrap()
    }

    /// Sends chunks in one packet and returns the answers.
    pub(crate) fn send(&mut self, chunks: &[Chunk<'_>]) -> Vec<Datagram> {
        self.send_with_tag(self.amf_tag, chunks)
    }

    pub(crate) fn send_with_tag(&mut self, tag: u32, chunks: &[Chunk<'_>]) -> Vec<Datagram> {
        let mut packet = Builder::new(GNB_PORT, AMF_PORT, tag);
        for chunk in chunks {
            packet.push(chunk);
        }
        let octets = packet.finish();
        self.send_octets(&octets)
    }

    pub(crate) fn send_octets(&mut self, octets: &[u8]) -> Vec<Datagram> {
        let (from, to) = (self.from, self.to);
        let receive = |amf: &mut Endpoint, ctx: &mut Ctx<'_>| amf.receive(from, to, octets, ctx);
        self.amf.call(self.now, receive).1
    }

    /// Lets time pass, and returns what the AMF sends meanwhile.
    pub(crate) fn wait(&mut self, duration: Duration) -> Vec<Datagram> {
        let end = self.now.after(duration);
        let mut sent = Vec::new();
        while let Some(at) = self.amf.endpoint.next_timeout().filter(|at| *at <= end) {
            self.now = self.now.max(at);
            sent.extend(self.amf.call(self.now, Endpoint::expire).1);
        }
        self.now = end;
        sent
    }
}

/// An INIT that the AMF accepts.
pub(crate) fn init(parameters: &[u8]) -> Init<'_> {
    Init {
        tag: TAG,
        window: 100_000,
        outbound_streams: 4,
        inbound_streams: 4,
        first_number: FIRST,
        parameters,
    }
}

/// All chunks in some packets.
pub(crate) fn chunks(datagrams: &[Datagram]) -> impl Iterator<Item = Chunk<'_>> {
    datagrams
        .iter()
        .flat_map(|datagram| Packet::decode(&datagram.octets).unwrap().chunks())
}

pub(crate) fn names(datagrams: &[Datagram]) -> Vec<&'static str> {
    chunks(datagrams).map(|chunk| name(&chunk)).collect()
}

/// Random messages of up to `longest` octets on a few streams.
pub(crate) fn random_messages(rng: &mut dyn Rng, count: usize, longest: u64) -> Vec<Message> {
    let messages = (0..count).map(|_| {
        // Mostly short ones, as in signaling.
        let longest = if random_below(rng, 4) == 0 {
            longest
        } else {
            200
        };
        let mut payload = vec![0; usize::try_from(1 + random_below(rng, longest)).unwrap()];
        rng.fill_bytes(&mut payload);
        let stream = u16::try_from(random_below(rng, 4)).unwrap();
        message(stream, &payload)
    });
    messages.collect()
}

/// The messages of each stream, in order.
pub(crate) fn by_stream(messages: &[Message]) -> BTreeMap<u16, Vec<&Message>> {
    let mut streams = BTreeMap::<_, Vec<_>>::new();
    for message in messages {
        streams.entry(message.stream).or_default().push(message);
    }
    streams
}
