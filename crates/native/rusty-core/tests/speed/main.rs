//! How fast one phone gets data through `rusty-core run` by TCP. docs/performance.md says how to
//! run it. The radio, the phone and its host are in this process, on the same machine.
#![cfg(all(feature = "run", target_os = "linux"))]
#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener, UdpSocket};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::net::{AddressFamily, Protocol, RecvFlags, SendFlags, SocketFlags, SocketType};
use rusty_core_codec::gtpu::{Message as Tunneled, Packet};
use rusty_core_codec::traffic::TunnelDatagram;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{Configuration, KeyFile};
use rusty_core_sctp::{AssociationId, Config, Ctx, Endpoint, Event};
use rusty_core_setup::{AMF, AnyNode, Between, Event as Report, Message, Timer, UPF};
use rusty_core_sim::{Outbound, Sim};
use rusty_core_ue::Command as Order;
use serde_json::Value;
use smoltcp::iface::{Config as StackConfig, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp::{CongestionControl, Socket, SocketBuffer};
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};

#[path = "../../../../pure/sctp/tests/common/mod.rs"]
mod common;
#[path = "../../../../portable/setup/tests/radio/mod.rs"]
mod radio;

use common::{AMF_PORT, GNB_PORT, Host, message};
use radio::{GNB, PHONE};

const CORE: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 5);
const RADIO: Ipv4Addr = Ipv4Addr::LOCALHOST;
const SUPI: &str = "imsi-999700000000001";
const KEYS: &str = "format: 1
subscribers:
  - {supi: imsi-999700000000001, k: 00112233445566778899aabbccddeeff, opc: 63bfa50ee6523365ff14c1f45f88737d}
";
/// How long to send in each direction.
const LONG: Duration = Duration::from_secs(5);

/// Stops the core also if the test fails.
struct Core(Child);

impl Drop for Core {
    fn drop(&mut self) {
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// A radio with a phone, connected to the core by real sockets.
struct Radio {
    own: Ipv4Addr,
    changed: Changed,
    gnb: Host,
    n2: OwnedFd,
    n3: UdpSocket,
    sim: Sim<AnyNode, Between>,
    started: Instant,
    /// The association with the AMF, once it is open.
    opened: Option<AssociationId>,
    /// The last that the phone sent on N3.
    last: Option<Vec<u8>>,
}

/// The phones that reported something.
#[derive(Default)]
struct Changed(Vec<NodeId>);

impl Observer<AnyNode> for Changed {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Report>) {
        if let EventKind::Reported(Report::Phone(_)) = event.kind {
            self.0.push(event.node);
        }
    }
}

impl Radio {
    fn new(configuration: &str, keys: &str, own: Ipv4Addr) -> Self {
        let configuration = Configuration::parse(configuration).unwrap();
        let keys = KeyFile::parse(keys, &configuration).unwrap();
        let sctp = std::num::NonZeroU32::new(132).map(Protocol::from_raw);
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let n2 = rustix::net::socket_with(AddressFamily::INET, SocketType::RAW, flags, sctp);
        let n2 = n2.expect("needs root");
        rustix::net::bind(&n2, &SocketAddrV4::new(own, 0)).unwrap();
        // The core answers many phones faster than this radio reads.
        rustix::net::sockopt::set_socket_recv_buffer_size(&n2, 4 * 1024 * 1024).unwrap();
        let n3 = UdpSocket::bind((own, 2152)).unwrap();
        n3.set_nonblocking(true).unwrap();
        let mut radio = Self {
            gnb: Host::new(&[&own.to_string()], GNB_PORT, Config::default(), 1),
            own,
            changed: Changed::default(),
            n2,
            n3,
            sim: radio::radio(&configuration, &keys, SUPI, own),
            started: Instant::now(),
            opened: None,
            last: None,
        };
        radio
            .call(|endpoint, ctx| endpoint.connect(&[CORE.into()], AMF_PORT, ctx))
            .unwrap();
        radio
    }

    fn call<R>(&mut self, call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R) -> R {
        let now = Time::ZERO.after(self.started.elapsed());
        let (result, datagrams) = self.gnb.call(now, call);
        for datagram in datagrams {
            let to = SocketAddrV4::new(CORE, 0);
            rustix::net::sendto(&self.n2, &datagram.octets, SendFlags::empty(), &to).unwrap();
        }
        result
    }

    /// Signaling, and the packets that the phone sends by itself.
    fn step(&mut self) {
        let mut buffer = vec![0; 65_535];
        while let Ok((length, _)) = rustix::net::recv(&self.n2, &mut buffer, RecvFlags::empty()) {
            // The header of IPv4 has no options.
            let own = IpAddr::from(self.own);
            if buffer[12..16] == CORE.octets() {
                let octets = &buffer[20..length];
                self.call(|endpoint, ctx| endpoint.receive(CORE.into(), own, octets, ctx));
            }
        }
        self.call(Endpoint::expire);
        self.opened = self.opened.or_else(|| self.gnb.opened());
        let Some(id) = self.opened else {
            return; // The gNB speaks first, and nobody would hear it.
        };
        for event in std::mem::take(&mut self.gnb.events) {
            if let Event::Received { message, .. } = event {
                let message = Message::N2(message.payload);
                self.sim.send(AMF, GNB, message, &mut ());
            }
        }
        while let Ok(length) = self.n3.recv(&mut buffer) {
            let datagram = TunnelDatagram::new(buffer[..length].to_vec());
            self.sim.send(UPF, GNB, Message::N3(datagram), &mut ());
        }
        let now = Time::ZERO.after(self.started.elapsed());
        self.sim.run_until(now, &mut self.changed);
        for Outbound { message: out, .. } in self.sim.take_outbound() {
            match out {
                Message::N2(octets) => {
                    self.call(|endpoint, ctx| endpoint.send(id, message(1, &octets), ctx))
                        .unwrap();
                }
                Message::N3(datagram) => {
                    self.n3.send_to(&datagram.octets, (CORE, 2152)).unwrap();
                    self.last = Some(datagram.octets);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    /// Tells the phone to do something, each second again, until that is done.
    fn repeat(&mut self, order: &Order, is_done: impl Fn(&Self) -> bool) {
        let (start, mut told) = (Instant::now(), 0);
        while !is_done(self) {
            let seconds = start.elapsed().as_secs();
            assert!(seconds < 20, "{order:?} did not work");
            if told <= seconds {
                radio::tell(&mut self.sim, order.clone());
                told += 1;
            }
            self.step();
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The TCP of the phone, on the tunnel of its data session.
struct Tunnel<'a> {
    n3: &'a UdpSocket,
    /// A packet of the phone, in which only the content changes.
    frame: Packet<'a>,
}

struct Received(Vec<u8>);

impl RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, take: F) -> R {
        take(&self.0)
    }
}

struct Sender<'a>(&'a Tunnel<'a>);

impl TxToken for Sender<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, write: F) -> R {
        let mut packet = vec![0; length];
        let result = write(&mut packet);
        let packet = Packet {
            message: Tunneled::Data(&packet),
            ..self.0.frame
        };
        // If there is no room, it is lost.
        drop(self.0.n3.send_to(&packet.encode().unwrap(), (CORE, 2152)));
        result
    }
}

impl<'t> Device for Tunnel<'t> {
    type RxToken<'a>
        = Received
    where
        't: 'a;
    type TxToken<'a>
        = Sender<'a>
    where
        't: 'a;

    fn receive(&mut self, _: smoltcp::time::Instant) -> Option<(Received, Sender<'_>)> {
        let mut buffer = [0; 2000];
        let length = self.n3.recv(&mut buffer).ok()?;
        let Tunneled::Data(packet) = Packet::decode(&buffer[..length]).unwrap().message else {
            return None;
        };
        Some((Received(packet.to_vec()), Sender(self)))
    }

    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<Sender<'_>> {
        Some(Sender(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = 1400;
        capabilities
    }
}

/// Lets the phone use a connection for some seconds, and returns the megabits per second.
fn measure(
    tunnel: &mut Tunnel<'_>,
    address: Ipv4Addr,
    host: SocketAddrV4,
    mut work: impl FnMut(&mut Socket<'_>) -> usize,
) -> f64 {
    let started = Instant::now();
    let now = || smoltcp::time::Instant::from(started);
    let mut stack = Interface::new(StackConfig::new(HardwareAddress::Ip), tunnel, now());
    stack.update_ip_addrs(|all| all.push(IpCidr::new(address.into(), 32)).unwrap());
    stack.routes_mut().add_default_ipv4_route(address).unwrap();
    let buffer = || SocketBuffer::new(vec![0; 1024 * 1024]);
    let mut socket = Socket::new(buffer(), buffer());
    socket.set_congestion_control(CongestionControl::Cubic);
    let mut sockets = SocketSet::new(Vec::new());
    let handle: SocketHandle = sockets.add(socket);
    let port = 40_000 + u16::from(started.elapsed().subsec_nanos().to_be_bytes()[3]);
    let host = (IpAddress::from(*host.ip()), host.port());
    let socket = sockets.get_mut::<Socket<'_>>(handle);
    socket.connect(stack.context(), host, port).unwrap();
    let (mut octets, mut was_open) = (0, false);
    while started.elapsed() < LONG {
        stack.poll(now(), tunnel, &mut sockets);
        let socket = sockets.get_mut::<Socket<'_>>(handle);
        was_open |= socket.may_send();
        assert!(
            was_open || started.elapsed() < LONG / 2,
            "the phone does not reach the host"
        );
        let done = work(socket);
        octets += done;
        if done == 0 {
            thread::yield_now();
        }
    }
    sockets.get_mut::<Socket<'_>>(handle).abort();
    stack.poll(now(), tunnel, &mut sockets);
    f64::from(u32::try_from(octets / 1000).unwrap()) * 8.0 / 1000.0 / LONG.as_secs_f64()
}

fn variable(name: &str, usual: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| usual.to_owned())
}

/// Starts the core in a new directory. It records there if `RECORD` is `yes`.
fn start(configuration: &str, keys: &str) -> (Core, PathBuf) {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("speed");
    if directory.exists() {
        std::fs::remove_dir_all(&directory).unwrap(); // Of a test that failed.
    }
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("core.yaml"), configuration).unwrap();
    let mut private = std::fs::OpenOptions::new();
    let private = private.write(true).create(true).truncate(true).mode(0o600);
    let mut file = private.open(directory.join("keys.yaml")).unwrap();
    file.write_all(keys.as_bytes()).unwrap();
    let recording = (variable("RECORD", "no") == "yes").then_some("recording");
    let core = Command::new(variable("PROGRAM", env!("CARGO_BIN_EXE_rusty-core")))
        .args(["run", "core.yaml", "keys.yaml"])
        .args(recording)
        .current_dir(&directory)
        .stdout(Stdio::null())
        .spawn();
    let core = Core(core.unwrap());
    thread::sleep(Duration::from_secs(1));
    (core, directory)
}

/// Ends the core in order, and says how much of the recording is missing, if there is one.
fn stop(mut core: Core, directory: &Path) {
    let id = core.0.id().to_string();
    let told = Command::new("kill").args(["-INT", &id]).status().unwrap();
    assert!(told.success() && core.0.wait().unwrap().success());
    if let Ok(manifest) = std::fs::read(directory.join("recording/manifest.json")) {
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        let gaps = manifest["missing"].as_array().cloned().unwrap_or_default();
        let missing = gaps.iter().filter_map(|gap| gap["events"].as_u64());
        let missing: u64 = missing.sum();
        let last = gaps.last().map(|gap| gap["last_event"].clone());
        println!(
            "{missing} events are missing in {} gaps, the last at {last:?}",
            gaps.len()
        );
    }
    // It belongs to root, so `cargo clean` of the user could not remove it.
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
#[ignore = "measures the speed, as root"]
fn tcp_of_a_phone() {
    let access = variable("ACCESS", "access: sockets");
    let host: Ipv4Addr = variable("HOST", "127.0.0.9").parse().unwrap();
    let configuration = format!(
        "format: 1
network: {{plmn: 999-70, slices: [1]}}
n2: {{sctp: user_space}}
gnbs: [{{id: 000001/24, addresses: [{RADIO}]}}]
n6: {{{access}, allow: [{host}]}}
{}
",
        variable("CAPTURE", "")
    );
    let (core, directory) = start(&configuration, KEYS);
    let mut radio = Radio::new(&configuration, KEYS, RADIO);
    let phone = |radio: &Radio| radio::phone(&radio.sim).clone();
    radio.repeat(&Order::Register, |radio| phone(radio).is_registered());
    radio.repeat(&radio::open_session(), |radio| {
        phone(radio).data_sessions().count() == 1
    });
    // Nobody has to answer it. It shows how the phone sends packets.
    radio.repeat(&radio::ping(), |radio| radio.last.is_some());
    thread::sleep(Duration::from_secs(1));

    let frame = radio.last.take().unwrap();
    let frame = Packet::decode(&frame).unwrap();
    let Tunneled::Data(ping) = frame.message else {
        panic!("{frame:?}");
    };
    let address = Ipv4Addr::from(<[u8; 4]>::try_from(&ping[12..16]).unwrap());
    let mut tunnel = Tunnel {
        n3: &radio.n3,
        frame,
    };
    let listener = TcpListener::bind((host, 0)).unwrap();
    let to = SocketAddrV4::new(host, listener.local_addr().unwrap().port());
    let data = vec![7; 1_000_000];
    // Not in a scope, which would wait for it also after a panic.
    thread::spawn({
        let data = data.clone();
        move || {
            let mut buffer = vec![0; 1_000_000];
            let (mut upload, _) = listener.accept().unwrap();
            while upload.read(&mut buffer).is_ok_and(|length| length > 0) {}
            let (mut download, _) = listener.accept().unwrap();
            while download.write(&data).is_ok() {}
        }
    });
    let before = processor_time(&core);
    let up = measure(&mut tunnel, address, to, |socket| {
        if socket.may_send() {
            socket.send_slice(&data).unwrap()
        } else {
            0
        }
    });
    let between = processor_time(&core);
    let down = measure(&mut tunnel, address, to, |socket| {
        let mut octets = 0;
        while socket.can_recv() {
            octets += socket.recv(|data| (data.len(), data.len())).unwrap();
        }
        octets
    });
    let after = processor_time(&core);
    let share = |from: Duration, to| {
        let time = Duration::saturating_sub(to, from);
        100.0 * time.as_secs_f64() / LONG.as_secs_f64()
    };
    println!("{access}");
    println!(
        "from the phone: {up:.0} Mbit/s, processor {:.0}%",
        share(before, between)
    );
    println!(
        "to the phone: {down:.0} Mbit/s, processor {:.0}%",
        share(between, after)
    );
    stop(core, &directory);
}

/// How many phones can register and open a data session, `PHONES` within `WITHIN` seconds.
#[test]
#[ignore = "measures the speed, as root"]
fn many_phones() {
    let count: u32 = variable("PHONES", "1000").parse().unwrap();
    let within: u32 = variable("WITHIN", "10").parse().unwrap();
    let configuration = format!(
        "format: 1
network: {{plmn: 999-70, slices: [1]}}
n2: {{sctp: user_space}}
{}
",
        variable("CAPTURE", "")
    );
    let mut keys = "format: 1
home_network: [{id: 1, profile: b, private_key: \
                f1ab1074477ebcc7f554ea1c5fc368b1616730155e0041ac447d6301975fecda}]
subscribers:
"
    .to_owned();
    let supi = |number| format!("imsi-99970{number:010}");
    for number in 1..=count {
        let supi = supi(number);
        let key = "k: 00112233445566778899aabbccddeeff, opc: 63bfa50ee6523365ff14c1f45f88737d";
        writeln!(keys, "  - {{supi: {supi}, {key}}}").unwrap();
    }
    let (core, directory) = start(&configuration, &keys);
    let mut radio = Radio::new(&configuration, &keys, RADIO);
    let configuration = Configuration::parse(&configuration).unwrap();
    let parsed = KeyFile::parse(&keys, &configuration).unwrap();
    let id = |number| NodeId::new(PHONE.group(), number);
    for number in 2..=count {
        let supi = supi(number).parse().unwrap();
        radio::add_phone(&mut radio.sim, id(number), &configuration, &parsed, supi);
    }
    let pause = Duration::from_millis(1);
    let ready = Instant::now();
    while ready.elapsed() < Duration::from_secs(2) {
        radio.step();
        thread::sleep(pause);
    }

    let before = (processor_time(&core), functions_time(&core));
    let started = Instant::now();
    // When each was told to register, and how long it took until it had a session.
    let mut told = BTreeMap::new();
    let mut took = Vec::new();
    let mut asked = BTreeSet::new();
    let mut slowest_step = Duration::ZERO;
    while took.len() < count as usize && started.elapsed() < Duration::from_secs(60) {
        let step = Instant::now();
        let millis = u32::try_from(started.elapsed().as_millis()).unwrap();
        let each_second = count.checked_div(within);
        let due = each_second.map_or(count, |phones| millis.saturating_mul(phones) / 1000);
        // It takes a phone a moment to conceal its identity, and the radio has other things to do too.
        let next = u32::try_from(told.len()).unwrap() + 1;
        for number in next..=due.min(count).min(next + 20) {
            let phone = id(number);
            told.insert(phone, Instant::now());
            radio
                .sim
                .send(phone, phone, Order::Register.into(), &mut ());
        }
        radio.step();
        for phone in std::mem::take(&mut radio.changed.0) {
            let Some(AnyNode::Phone(state)) = radio.sim.node(phone) else {
                continue;
            };
            if state.data_sessions().count() == 1 {
                if let Some(told) = told.get(&phone)
                    && asked.remove(&phone)
                {
                    took.push(told.elapsed());
                }
            } else if state.is_registered() && !asked.contains(&phone) {
                asked.insert(phone);
                let order = radio::open_session().into();
                radio.sim.send(phone, phone, order, &mut ());
            }
        }
        slowest_step = slowest_step.max(step.elapsed());
        thread::sleep(pause);
    }
    let all = started.elapsed();
    let used = processor_time(&core).saturating_sub(before.0);
    let functions = functions_time(&core).saturating_sub(before.1);
    took.sort_unstable();
    let at = |share: usize| took.get(took.len() * share / 100).copied();
    println!(
        "{} of {count} phones have a session after {all:.1?}. It took them {:.0?} (median), \
         {:.0?} (99%), {:.0?} (all). Processor time of the core: {used:.1?}, \
         {functions:.1?} of it for its functions. The radio stopped for \
         {slowest_step:.0?} at most.",
        took.len(),
        at(50).unwrap_or_default(),
        at(99).unwrap_or_default(),
        took.last().copied().unwrap_or_default(),
    );
    stop(core, &directory);
}

/// How long the core has used processors, of which there are more than one.
fn processor_time(core: &Core) -> Duration {
    time_in(&format!("/proc/{}/stat", core.0.id()))
}

/// The same for the thread with all functions of the core.
fn functions_time(core: &Core) -> Duration {
    let id = core.0.id();
    time_in(&format!("/proc/{id}/task/{id}/stat"))
}

fn time_in(path: &str) -> Duration {
    let line = std::fs::read_to_string(path).unwrap();
    // The 14th and 15th, in hundredths of a second (proc(5)). The name is the second.
    let after_name = line.rsplit_once(')').unwrap().1;
    let fields = after_name.split_whitespace().skip(11).take(2);
    let ticks: u64 = fields.map(|field| field.parse::<u64>().unwrap()).sum();
    Duration::from_millis(ticks * 10)
}
