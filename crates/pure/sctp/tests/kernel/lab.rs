//! One endpoint of ours, and a virtual machine that it talks to.
#![allow(
    dead_code,
    clippy::allow_attributes,
    reason = "each test uses its own part of this"
)]

use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_node::{Time, random_below};
use rusty_core_sctp::packet::{Builder, Chunk, Packet, Parameter, ParameterKind};
use rusty_core_sctp::{
    AssociationId, CloseReason, Config, Ctx, Datagram, Endpoint, Event, Message, SendError,
};
use rusty_core_types::collections::BTreeMap;

use crate::common::{self, AMF_PORT, Host, ip, message, millis};
use crate::vm::{IpPacket, Output, SCTP, Vm, link_of};

// Those in the machine are set in init.sh.
pub(crate) const OUR_V4: [&str; 2] = ["192.0.2.1", "198.51.100.1"];
pub(crate) const ITS_V4: [&str; 2] = ["192.0.2.2", "198.51.100.2"];
pub(crate) const OUR_V6: [&str; 2] = ["2001:db8:1::1", "2001:db8:2::1"];
pub(crate) const ITS_V6: [&str; 2] = ["2001:db8:1::2", "2001:db8:2::2"];

/// What the line of a packet that got lost ends with.
const LOST: &str = " (lost)";

/// One endpoint of ours, and the machine.
pub(crate) struct Lab {
    pub(crate) vm: Vm,
    pub(crate) host: Host,
    start: Instant,
    rng: ChaCha8Rng,
    /// Percentage of packets that get lost, in each direction.
    pub(crate) loss: u64,
    /// Addresses that nothing reaches or leaves.
    pub(crate) down: Vec<IpAddr>,
    /// Addresses of the machine from which nothing arrives. What we send there does.
    pub(crate) deaf_to: Vec<IpAddr>,
    /// Whether every ABORT of ours gets lost. After a shutdown, it can only be the answer to a packet
    /// that comes too late, such as a heartbeat over another link (RFC 9260 §8.4). It has no cause,
    /// and can overtake our SHUTDOWN COMPLETE.
    pub(crate) hides_aborts: bool,
    /// Whether to return each message.
    pub(crate) echoes: bool,
    /// Messages that wait until there is room for them.
    pub(crate) waiting: VecDeque<(AssociationId, Message)>,
    /// Events that were looked at.
    pub(crate) seen: usize,
    pub(crate) lines: Vec<String>,
    /// Packets of other protocols that nobody has looked at.
    pub(crate) other: Vec<IpPacket>,
    /// The latest packets, for when something goes wrong.
    packets: VecDeque<String>,
}

impl Lab {
    /// The kernel of the machine has its SCTP module loaded or not.
    pub(crate) fn new(name: &str, addresses: &[&str], port: u16, has_module: bool) -> Self {
        let mut lab = Self {
            vm: Vm::start(name, has_module),
            host: Host::new(addresses, port, config(), 1),
            start: Instant::now(),
            rng: ChaCha8Rng::seed_from_u64(1),
            loss: 0,
            down: Vec::new(),
            deaf_to: Vec::new(),
            hides_aborts: false,
            echoes: false,
            waiting: VecDeque::new(),
            seen: 0,
            lines: Vec::new(),
            other: Vec::new(),
            packets: VecDeque::new(),
        };
        lab.wait_for_line("kernel ");
        lab
    }

    pub(crate) fn call<R>(&mut self, call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R) -> R {
        let now = Time::ZERO.after(self.start.elapsed());
        let (result, datagrams) = self.host.call(now, call);
        for datagram in datagrams {
            self.send(datagram);
        }
        result
    }

    pub(crate) fn send(&mut self, datagram: Datagram) {
        let to = datagram.destination;
        // What the routes of a real host would choose.
        let route = || {
            let mut own = self.host.endpoint.addresses().iter();
            let fits = |own: &&IpAddr| own.is_ipv4() == to.is_ipv4();
            let near = own
                .clone()
                .find(|own| fits(own) && link_of(**own) == link_of(to));
            *near.or_else(|| own.find(fits)).unwrap()
        };
        let packet = IpPacket {
            protocol: SCTP,
            from: datagram.source.unwrap_or_else(route),
            to,
            octets: datagram.octets,
        };
        let is_hidden = self.hides_aborts && describe(&packet.octets) == "ABORT";
        if !is_hidden && self.arrives(&packet) {
            self.vm.send(&packet);
        }
    }

    /// Connects from `own`, an address that is not of our host, but asks the kernel to use `other`
    /// first. A peer can do that where `addip_enable` is on (RFC 5061 §4.2.4).
    pub(crate) fn pretend(&mut self, own: &str, other: &str) {
        let (own, other) = (ip(own), ip(other));
        let mut parameters = Vec::new();
        Parameter::write_address(&mut parameters, other);
        // Set Primary Address: its type, its length, a number for the answer, and the address.
        parameters.extend([0xC0, 0x04, 0, 16, 0, 0, 0, 1]);
        Parameter::write_address(&mut parameters, other);
        let answer = self.ask(own, 0, &Chunk::Init(common::init(&parameters)));
        let Some(Chunk::InitAck(init_ack)) = Packet::decode(&answer).unwrap().chunks().next()
        else {
            panic!("{}", describe(&answer));
        };
        let cookie = Parameter::list(init_ack.parameters).find_map(|it| match it.kind {
            ParameterKind::Cookie(cookie) => Some(cookie),
            _ => None,
        });
        let cookie = Chunk::CookieEcho(cookie.unwrap());
        let answer = self.ask(own, init_ack.tag, &cookie);
        assert_eq!(describe(&answer), "COOKIE ACK");
        self.down.extend([own, other]);
    }

    /// Sends a chunk to the machine from an address that is not of our host, and returns the
    /// answer.
    fn ask(&mut self, from: IpAddr, tag: u32, chunk: &Chunk<'_>) -> Vec<u8> {
        self.vm.send(&IpPacket {
            protocol: SCTP,
            from,
            to: ip(ITS_V4[0]),
            octets: Builder::new(common::GNB_PORT, AMF_PORT, tag)
                .with(chunk)
                .finish(),
        });
        loop {
            match self.vm.output.recv_timeout(millis(20_000)).unwrap() {
                Output::Packet(packet) if packet.to == from => return packet.octets,
                Output::Packet(_) => {} // Lost, which SCTP makes up for.
                Output::Line(line) => self.lines.push(line),
            }
        }
    }

    pub(crate) fn arrives(&mut self, packet: &IpPacket) -> bool {
        let arrives = !self.down.contains(&packet.from)
            && !self.down.contains(&packet.to)
            && !self.deaf_to.contains(&packet.from)
            && random_below(&mut self.rng, 100) >= self.loss;
        if self.packets.len() == 100 {
            self.packets.pop_front();
        }
        let IpPacket {
            from, to, octets, ..
        } = packet;
        let seconds = self.start.elapsed().as_secs_f32();
        let what = describe(octets);
        let fate = if arrives { "" } else { LOST };
        let line = format!("{seconds:.3} {from} to {to}: {what}{fate}");
        self.packets.push_back(line);
        arrives
    }

    /// Whether one of the latest packets got lost and had only this in it.
    pub(crate) fn has_lost(&self, what: &str) -> bool {
        let end = format!(": {what}{LOST}");
        self.packets.iter().any(|line| line.ends_with(&end))
    }

    /// Whether one of the latest packets got lost and had data in it.
    pub(crate) fn has_lost_data(&self) -> bool {
        let is_it = |line: &String| line.contains("DATA ") && line.ends_with(LOST);
        self.packets.iter().any(is_it)
    }

    /// So that only later packets count as the latest ones.
    pub(crate) fn forget_packets(&mut self) {
        self.packets.clear();
    }

    /// Lets everything go on until something is true.
    pub(crate) fn wait_until(&mut self, what: &str, mut is_done: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(40);
        while !is_done(self) {
            assert!(
                Instant::now() < end,
                "waited in vain for {what:?}\nmachine: {:#?}\nevents: {}\nkernel: {}\npackets: {:#?}",
                self.lines,
                self.describe_events(),
                self.vm.log(),
                self.packets,
            );
            self.step();
        }
    }

    pub(crate) fn describe_events(&self) -> String {
        let events = self.host.events.iter();
        let events = events.filter(|event| !matches!(event, Event::Received { .. }));
        format!("{:#?}", events.collect::<Vec<_>>())
    }

    /// Waits until the machine prints a line that begins like this, forgets all before and
    /// returns it.
    pub(crate) fn wait_for_line(&mut self, start: &str) -> String {
        let is_it = |line: &String| line.starts_with(start);
        self.wait_until(start, |lab| lab.lines.iter().any(is_it));
        let at = self.lines.iter().position(is_it).unwrap();
        self.lines.drain(..=at).next_back().unwrap()
    }

    /// Waits for the next packet, line or timeout.
    pub(crate) fn step(&mut self) {
        let due = self.host.endpoint.next_timeout();
        let now = Time::ZERO.after(self.start.elapsed());
        let pause = due.map_or(millis(50), |due| due.since(now)).min(millis(50));
        match self.vm.output.recv_timeout(pause) {
            Ok(Output::Line(line)) => {
                assert!(!line.starts_with("peer:"), "{line}");
                self.lines.push(line);
            }
            Ok(Output::Packet(packet)) if packet.protocol != SCTP => self.other.push(packet),
            Ok(Output::Packet(packet)) => {
                if self.arrives(&packet) {
                    let IpPacket {
                        from, to, octets, ..
                    } = packet;
                    self.call(|endpoint, ctx| endpoint.receive(from, to, &octets, ctx));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => panic!("the machine ended:\n{}", self.vm.log()),
        }
        let now = Time::ZERO.after(self.start.elapsed());
        if due.is_some_and(|due| due <= now) {
            self.call(Endpoint::expire);
        }
        let new = self.host.events[self.seen..].iter();
        let new = new.filter_map(|event| match event {
            Event::Received {
                association,
                message,
            } if self.echoes => Some((*association, message.clone())),
            _ => None,
        });
        self.waiting.extend(new);
        self.seen = self.host.events.len();
        while let Some((id, message)) = self.waiting.pop_front() {
            let copy = message.clone();
            match self.call(|endpoint, ctx| endpoint.send(id, copy, ctx)) {
                Ok(()) | Err(SendError::NotOpen) => {}
                Err(SendError::Full) => {
                    self.waiting.push_front((id, message));
                    return;
                }
                Err(error) => panic!("{error}"),
            }
        }
    }

    /// Connects to the kernel. If the other side ends the association at once, that can arrive
    /// before the news that it was open, because they can take different paths.
    pub(crate) fn connect(&mut self, peer: &[&str]) -> AssociationId {
        let peers: Vec<_> = peer.iter().map(|text| ip(text)).collect();
        let id = self.call(|endpoint, ctx| endpoint.connect(&peers, AMF_PORT, ctx));
        let id = id.unwrap();
        let is_decided = |event: &Event| matches!(event, Event::Opened { association, .. } | Event::Closed { association, .. } if *association == id);
        self.wait_until("open", |lab| lab.host.events.iter().any(is_decided));
        id
    }

    /// Sends messages to a kernel that returns them, and checks them. `meanwhile` is called
    /// when half of them are back.
    pub(crate) fn exchange(
        &mut self,
        id: AssociationId,
        count: usize,
        longest: usize,
        meanwhile: impl FnOnce(&mut Self),
    ) {
        let messages: Vec<_> = (0..count)
            .map(|i| {
                let length = 1 + i * 7919 % longest;
                let octets = (0..length).map(|at| (i + at / 7).to_le_bytes()[0]);
                let octets: Vec<_> = octets.collect();
                Message {
                    unordered: i % 5 == 0,
                    ..message(u16::try_from(i % 8).unwrap(), &octets)
                }
            })
            .collect();
        let before = self.host.messages().len();
        self.waiting
            .extend(messages.iter().map(|message| (id, message.clone())));
        self.wait_until("half of the messages", |lab| {
            lab.host.messages().len() >= before + count / 2
        });
        meanwhile(self);
        self.wait_until("all messages", |lab| {
            lab.host.messages().len() >= before + count
        });
        let back = self.host.messages().split_off(before);
        assert!(sorted(&back) == sorted(&messages), "messages have changed");
    }

    pub(crate) fn reasons(&self) -> Vec<CloseReason> {
        let events = self.host.events.iter();
        let reasons = events.filter_map(|event| match event {
            Event::Closed { reason, .. } => Some(*reason),
            _ => None,
        });
        reasons.collect()
    }
}

/// The ordered messages of each stream in their order, and the others in any fixed order.
fn sorted(messages: &[Message]) -> (BTreeMap<u16, Vec<&Message>>, Vec<&[u8]>) {
    let mut streams = BTreeMap::<_, Vec<_>>::new();
    for message in messages.iter().filter(|it| !it.unordered) {
        streams.entry(message.stream).or_default().push(message);
    }
    let others = messages.iter().filter(|it| it.unordered);
    let mut others: Vec<_> = others.map(|it| &it.payload[..]).collect();
    others.sort_unstable();
    (streams, others)
}

/// What is in a packet, in short.
fn describe(octets: &[u8]) -> String {
    let packet = Packet::decode(octets).expect("a valid packet");
    let chunks = packet.chunks().map(|chunk| match chunk {
        Chunk::Data(data) => format!("DATA {}", data.number),
        Chunk::Sack(sack) => format!("SACK {} {:?}", sack.cumulative, sack.runs),
        other => common::name(&other).to_owned(),
    });
    chunks.collect::<Vec<_>>().join(", ")
}

/// The usual values, but a tenth of each time, as in init.sh.
pub(crate) fn config() -> Config {
    let usual = Config::default();
    Config {
        initial_timeout: usual.initial_timeout / 10,
        min_timeout: usual.min_timeout / 10,
        max_timeout: usual.max_timeout / 10,
        heartbeat_interval: usual.heartbeat_interval / 10,
        acknowledgement_delay: usual.acknowledgement_delay / 10,
        ..usual
    }
}
