//! N6: carries pings and UDP of phones to real networks, through ordinary sockets (ADR 16).
//!
//! Each conversation of a phone has a socket of its own, which only ever hears of the host that
//! the phone wrote to.

use std::collections::{BTreeMap, BTreeSet};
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
use rusty_core_types::{PduSessionId, Supi};

use super::inbox::Inbox;
use super::n3;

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
/// The longest packet for a phone. On N3 it goes into another one, with headers of IPv4, UDP and
/// GTP-U with the number of the flow (TS 29.281 §5.1, TS 38.415 §5.5.2.1).
const LONGEST: usize = 65_535 - 20 - 8 - 16;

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
    /// The address that each data session got last, and whose it is. A phone has another one in
    /// each session, and all count together.
    addresses: BTreeMap<(Supi, PduSessionId), Ipv4Addr>,
    owners: BTreeMap<Ipv4Addr, (Supi, PduSessionId)>,
    /// Never one that was there before, so that nothing late gets into another conversation.
    next: u64,
}

struct Conversation {
    owner: Supi,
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
    /// `allow` is what phones reach besides public addresses, and `gnbs` has the known gNBs.
    pub(super) fn open(allow: Vec<Block>, gnbs: BTreeSet<Ipv4Addr>) -> io::Result<Self> {
        Ok(Self {
            doorkeeper: Doorkeeper { allow, gnbs },
            poll: epoll::create(epoll::CreateFlags::CLOEXEC)?,
            conversations: Mutex::default(),
        })
    }

    /// Whether the kernel lets this program send pings.
    pub(super) fn can_ping() -> bool {
        Kind::Ping.socket().is_ok()
    }

    /// A phone has got this address. What still arrives for whoever had it before gets lost.
    pub(super) fn opened(&self, owner: Supi, session: PduSessionId, address: Ipv4Addr) {
        let mut conversations = self.lock();
        let owner = (owner, session);
        let before = conversations.addresses.insert(owner, address);
        // Another phone or session may have it by now.
        let before = before.filter(|old| conversations.owners.get(old) == Some(&owner));
        for old in before.into_iter().chain([address]) {
            conversations.owners.remove(&old);
            conversations.end_all(|it| *it.parties.phone.ip() == old);
        }
        conversations.owners.insert(address, owner);
    }

    /// Sends a packet of a phone. The network may lose any packet, so nobody hears of errors. A
    /// packet gets lost too if it comes from an address that no phone has.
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
        // Also for old conversations, because this machine may have the address by now. A gNB
        // could take a packet to the port of GTP-U (TS 29.281 §4.4.2.3) for one of the core, and
        // hand what is in it to another phone. Not every gNB is known, so the port is closed
        // everywhere.
        let is_tunnel = parties.kind == Kind::Udp && parties.host.port() == n3::PORT;
        if is_tunnel || !self.doorkeeper.opens(host) {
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
        let owner = conversations.owners.get(parties.phone.ip()).copied();
        let (owner, _) = owner.ok_or(io::ErrorKind::NotFound)?;
        conversations.make_room(owner);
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
            owner,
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
        let is_over = |it: &Conversation| now.saturating_sub(it.heard) > it.parties.kind.patience();
        self.lock().end_all(is_over);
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
                // An error is about an earlier packet, such as that nobody listens there. The
                // kernel hands over answers to pings whoever sent them.
                if let Ok((length, from)) = socket.recv_from(&mut buffer)
                    && from == parties.host.into()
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
    /// Ends an old conversation if there is no room for one more of this phone.
    ///
    /// If all phones together have too many, one of those with the most has to give one up. So
    /// those that use many cannot push out those that use few.
    fn make_room(&mut self, owner: Supi) {
        let mut counts = BTreeMap::<Supi, usize>::new();
        for conversation in self.by_number.values() {
            *counts.entry(conversation.owner).or_default() += 1;
        }
        if counts
            .get(&owner)
            .is_some_and(|&count| count >= MOST_OF_PHONE)
        {
            self.end_oldest(|it| it.owner == owner);
        } else if self.by_number.len() >= MOST {
            let most = counts.values().max();
            self.end_oldest(|it| counts.get(&it.owner) == most);
        }
    }

    /// Ends the one of these conversations in which the phone has been silent for longest.
    fn end_oldest(&mut self, counts: impl Fn(&Conversation) -> bool) {
        let all = self.by_number.iter().filter(|(_, it)| counts(it));
        let oldest = all
            .min_by_key(|(_, it)| it.heard)
            .map(|(number, _)| *number);
        if let Some(number) = oldest {
            self.end(number);
        }
    }

    fn end_all(&mut self, is_over: impl Fn(&Conversation) -> bool) {
        let all = self.by_number.iter().filter(|(_, it)| is_over(it));
        let over: Vec<_> = all.map(|(number, _)| *number).collect();
        for number in over {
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
    /// The packet for the phone with what its host answered. `None` if it is no answer, or too
    /// long for the way to the phone.
    fn answer(&self, received: &[u8]) -> Option<Vec<u8>> {
        let packet = match self.kind {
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
        };
        packet.filter(|packet| packet.len() <= LONGEST)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use rusty_core_codec::gtpu::{self, Downlink, PduSessionContainer};
    use rusty_core_types::{Qfi, Teid};

    use super::*;

    const PHONE: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 4000);
    const OTHER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 2), 4000);
    const PATIENCE: Duration = Duration::from_secs(5);

    fn supi(number: u32) -> Supi {
        format!("imsi-99970{number:010}").parse().unwrap()
    }

    fn session(number: u8) -> PduSessionId {
        PduSessionId::new(number).unwrap()
    }

    /// A gateway that opens this machine and knows two phones, and hosts there.
    fn gateway<const N: usize>() -> (Gateway, [UdpSocket; N]) {
        let gateway =
            Gateway::open(vec![Block::one(Ipv4Addr::LOCALHOST)], BTreeSet::new()).unwrap();
        gateway.opened(supi(1), session(1), *PHONE.ip());
        gateway.opened(supi(2), session(1), *OTHER.ip());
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
        // Not even to an open address.
        let tunnel = SocketAddrV4::new(Ipv4Addr::LOCALHOST, n3::PORT);
        let refusal = Err(Refusal::Closed(*tunnel.ip()));
        let forged = packet(PHONE, tunnel, b"forged");
        assert_eq!(gateway.send(&forged, Duration::ZERO), refusal);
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

    /// It has two data sessions, with an address in each.
    #[test]
    fn a_phone_has_only_so_many_conversations() {
        let (gateway, [host]) = gateway();
        let second = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 77), 1);
        gateway.opened(supi(1), session(2), *second.ip());
        let phone = |port| match port % 2 {
            0 => SocketAddrV4::new(*PHONE.ip(), port),
            _ => SocketAddrV4::new(*second.ip(), port),
        };
        let say = |phone, now| say(&gateway, phone, &host, Duration::from_secs(now));
        let has = |phone| {
            let parties = Parties {
                kind: Kind::Udp,
                phone,
                host: address(&host),
            };
            gateway.lock().numbers.contains_key(&parties)
        };
        say(OTHER, 0);
        let most = u16::try_from(MOST_OF_PHONE).unwrap();
        let ports: Vec<_> = (1..=most).map(|it| say(phone(it), it.into())).collect();
        assert_eq!(count(&gateway), 1 + MOST_OF_PHONE);
        // The first one is not the oldest any more, so the second one has to go.
        assert_eq!(say(phone(1), 1000), ports[0]);
        say(phone(most + 1), 1000);
        assert_eq!(count(&gateway), 1 + MOST_OF_PHONE);
        assert!(has(OTHER) && has(phone(1)) && has(phone(3)));
        assert!(!has(phone(2)));
    }

    #[test]
    fn those_with_many_conversations_make_room_for_others() {
        let (gateway, [host]) = gateway();
        let begin = |phone: u32, port| {
            let address = Ipv4Addr::from_bits(0x0A01_0000 + phone);
            if port == 1 {
                gateway.opened(supi(phone), session(1), address);
            }
            // Those with few are silent for longest.
            let now = Duration::from_secs(phone.into());
            say(&gateway, SocketAddrV4::new(address, port), &host, now);
        };
        let most = u16::try_from(MOST_OF_PHONE).unwrap();
        for phone in 100..200 {
            begin(phone, 1);
        }
        for phone in 1000..1008 {
            (1..=most).for_each(|port| begin(phone, port));
        }
        assert_eq!(count(&gateway), MOST);
        let conversations = gateway.lock();
        let of = |phone| {
            let all = conversations.by_number.values();
            all.filter(|it| it.owner == supi(phone)).count()
        };
        assert!((100..200).all(|phone| of(phone) == 1));
        assert!((1000..1008).all(|phone| of(phone) > 40));
    }

    #[test]
    fn among_phones_with_as_many_the_most_silent_makes_room() {
        let (gateway, [host]) = gateway();
        let phone = |number: u32| Ipv4Addr::from_bits(0x0A01_0000 + number);
        let most = u32::try_from(MOST).unwrap();
        for number in 0..=most {
            // One in the middle is silent for longest.
            let now = if number == 300 { 0 } else { 1 + number };
            gateway.opened(supi(number), session(1), phone(number));
            let from = SocketAddrV4::new(phone(number), 1);
            say(&gateway, from, &host, Duration::from_secs(now.into()));
        }
        let conversations = gateway.lock();
        let has = |number| {
            let mut all = conversations.by_number.values();
            all.any(|it| it.owner == supi(number))
        };
        let gone: Vec<_> = (0..=most).filter(|&number| !has(number)).collect();
        assert_eq!(gone, [300]);
    }

    #[test]
    fn a_new_owner_of_an_address_gets_nothing_from_before() {
        let (gateway, [host]) = gateway();
        let say = |phone| {
            let packet = packet(phone, address(&host), b"question");
            gateway.send(&packet, Duration::ZERO).unwrap();
            count(&gateway)
        };
        assert_eq!((say(PHONE), say(OTHER)), (1, 2));
        // The first phone opens its session again, and the second one gets the old address.
        gateway.opened(supi(1), session(1), Ipv4Addr::new(10, 0, 0, 3));
        assert_eq!(count(&gateway), 1);
        assert_eq!(say(PHONE), 1, "nobody has this address");
        gateway.opened(supi(2), session(2), *PHONE.ip());
        assert_eq!(say(PHONE), 2);
        // It keeps the address when the first phone opens another one.
        gateway.opened(supi(1), session(1), Ipv4Addr::new(10, 0, 0, 4));
        assert_eq!(count(&gateway), 2);
        // Without having opened that session again, the owner changes.
        gateway.opened(supi(3), session(1), *PHONE.ip());
        assert_eq!(count(&gateway), 1);
        gateway.opened(supi(2), session(2), Ipv4Addr::new(10, 0, 0, 5));
        assert_eq!(say(PHONE), 2, "the third phone has this address");
    }

    #[test]
    fn a_session_keeps_an_address_that_another_one_of_the_phone_had() {
        let (gateway, [host]) = gateway();
        gateway.opened(supi(1), session(2), *PHONE.ip());
        gateway.opened(supi(1), session(1), Ipv4Addr::new(10, 0, 0, 3));
        say(&gateway, PHONE, &host, Duration::ZERO);
    }

    /// As the kernel does with answers to pings, this socket takes something from everybody.
    #[test]
    fn an_answer_of_somebody_else_is_dropped() {
        let (gateway, [host, stranger]) = gateway();
        let parties = Parties {
            kind: Kind::Udp,
            phone: PHONE,
            host: address(&host),
        };
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let here = address(&socket);
        let data = epoll::EventData::new_u64(7);
        epoll::add(&gateway.poll, &socket, data, epoll::EventFlags::IN).unwrap();
        let conversation = Conversation {
            owner: supi(1),
            parties,
            socket: Arc::new(socket),
            heard: Duration::ZERO,
        };
        gateway.lock().by_number.insert(7, conversation);
        stranger.send_to(b"forged", here).unwrap();
        host.send_to(b"real", here).unwrap();
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| gateway.read(&inbox, || Duration::ZERO));
            let content = inbox.take(PATIENCE);
            inbox.end();
            assert_eq!(content.n6, [packet(address(&host), PHONE, b"real")]);
        });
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
            owner: supi(1),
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

    /// Nothing can carry a longer one, and a recording of it would fail.
    #[test]
    fn an_answer_has_to_fit_into_a_tunnel() {
        let headers = 28;
        let longest = vec![0; LONGEST - headers + 1];
        for kind in [Kind::Udp, Kind::Ping] {
            let parties = Parties {
                kind,
                phone: PHONE,
                host: OTHER,
            };
            // The header of a ping is part of what the kernel hands over.
            let more = if kind == Kind::Ping { ECHO_HEADER } else { 0 };
            let longest = [&vec![0; more], &longest[..]].concat();
            let packet = parties.answer(&longest[1..]).unwrap();
            assert_eq!(packet.len(), LONGEST);
            assert_eq!(parties.answer(&longest), None);

            let flow = Downlink {
                qfi: Qfi::new(1).unwrap(),
                reflective: false,
                paging_policy: None,
                sent: None,
                sequence: None,
                multicast_sequence: None,
            };
            let packet = gtpu::Packet {
                teid: Teid(1),
                sequence: None,
                container: Some(PduSessionContainer::Downlink(flow)),
                message: gtpu::Message::Data(&packet),
            };
            let on_n3 = packet.encode().unwrap().len() + headers;
            assert_eq!(on_n3, usize::from(u16::MAX));
        }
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
