//! Carries pings, UDP and TCP of phones to real networks, through ordinary sockets (ADR 16).
//!
//! Each conversation of a phone has a socket of its own, which only ever hears of the host that
//! the phone wrote to.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use rustix::event::{EventfdFlags, Timespec, epoll, eventfd};
use rustix::fd::OwnedFd;
use rustix::net::{AddressFamily, SocketFlags, SocketType, ipproto, socket_with};
use rusty_core_codec::icmp::{Echo, EchoKind};
use rusty_core_codec::udp::Datagram;
use rusty_core_types::{PduSessionId, Supi};

use super::super::inbox::Inbox;
use super::tcp::{Connection, Segment};
use super::{LONGEST, PATIENCE, Unsupported};

/// How many conversations there can be. A program can often have only 1024 files and sockets.
const MOST: usize = 512;
/// The same for each phone, so that one cannot use up all.
const MOST_OF_PHONE: usize = 64;
/// How long a conversation stays when the phone says nothing. It has to be at least two minutes
/// (IETF RFC 4787 §4.3), for pings one (IETF RFC 5508 §3.2), and for TCP two hours and four
/// minutes (IETF RFC 5382 §5).
const SILENCE: Duration = Duration::from_mins(5);
const SILENCE_OF_TCP: Duration = Duration::from_mins(124);
const SILENCE_OF_PING: Duration = Duration::from_mins(1);
/// How often to look for conversations that are over.
const TIDY_EVERY: Duration = Duration::from_secs(1);
const ECHO_HEADER: usize = 8;
/// How many packets of TCP can wait. More are lost, and the phones send them again.
const MOST_WAITING: usize = 1024;
/// Not the number of a conversation, but says that packets of TCP wait.
const WAITING: u64 = u64::MAX;

/// The way from phones to real networks.
pub(super) struct Sockets {
    /// Reports which sockets have something to read, by the number of the conversation.
    poll: OwnedFd,
    conversations: Mutex<Conversations>,
    /// Packets of TCP for the thread that reads. It does all the work for them.
    waiting: Mutex<VecDeque<Vec<u8>>>,
    /// Wakes that thread.
    alarm: OwnedFd,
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
    way: Way,
    /// When the phone last said something.
    heard: Duration,
}

#[derive(Clone)]
enum Way {
    Datagrams(Arc<UdpSocket>),
    Tcp(Arc<Mutex<Connection>>),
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
pub(super) enum Kind {
    Ping,
    Udp,
    Tcp,
}

impl Sockets {
    pub(super) fn open() -> io::Result<Self> {
        let poll = epoll::create(epoll::CreateFlags::CLOEXEC)?;
        let alarm = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        let data = epoll::EventData::new_u64(WAITING);
        epoll::add(&poll, &alarm, data, epoll::EventFlags::IN)?;
        Ok(Self {
            poll,
            conversations: Mutex::default(),
            waiting: Mutex::default(),
            alarm,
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
    ///
    /// It has to be a whole ping, datagram of UDP or segment of TCP.
    pub(super) fn send(&self, packet: &[u8], now: Duration) -> Result<(), Unsupported> {
        let ping = Echo::decode(packet).filter(|ping| ping.kind == EchoKind::Request);
        let (parties, data) = if let Some(ping) = ping {
            let parties = Parties {
                kind: Kind::Ping,
                phone: only_v4(SocketAddr::new(ping.source, ping.identifier))?,
                host: only_v4(SocketAddr::new(ping.destination, 0))?,
            };
            // The kernel fills in its own identifier, and the checksum.
            let words = packet.first().map_or(0, |octet| octet & 0x0F);
            (parties, packet.get(4 * usize::from(words)..))
        } else if let Some(datagram) = Datagram::decode(packet) {
            let parties = Parties {
                kind: Kind::Udp,
                phone: only_v4(datagram.source)?,
                host: only_v4(datagram.destination)?,
            };
            (parties, Some(datagram.data))
        } else if Segment::decode(packet).is_some() {
            self.hand_over(packet);
            return Ok(());
        } else {
            return Err(Unsupported);
        };
        if let Some(data) = data
            && let Ok(socket) = self.socket(parties, now)
        {
            drop(socket.send(data));
        }
        Ok(())
    }

    /// Leaves a packet of TCP for the thread that reads.
    fn hand_over(&self, packet: &[u8]) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if waiting.is_empty() {
            // It only fails if the thread is awake anyway.
            rustix::io::write(&self.alarm, &1_u64.to_ne_bytes()).unwrap_or(0);
        }
        if waiting.len() < MOST_WAITING {
            waiting.push_back(packet.to_vec());
        }
    }

    /// The socket of a conversation, which may begin only now.
    fn socket(&self, parties: Parties, now: Duration) -> io::Result<Arc<UdpSocket>> {
        let mut conversations = self.lock();
        if let Some(number) = conversations.numbers.get(&parties).copied()
            && let Some(known) = conversations.by_number.get_mut(&number)
        {
            known.heard = now;
            return match &known.way {
                Way::Datagrams(socket) => Ok(Arc::clone(socket)),
                Way::Tcp(_) => Err(io::ErrorKind::Unsupported.into()),
            };
        }
        let owner = conversations.owners.get(parties.phone.ip()).copied();
        let (owner, _) = owner.ok_or(io::ErrorKind::NotFound)?;
        conversations.make_room(owner);
        let socket = UdpSocket::from(parties.kind.socket()?);
        // From now on it only hears of this host.
        socket.connect(parties.host)?;
        let number = conversations.next;
        let data = epoll::EventData::new_u64(number);
        epoll::add(&self.poll, &socket, data, epoll::EventFlags::IN)?;
        let socket = Arc::new(socket);
        let way = Way::Datagrams(Arc::clone(&socket));
        conversations.add(owner, parties, way, now);
        Ok(socket)
    }

    /// Hands a packet to its connection, which may begin only now. Returns the number of the
    /// connection, if there is one. What the phone hears at once goes into `inbox`.
    fn take_segment(&self, packet: Vec<u8>, now: Duration, inbox: &Inbox) -> Option<u64> {
        let segment = Segment::decode(&packet)?;
        let parties = Parties {
            kind: Kind::Tcp,
            phone: segment.phone,
            host: segment.host,
        };
        let mut conversations = self.lock();
        if let Some(number) = conversations.numbers.get(&parties).copied()
            && let Some(known) = conversations.by_number.get_mut(&number)
            && let Way::Tcp(connection) = &known.way
        {
            let mut connection = locked(connection);
            if !(segment.is_first && connection.has_ended(now)) {
                connection.receive(packet);
                known.heard = now;
                return Some(number);
            }
            drop(connection);
            conversations.end(number); // The phone uses the port again.
        }
        let (owner, _) = conversations.owners.get(segment.phone.ip()).copied()?;
        let connection = match Connection::begin(&segment, packet, now) {
            Ok(connection) => connection,
            Err(answers) => {
                for answer in answers {
                    inbox.add_n6(answer);
                }
                return None;
            }
        };
        conversations.make_room(owner);
        let number = conversations.next;
        // It hears of each change once, because it does not always want to read and write.
        let events = epoll::EventFlags::IN | epoll::EventFlags::OUT | epoll::EventFlags::ET;
        let data = epoll::EventData::new_u64(number);
        epoll::add(&self.poll, connection.socket(), data, events).ok()?;
        let way = Way::Tcp(Arc::new(Mutex::new(connection)));
        conversations.add(owner, parties, way, now);
        Some(number)
    }

    /// The connection with this number, unless it has just ended.
    fn connection(&self, number: u64) -> Option<Arc<Mutex<Connection>>> {
        match &self.lock().by_number.get(&number)?.way {
            Way::Tcp(connection) => Some(Arc::clone(connection)),
            Way::Datagrams(_) => None,
        }
    }

    /// Lets a connection do what it can now. Returns when it wants to go on by itself.
    fn work(&self, number: u64, now: Duration, inbox: &Inbox) -> Option<Duration> {
        let connection = self.connection(number)?;
        let mut connection = locked(&connection);
        let next = connection.work(now, |packet| inbox.add_n6(packet));
        let is_over = connection.is_over();
        drop(connection);
        if is_over {
            self.lock().end(number);
        }
        next
    }

    /// Ends the conversations in which the phone has been silent for too long.
    fn end_silent(&self, now: Duration) {
        let is_over = |it: &Conversation| now.saturating_sub(it.heard) > it.parties.kind.patience();
        self.lock().end_all(is_over);
    }

    /// Reads what hosts answer into `inbox` until the core ends, and ends silent conversations.
    /// `clock` tells the same time as in [`Sockets::send`].
    pub(super) fn read(&self, inbox: &Inbox, clock: impl Fn() -> Duration) {
        let mut tidied = clock();
        // When which connection wants to go on.
        let mut plans = BTreeMap::<u64, Duration>::new();
        let mut buffer = vec![0; usize::from(u16::MAX)];
        let mut ready = Vec::with_capacity(64);
        while inbox.is_open() {
            let now = clock();
            if now.saturating_sub(tidied) >= TIDY_EVERY {
                self.end_silent(now);
                tidied = now;
            }
            ready.clear();
            let next = plans.values().min().map(|plan| plan.saturating_sub(now));
            let next = next.and_then(|next| Timespec::try_from(next).ok());
            let waited = epoll::wait(
                &self.poll,
                rustix::buffer::spare_capacity(&mut ready),
                Some(&next.map_or(PATIENCE, |next| next.min(PATIENCE))),
            );
            if waited.is_err() {
                thread::sleep(Duration::from_millis(100)); // It may be over soon.
            }
            let now = clock();
            let due = plans.extract_if(.., |_, plan| *plan <= now);
            let mut busy: BTreeSet<_> = due.map(|(number, _)| number).collect();
            for event in &ready {
                let number = event.data.u64();
                if number == WAITING {
                    rustix::io::read(&self.alarm, &mut [0; 8]).unwrap_or(0);
                    continue;
                }
                let conversations = self.lock();
                let Some(conversation) = conversations.by_number.get(&number) else {
                    continue; // It has just ended.
                };
                let (parties, way) = (conversation.parties, conversation.way.clone());
                drop(conversations);
                let socket = match way {
                    Way::Datagrams(socket) => socket,
                    Way::Tcp(connection) => {
                        locked(&connection).socket_changed();
                        busy.insert(number);
                        continue;
                    }
                };
                // An error is about an earlier packet, such as that nobody listens there. The
                // kernel hands over answers to pings whoever sent them.
                if let Ok((length, from)) = socket.recv_from(&mut buffer)
                    && from == parties.host.into()
                    && let Some(packet) = parties.answer(&buffer[..length])
                {
                    inbox.add_n6(packet);
                }
            }
            let waiting = self.waiting.lock();
            let waiting = std::mem::take(&mut *waiting.unwrap_or_else(PoisonError::into_inner));
            let numbers = waiting.into_iter();
            busy.extend(numbers.filter_map(|packet| self.take_segment(packet, now, inbox)));
            for number in busy {
                match self.work(number, now, inbox) {
                    Some(plan) => plans.insert(number, plan),
                    None => plans.remove(&number),
                };
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Conversations> {
        let conversations = self.conversations.lock();
        conversations.unwrap_or_else(PoisonError::into_inner)
    }
}

fn locked(connection: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    connection.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Conversations {
    /// Its number is [`next`](Self::next).
    fn add(&mut self, owner: Supi, parties: Parties, way: Way, now: Duration) {
        let conversation = Conversation {
            owner,
            parties,
            way,
            heard: now,
        };
        self.numbers.insert(parties, self.next);
        self.by_number.insert(self.next, conversation);
        self.next += 1;
    }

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
    pub(super) fn socket(self) -> io::Result<OwnedFd> {
        let (kind, protocol) = match self {
            // Linux lets normal users do this if their group is in
            // net.ipv4.ping_group_range.
            Self::Ping => (SocketType::DGRAM, ipproto::ICMP),
            Self::Udp => (SocketType::DGRAM, ipproto::UDP),
            Self::Tcp => (SocketType::STREAM, ipproto::TCP),
        };
        let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
        let socket = socket_with(AddressFamily::INET, kind, flags, Some(protocol))?;
        Ok(socket)
    }

    const fn patience(self) -> Duration {
        match self {
            Self::Ping => SILENCE_OF_PING,
            Self::Udp => SILENCE,
            Self::Tcp => SILENCE_OF_TCP,
        }
    }
}

/// Phones have no IPv6 here.
const fn only_v4(address: SocketAddr) -> Result<SocketAddrV4, Unsupported> {
    match address {
        SocketAddr::V4(address) => Ok(address),
        SocketAddr::V6(_) => Err(Unsupported),
    }
}

impl Parties {
    /// The packet for the phone with what its host answered. `None` if it is no answer, or too
    /// long for the way to the phone.
    fn answer(&self, received: &[u8]) -> Option<Vec<u8>> {
        let packet = match self.kind {
            Kind::Udp => {
                let datagram = Datagram {
                    source: self.host.into(),
                    destination: self.phone.into(),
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
                    source: (*self.host.ip()).into(),
                    destination: (*self.phone.ip()).into(),
                    identifier: self.phone.port(),
                    sequence: u16::from_be_bytes([*s1, *s2]),
                    data,
                };
                echo.encode()
            }
            Kind::Tcp => return None, // It has a `Connection` for that.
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

    /// Sockets for two phones, and hosts on this machine.
    fn sockets<const N: usize>() -> (Sockets, [UdpSocket; N]) {
        let sockets = Sockets::open().unwrap();
        sockets.opened(supi(1), session(1), *PHONE.ip());
        sockets.opened(supi(2), session(1), *OTHER.ip());
        let hosts = [(); N].map(|()| {
            let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            host.set_read_timeout(Some(PATIENCE)).unwrap();
            host
        });
        (sockets, hosts)
    }

    fn address(socket: &UdpSocket) -> SocketAddrV4 {
        let port = socket.local_addr().unwrap().port();
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
    }

    fn packet(phone: SocketAddrV4, host: SocketAddrV4, data: &[u8]) -> Vec<u8> {
        let datagram = Datagram {
            source: phone.into(),
            destination: host.into(),
            data,
        };
        datagram.encode().unwrap()
    }

    /// Sends a packet from the phone, and says where the host sees it come from.
    fn say(
        sockets: &Sockets,
        phone: SocketAddrV4,
        host: &UdpSocket,
        now: Duration,
    ) -> std::net::SocketAddr {
        let packet = packet(phone, address(host), b"question");
        assert_eq!(sockets.send(&packet, now), Ok(()));
        let mut buffer = [0; 100];
        let (length, from) = host.recv_from(&mut buffer).unwrap();
        assert_eq!(buffer[..length], *b"question");
        from
    }

    #[test]
    fn each_phone_gets_the_answers_to_its_own_questions() {
        let (sockets, [host, stranger]) = sockets();
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| sockets.read(&inbox, || Duration::ZERO));
            let first = say(&sockets, PHONE, &host, Duration::ZERO);
            let second = say(&sockets, OTHER, &host, Duration::ZERO);
            assert_ne!(first, second);
            // The same conversation keeps its port.
            assert_eq!(say(&sockets, PHONE, &host, Duration::ZERO), first);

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
        let (sockets, [host, gone]) = sockets();
        let nobody = address(&gone);
        drop(gone);
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| sockets.read(&inbox, || Duration::ZERO));
            for _ in 0..3 {
                assert_eq!(
                    sockets.send(&packet(PHONE, nobody, b""), Duration::ZERO),
                    Ok(())
                );
            }
            let from = say(&sockets, PHONE, &host, Duration::ZERO);
            host.send_to(b"yes", from).unwrap();
            assert_eq!(inbox.take(PATIENCE).n6.len(), 1);
            inbox.end();
        });
    }

    #[test]
    fn some_packets_do_not_leave() {
        let (sockets, [host]) = sockets();
        let ping = Echo {
            kind: EchoKind::Request,
            source: (*PHONE.ip()).into(),
            destination: (*address(&host).ip()).into(),
            identifier: 1,
            sequence: 1,
            data: b"",
        };
        let mut other = packet(PHONE, address(&host), b"");
        other[9] = 132; // SCTP.
        let answer = ping.reply().encode().unwrap();
        for packet in [other, answer] {
            assert_eq!(sockets.send(&packet, Duration::ZERO), Err(Unsupported));
        }
        assert_eq!(sockets.lock().by_number.len(), 0);
    }

    #[test]
    fn only_so_many_packets_of_tcp_wait() {
        let (sockets, [host]) = sockets();
        let mut tcp = packet(PHONE, address(&host), &[0; 12]);
        tcp[9] = 6;
        for _ in 0..=MOST_WAITING {
            assert_eq!(sockets.send(&tcp, Duration::ZERO), Ok(()));
        }
        assert_eq!(sockets.waiting.lock().unwrap().len(), MOST_WAITING);
    }

    fn count(sockets: &Sockets) -> usize {
        let conversations = sockets.lock();
        assert_eq!(conversations.numbers.len(), conversations.by_number.len());
        conversations.by_number.len()
    }

    /// It has two data sessions, with an address in each.
    #[test]
    fn a_phone_has_only_so_many_conversations() {
        let (sockets, [host]) = sockets();
        let second = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 77), 1);
        sockets.opened(supi(1), session(2), *second.ip());
        let phone = |port| match port % 2 {
            0 => SocketAddrV4::new(*PHONE.ip(), port),
            _ => SocketAddrV4::new(*second.ip(), port),
        };
        let say = |phone, now| say(&sockets, phone, &host, Duration::from_secs(now));
        let has = |phone| {
            let parties = Parties {
                kind: Kind::Udp,
                phone,
                host: address(&host),
            };
            sockets.lock().numbers.contains_key(&parties)
        };
        say(OTHER, 0);
        let most = u16::try_from(MOST_OF_PHONE).unwrap();
        let ports: Vec<_> = (1..=most).map(|it| say(phone(it), it.into())).collect();
        assert_eq!(count(&sockets), 1 + MOST_OF_PHONE);
        // The first one is not the oldest any more, so the second one has to go.
        assert_eq!(say(phone(1), 1000), ports[0]);
        say(phone(most + 1), 1000);
        assert_eq!(count(&sockets), 1 + MOST_OF_PHONE);
        assert!(has(OTHER) && has(phone(1)) && has(phone(3)));
        assert!(!has(phone(2)));
    }

    #[test]
    fn those_with_many_conversations_make_room_for_others() {
        let (sockets, [host]) = sockets();
        let begin = |phone: u32, port| {
            let address = Ipv4Addr::from_bits(0x0A01_0000 + phone);
            if port == 1 {
                sockets.opened(supi(phone), session(1), address);
            }
            // Those with few are silent for longest.
            let now = Duration::from_secs(phone.into());
            say(&sockets, SocketAddrV4::new(address, port), &host, now);
        };
        let most = u16::try_from(MOST_OF_PHONE).unwrap();
        for phone in 100..200 {
            begin(phone, 1);
        }
        for phone in 1000..1008 {
            (1..=most).for_each(|port| begin(phone, port));
        }
        assert_eq!(count(&sockets), MOST);
        let conversations = sockets.lock();
        let of = |phone| {
            let all = conversations.by_number.values();
            all.filter(|it| it.owner == supi(phone)).count()
        };
        assert!((100..200).all(|phone| of(phone) == 1));
        assert!((1000..1008).all(|phone| of(phone) > 40));
    }

    #[test]
    fn among_phones_with_as_many_the_most_silent_makes_room() {
        let (sockets, [host]) = sockets();
        let phone = |number: u32| Ipv4Addr::from_bits(0x0A01_0000 + number);
        let most = u32::try_from(MOST).unwrap();
        for number in 0..=most {
            // One in the middle is silent for longest.
            let now = if number == 300 { 0 } else { 1 + number };
            sockets.opened(supi(number), session(1), phone(number));
            let from = SocketAddrV4::new(phone(number), 1);
            say(&sockets, from, &host, Duration::from_secs(now.into()));
        }
        let conversations = sockets.lock();
        let has = |number| {
            let mut all = conversations.by_number.values();
            all.any(|it| it.owner == supi(number))
        };
        let gone: Vec<_> = (0..=most).filter(|&number| !has(number)).collect();
        assert_eq!(gone, [300]);
    }

    #[test]
    fn a_new_owner_of_an_address_gets_nothing_from_before() {
        let (sockets, [host]) = sockets();
        let say = |phone| {
            let packet = packet(phone, address(&host), b"question");
            sockets.send(&packet, Duration::ZERO).unwrap();
            count(&sockets)
        };
        assert_eq!((say(PHONE), say(OTHER)), (1, 2));
        // The first phone opens its session again, and the second one gets the old address.
        sockets.opened(supi(1), session(1), Ipv4Addr::new(10, 0, 0, 3));
        assert_eq!(count(&sockets), 1);
        assert_eq!(say(PHONE), 1, "nobody has this address");
        sockets.opened(supi(2), session(2), *PHONE.ip());
        assert_eq!(say(PHONE), 2);
        // It keeps the address when the first phone opens another one.
        sockets.opened(supi(1), session(1), Ipv4Addr::new(10, 0, 0, 4));
        assert_eq!(count(&sockets), 2);
        // Without having opened that session again, the owner changes.
        sockets.opened(supi(3), session(1), *PHONE.ip());
        assert_eq!(count(&sockets), 1);
        sockets.opened(supi(2), session(2), Ipv4Addr::new(10, 0, 0, 5));
        assert_eq!(say(PHONE), 2, "the third phone has this address");
    }

    #[test]
    fn a_session_keeps_an_address_that_another_one_of_the_phone_had() {
        let (sockets, [host]) = sockets();
        sockets.opened(supi(1), session(2), *PHONE.ip());
        let new = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 3), 4000);
        sockets.opened(supi(1), session(1), *new.ip());
        for phone in [PHONE, new] {
            say(&sockets, phone, &host, Duration::ZERO);
        }
    }

    /// As the kernel does with answers to pings, this socket takes something from everybody.
    #[test]
    fn an_answer_of_somebody_else_is_dropped() {
        let (sockets, [host, stranger]) = sockets();
        let parties = Parties {
            kind: Kind::Udp,
            phone: PHONE,
            host: address(&host),
        };
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let here = address(&socket);
        let data = epoll::EventData::new_u64(7);
        epoll::add(&sockets.poll, &socket, data, epoll::EventFlags::IN).unwrap();
        let conversation = Conversation {
            owner: supi(1),
            parties,
            way: Way::Datagrams(Arc::new(socket)),
            heard: Duration::ZERO,
        };
        sockets.lock().by_number.insert(7, conversation);
        stranger.send_to(b"forged", here).unwrap();
        host.send_to(b"real", here).unwrap();
        let inbox = Inbox::default();
        thread::scope(|scope| {
            scope.spawn(|| sockets.read(&inbox, || Duration::ZERO));
            let content = inbox.take(PATIENCE);
            inbox.end();
            assert_eq!(content.n6, [packet(address(&host), PHONE, b"real")]);
        });
    }

    #[test]
    fn silent_conversations_end() {
        let (sockets, [host]) = sockets();
        let ping = Parties {
            kind: Kind::Ping,
            phone: PHONE,
            host: address(&host),
        };
        say(&sockets, PHONE, &host, Duration::ZERO);
        say(&sockets, OTHER, &host, Duration::from_secs(10));
        let socket = Arc::new(host.try_clone().unwrap());
        let mut conversations = sockets.lock();
        conversations.numbers.insert(ping, 99);
        let ping = Conversation {
            owner: supi(1),
            parties: ping,
            way: Way::Datagrams(socket),
            heard: Duration::ZERO,
        };
        conversations.by_number.insert(99, ping);
        drop(conversations);
        for (seconds, left) in [(60, 3), (61, 2), (300, 2), (301, 1), (311, 0)] {
            sockets.end_silent(Duration::from_secs(seconds));
            assert_eq!(count(&sockets), left, "{seconds}");
        }
        // It can begin again. Whoever reads the answers ends it.
        say(&sockets, PHONE, &host, Duration::from_secs(400));
        assert_eq!(count(&sockets), 1);
        let inbox = Inbox::default();
        let seconds = AtomicU64::new(400);
        let clock = || Duration::from_secs(seconds.fetch_add(200, Ordering::Relaxed));
        thread::scope(|scope| {
            scope.spawn(|| sockets.read(&inbox, clock));
            let start = std::time::Instant::now();
            while count(&sockets) > 0 && start.elapsed() < PATIENCE {
                thread::sleep(Duration::from_millis(10));
            }
            inbox.end();
        });
        assert_eq!(count(&sockets), 0);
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
            source: (*parties.host.ip()).into(),
            destination: (*PHONE.ip()).into(),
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
