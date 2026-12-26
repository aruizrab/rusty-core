//! N6: carries pings and UDP of phones to real networks, through ordinary sockets (ADR 16).
//!
//! Each conversation of a phone has a socket of its own, which only ever hears of the host that
//! the phone wrote to.

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use rustix::event::{Timespec, epoll};
use rustix::net::{AddressFamily, SocketFlags, SocketType, ipproto, socket_with};
use rusty_core_codec::icmp::{Echo, EchoKind};
use rusty_core_codec::udp::Datagram;
use rusty_core_scenario::Block;

use super::inbox::Inbox;

mod closed;

use closed::Doorkeeper;

/// How many conversations there can be. A program can often have only 1024 files and sockets.
const MOST: usize = 512;
/// The same for each phone, so that one cannot use up all.
const MOST_OF_PHONE: usize = 64;
/// How long a conversation stays when the phone says nothing. It has to be at least two minutes
/// (IETF RFC 4787 §4.3), and for pings one (IETF RFC 5508 §3.2).
const SILENCE: Duration = Duration::from_mins(5);
const SILENCE_OF_PING: Duration = Duration::from_mins(1);
/// How often to look for conversations that are over.
const TIDY_EVERY: Duration = Duration::from_secs(1);
/// How long reading waits before it looks whether the core has ended.
const PATIENCE: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 100_000_000,
};
const ECHO_HEADER: usize = 8;

/// The way from phones to real networks.
pub(super) struct Gateway {
    doorkeeper: Doorkeeper,
    /// Reports which sockets have something to read, by the number of the conversation.
    poll: rustix::fd::OwnedFd,
    conversations: Mutex<Conversations>,
}

#[derive(Default)]
struct Conversations {
    numbers: BTreeMap<Parties, u64>,
    by_number: BTreeMap<u64, Conversation>,
    /// Never one that was there before, so that nothing late gets into another conversation.
    next: u64,
}

struct Conversation {
    parties: Parties,
    socket: Arc<UdpSocket>,
    /// When the phone last said something.
    heard: Duration,
}

/// Who talks to whom. For pings, the port of the phone is their identifier, and that of the host
/// is 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Parties {
    kind: Kind,
    phone: SocketAddrV4,
    host: SocketAddrV4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Ping,
    Udp,
}

/// Why a packet of a phone goes nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// Phones do not reach the address.
    Closed(Ipv4Addr),
    /// It is neither a ping nor UDP, or not a whole packet.
    Unsupported,
}

impl Gateway {
    /// `allow` is what phones reach besides public addresses.
    pub(super) fn open(allow: Vec<Block>) -> io::Result<Self> {
        Ok(Self {
            doorkeeper: Doorkeeper { allow },
            poll: epoll::create(epoll::CreateFlags::CLOEXEC)?,
            conversations: Mutex::default(),
        })
    }

    /// Whether the kernel lets this program send pings.
    pub(super) fn can_ping() -> bool {
        Kind::Ping.socket().is_ok()
    }

    /// Sends a packet of a phone. The network may lose any packet, so nobody hears of errors.
    pub(super) fn send(&self, packet: &[u8], now: Duration) -> Result<(), Refusal> {
        let ping = Echo::decode(packet).filter(|ping| ping.kind == EchoKind::Request);
        let (parties, data) = if let Some(ping) = ping {
            let parties = Parties {
                kind: Kind::Ping,
                phone: SocketAddrV4::new(ping.source, ping.identifier),
                host: SocketAddrV4::new(ping.destination, 0),
            };
            // The kernel fills in its own identifier, and the checksum.
            let words = packet.first().map_or(0, |octet| octet & 0x0F);
            (parties, packet.get(4 * usize::from(words)..))
        } else if let Some(datagram) = Datagram::decode(packet) {
            let parties = Parties {
                kind: Kind::Udp,
                phone: datagram.source,
                host: datagram.destination,
            };
            (parties, Some(datagram.data))
        } else {
            return Err(Refusal::Unsupported);
        };
        let host = *parties.host.ip();
        // Also for old conversations, because this machine may have the address by now.
        if !self.doorkeeper.opens(host) {
            return Err(Refusal::Closed(host));
        }
        if let Some(data) = data
            && let Ok(socket) = self.socket(parties, now)
        {
            drop(socket.send(data));
        }
        Ok(())
    }

    /// The socket of a conversation, which may begin only now.
    fn socket(&self, parties: Parties, now: Duration) -> io::Result<Arc<UdpSocket>> {
        let mut conversations = self.lock();
        if let Some(number) = conversations.numbers.get(&parties).copied()
            && let Some(known) = conversations.by_number.get_mut(&number)
        {
            known.heard = now;
            return Ok(Arc::clone(&known.socket));
        }
        conversations.make_room(*parties.phone.ip());
        let socket = parties.kind.socket()?;
        // From now on it only hears of this host.
        socket.connect(parties.host)?;
        let number = conversations.next;
        conversations.next += 1;
        let events = epoll::EventFlags::IN;
        epoll::add(
            &self.poll,
            &socket,
            epoll::EventData::new_u64(number),
            events,
        )?;
        let socket = Arc::new(socket);
        let conversation = Conversation {
            parties,
            socket: Arc::clone(&socket),
            heard: now,
        };
        conversations.numbers.insert(parties, number);
        conversations.by_number.insert(number, conversation);
        Ok(socket)
    }

    /// Ends the conversations in which the phone has been silent for too long.
    fn end_silent(&self, now: Duration) {
        let mut conversations = self.lock();
        let is_over = |it: &Conversation| now.saturating_sub(it.heard) > it.parties.kind.patience();
        let all = conversations.by_number.iter();
        let over: Vec<_> = all
            .filter(|(_, it)| is_over(it))
            .map(|(id, _)| *id)
            .collect();
        for number in over {
            conversations.end(number);
        }
    }

    /// Reads what hosts answer into `inbox` until the core ends, and ends silent conversations.
    /// `clock` tells the same time as in [`Gateway::send`].
    pub(super) fn read(&self, inbox: &Inbox, clock: impl Fn() -> Duration) {
        let mut tidied = clock();
        let mut buffer = vec![0; usize::from(u16::MAX)];
        let mut ready = Vec::with_capacity(64);
        while inbox.is_open() {
            let now = clock();
            if now.saturating_sub(tidied) >= TIDY_EVERY {
                self.end_silent(now);
                tidied = now;
            }
            ready.clear();
            let waited = epoll::wait(
                &self.poll,
                rustix::buffer::spare_capacity(&mut ready),
                Some(&PATIENCE),
            );
            if waited.is_err() {
                thread::sleep(Duration::from_millis(100)); // It may be over soon.
            }
            for event in &ready {
                let conversations = self.lock();
                let Some(conversation) = conversations.by_number.get(&event.data.u64()) else {
                    continue; // It has just ended.
                };
                let (parties, socket) = (conversation.parties, Arc::clone(&conversation.socket));
                drop(conversations);
                // An error is about an earlier packet, such as that nobody listens there.
                if let Ok(length) = socket.recv(&mut buffer)
                    && let Some(packet) = parties.answer(&buffer[..length])
                {
                    inbox.add_n6(packet);
                }
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Conversations> {
        let conversations = self.conversations.lock();
        conversations.unwrap_or_else(PoisonError::into_inner)
    }
}

impl Conversations {
    /// Ends old conversations if there is no room for one more of this phone: those in which
    /// the phone has been silent for longest.
    fn make_room(&mut self, phone: Ipv4Addr) {
        let is_of_phone = |it: &Conversation| *it.parties.phone.ip() == phone;
        let all = self.by_number.values();
        if all.filter(|it| is_of_phone(it)).count() >= MOST_OF_PHONE {
            self.end_oldest(is_of_phone);
        }
        if self.by_number.len() >= MOST {
            self.end_oldest(|_| true);
        }
    }

    fn end_oldest(&mut self, counts: impl Fn(&Conversation) -> bool) {
        let all = self.by_number.iter().filter(|(_, it)| counts(it));
        let oldest = all
            .min_by_key(|(_, it)| it.heard)
            .map(|(number, _)| *number);
        if let Some(number) = oldest {
            self.end(number);
        }
    }

    /// The socket closes once nobody uses it any more, and then nothing arrives.
    fn end(&mut self, number: u64) {
        if let Some(ended) = self.by_number.remove(&number) {
            self.numbers.remove(&ended.parties);
        }
    }
}

impl Kind {
    /// Reading and sending never wait.
    fn socket(self) -> io::Result<UdpSocket> {
        let protocol = match self {
            // Linux lets normal users do this if their group is in
            // net.ipv4.ping_group_range.
            Self::Ping => ipproto::ICMP,
            Self::Udp => ipproto::UDP,
        };
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let socket = socket_with(
            AddressFamily::INET,
            SocketType::DGRAM,
            flags,
            Some(protocol),
        )?;
        Ok(socket.into())
    }

    const fn patience(self) -> Duration {
        match self {
            Self::Ping => SILENCE_OF_PING,
            Self::Udp => SILENCE,
        }
    }
}

impl Parties {
    /// The packet for the phone with what its host answered.
    fn answer(&self, received: &[u8]) -> Option<Vec<u8>> {
        match self.kind {
            Kind::Udp => {
                let datagram = Datagram {
                    source: self.host,
                    destination: self.phone,
                    data: received,
                };
                datagram.encode()
            }
            Kind::Ping => {
                let ([0, 0, _, _, _, _, s1, s2], data) =
                    received.split_first_chunk::<ECHO_HEADER>()?
                else {
                    return None;
                };
                let echo = Echo {
                    kind: EchoKind::Reply,
                    source: *self.host.ip(),
                    destination: *self.phone.ip(),
                    identifier: self.phone.port(),
                    sequence: u16::from_be_bytes([*s1, *s2]),
                    data,
                };
                echo.encode()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    const PHONE: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 4000);
    const OTHER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 2), 4000);
    const PATIENCE: Duration = Duration::from_secs(5);

    /// A gateway that opens this machine, and hosts there.
    fn gateway<const N: usize>() -> (Gateway, [UdpSocket; N]) {
        let gateway = Gateway::open(vec![Block::one(Ipv4Addr::LOCALHOST)]).unwrap();
        let hosts = [(); N].map(|()| {
            let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            host.set_read_timeout(Some(PATIENCE)).unwrap();
            host
        });
        (gateway, hosts)
    }

    fn address(socket: &UdpSocket) -> SocketAddrV4 {
        let port = socket.local_addr().unwrap().port();
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
    }

    fn packet(phone: SocketAddrV4, host: SocketAddrV4, data: &[u8]) -> Vec<u8> {
        let datagram = Datagram {
            source: phone,
            destination: host,
            data,
        };
        datagram.encode().unwrap()
    }

    /// Sends a packet from the phone, and says where the host sees it come from.
    fn say(
        gateway: &Gateway,
        phone: SocketAddrV4,
        host: &UdpSocket,
        now: Duration,
    ) -> std::net::SocketAddr {
        let packet = packet(phone, address(host), b"question");
        assert_eq!(gateway.send(&packet, now), Ok(()));
        let mut buffer = [0; 100];
        let (length, from) = host.recv_from(&mut buffer).unwrap();
        assert_eq!(buffer[..length], *b"question");
        from
    }

    #[test]
    fn each_phone_gets_the_answers_to_its_own_questions() {
        let (gateway, [host, stranger]) = gateway();
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| gateway.read(&inbox, || Duration::ZERO));
            let first = say(&gateway, PHONE, &host, Duration::ZERO);
            let second = say(&gateway, OTHER, &host, Duration::ZERO);
            assert_ne!(first, second);
            // The same conversation keeps its port.
            assert_eq!(say(&gateway, PHONE, &host, Duration::ZERO), first);

            // Someone else who finds that port gets nothing through it.
            stranger.send_to(b"attack", first).unwrap();
            for (to, phone, answer) in [(second, OTHER, b"two"), (first, PHONE, b"one")] {
                host.send_to(answer, to).unwrap();
                let content = inbox.take(PATIENCE);
                assert_eq!(content.n6, [packet(address(&host), phone, answer)]);
            }
            inbox.end();
        });
    }

    #[test]
    fn a_host_that_refuses_does_not_end_the_conversation() {
        let (gateway, [host, gone]) = gateway();
        let nobody = address(&gone);
        drop(gone);
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| gateway.read(&inbox, || Duration::ZERO));
            for _ in 0..3 {
                assert_eq!(
                    gateway.send(&packet(PHONE, nobody, b""), Duration::ZERO),
                    Ok(())
                );
            }
            let from = say(&gateway, PHONE, &host, Duration::ZERO);
            host.send_to(b"yes", from).unwrap();
            assert_eq!(inbox.take(PATIENCE).n6.len(), 1);
            inbox.end();
        });
    }

    #[test]
    fn some_packets_do_not_leave() {
        let (gateway, [host]) = gateway();
        let closed = Ipv4Addr::new(169, 254, 169, 254);
        let ping = Echo {
            kind: EchoKind::Request,
            source: *PHONE.ip(),
            destination: closed,
            identifier: 1,
            sequence: 1,
            data: b"",
        };
        for packet in [
            packet(PHONE, SocketAddrV4::new(closed, 80), b"secrets"),
            ping.encode().unwrap(),
        ] {
            let refusal = Err(Refusal::Closed(closed));
            assert_eq!(gateway.send(&packet, Duration::ZERO), refusal);
        }
        let mut tcp = packet(PHONE, address(&host), b"");
        tcp[9] = 6;
        let answer = ping.reply().encode().unwrap();
        for packet in [tcp, answer] {
            let refusal = Err(Refusal::Unsupported);
            assert_eq!(gateway.send(&packet, Duration::ZERO), refusal);
        }
        assert_eq!(gateway.lock().by_number.len(), 0);
    }

    fn count(gateway: &Gateway) -> usize {
        let conversations = gateway.lock();
        assert_eq!(conversations.numbers.len(), conversations.by_number.len());
        conversations.by_number.len()
    }

    #[test]
    fn a_phone_has_only_so_many_conversations() {
        let (gateway, [host]) = gateway();
        let begin = |phone: Ipv4Addr, port| {
            let second = Duration::from_secs(u64::from(port));
            say(&gateway, SocketAddrV4::new(phone, port), &host, second)
        };
        let most = u16::try_from(MOST_OF_PHONE).unwrap();
        begin(*OTHER.ip(), 0);
        let ports: Vec<_> = (1..=most).map(|port| begin(*PHONE.ip(), port)).collect();
        assert_eq!(count(&gateway), 1 + MOST_OF_PHONE);
        // The first one is not the oldest any more, so the second one has to go.
        let now = Duration::from_secs(1000);
        let again = |port, phone: SocketAddrV4| {
            let parties = Parties {
                kind: Kind::Udp,
                phone: SocketAddrV4::new(*phone.ip(), port),
                host: address(&host),
            };
            gateway.lock().numbers.contains_key(&parties)
        };
        let first = SocketAddrV4::new(*PHONE.ip(), 1);
        assert_eq!(say(&gateway, first, &host, now), ports[0]);
        begin(*PHONE.ip(), most + 1);
        assert_eq!(count(&gateway), 1 + MOST_OF_PHONE);
        assert!(again(0, OTHER) && again(1, PHONE) && again(3, PHONE));
        assert!(!again(2, PHONE));

        // Many phones share the rest.
        for phone in 0..u32::try_from(MOST).unwrap() {
            begin(
                Ipv4Addr::from_bits(PHONE.ip().to_bits() + 100 + phone),
                2000,
            );
        }
        assert_eq!(count(&gateway), MOST);
    }

    #[test]
    fn silent_conversations_end() {
        let (gateway, [host]) = gateway();
        let ping = Parties {
            kind: Kind::Ping,
            phone: PHONE,
            host: address(&host),
        };
        say(&gateway, PHONE, &host, Duration::ZERO);
        say(&gateway, OTHER, &host, Duration::from_secs(10));
        let socket = Arc::new(host.try_clone().unwrap());
        let mut conversations = gateway.lock();
        conversations.numbers.insert(ping, 99);
        let ping = Conversation {
            parties: ping,
            socket,
            heard: Duration::ZERO,
        };
        conversations.by_number.insert(99, ping);
        drop(conversations);
        for (seconds, left) in [(60, 3), (61, 2), (300, 2), (301, 1), (311, 0)] {
            gateway.end_silent(Duration::from_secs(seconds));
            assert_eq!(count(&gateway), left, "{seconds}");
        }
        // It can begin again. Whoever reads the answers ends it.
        say(&gateway, PHONE, &host, Duration::from_secs(400));
        assert_eq!(count(&gateway), 1);
        let inbox = Inbox::default();
        let seconds = AtomicU64::new(400);
        let clock = || Duration::from_secs(seconds.fetch_add(200, Ordering::Relaxed));
        thread::scope(|scope| {
            scope.spawn(|| gateway.read(&inbox, clock));
            let start = std::time::Instant::now();
            while count(&gateway) > 0 && start.elapsed() < PATIENCE {
                thread::sleep(Duration::from_millis(10));
            }
            inbox.end();
        });
        assert_eq!(count(&gateway), 0);
    }

    #[test]
    fn the_answer_to_a_ping_gets_the_identifier_of_the_phone() {
        let parties = Parties {
            kind: Kind::Ping,
            phone: PHONE,
            host: SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), 0),
        };
        // The kernel uses an identifier of its own.
        let answer = parties.answer(&[0, 0, 1, 2, 0x77, 0x77, 0, 9, b'a', b'b']);
        let expected = Echo {
            kind: EchoKind::Reply,
            source: *parties.host.ip(),
            destination: *PHONE.ip(),
            identifier: 4000,
            sequence: 9,
            data: b"ab",
        };
        assert_eq!(answer, expected.encode());
        // Something else, or too short.
        assert_eq!(parties.answer(&[3, 0, 1, 2, 0, 0, 0, 9]), None);
        assert_eq!(parties.answer(&[0; 7]), None);
    }
}
