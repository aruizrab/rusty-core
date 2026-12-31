//! N2: SCTP associations with gNBs (TS 38.412 §7).

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};

use rusty_core_codec::ngap;
use rusty_core_sctp::{AssociationId, Event, Message, SendError};
use rusty_core_transport::{Report, Transport};
use rusty_core_types::collections::{BTreeMap, BTreeSet};

use super::complaints::Strangers;
use super::inbox::COST;

/// The port on which an AMF listens (TS 38.412 §7).
pub(super) const PORT: u16 = 38412;
/// The payload protocol identifier of NGAP (TS 38.412 §7).
const PROTOCOL: u32 = 60;
/// For what concerns no single phone. It needs a stream of its own (TS 38.412 §7).
const COMMON: u16 = 0;
/// For everything about phones.
const PHONES: u16 = 1;
/// How many octets may wait for a gNB. One that takes them more slowly than they come is of no
/// use to its phones.
const ROOM: usize = 4 * 1024 * 1024;
/// How many octets may wait for all gNBs together.
const ROOM_FOR_ALL: usize = 64 * 1024 * 1024;

/// What carries the associations.
pub(super) trait Carrier {
    fn send(&self, association: AssociationId, message: Message) -> Result<(), SendError>;
    fn abort(&self, association: AssociationId);
}

impl Carrier for &Transport {
    fn send(&self, association: AssociationId, message: Message) -> Result<(), SendError> {
        Transport::send(self, association, message)
    }

    fn abort(&self, association: AssociationId) {
        Transport::abort(self, association);
    }
}

/// All connections. The core knows each by a number that no other ever gets.
pub(super) struct Connections<C> {
    carrier: C,
    numbers: BTreeMap<AssociationId, u32>,
    open: BTreeMap<u32, Connection>,
    next: u32,
    /// The addresses from which gNBs may connect, or all.
    allowed: Option<BTreeSet<IpAddr>>,
    /// Who else tried.
    pub(super) strangers: Strangers,
    /// Addresses of which those who tried did not show that they have them.
    pub(super) unproven: Strangers,
}

struct Connection {
    association: AssociationId,
    peer: SocketAddr,
    streams: u16,
    /// Messages for which there is no room yet.
    waiting: VecDeque<Message>,
    /// How many octets they take.
    size: usize,
}

/// What a message takes until it is sent.
const fn size(message: &Message) -> usize {
    COST + message.payload.len()
}

/// What the core has to know of an event.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum News {
    /// A message of NGAP came over a connection.
    Message(u32, Vec<u8>),
    /// A connection is lost.
    Lost(u32),
    /// Nothing, but the user may want to read it.
    Note(String),
}

impl<C: Carrier> Connections<C> {
    pub(super) fn new(carrier: C, allowed: Option<BTreeSet<IpAddr>>) -> Self {
        Self {
            carrier,
            numbers: BTreeMap::new(),
            open: BTreeMap::new(),
            next: 1,
            allowed,
            strangers: Strangers::default(),
            unproven: Strangers::default(),
        }
    }

    pub(super) fn take(&mut self, report: Report) -> Vec<News> {
        match report {
            Report::Status(status) => vec![News::Note(status.to_string())],
            Report::Event(event) => self.handle(event),
            Report::Unproven(address) => {
                self.unproven.add(address);
                Vec::new()
            }
        }
    }

    fn handle(&mut self, event: Event) -> Vec<News> {
        match event {
            Event::Opened {
                association, peer, ..
            } if !self.is_allowed(peer) => {
                self.carrier.abort(association);
                self.strangers.add(peer);
                Vec::new()
            }
            Event::Opened {
                association,
                peer,
                peer_port,
                streams,
            } => vec![self.open(association, SocketAddr::new(peer, peer_port), streams)],
            // The gNB begins again with NG Setup, so it is a new one for the AMF.
            Event::Restarted {
                association,
                streams,
            } => match self.forget(association) {
                Some((number, old)) => vec![
                    News::Note(format!("{} has started again", old.peer)),
                    News::Lost(number),
                    self.open(association, old.peer, streams),
                ],
                None => Vec::new(),
            },
            Event::Received {
                association,
                message,
            } => match self.numbers.get(&association) {
                Some(&number) => vec![News::Message(number, message.payload)],
                None => Vec::new(),
            },
            Event::PathChanged {
                association,
                address,
                reachable,
            } => match self.numbers.get(&association) {
                Some(&number) => vec![path_note(number, address, reachable)],
                None => Vec::new(),
            },
            Event::Closed {
                association,
                reason,
            } => match self.forget(association) {
                Some((number, old)) => vec![
                    News::Note(format!("{} is gone: {reason:?}", old.peer)),
                    News::Lost(number),
                ],
                None => Vec::new(),
            },
        }
    }

    fn is_allowed(&self, peer: IpAddr) -> bool {
        let allowed = self.allowed.as_ref();
        allowed.is_none_or(|allowed| allowed.contains(&peer.to_canonical()))
    }

    fn open(&mut self, association: AssociationId, peer: SocketAddr, streams: u16) -> News {
        // After about four billion connections the numbers start again, and an old connection
        // may still have its number.
        let mut number = self.next;
        while self.open.contains_key(&number) {
            number = number.wrapping_add(1);
        }
        self.next = number.wrapping_add(1);
        self.numbers.insert(association, number);
        let connection = Connection {
            association,
            peer,
            streams,
            waiting: VecDeque::new(),
            size: 0,
        };
        self.open.insert(number, connection);
        News::Note(format!("{peer} is connected, as connection-{number}"))
    }

    fn forget(&mut self, association: AssociationId) -> Option<(u32, Connection)> {
        let number = self.numbers.remove(&association)?;
        Some((number, self.open.remove(&number)?))
    }

    /// Takes a message of NGAP for a connection. If that is gone, nobody gets it.
    pub(super) fn add(&mut self, number: u32, payload: Vec<u8>) {
        if let Some(connection) = self.open.get_mut(&number) {
            let is_about_phone = ngap::Message::decode(&payload)
                .is_ok_and(|decoded| decoded.message.is_ue_associated());
            let stream = if is_about_phone && connection.streams > PHONES {
                PHONES
            } else {
                COMMON
            };
            let message = Message {
                stream,
                protocol: PROTOCOL,
                unordered: false,
                payload,
            };
            connection.size += size(&message);
            connection.waiting.push_back(message);
        }
    }

    /// Sends as much as there is room for, and ends connections that are too slow.
    pub(super) fn send(&mut self) -> Vec<News> {
        let mut news = Vec::new();
        for (&number, connection) in &mut self.open {
            while let Some(message) = connection.waiting.front() {
                match self.carrier.send(connection.association, message.clone()) {
                    Ok(()) => {}
                    Err(SendError::Full) => break,
                    // If it is closing, the transport says when it is over.
                    Err(SendError::NotOpen) => {
                        connection.waiting.clear();
                        connection.size = 0;
                        break;
                    }
                    Err(error) => news.push(News::Note(format!(
                        "a message to connection-{number} was not sent: {error}"
                    ))),
                }
                connection.size -= size(message);
                connection.waiting.pop_front();
            }
        }
        while let Some(association) = self.too_slow() {
            self.carrier.abort(association);
            if let Some((number, old)) = self.forget(association) {
                let note = format!("ended the connection with {}, which is too slow", old.peer);
                news.extend([News::Note(note), News::Lost(number)]);
            }
        }
        news
    }

    /// The one for which most is waiting, if that is too much.
    fn too_slow(&self) -> Option<AssociationId> {
        let slowest = self.open.values().max_by_key(|it| it.size)?;
        let all: usize = self.open.values().map(|it| it.size).sum();
        (slowest.size > ROOM || all > ROOM_FOR_ALL).then_some(slowest.association)
    }

    /// Whether messages wait for room.
    pub(super) fn is_waiting(&self) -> bool {
        self.open.values().any(|it| !it.waiting.is_empty())
    }
}

fn path_note(number: u32, address: IpAddr, reachable: bool) -> News {
    let answer = if reachable {
        "answers"
    } else {
        "does not answer"
    };
    News::Note(format!("{address} of connection-{number} {answer}"))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use rusty_core_sctp::CloseReason;

    use super::*;

    /// Takes as many messages as there is room for.
    #[derive(Default)]
    struct Fake {
        room: Cell<usize>,
        /// Whether the associations are closing.
        closing: bool,
        sent: RefCell<Vec<(AssociationId, Message)>>,
        aborted: RefCell<Vec<AssociationId>>,
    }

    impl Carrier for &Fake {
        fn send(&self, association: AssociationId, message: Message) -> Result<(), SendError> {
            if self.closing {
                return Err(SendError::NotOpen);
            }
            let room = self.room.get().checked_sub(1).ok_or(SendError::Full)?;
            self.room.set(room);
            self.sent.borrow_mut().push((association, message));
            Ok(())
        }

        fn abort(&self, association: AssociationId) {
            self.aborted.borrow_mut().push(association);
        }
    }

    const GNB: AssociationId = AssociationId::from_number(7);

    fn opened() -> Event {
        Event::Opened {
            association: GNB,
            peer: "192.0.2.1".parse().unwrap(),
            peer_port: 9487,
            streams: 2,
        }
    }

    fn lost(news: &[News]) -> Vec<u32> {
        let lost = news.iter().filter_map(|news| match news {
            News::Lost(number) => Some(*number),
            _ => None,
        });
        lost.collect()
    }

    #[test]
    fn a_gnb_that_starts_again_is_a_new_one() {
        let carrier = Fake::default();
        let mut connections = Connections::new(&carrier, None);
        connections.handle(opened());
        connections.add(1, vec![1]);
        let news = connections.handle(Event::Restarted {
            association: GNB,
            streams: 1,
        });
        assert_eq!(lost(&news), [1]);

        // What was meant for the old one does not reach the new one.
        connections.add(1, vec![2]);
        connections.add(2, vec![3]);
        carrier.room.set(10);
        assert_eq!(connections.send(), []);
        let payloads = |(_, message): &(_, Message)| message.payload.clone();
        let sent: Vec<_> = carrier.sent.borrow().iter().map(payloads).collect();
        assert_eq!(sent, [[3]]);

        let message = Message {
            stream: 0,
            protocol: PROTOCOL,
            unordered: false,
            payload: vec![4],
        };
        let news = connections.handle(Event::Received {
            association: GNB,
            message,
        });
        assert_eq!(news, [News::Message(2, vec![4])]);
        let closed = Event::Closed {
            association: GNB,
            reason: CloseReason::Finished,
        };
        assert_eq!(lost(&connections.handle(closed.clone())), [2]);
        assert_eq!(connections.handle(closed), []);
    }

    #[test]
    fn a_number_in_use_is_not_given_again() {
        let carrier = Fake::default();
        let mut connections = Connections::new(&carrier, None);
        let open = |association| Event::Opened {
            association: AssociationId::from_number(association),
            peer: "192.0.2.1".parse().unwrap(),
            peer_port: 9487,
            streams: 2,
        };
        connections.handle(open(1));
        connections.next = u32::MAX;
        for association in 2..=4 {
            connections.handle(open(association));
        }
        let numbers: Vec<_> = connections.numbers.values().copied().collect();
        assert_eq!(numbers, [1, u32::MAX, 0, 2]);
        assert_eq!(connections.open.len(), 4);
    }

    #[test]
    fn only_gnbs_on_the_list_connect() {
        let carrier = Fake::default();
        let allowed = |address: &str| Some([address.parse().unwrap()].into());
        let mut connections = Connections::new(&carrier, allowed("192.0.2.1"));
        let news = connections.handle(opened());
        assert_eq!(connections.numbers.len(), 1, "{news:?}");
        assert_eq!(*carrier.aborted.borrow(), []);

        let mut connections = Connections::new(&carrier, allowed("192.0.2.2"));
        let news = connections.handle(opened());
        assert_eq!(news, []);
        let mut expected = Strangers::default();
        expected.add("192.0.2.1".parse().unwrap());
        assert_eq!(connections.strangers, expected);
        assert_eq!(*carrier.aborted.borrow(), [GNB]);
        let message = Message {
            stream: 0,
            protocol: PROTOCOL,
            unordered: false,
            payload: vec![1],
        };
        let late = Event::Received {
            association: GNB,
            message,
        };
        assert_eq!(connections.handle(late), []);
    }

    #[test]
    fn messages_wait_for_room_in_their_order() {
        let carrier = Fake::default();
        let mut connections = Connections::new(&carrier, None);
        connections.handle(opened());
        for octet in 0..5 {
            connections.add(1, vec![octet]);
        }
        for (room, waits) in [(2, true), (0, true), (9, false)] {
            carrier.room.set(room);
            assert_eq!(connections.send(), []);
            assert_eq!(connections.is_waiting(), waits);
        }
        let sent = carrier.sent.borrow();
        let octets: Vec<_> = sent.iter().map(|(_, message)| message.payload[0]).collect();
        assert_eq!(octets, [0, 1, 2, 3, 4]);
        assert!(sent.iter().all(|(_, message)| message.protocol == PROTOCOL));
    }

    #[test]
    fn a_gnb_that_takes_nothing_is_disconnected() {
        for length in [1, 100_000] {
            let carrier = Fake::default();
            let mut connections = Connections::new(&carrier, None);
            connections.handle(opened());
            // What was sent does not count.
            carrier.room.set(5);
            for _ in 0..5 + ROOM / (COST + length) {
                connections.add(1, vec![1; length]);
                assert_eq!(connections.send(), []);
            }
            connections.add(1, vec![1; length]);
            assert_eq!(lost(&connections.send()), [1]);
            assert_eq!(*carrier.aborted.borrow(), [GNB]);
            assert!(!connections.is_waiting());
        }
    }

    #[test]
    fn a_closing_connection_keeps_nothing() {
        let carrier = Fake {
            closing: true,
            ..Fake::default()
        };
        let mut connections = Connections::new(&carrier, None);
        connections.handle(opened());
        for _ in 0..3 {
            connections.add(1, vec![1; ROOM / 2]);
            assert_eq!(connections.send(), []);
            assert!(!connections.is_waiting());
        }
    }

    #[test]
    fn if_all_are_slow_the_slowest_is_disconnected() {
        let carrier = Fake::default();
        let mut connections = Connections::new(&carrier, None);
        let length = ROOM - 2 * COST;
        for number in 1..=17 {
            let mut event = opened();
            if let Event::Opened { association, .. } = &mut event {
                *association = AssociationId::from_number(number.into());
            }
            connections.handle(event);
            assert_eq!(connections.send(), []);
            // The third one is the slowest.
            connections.add(number, vec![1; length + usize::from(number == 3)]);
        }
        assert_eq!(lost(&connections.send()), [3]);
        assert_eq!(connections.send(), []);
    }

    #[test]
    fn as_many_are_disconnected_as_it_takes() {
        let carrier = Fake::default();
        let mut connections = Connections::new(&carrier, None);
        for number in 1..=40 {
            let mut event = opened();
            if let Event::Opened { association, .. } = &mut event {
                *association = AssociationId::from_number(number.into());
            }
            connections.handle(event);
            connections.add(number, vec![1; ROOM - 2 * COST]);
        }
        // Sixteen of them take a little less than 64 MiB.
        assert_eq!(lost(&connections.send()).len(), 24);
        assert_eq!(connections.send(), []);
    }
}
