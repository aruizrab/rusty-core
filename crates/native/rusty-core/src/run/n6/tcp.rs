//! Carries a TCP connection of a phone to a host (ADR 16).
//!
//! A socket carries what the two say, but not their packets. So there are two connections: a TCP
//! of our own answers the phone in the name of the host, and the kernel connects to the host.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpStream};
use std::time::Duration;

use getrandom::SysRng;
use rand_core::{Rng, UnwrapErr};
use rusty_core_codec::traffic::Ipv4Header;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp::{CongestionControl, Socket, SocketBuffer, State};
use smoltcp::time::Instant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};

use super::probe::Probe;
use super::sockets::Kind;

/// The number of TCP in an IPv4 header.
const TCP: u8 = 6;
/// The flags of TCP that matter here (IETF RFC 9293 §3.1).
const SYN: u8 = 0b10;
const RST: u8 = 0b100;
const ACK: u8 = 0b1_0000;
/// The longest packet for a phone, so that it fits on N3 also in networks with tunnels
/// (TS 23.501 Annex J).
const LONGEST_FOR_PHONE: usize = 1358;
/// How many octets wait at most on the way to a phone, and as many on the way back. Then their
/// sender has to wait.
const ROOM: usize = 128 * 1024;
/// How long a phone can say nothing at all while something waits for it. It has to be at least
/// 100 seconds (IETF RFC 9293 §3.8.3).
const SILENCE: Duration = Duration::from_mins(5);

/// What to know about a packet to find its connection.
pub(super) struct Segment {
    pub(super) phone: SocketAddrV4,
    pub(super) host: SocketAddrV4,
    /// Whether it asks for a new connection.
    pub(super) is_first: bool,
}

/// A connection of a phone, and the one to its host.
pub(super) struct Connection {
    stack: Stack,
    phone: SocketHandle,
    /// The addresses of the phone and of the host.
    ends: (SocketAddrV4, SocketAddrV4),
    probe: Probe,
    host: TcpStream,
    is_connected: bool,
    kernel: Kernel,
    /// The last that the phone said, once it says nothing more. The host does not have it yet.
    rest: Option<VecDeque<u8>>,
    /// Since when something waits for an answer of the phone, and it is silent.
    waits_since: Option<Duration>,
    /// Who will say nothing more, and the other one knows it.
    phone_ended: bool,
    host_ended: bool,
}

/// Whether the kernel may have something from the host, or may have room for it.
#[derive(Clone, Copy)]
struct Kernel {
    can_read: bool,
    can_write: bool,
}

/// Our own TCP and IP, for one connection.
struct Stack {
    interface: Interface,
    sockets: SocketSet<'static>,
    wire: Wire,
}

/// The packets from and to the phone.
#[derive(Default)]
struct Wire {
    received: VecDeque<Vec<u8>>,
    sent: Vec<Vec<u8>>,
}

impl Segment {
    /// `None` if it is not a whole packet of TCP to one host. It can still be damaged.
    pub(super) fn decode(packet: &[u8]) -> Option<Self> {
        let header = Ipv4Header::decode(packet)?;
        let (from, to) = header.ports.filter(|_| header.protocol == TCP)?;
        let host = header.destination;
        let is_one_host = !(host.is_multicast() || host.is_broadcast() || host.is_unspecified());
        // More fragments follow, or the offset of this one.
        let fragment = u16::from_be_bytes([*packet.get(6)?, *packet.get(7)?]) & 0x3FFF;
        let flags = flags(packet)?;
        (is_one_host && fragment == 0).then_some(Self {
            phone: SocketAddrV4::new(header.source, from),
            host: SocketAddrV4::new(host, to),
            is_first: flags & (SYN | RST | ACK) == SYN,
        })
    }
}

impl Connection {
    /// Begins to connect to the host. The phone hears nothing until that worked.
    ///
    /// Without a connection, it returns what the phone has to hear, such as that there is none.
    pub(super) fn begin(
        segment: &Segment,
        packet: Vec<u8>,
        now: Duration,
    ) -> Result<Self, Vec<Vec<u8>>> {
        let mut stack = Stack::new(*segment.host.ip(), now);
        let buffer = || SocketBuffer::new(vec![0; ROOM]);
        let mut phone = Socket::new(buffer(), buffer());
        phone.pause_synack(true);
        phone.set_congestion_control(CongestionControl::Cubic);
        // The host has already decided how to cut what it says.
        phone.set_nagle_enabled(false);
        if segment.is_first {
            // It fails only for port 0, and then the answer is that nobody listens.
            let host = IpAddress::from(*segment.host.ip());
            phone.listen((host, segment.host.port())).unwrap_or(());
        }
        let phone = stack.sockets.add(phone);
        stack.wire.received.push_back(packet);
        stack.poll(now);
        if stack.sockets.get::<Socket<'_>>(phone).state() != State::SynReceived {
            return Err(stack.wire.sent); // It was damaged, or of a connection that is over.
        }
        let Ok(host) = connect(segment.host) else {
            stack.sockets.get_mut::<Socket<'_>>(phone).abort();
            stack.poll(now);
            return Err(stack.wire.sent);
        };
        Ok(Self {
            stack,
            phone,
            ends: (segment.phone, segment.host),
            probe: Probe::default(),
            host,
            is_connected: false,
            kernel: Kernel::CHANGED,
            rest: None,
            waits_since: None,
            phone_ended: false,
            host_ended: false,
        })
    }

    /// The one to the host.
    pub(super) const fn socket(&self) -> &TcpStream {
        &self.host
    }

    /// The kernel has news about the socket.
    pub(super) const fn socket_changed(&mut self) {
        self.kernel = Kernel::CHANGED;
    }

    /// Takes a packet of the phone for the next [`work`](Self::work).
    pub(super) fn receive(&mut self, packet: Vec<u8>) {
        self.waits_since = None;
        self.stack.wire.received.push_back(packet);
    }

    /// Whether the phone can begin a new connection in its place, after what it sent so far. An
    /// ended one stays for a while, because packets can get lost.
    pub(super) fn has_ended(&mut self, now: Duration) -> bool {
        self.poll(now);
        self.is_over() || self.state() == State::TimeWait && self.rest.is_none()
    }

    /// Whether nothing more will happen.
    pub(super) fn is_over(&self) -> bool {
        // It listens again if the phone breaks off before it is connected.
        matches!(self.state(), State::Closed | State::Listen) && self.rest.is_none()
    }

    /// Takes what the phone sent, and sends what is due.
    fn poll(&mut self, now: Duration) {
        let (phone, host) = self.ends;
        for packet in &mut self.stack.wire.received {
            // The phone has forgotten this connection. The answer lets it break it off, and then
            // its next attempt works.
            if flags(packet).is_some_and(|flags| flags & (SYN | RST | ACK) == SYN)
                && let Some(stray) = self.probe.stray(phone, host)
            {
                *packet = stray;
            } else {
                self.probe.heard(packet, now);
            }
        }
        if self
            .probe
            .due(LONGEST_FOR_PHONE)
            .is_some_and(|due| due <= now)
        {
            let packets = self.probe.ask(phone, host, now);
            self.stack.wire.received.extend(packets);
        }
        // The phone can still break off after its last word. It did not if both had already ended,
        // or if it only confirmed that.
        while self.rest.is_some()
            && let Some(packet) = self.stack.wire.received.front()
        {
            let is_reset = flags(packet).is_some_and(|flags| flags & RST != 0);
            let was_open = !matches!(self.state(), State::TimeWait | State::Closed);
            self.stack.poll_one(now);
            if is_reset && was_open && self.state() == State::Closed {
                self.rest = None;
            }
        }
        self.stack.poll(now);
    }

    fn state(&self) -> State {
        self.stack.sockets.get::<Socket<'_>>(self.phone).state()
    }

    /// Does everything that is possible now, and gives `send` the packets for the phone. Returns
    /// when to do it again, if nothing arrives until then.
    pub(super) fn work(
        &mut self,
        now: Duration,
        mut send: impl FnMut(Vec<u8>),
    ) -> Option<Duration> {
        self.poll(now);
        let is_lost = |since| now.saturating_sub(since) >= SILENCE;
        if self.waits_since.is_some_and(is_lost) || self.pass_on().is_err() {
            // Whatever happened to one connection happens to the other one.
            self.rest = None;
            self.phone().abort();
        }
        self.stack.poll(now);
        for packet in self.stack.wire.sent.drain(..) {
            self.probe.sent(&packet, now);
            send(packet);
        }
        if !self.is_connected || self.is_over() {
            return None; // The kernel will tell, or nobody.
        }
        let waits = match self.state() {
            State::SynReceived | State::FinWait1 | State::Closing | State::LastAck => true,
            _ => self.phone().send_queue() > 0,
        };
        self.waits_since = waits.then(|| self.waits_since.unwrap_or(now));
        let pause = self
            .stack
            .interface
            .poll_delay(instant(now), &self.stack.sockets);
        let next = pause.map(|pause| now + Duration::from(pause));
        let next = next
            .into_iter()
            .chain(self.probe.due(LONGEST_FOR_PHONE))
            .min();
        let next = next.map(|next| next.max(now + Duration::from_millis(1)));
        let end = self.waits_since.map(|since| since + SILENCE);
        next.into_iter().chain(end).min()
    }

    fn phone(&mut self) -> &mut Socket<'static> {
        self.stack.sockets.get_mut(self.phone)
    }

    /// Passes on what each side has said, as far as the other one has room. An error means that
    /// the connection to the host has failed.
    fn pass_on(&mut self) -> io::Result<()> {
        let phone = self.stack.sockets.get_mut::<Socket<'_>>(self.phone);
        if !self.is_connected {
            if !is_open(&self.host)? {
                return Ok(()); // The host has not answered yet.
            }
            self.is_connected = true;
            phone.pause_synack(false);
        }
        while self.kernel.can_write && phone.can_recv() {
            let written = phone.recv(|data| match self.host.write(data) {
                Ok(length) => (length, Ok(())),
                Err(error) => (0, Err(error)),
            });
            self.kernel.can_write = go_on(written.unwrap_or(Ok(())))?;
        }
        let has_ended = matches!(
            phone.state(),
            State::CloseWait | State::LastAck | State::Closing | State::TimeWait
        );
        if has_ended && !self.phone_ended && self.rest.is_none() {
            // The phone knows that all of this arrived, and may not wait for the host.
            let mut rest = VecDeque::new();
            while let Ok(1..) = phone.recv(|data| {
                rest.extend(&*data);
                (data.len(), data.len())
            }) {}
            self.rest = Some(rest);
        }
        if let Some(rest) = &mut self.rest {
            while self.kernel.can_write && !rest.is_empty() {
                let written = self.host.write(rest.as_slices().0);
                rest.drain(..*written.as_ref().unwrap_or(&0));
                self.kernel.can_write = go_on(written.map(drop))?;
            }
            if rest.is_empty() {
                self.rest = None;
                self.phone_ended = true;
                self.host.shutdown(Shutdown::Write)?;
            }
        }
        while self.kernel.can_read && phone.can_send() {
            let read = phone.send(|room| match self.host.read(room) {
                Ok(length) => (length, Ok(length)),
                Err(error) => (0, Err(error)),
            });
            match read.unwrap_or(Err(ErrorKind::WouldBlock.into())) {
                Ok(0) => {
                    self.host_ended = true;
                    phone.close();
                }
                read => self.kernel.can_read = go_on(read.map(drop))?,
            }
        }
        // As long as nothing is read, only this tells that the host broke off.
        if !phone.can_send() {
            is_open(&self.host)?;
        }
        Ok(())
    }
}

impl Kernel {
    /// Only trying will tell.
    const CHANGED: Self = Self {
        can_read: true,
        can_write: true,
    };
}

impl Drop for Connection {
    /// Lets the host know if the phone did not hear or say everything.
    fn drop(&mut self) {
        if !(self.phone_ended && self.host_ended) {
            // Then closing the socket breaks the connection off.
            let now = Some(Duration::ZERO);
            rustix::net::sockopt::set_socket_linger(&self.host, now).unwrap_or(());
        }
    }
}

/// Whether the socket is ready for more.
fn go_on(result: io::Result<()>) -> io::Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(error) => match error.kind() {
            ErrorKind::Interrupted => Ok(true),
            ErrorKind::WouldBlock => Ok(false),
            _ => Err(error),
        },
    }
}

/// Whether the kernel has a connection to the host. An error means that it broke off.
fn is_open(host: &TcpStream) -> io::Result<bool> {
    // The kernel also tells errors that may pass, such as a network that cannot be reached. They
    // must not end an open connection (IETF RFC 9293 §3.9.2.2).
    if host.peer_addr().is_ok() {
        return Ok(true);
    }
    host.take_error()?.map_or(Ok(false), Err)
}

/// Begins to connect, and does not wait for the host.
fn connect(host: SocketAddrV4) -> io::Result<TcpStream> {
    let socket = Kind::Tcp.socket()?;
    match rustix::net::connect(&socket, &host) {
        Ok(()) | Err(rustix::io::Errno::INPROGRESS) => {}
        Err(error) => return Err(error.into()),
    }
    let socket = TcpStream::from(socket);
    // The phone has already decided how to cut what it says.
    socket.set_nodelay(true)?;
    Ok(socket)
}

impl Stack {
    /// One that answers as this host.
    fn new(host: Ipv4Addr, now: Duration) -> Self {
        let mut config = Config::new(HardwareAddress::Ip);
        // Nobody may guess the numbers of a connection (IETF RFC 9293 §3.4.1).
        config.random_seed = UnwrapErr(SysRng).next_u64();
        let mut wire = Wire::default();
        let mut interface = Interface::new(config, &mut wire, instant(now));
        interface.update_ip_addrs(|addresses| {
            // It has room for one.
            addresses.push(IpCidr::new(host.into(), 32)).unwrap_or(());
        });
        Self {
            interface,
            sockets: SocketSet::new(Vec::new()),
            wire,
        }
    }

    /// Takes one packet of those that were received.
    fn poll_one(&mut self, now: Duration) {
        self.interface
            .poll_ingress_single(instant(now), &mut self.wire, &mut self.sockets);
    }

    /// Takes what was received, and sends what is due.
    fn poll(&mut self, now: Duration) {
        self.interface
            .poll(instant(now), &mut self.wire, &mut self.sockets);
    }
}

/// The flags in a packet of TCP.
fn flags(packet: &[u8]) -> Option<u8> {
    let words = packet.first()? & 0x0F;
    packet.get(4 * usize::from(words) + 13).copied()
}

fn instant(now: Duration) -> Instant {
    Instant::from_micros(i64::try_from(now.as_micros()).unwrap_or(i64::MAX))
}

impl Device for Wire {
    type RxToken<'a> = Received;
    type TxToken<'a> = Sender<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Received, Sender<'_>)> {
        let packet = self.received.pop_front()?;
        Some((Received(packet), Sender(&mut self.sent)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Sender<'_>> {
        Some(Sender(&mut self.sent))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = LONGEST_FOR_PHONE;
        capabilities
    }
}

struct Received(Vec<u8>);

impl RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, take: F) -> R {
        take(&self.0)
    }
}

struct Sender<'a>(&'a mut Vec<Vec<u8>>);

impl TxToken for Sender<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, write: F) -> R {
        let mut packet = vec![0; length];
        let result = write(&mut packet);
        self.0.push(packet);
        result
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use rand_chacha::ChaCha8Rng;
    use rand_core::SeedableRng;
    use rustix::net::sockopt::{set_socket_recv_buffer_size, set_socket_send_buffer_size};
    use rusty_core_codec::traffic::checksum;
    use rusty_core_types::{PduSessionId, Supi};
    use smoltcp::wire::TcpPacket;

    use super::super::super::inbox::Inbox;
    use super::super::sockets::Sockets;
    use super::*;

    const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const LONG: Duration = Duration::from_secs(20);
    const FIN: u8 = 1;

    fn supi() -> Supi {
        "imsi-999700000000001".parse().unwrap()
    }

    fn session() -> PduSessionId {
        PduSessionId::new(1).unwrap()
    }

    /// A phone with one connection, and the way to real networks.
    struct Phone<'a> {
        stack: Stack,
        socket: SocketHandle,
        sockets: &'a Sockets,
        inbox: &'a Inbox,
        started: std::time::Instant,
        /// Each packet with a number that this divides gets lost.
        loses: Option<usize>,
        packets: usize,
        /// The longest packet that it got.
        longest: usize,
    }

    impl Phone<'_> {
        fn socket(&mut self) -> &mut Socket<'static> {
            self.stack.sockets.get_mut(self.socket)
        }

        fn connect(&mut self, port: u16, host: SocketAddrV4) {
            let host = (IpAddress::from(*host.ip()), host.port());
            let context = self.stack.interface.context();
            let socket = self.stack.sockets.get_mut::<Socket<'_>>(self.socket);
            socket.connect(context, host, port).unwrap();
        }

        fn is_lost(&mut self) -> bool {
            self.packets += 1;
            self.loses.is_some_and(|it| self.packets.is_multiple_of(it))
        }

        /// Exchanges packets until something is the case.
        fn until(&mut self, mut is_done: impl FnMut(&mut Socket<'static>) -> bool) {
            let started = std::time::Instant::now();
            loop {
                self.stack.poll(self.started.elapsed());
                if is_done(self.socket()) {
                    self.stack.poll(self.started.elapsed());
                }
                for packet in std::mem::take(&mut self.stack.wire.sent) {
                    if !self.is_lost() {
                        self.sockets.send(&packet, Duration::ZERO).unwrap();
                    }
                }
                if is_done(self.socket()) {
                    return;
                }
                assert!(started.elapsed() < LONG, "{}", self.socket().state());
                for packet in self.inbox.take(Duration::from_millis(5)).n6 {
                    self.longest = self.longest.max(packet.len());
                    if !self.is_lost() {
                        self.stack.wire.received.push_back(packet);
                    }
                }
            }
        }

        fn until_state(&mut self, state: State) {
            self.until(|socket| socket.state() == state);
        }

        fn say(&mut self, mut data: &[u8]) {
            self.until(|socket| {
                let sent = socket.send_slice(data).unwrap();
                data = &data[sent..];
                data.is_empty()
            });
        }

        fn hear(&mut self, length: usize) -> Vec<u8> {
            let mut heard = Vec::new();
            self.until(|socket| {
                if socket.can_recv() {
                    let more = socket.recv(|data| (data.len(), data.to_vec()));
                    heard.extend(more.unwrap());
                }
                heard.len() >= length
            });
            heard
        }
    }

    fn new_socket() -> Socket<'static> {
        let buffer = || SocketBuffer::new(vec![0; 64 * 1024]);
        Socket::new(buffer(), buffer())
    }

    /// Runs a test with a phone and a host on this machine.
    fn with_phone(test: impl FnOnce(&mut Phone<'_>, &TcpListener)) {
        let sockets = Sockets::open().unwrap();
        sockets.opened(
            supi(),
            rusty_core_types::PduSessionId::new(1).unwrap(),
            ADDRESS,
        );
        let inbox = Inbox::default();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let started = std::time::Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| sockets.read(&inbox, || started.elapsed()));
            let mut stack = Stack::new(ADDRESS, Duration::ZERO);
            let routes = stack.interface.routes_mut();
            routes.add_default_ipv4_route(ADDRESS).unwrap();
            let socket = stack.sockets.add(new_socket());
            let mut phone = Phone {
                stack,
                socket,
                sockets: &sockets,
                inbox: &inbox,
                started,
                loses: None,
                packets: 0,
                longest: 0,
            };
            // Without this, a test that fails would wait for the thread.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                test(&mut phone, &listener);
            }));
            inbox.end();
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        });
    }

    fn address(listener: &TcpListener) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port())
    }

    fn connected(phone: &mut Phone<'_>, listener: &TcpListener) -> TcpStream {
        phone.connect(4000, address(listener));
        phone.until_state(State::Established);
        let (host, _) = listener.accept().unwrap();
        host.set_read_timeout(Some(LONG)).unwrap();
        host
    }

    fn octets(length: usize) -> Vec<u8> {
        (0..length).map(|it| (it % 251).to_le_bytes()[0]).collect()
    }

    /// Both directions at once, more than all buffers can hold.
    fn talk(phone: &mut Phone<'_>, listener: &TcpListener, length: usize) {
        let mut host = connected(phone, listener);
        let data = octets(length);
        thread::scope(|scope| {
            let (mut writer, data) = (host.try_clone().unwrap(), &data);
            scope.spawn(move || {
                writer.write_all(data).unwrap();
                writer.shutdown(Shutdown::Write).unwrap();
            });
            let reader = scope.spawn(|| {
                let mut heard = Vec::new();
                host.read_to_end(&mut heard).unwrap();
                heard
            });
            let (mut said, mut heard) = (0, Vec::new());
            phone.until(|socket| {
                if socket.can_recv() {
                    let more = socket.recv(|data| (data.len(), data.to_vec()));
                    heard.extend(more.unwrap());
                }
                if said < data.len() {
                    said += socket.send_slice(&data[said..]).unwrap();
                    if said == data.len() {
                        socket.close();
                    }
                }
                // It depends on who ends first.
                matches!(socket.state(), State::TimeWait | State::Closed) && !socket.can_recv()
            });
            assert!(heard == *data, "the phone got {} octets", heard.len());
            let heard = reader.join().unwrap();
            assert!(heard == *data, "the host got {} octets", heard.len());
        });
    }

    #[test]
    fn both_get_what_the_other_one_says() {
        with_phone(|phone, listener| {
            talk(phone, listener, 5_000_000);
            assert_eq!(phone.longest, LONGEST_FOR_PHONE);
        });
    }

    #[test]
    fn lost_packets_come_again() {
        with_phone(|phone, listener| {
            phone.loses = Some(29);
            talk(phone, listener, 100_000);
        });
    }

    #[test]
    fn lost_packets_cost_little_time() {
        with_phone(|phone, listener| {
            let mut host = connected(phone, listener);
            phone.loses = Some(29);
            let data = octets(1_000_000);
            let started = std::time::Instant::now();
            thread::scope(|scope| {
                scope.spawn(|| host.write_all(&data).unwrap());
                assert!(phone.hear(data.len()) == data);
            });
            // It takes a quarter of a second, or twenty if each loss costs one.
            let took = started.elapsed();
            assert!(took < Duration::from_secs(5), "{took:?}");
        });
    }

    #[test]
    fn a_phone_hears_that_nobody_listens() {
        with_phone(|phone, listener| {
            let host = connected(phone, listener);
            phone.socket = phone.stack.sockets.add(new_socket());
            // It keeps the port, so that no other test listens there.
            let silent = Kind::Tcp.socket().unwrap();
            let any_port = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
            rustix::net::bind(&silent, &any_port).unwrap();
            let nobody = rustix::net::getsockname(&silent).unwrap();
            let nobody = SocketAddrV4::try_from(nobody).unwrap();
            // The kernel refuses the last one by itself.
            let no_host = SocketAddrV4::new(Ipv4Addr::new(127, 255, 255, 255), 80);
            for to in std::iter::repeat_n(nobody, 64).chain([no_host]) {
                phone.connect(4001, to);
                phone.until(|socket| {
                    assert_ne!(socket.state(), State::Established);
                    socket.state() == State::Closed
                });
            }
            // It can try again from the same port, and none of them took the place of the first.
            phone.connect(4001, address(listener));
            phone.until_state(State::Established);
            host.set_nonblocking(true).unwrap();
            assert!(!is_broken_off(&host));
        });
    }

    /// A connection on which nothing was said yet, its host, and the numbers of the next packet of
    /// the phone.
    fn established(listener: &TcpListener) -> (Connection, TcpStream, [u32; 2]) {
        let first = segment(address(listener), [7, 0], 0b10, 1000, &[], &[]);
        let known = Segment::decode(&first).unwrap();
        let mut connection = Connection::begin(&known, first, Duration::ZERO).unwrap();
        let host = listener.accept().unwrap().0;
        let mut numbers = [0; 2];
        connection.work(Duration::ZERO, |packet| {
            numbers = numbers_after(&packet).unwrap();
        });
        let answer = segment(address(listener), numbers, 0b1_0000, 1000, &[], &[]);
        connection.receive(answer);
        connection.work(Duration::ZERO, |_| {});
        assert_eq!(connection.state(), State::Established);
        (connection, host, numbers)
    }

    /// Lets it work until the news of the host have come through the kernel.
    fn work_until(
        connection: &mut Connection,
        now: Duration,
        is_done: impl Fn(&Connection) -> bool,
    ) {
        let started = std::time::Instant::now();
        while !is_done(connection) {
            assert!(started.elapsed() < LONG, "{}", connection.state());
            connection.socket_changed();
            connection.work(now, |_| {});
        }
    }

    /// Lets time pass until nothing more would happen, or until this time.
    fn pass(connection: &mut Connection, mut now: Duration, end: Duration) -> Duration {
        while let Some(next) = connection.work(now, |_| {})
            && next < end
        {
            assert!(next > now);
            now = next;
        }
        now
    }

    #[test]
    fn a_connection_can_be_silent_but_not_wait_for_ever() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, mut host, numbers) = established(&listener);
        let hour = Duration::from_hours(1);
        pass(&mut connection, Duration::ZERO, hour);
        assert_eq!(connection.state(), State::Established);

        // Now something is there for the phone. It takes nothing for a while, and then vanishes.
        host.write_all(b"hello?").unwrap();
        work_until(&mut connection, hour, |it| it.waits_since.is_some());
        let mut now = hour;
        for _ in 0..3 {
            pass(&mut connection, now, now + SILENCE / 2);
            now += SILENCE / 2;
            let full = segment(address(&listener), numbers, 0b1_0000, 0, &[], &[]);
            connection.receive(full);
        }
        let end = pass(&mut connection, now, 2 * hour);
        assert!(connection.is_over());
        assert_eq!(end, now + SILENCE);
        drop(connection);
        assert!(is_broken_off(&host));
    }

    /// When packets with data go to the phone, as long as it says nothing more.
    fn times_of_data(connection: &mut Connection, mut now: Duration, end: Duration) -> Vec<u128> {
        let mut times = Vec::new();
        while now < end {
            let next = connection.work(now, |packet| {
                if packet.len() > 40 {
                    times.push(now.as_millis());
                }
            });
            now = next.unwrap();
        }
        times
    }

    #[test]
    fn a_packet_without_an_answer_comes_again_soon() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, mut host, numbers) = established(&listener);
        let (to, second) = (address(&listener), Duration::from_secs(1));
        host.write_all(b"hello?").unwrap();
        work_until(&mut connection, second, |it| it.waits_since.is_some());
        // A phone can take 200 ms to confirm one packet. The next pause is twice as long.
        let times = times_of_data(&mut connection, second, 2 * second);
        assert_eq!(times, [1210, 1630]);

        // It arrives after 700 ms, but that says nothing about the way, because it was sent again.
        let confirmed = numbers[1].wrapping_add(6);
        let answer = segment(to, [numbers[0], confirmed], ACK, 1000, &[], &[]);
        connection.receive(answer);
        connection.work(2 * second, |_| {});
        host.write_all(&octets(3000)).unwrap();
        let now = 3 * second;
        work_until(&mut connection, now, |it| it.waits_since.is_some());
        // The phone has no room for the last ones, but more than one packet is on the way.
        let more = segment(to, [numbers[0], confirmed], ACK, 3000, &[], &[]);
        connection.receive(more);
        connection.work(now, |_| {});
        let mut times = times_of_data(&mut connection, now, now + second / 20);
        times.dedup(); // It sends more than the first one again.
        assert_eq!(times, [3010, 3030]);
    }

    /// When a packet that the phone does not confirm comes again, although the phone says
    /// something each 50 ms.
    fn comes_again(window: u16, data: &[u8]) -> Option<u128> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, mut host, [mut next, confirmed]) = established(&listener);
        host.write_all(b"hello?").unwrap();
        work_until(&mut connection, Duration::ZERO, |it| {
            it.waits_since.is_some()
        });
        for round in 0..19 {
            let numbers = [next, confirmed];
            let packet = segment(address(&listener), numbers, ACK, window, &[], data);
            connection.receive(packet);
            next += u32::try_from(data.len()).unwrap();
            let now = Duration::from_millis(50 * round);
            let end = now + Duration::from_millis(50);
            if let Some(time) = times_of_data(&mut connection, now, end).first() {
                return Some(*time);
            }
        }
        None
    }

    #[test]
    fn what_the_phone_says_does_not_hide_a_loss() {
        assert_eq!(comes_again(1000, b"data"), Some(210));
        // It has no room, and says so.
        assert_eq!(comes_again(0, b"data"), None);
    }

    #[test]
    fn damaged_and_late_answers_confirm_nothing() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, mut host, [next, confirmed]) = established(&listener);
        let second = Duration::from_secs(1);
        let answer = |length| {
            let numbers = [next, confirmed.wrapping_add(length)];
            segment(address(&listener), numbers, ACK, 1000, &[], &[])
        };
        host.write_all(b"hello?").unwrap();
        work_until(&mut connection, second, |it| it.waits_since.is_some());
        for part in [10, 36] {
            // The checksum of IP, and that of TCP.
            let mut damaged = answer(3);
            damaged[part] ^= 1;
            connection.receive(damaged);
        }
        times_of_data(&mut connection, second, 2 * second);
        assert_eq!(connection.phone().send_queue(), 6);

        connection.receive(answer(6));
        connection.work(2 * second, |_| {});
        host.write_all(b"hello?").unwrap();
        work_until(&mut connection, 2 * second, |it| it.waits_since.is_some());
        connection.receive(answer(0));
        // The phone also cannot know what was not sent, or have said less than before.
        connection.receive(answer(500));
        let numbers = [next - 5, confirmed.wrapping_add(6)];
        let copy = segment(address(&listener), numbers, ACK, 1000, &[], &[]);
        connection.receive(copy);
        let times = times_of_data(&mut connection, 2 * second, 3 * second);
        assert_eq!(times[0], 2210);
    }

    #[test]
    fn an_end_without_an_answer_comes_again() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, host, _) = established(&listener);
        host.shutdown(Shutdown::Write).unwrap();
        work_until(&mut connection, Duration::ZERO, |it| {
            it.waits_since.is_some()
        });
        let mut now = Duration::ZERO;
        let mut ends = 0;
        while now < Duration::from_secs(10) {
            let next = connection.work(now, |packet| {
                ends += u32::from(flags(&packet).unwrap() & FIN);
            });
            now = next.unwrap();
        }
        assert_eq!(ends, 3); // After 1, 3 and 7 seconds.
    }

    #[test]
    fn a_phone_can_forget_a_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, mut host, [next, confirmed]) = established(&listener);
        let first = segment(address(&listener), [next + 500, 0], SYN, 1000, &[], &[]);
        connection.receive(first);
        let mut answers = Vec::new();
        let second = Duration::from_secs(1);
        connection.work(second, |packet| answers.push(packet));
        // The answer is about the old connection, which goes on until the phone breaks it off.
        assert_eq!(answers.len(), 1);
        assert_eq!(numbers_after(&answers[0]), Some([next, confirmed]));
        host.write_all(b"hello?").unwrap();
        work_until(&mut connection, second, |it| it.waits_since.is_some());
        let reset = segment(address(&listener), [next, 0], RST, 0, &[], &[]);
        connection.receive(reset);
        assert!(connection.has_ended(second));
        drop(connection);
        assert!(is_broken_off(&host));

        with_phone(|phone, listener| {
            let host = connected(phone, listener);
            phone.stack.sockets.remove(phone.socket);
            phone.socket = phone.stack.sockets.add(new_socket());
            connected(phone, listener);
            assert!(is_broken_off(&host));
        });
    }

    #[test]
    fn a_phone_has_to_answer_the_beginning_and_the_end() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let first = segment(address(&listener), [7, 0], 0b10, 1000, &[], &[]);
        let known = Segment::decode(&first).unwrap();
        let unanswered = Connection::begin(&known, first, Duration::ZERO).unwrap();
        listener.accept().unwrap();
        let (mut ended, host, _) = established(&listener);
        host.shutdown(Shutdown::Write).unwrap();
        work_until(&mut ended, Duration::ZERO, |it| it.host_ended);
        for mut connection in [unanswered, ended] {
            let end = pass(&mut connection, Duration::ZERO, 2 * SILENCE);
            assert!(connection.is_over());
            assert_eq!(end, SILENCE);
        }
    }

    #[test]
    fn a_phone_can_give_up_before_it_is_connected() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let to = address(&listener);
        let first = segment(to, [7, 0], 0b10, 1000, &[], &[]);
        let known = Segment::decode(&first).unwrap();
        for has_heard in [false, true] {
            let mut connection = Connection::begin(&known, first.clone(), Duration::ZERO).unwrap();
            if has_heard {
                connection.work(Duration::ZERO, |_| {});
            }
            assert!(!connection.is_over());
            connection.receive(segment(to, [8, 0], 0b100, 0, &[], &[]));
            connection.work(Duration::ZERO, |_| {});
            assert!(connection.is_over());
        }
    }

    /// A phone that says more than its host reads.
    struct Upload {
        connection: Connection,
        host: TcpStream,
        address: SocketAddrV4,
        numbers: [u32; 2],
        said: Vec<u8>,
    }

    impl Upload {
        /// Much waits in the core at the end, because the kernel had no room for it.
        fn new() -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let (connection, host, numbers) = established(&listener);
            // Otherwise the kernel makes more room when it likes.
            set_socket_send_buffer_size(connection.socket(), 100_000).unwrap();
            set_socket_recv_buffer_size(&host, 50_000).unwrap();
            let mut upload = Self {
                connection,
                host,
                address: address(&listener),
                numbers,
                said: Vec::new(),
            };
            while upload.connection.phone().recv_queue() < ROOM / 2 {
                upload.connection.socket_changed();
                upload.say(ACK, &octets(1000));
            }
            // The kernel may make room later, but the connection hears of it only when a test says so.
            assert!(!upload.connection.kernel.can_write);
            upload
        }

        fn say(&mut self, flags: u8, data: &[u8]) {
            let packet = segment(self.address, self.numbers, flags, 1000, &[], data);
            self.connection.receive(packet);
            self.numbers[0] += u32::try_from(data.len()).unwrap() + u32::from(flags & FIN);
            self.connection.work(Duration::ZERO, |packet| {
                // Not each packet gets an answer.
                if let Some(numbers) = numbers_after(&packet) {
                    self.numbers[1] = numbers[1];
                }
            });
            self.said.extend(data);
        }

        /// The host says nothing more, and the phone knows it.
        fn end_host(&mut self) {
            self.host.shutdown(Shutdown::Write).unwrap();
            let started = std::time::Instant::now();
            while !self.connection.host_ended {
                assert!(started.elapsed() < LONG);
                self.connection.kernel.can_read = true;
                self.say(ACK, &[]);
            }
        }

        /// Everything arrives at the host once it reads.
        fn arrives(mut self) {
            assert!(!self.connection.is_over());
            assert!(!self.connection.has_ended(Duration::ZERO));
            let mut heard = Vec::new();
            self.host.set_nonblocking(true).unwrap();
            while !self.connection.is_over() {
                let read = self.host.read_to_end(&mut heard);
                assert_eq!(read.unwrap_err().kind(), ErrorKind::WouldBlock);
                self.connection.socket_changed();
                self.connection.work(Duration::from_mins(1), |_| {});
            }
            drop(self.connection);
            self.host.set_nonblocking(false).unwrap();
            self.host.read_to_end(&mut heard).unwrap();
            assert!(heard == self.said, "{} of {}", heard.len(), self.said.len());
        }
    }

    /// The host is slow to read, and the phone is gone long before.
    #[test]
    fn what_the_phone_said_last_arrives() {
        let mut upload = Upload::new();
        upload.say(ACK | FIN, &[]);
        upload.end_host();
        upload.say(ACK, &[]);
        assert_eq!(upload.connection.state(), State::Closed);
        upload.arrives();

        for resets in [false, true] {
            let mut upload = Upload::new();
            upload.end_host();
            upload.say(ACK | FIN, &[]);
            assert_eq!(upload.connection.state(), State::TimeWait);
            if resets {
                // Both have ended, so there is nothing to break off.
                upload.say(ACK | RST, &[]);
            }
            pass(
                &mut upload.connection,
                Duration::ZERO,
                Duration::from_mins(1),
            );
            assert_eq!(upload.connection.state(), State::Closed);
            upload.arrives();
        }
    }

    #[test]
    fn a_phone_can_break_off_after_its_last_word() {
        let mut upload = Upload::new();
        upload.say(ACK | FIN, &[]);
        // One with a wrong number changes nothing.
        let numbers = [upload.numbers[0].wrapping_sub(1 << 30), upload.numbers[1]];
        let wrong = segment(upload.address, numbers, ACK | RST, 1000, &[], &[]);
        upload.connection.receive(wrong);
        upload.say(ACK, &[]);
        assert!(upload.connection.rest.is_some());
        upload.say(ACK | RST, &[]);
        assert!(upload.connection.is_over());
        drop(upload.connection);
        let error = upload.host.read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionReset);

        // Also if it did not hear yet that the host has ended.
        let mut upload = Upload::new();
        upload.say(ACK | FIN, &[]);
        upload.host.shutdown(Shutdown::Write).unwrap();
        let started = std::time::Instant::now();
        while !upload.connection.host_ended {
            assert!(started.elapsed() < LONG);
            upload.connection.kernel.can_read = true;
            upload.connection.work(Duration::ZERO, |_| {});
        }
        assert_eq!(upload.connection.state(), State::LastAck);
        upload.say(ACK | RST, &[]);
        assert!(upload.connection.is_over());
    }

    /// A connection whose phone does not read, so nothing more of the host is read either.
    fn full(listener: &TcpListener) -> (Connection, TcpStream) {
        let (mut connection, mut host, numbers) = established(listener);
        connection.receive(segment(address(listener), numbers, ACK, 0, &[], &[]));
        host.set_nonblocking(true).unwrap();
        while connection.phone().send_queue() < ROOM {
            // It is full at times.
            host.write_all(&[1; 1000]).unwrap_or(());
            connection.socket_changed();
            connection.work(Duration::ZERO, |_| {});
        }
        assert!(!connection.is_over());
        (connection, host)
    }

    #[test]
    fn a_phone_that_does_not_read_hears_that_the_host_broke_off() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, host) = full(&listener);
        rustix::net::sockopt::set_socket_linger(&host, Some(Duration::ZERO)).unwrap();
        drop(host);
        work_until(&mut connection, Duration::ZERO, Connection::is_over);
    }

    /// `scripts/check-sctp.sh` runs it in a virtual machine.
    #[test]
    #[ignore = "needs the rights of root"]
    fn an_error_that_may_pass_does_not_break_off() {
        use rustix::net::{
            AddressFamily, RecvFlags, SendFlags, SocketType, ipproto, recv, sendto, socket,
        };

        let raw = |protocol| socket(AddressFamily::INET, SocketType::RAW, Some(protocol)).unwrap();
        let (all_tcp, icmp) = (raw(ipproto::TCP), raw(ipproto::ICMP));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut connection, _host) = full(&listener);

        // The packet with which the kernel began the connection. The next one has the next number.
        let to = address(&listener).port().to_be_bytes();
        let mut packet = [0; 100];
        while packet[22..24] != to || packet[33] != SYN {
            recv(&all_tcp, &mut packet, RecvFlags::empty()).unwrap();
        }
        packet[27] = packet[27].wrapping_add(1);
        packet[26] += u8::from(packet[27] == 0);
        // The host cannot be reached (IETF RFC 792), with the beginning of a packet to it.
        let mut error = [&[3, 1, 0, 0, 0, 0, 0, 0], &packet[..28]].concat();
        let sum = checksum(&error).to_be_bytes();
        error[2..4].copy_from_slice(&sum);
        let host = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
        for _ in 0..20 {
            sendto(&icmp, &error, SendFlags::empty(), &host).unwrap();
            thread::sleep(Duration::from_millis(5));
            connection.socket_changed();
            connection.work(Duration::ZERO, |_| {});
            assert_eq!(connection.state(), State::Established);
        }
        let told = connection.host.take_error().unwrap().unwrap();
        assert_eq!(told.kind(), ErrorKind::HostUnreachable);
    }

    #[test]
    fn each_side_can_end_first_and_still_listen() {
        with_phone(|phone, listener| {
            let mut host = connected(phone, listener);
            phone.say(b"question");
            phone.socket().close();
            phone.until_state(State::FinWait2);
            let mut heard = String::new();
            host.read_to_string(&mut heard).unwrap();
            assert_eq!(heard, "question");
            host.write_all(b"answer").unwrap();
            assert_eq!(phone.hear(6), b"answer");
            drop(host);
            phone.until_state(State::TimeWait);

            phone.socket().abort();
            phone.until_state(State::Closed);
            let mut host = connected(phone, listener);
            host.shutdown(Shutdown::Write).unwrap();
            phone.until_state(State::CloseWait);
            phone.say(b"still here");
            phone.socket().close();
            phone.until_state(State::Closed);
            let mut heard = String::new();
            host.read_to_string(&mut heard).unwrap();
            assert_eq!(heard, "still here");
        });
    }

    #[test]
    fn breaking_off_reaches_the_other_side() {
        with_phone(|phone, listener| {
            let mut host = connected(phone, listener);
            phone.socket().abort();
            phone.until_state(State::Closed);
            let error = host.read(&mut [0; 1]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::ConnectionReset);

            let host = connected(phone, listener);
            let now = Some(Duration::ZERO);
            rustix::net::sockopt::set_socket_linger(&host, now).unwrap();
            drop(host);
            phone.until_state(State::Closed);

            // Also after the host has said everything.
            let host = connected(phone, listener);
            host.shutdown(Shutdown::Write).unwrap();
            phone.until_state(State::CloseWait);
            rustix::net::sockopt::set_socket_linger(&host, now).unwrap();
            drop(host);
            phone.until_state(State::Closed);
        });
    }

    /// If a side does not read, the other one has to stop, and goes on later.
    #[test]
    fn who_reads_slowly_makes_the_other_one_wait() {
        with_phone(|phone, listener| {
            let mut host = connected(phone, listener);
            host.set_nonblocking(true).unwrap();
            let data = octets(50_000_000);
            let (mut to_phone, mut to_host) = (0, 0);
            let mut quiet = 0;
            while quiet < 20 {
                let before = (to_phone, to_host);
                to_phone += (&host).write(&data[to_phone..]).unwrap_or(0);
                let mut rounds = 0;
                phone.until(|socket| {
                    to_host += socket.send_slice(&data[to_host..]).unwrap();
                    rounds += 1;
                    rounds > 4 // It got packets in between.
                });
                quiet = if before == (to_phone, to_host) {
                    quiet + 1
                } else {
                    0
                };
            }
            let through = ROOM + 1..data.len(); // More than what waits here, and not all.
            assert!(through.contains(&to_phone), "{to_phone}");
            assert!(through.contains(&to_host), "{to_host}");

            host.set_nonblocking(false).unwrap();
            let mut heard = vec![0; to_host];
            thread::scope(|scope| {
                let reader = scope.spawn(|| host.read_exact(&mut heard).unwrap());
                assert!(phone.hear(to_phone) == data[..to_phone]);
                phone.until(|_| reader.is_finished());
            });
            assert!(heard == data[..to_host]);
        });
    }

    #[test]
    fn a_port_can_be_used_again_soon() {
        with_phone(|phone, listener| {
            let host = connected(phone, listener);
            host.shutdown(Shutdown::Write).unwrap();
            phone.until_state(State::CloseWait);
            phone.socket().close();
            phone.until_state(State::Closed);
            let before = phone.packets;
            connected(phone, listener);
            // At most three for the new connection, and one of the old one.
            assert!(phone.packets - before <= 4);
        });
    }

    fn is_broken_off(mut host: &TcpStream) -> bool {
        host.set_read_timeout(Some(LONG)).unwrap();
        let result = host.read(&mut [0; 1]);
        result.is_err_and(|error| error.kind() == ErrorKind::ConnectionReset)
    }

    #[test]
    fn the_most_silent_connection_makes_room() {
        with_phone(|phone, listener| {
            let open = |phone: &mut Phone<'_>, port| {
                phone.socket = phone.stack.sockets.add(new_socket());
                phone.connect(port, address(listener));
                phone.until_state(State::Established);
                (phone.socket, listener.accept().unwrap().0)
            };
            let connections: Vec<_> = (0..64).map(|it| open(phone, 4000 + it)).collect();
            let [(first, talks), (_, silent), ..] = &connections[..] else {
                panic!("two connections");
            };
            phone.socket = *first;
            phone.say(b"still here");
            assert_eq!((&*talks).read(&mut [0; 100]).unwrap(), 10);
            open(phone, 5000);
            assert!(is_broken_off(silent));
            talks.set_nonblocking(true).unwrap();
            assert!(!is_broken_off(talks));
        });
    }

    #[test]
    fn a_new_owner_of_an_address_gets_no_connection_from_before() {
        with_phone(|phone, listener| {
            let host = connected(phone, listener);
            let other = "imsi-999700000000002".parse().unwrap();
            phone.sockets.opened(other, session(), ADDRESS);
            assert!(is_broken_off(&host));
            // It hears that there is no such connection.
            phone.say(b"hello?");
            phone.until_state(State::Closed);
        });
    }

    #[test]
    fn some_packets_do_not_begin_a_connection() {
        with_phone(|phone, listener| {
            phone.connect(4000, address(listener));
            phone.stack.poll(phone.started.elapsed());
            let packet = phone.stack.wire.sent.remove(0);
            let is_first = |packet: &[u8]| Segment::decode(packet).map(|it| it.is_first);
            assert_eq!(is_first(&packet), Some(true));
            let changed = |place: usize, octet| {
                let mut packet = packet.clone();
                packet[place] = octet;
                packet
            };
            // SYN with ACK, and with RST.
            assert_eq!(is_first(&changed(33, 0b1_0010)), Some(false));
            assert_eq!(is_first(&changed(33, 0b110)), Some(false));
            // Fragments, for everybody, and of another protocol.
            for (place, octet) in [(6, 0x20), (7, 1), (16, 224), (9, 17)] {
                assert_eq!(is_first(&changed(place, octet)), None);
            }
            assert_eq!(is_first(&packet[..30]), None);
            // One octet of the sequence number changed on the way.
            phone
                .sockets
                .send(&changed(24, !packet[24]), Duration::ZERO)
                .unwrap();
            assert_eq!(phone.inbox.take(Duration::from_millis(100)).n6.len(), 0);
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_err());
        });
    }

    /// Whatever a phone sends in its connections, the program goes on.
    #[test]
    fn random_segments_do_no_harm() {
        const ROUNDS: u64 = 100;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let host = address(&listener);
        let mut random = ChaCha8Rng::seed_from_u64(1);
        let (mut said, mut heard) = (0, 0);
        for _ in 0..ROUNDS {
            let mut now = Duration::ZERO;
            let first = segment(host, [7, 0], 0b10, 1000, &[2, 4, 5, 0], &[]);
            let known = Segment::decode(&first).unwrap();
            let mut connection = Connection::begin(&known, first, now).unwrap();
            let mut peer = listener.accept().unwrap().0;
            peer.set_nonblocking(true).unwrap();
            // What the host expects of the phone.
            let mut expected = [0; 2];
            connection.work(now, |packet| expected = numbers_after(&packet).unwrap());
            for _ in 0..100 {
                let number = random.next_u32();
                let mut pick = |usual: u32| match random.next_u32() % 8 {
                    0 => usual
                        .wrapping_add(random.next_u32() % 4000)
                        .wrapping_sub(2000),
                    1 => random.next_u32(),
                    _ => usual,
                };
                let numbers = expected.map(&mut pick);
                let flags = match number % 32 {
                    0 => number.to_be_bytes()[0],
                    1 => 0b1_0001,
                    _ => 0b1_0000,
                };
                let mut options = [0; 12];
                random.fill_bytes(&mut options);
                let options = &options[..usize::from(number.to_be_bytes()[1] % 4) * 4];
                let data = vec![1; usize::from(number.to_be_bytes()[2]) * 5];
                let window = u16::from_be_bytes([number.to_be_bytes()[3], 0]);
                let packet = segment(host, numbers, flags, window, options, &data);
                connection.receive(packet);
                connection.socket_changed();
                said += peer.write(&data).unwrap_or(0);
                heard += peer.read(&mut [0; 2000]).unwrap_or(0);
                let work = connection.work(now, |packet| {
                    expected = numbers_after(&packet).unwrap_or(expected);
                });
                now = work
                    .filter(|_| number % 3 == 0)
                    .unwrap_or(now + Duration::from_millis(1));
                if connection.is_over() {
                    break;
                }
            }
        }
        assert!(said > 100_000 && heard > 100_000, "{said} {heard}");
    }

    /// The numbers of sequence and acknowledgment for the next packet of the phone, after this one
    /// of the host. `None` if it breaks off.
    fn numbers_after(packet: &[u8]) -> Option<[u32; 2]> {
        let tcp = TcpPacket::new_checked(&packet[20..]).unwrap();
        let numbers = [tcp.ack_number(), tcp.seq_number() + tcp.segment_len()];
        let numbers = numbers.map(|number| u32::from_be_bytes(number.0.to_be_bytes()));
        (!tcp.rst()).then_some(numbers)
    }

    /// A packet of a phone with these numbers of sequence and acknowledgment, and valid checksums.
    fn segment(
        host: SocketAddrV4,
        numbers: [u32; 2],
        flags: u8,
        window: u16,
        options: &[u8],
        data: &[u8],
    ) -> Vec<u8> {
        let mut tcp = [4000_u16, host.port()].map(u16::to_be_bytes).concat();
        tcp.extend(numbers.map(u32::to_be_bytes).concat());
        let words = u8::try_from(5 + options.len() / 4).unwrap();
        tcp.extend([words << 4, flags]);
        tcp.extend(window.to_be_bytes());
        tcp.extend([0; 4]);
        tcp.extend(options);
        tcp.extend(data);
        let (from, to) = (ADDRESS.into(), IpAddress::from(*host.ip()));
        TcpPacket::new_unchecked(&mut tcp).fill_checksum(&from, &to);
        let length = u16::try_from(20 + tcp.len()).unwrap().to_be_bytes();
        let mut ip = vec![0x45, 0, length[0], length[1], 0, 0, 0, 0, 64, TCP, 0, 0];
        ip.extend(ADDRESS.octets());
        ip.extend(host.ip().octets());
        let sum = checksum(&ip).to_be_bytes();
        ip[10..12].copy_from_slice(&sum);
        ip.extend(tcp);
        ip
    }
}
