//! Our SCTP against that of the Linux kernel, over real packets and in real time. Run by
//! scripts/check-sctp.sh.
#![cfg(target_os = "linux")]
#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

#[path = "../common/mod.rs"]
mod common;
mod vm;

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use common::{AMF_PORT, GNB_PORT, Host, ip, message, millis};
use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_node::{Time, random_below};
use rusty_core_sctp::packet::{Chunk, Packet};
use rusty_core_sctp::{
    AssociationId, CloseReason, Config, Ctx, Datagram, Endpoint, Event, Message, SendError,
};
use vm::{IpPacket, Output, Vm, link_of};

const OUR_V4: [&str; 2] = ["192.0.2.1", "198.51.100.1"];
const ITS_V4: [&str; 2] = ["192.0.2.2", "198.51.100.2"];
const OUR_V6: [&str; 2] = ["2001:db8:1::1", "2001:db8:2::1"];
const ITS_V6: [&str; 2] = ["2001:db8:1::2", "2001:db8:2::2"];

/// One endpoint of ours, and one of the kernel.
struct Lab {
    vm: Vm,
    host: Host,
    start: Instant,
    rng: ChaCha8Rng,
    /// Percentage of packets that get lost, in each direction.
    loss: u64,
    /// Addresses that nothing reaches or leaves.
    down: Vec<IpAddr>,
    /// Whether to return each message.
    echoes: bool,
    /// Messages that wait until there is room for them.
    waiting: VecDeque<(AssociationId, Message)>,
    /// Events that were looked at.
    seen: usize,
    lines: Vec<String>,
    /// The latest packets, for when something goes wrong.
    packets: VecDeque<String>,
}

impl Lab {
    fn new(name: &str, addresses: &[&str], port: u16) -> Self {
        let mut lab = Self {
            vm: Vm::start(name),
            host: Host::new(addresses, port, config(), 1),
            start: Instant::now(),
            rng: ChaCha8Rng::seed_from_u64(1),
            loss: 0,
            down: Vec::new(),
            echoes: false,
            waiting: VecDeque::new(),
            seen: 0,
            lines: Vec::new(),
            packets: VecDeque::new(),
        };
        lab.wait_for_line("kernel ");
        lab
    }

    fn call<R>(&mut self, call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R) -> R {
        let now = Time::ZERO.after(self.start.elapsed());
        let (result, datagrams) = self.host.call(now, call);
        for datagram in datagrams {
            self.send(datagram);
        }
        result
    }

    fn send(&mut self, datagram: Datagram) {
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
            from: datagram.source.unwrap_or_else(route),
            to,
            octets: datagram.octets,
        };
        if self.arrives(&packet) {
            self.vm.send(&packet);
        }
    }

    fn arrives(&mut self, packet: &IpPacket) -> bool {
        let arrives = !self.down.contains(&packet.from)
            && !self.down.contains(&packet.to)
            && random_below(&mut self.rng, 100) >= self.loss;
        if self.packets.len() == 100 {
            self.packets.pop_front();
        }
        let IpPacket { from, to, octets } = packet;
        let seconds = self.start.elapsed().as_secs_f32();
        let what = describe(octets);
        let fate = if arrives { "" } else { " (lost)" };
        let line = format!("{seconds:.3} {from} to {to}: {what}{fate}");
        self.packets.push_back(line);
        arrives
    }

    /// Lets everything go on until something is true.
    fn wait_until(&mut self, what: &str, mut is_done: impl FnMut(&Self) -> bool) {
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

    fn describe_events(&self) -> String {
        let events = self.host.events.iter();
        let events = events.filter(|event| !matches!(event, Event::Received { .. }));
        format!("{:#?}", events.collect::<Vec<_>>())
    }

    /// Waits until the machine prints a line that begins like this, and forgets all before.
    fn wait_for_line(&mut self, start: &str) {
        let is_it = |line: &String| line.starts_with(start);
        self.wait_until(start, |lab| lab.lines.iter().any(is_it));
        let at = self.lines.iter().position(is_it).unwrap();
        self.lines.drain(..=at);
    }

    /// Waits for the next packet, line or timeout.
    fn step(&mut self) {
        let due = self.host.endpoint.next_timeout();
        let now = Time::ZERO.after(self.start.elapsed());
        let pause = due.map_or(millis(50), |due| due.since(now)).min(millis(50));
        match self.vm.output.recv_timeout(pause) {
            Ok(Output::Line(line)) => {
                assert!(!line.starts_with("peer:"), "{line}");
                self.lines.push(line);
            }
            Ok(Output::Packet(packet)) => {
                if self.arrives(&packet) {
                    let IpPacket { from, to, octets } = packet;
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

    /// Connects to the kernel.
    fn connect(&mut self, peer: &[&str]) -> AssociationId {
        let peers: Vec<_> = peer.iter().map(|text| ip(text)).collect();
        let id = self.call(|endpoint, ctx| endpoint.connect(&peers, AMF_PORT, ctx));
        let id = id.unwrap();
        let is_open = |event: &Event| matches!(event, Event::Opened { association, .. } if *association == id);
        self.wait_until("open", |lab| lab.host.events.iter().any(is_open));
        id
    }

    /// Sends messages to a kernel that returns them, and checks them. `meanwhile` is called
    /// when half of them are back.
    fn exchange(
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

    fn reasons(&self) -> Vec<CloseReason> {
        let events = self.host.events.iter();
        let reasons = events.filter_map(|event| match event {
            Event::Closed { reason, .. } => Some(*reason),
            _ => None,
        });
        reasons.collect()
    }

    fn restarts(&self) -> usize {
        let events = self.host.events.iter();
        events
            .filter(|event| matches!(event, Event::Restarted { .. }))
            .count()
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
fn config() -> Config {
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

/// The command that connects the kernel to us.
fn connect(own: &[&str], peer: &[&str], rest: &str) -> String {
    let (own, peer) = (own.join(" "), peer.join(" "));
    format!("peer connect {GNB_PORT} {own} to {AMF_PORT} {peer} send {rest}")
}

fn listen(own: &[&str]) -> String {
    format!("peer listen {AMF_PORT} {} &", own.join(" "))
}

/// The kernel connects, sends messages, gets them back, and closes.
fn the_kernel_connects(name: &str, ours: &[&str], its: &[&str]) {
    let mut lab = Lab::new(name, ours, AMF_PORT);
    lab.echoes = true;
    for (loss, messages) in [(0, "300 3000"), (10, "300 3000"), (3, "12 200000")] {
        lab.loss = loss;
        lab.vm
            .run(&connect(its, ours, &format!("{messages} close")));
        lab.wait_for_line("all ");
        lab.wait_for_line("association finished");
        lab.wait_until("closed", |lab| !lab.reasons().is_empty());
        assert_eq!(lab.reasons(), [CloseReason::Finished]);
        lab.host.events.clear();
        lab.seen = 0;
    }
    lab.loss = 0;
    lab.vm.run(&connect(its, ours, "10 100 abort"));
    lab.wait_for_line("done");
    lab.wait_until("aborted", |lab| !lab.reasons().is_empty());
    // The user of the kernel did it (RFC 9260 §3.3.10.12).
    let reason = CloseReason::AbortedByPeer { cause: Some(12) };
    assert_eq!(lab.reasons(), [reason]);
}

/// We connect to the kernel, send messages, get them back, and close.
fn we_connect(name: &str, ours: &[&str], its: &[&str]) {
    let mut lab = Lab::new(name, ours, GNB_PORT);
    lab.vm.run(&listen(its));
    lab.wait_for_line("listening");
    for (loss, count, longest) in [(0, 300, 3000), (10, 300, 3000), (3, 12, 200_000)] {
        lab.loss = loss;
        let id = lab.connect(&its[..1]);
        lab.exchange(id, count, longest, |_| {});
        lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
        lab.wait_for_line("association finished");
        lab.wait_until("closed", |lab| !lab.reasons().is_empty());
        assert_eq!(lab.reasons(), [CloseReason::Finished]);
        lab.host.events.clear();
        lab.seen = 0;
    }
    lab.loss = 0;
    let id = lab.connect(&its[..1]);
    lab.call(|endpoint, ctx| endpoint.abort(id, ctx));
    lab.wait_for_line("association lost");
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_kernel_connects_over_ipv4() {
    the_kernel_connects("its-4", &OUR_V4[..1], &ITS_V4[..1]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_kernel_connects_over_ipv6() {
    the_kernel_connects("its-6", &OUR_V6[..1], &ITS_V6[..1]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn we_connect_over_ipv4() {
    we_connect("our-4", &OUR_V4[..1], &ITS_V4[..1]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn we_connect_over_ipv6() {
    we_connect("our-6", &OUR_V6[..1], &ITS_V6[..1]);
}

/// Loses an address while messages are on their way, which must all arrive.
/// `command` is what the machine does about it.
fn an_address_fails(name: &str, ours: &[&str], its: &[&str], fails: &str, command: &str) {
    let mut lab = Lab::new(name, ours, GNB_PORT);
    lab.vm.run(&listen(its));
    lab.wait_for_line("listening");
    let id = lab.connect(&its[..1]);
    lab.exchange(id, 400, 3000, |lab| {
        lab.down.push(ip(fails));
        lab.vm.run(command);
    });
    lab.exchange(id, 100, 3000, |_| {});
    assert_eq!(lab.reasons(), []);
    lab.down.clear();
    lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
    lab.wait_for_line("association finished");
}

#[test]
#[ignore = "needs a virtual machine"]
fn an_address_of_the_kernel_fails() {
    // The kernel sends from the address of whatever link leads to us.
    let command = "ip link set eth0 down; ip route add 192.0.2.0/24 dev eth1";
    an_address_fails("fail-its", &OUR_V4[..1], &ITS_V4, ITS_V4[0], command);
}

#[test]
#[ignore = "needs a virtual machine"]
fn an_address_of_ours_fails() {
    an_address_fails("fail-our", &OUR_V4, &ITS_V4[..1], OUR_V4[0], "");
}

#[test]
#[ignore = "needs a virtual machine"]
fn one_of_two_networks_fails() {
    an_address_fails("fail-net", &OUR_V6, &ITS_V6, ITS_V6[0], "");
}

#[test]
#[ignore = "needs a virtual machine"]
fn a_network_fails_after_the_kernel_connected() {
    let mut lab = Lab::new("fail-accepted", &OUR_V4, AMF_PORT);
    lab.echoes = true;
    lab.vm.run(&connect(&ITS_V4, &OUR_V4, "3000 3000 close"));
    lab.wait_until("some messages", |lab| lab.host.messages().len() > 500);
    lab.down.push(ip(OUR_V4[0]));
    lab.wait_for_line("all ");
    lab.wait_for_line("association finished");
    lab.wait_until("closed", |lab| !lab.reasons().is_empty());
    assert_eq!(lab.reasons(), [CloseReason::Finished]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_kernel_restarts() {
    let mut lab = Lab::new("restart-its", &OUR_V4, AMF_PORT);
    lab.echoes = true;
    lab.vm
        .run(&format!("{} &", connect(&ITS_V4, &OUR_V4, "20 100 stay")));
    lab.wait_for_line("all ");
    // Its goodbye gets lost.
    lab.down = OUR_V4.map(ip).into();
    lab.vm.run("killall peer; sleep 1; echo killed");
    lab.wait_for_line("killed");
    lab.down.clear();
    assert_eq!((lab.restarts(), lab.reasons()), (0, vec![]));
    lab.vm.run(&connect(&ITS_V4, &OUR_V4, "20 100 close"));
    lab.wait_for_line("all ");
    lab.wait_for_line("association finished");
    lab.wait_until("closed", |lab| !lab.reasons().is_empty());
    assert_eq!(
        (lab.restarts(), lab.reasons()),
        (1, vec![CloseReason::Finished])
    );
}

#[test]
#[ignore = "needs a virtual machine"]
fn we_restart() {
    let mut lab = Lab::new("restart-our", &OUR_V6, GNB_PORT);
    lab.vm.run(&listen(&ITS_V6));
    lab.wait_for_line("listening");
    let id = lab.connect(&ITS_V6);
    lab.exchange(id, 20, 100, |_| {});
    lab.host = Host::new(&OUR_V6, GNB_PORT, config(), 2);
    lab.seen = 0;
    let id = lab.connect(&ITS_V6);
    lab.wait_for_line("association restarted");
    lab.exchange(id, 20, 100, |_| {});
    lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
    lab.wait_for_line("association finished");
}

/// The kernel gives up on us, or notices that we are back, by the heartbeats of both.
#[test]
#[ignore = "needs a virtual machine"]
fn a_quiet_association_stays_up() {
    let mut lab = Lab::new("quiet", &OUR_V4, AMF_PORT);
    lab.echoes = true;
    lab.vm
        .run(&format!("{} &", connect(&ITS_V4, &OUR_V4, "20 100 stay")));
    lab.wait_for_line("all ");
    let end = Instant::now() + Duration::from_secs(15);
    lab.wait_until("some time", |_| Instant::now() > end);
    assert_eq!(lab.reasons(), []);
    assert_eq!(lab.host.path_changes(), []);
    assert_eq!(lab.lines, [""; 0]);
}
