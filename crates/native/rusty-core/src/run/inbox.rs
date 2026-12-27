//! What the threads that read the sockets hand to the one that runs the core.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusty_core_sctp::Event;
use rusty_core_transport::Report;

use super::complaints::Strangers;

/// How many octets can wait, for each interface.
const ROOM: usize = 4 * 1024 * 1024;
/// What a message or packet counts in addition to its octets.
pub(super) const COST: usize = 128;

/// A place where the threads leave what arrives.
#[derive(Default)]
pub(super) struct Inbox {
    content: Mutex<Content>,
    changed: Condvar,
}

/// What waits in an [`Inbox`].
#[derive(Default)]
pub(super) struct Content {
    /// From the transport of N2.
    pub(super) n2: VecDeque<Report>,
    /// Packets on N3, and who sent them.
    pub(super) n3: VecDeque<(SocketAddrV4, Vec<u8>)>,
    /// How many packets on N3 found no room.
    pub(super) lost: u64,
    /// Packets for phones on N6, and how many more found no room.
    pub(super) n6: VecDeque<Vec<u8>>,
    pub(super) lost_on_n6: u64,
    /// What the user should know about N6.
    pub(super) notes_on_n6: Vec<String>,
    /// Who else sent packets on N3.
    pub(super) strangers: Strangers,
    /// What waits, in octets.
    n2_size: usize,
    n3_size: usize,
    n6_size: usize,
    ended: bool,
}

impl Inbox {
    /// Adds what the transport reported. If there is no room, it waits, so that SCTP makes the
    /// gNBs wait.
    pub(super) fn add_n2(&self, report: Report) {
        let full = |content: &mut Content| content.n2_size >= ROOM && !content.ended;
        let content = self.changed.wait_while(self.lock(), full);
        let mut content = content.unwrap_or_else(PoisonError::into_inner);
        content.n2_size += COST;
        if let Report::Event(Event::Received { message, .. }) = &report {
            content.n2_size += message.payload.len();
        }
        content.n2.push_back(report);
        self.changed.notify_all();
    }

    /// Adds a packet. If there is no room it is lost, as in any router.
    pub(super) fn add_n3(&self, from: SocketAddrV4, octets: &[u8]) {
        let mut content = self.lock();
        if content.n3_size < ROOM {
            content.n3_size += COST + octets.len();
            content.n3.push_back((from, octets.to_vec()));
            self.changed.notify_all();
        } else {
            content.lost += 1;
        }
    }

    /// The same for a packet on N6.
    pub(super) fn add_n6(&self, packet: Vec<u8>) {
        let mut content = self.lock();
        if content.n6_size < ROOM {
            content.n6_size += COST + packet.len();
            content.n6.push_back(packet);
            self.changed.notify_all();
        } else {
            content.lost_on_n6 += 1;
        }
    }

    /// Tells the user something about N6. It has to be rare.
    pub(super) fn note_n6(&self, text: String) {
        self.lock().notes_on_n6.push(text);
    }

    /// Counts a packet of someone who is not on the list of gNBs.
    pub(super) fn refuse_n3(&self, from: Ipv4Addr) {
        self.lock().strangers.add(from.into());
    }

    /// Whether the core still runs.
    pub(super) fn is_open(&self) -> bool {
        !self.lock().ended
    }

    /// Lets the threads know that the core has ended.
    pub(super) fn end(&self) {
        self.lock().ended = true;
        self.changed.notify_all();
    }

    /// Takes everything out. Waits for something, but not longer than this.
    pub(super) fn take(&self, patience: Duration) -> Content {
        let empty = |content: &mut Content| {
            content.n2.is_empty() && content.n3.is_empty() && content.n6.is_empty()
        };
        let content = self
            .changed
            .wait_timeout_while(self.lock(), patience, empty);
        let (mut content, _) = content.unwrap_or_else(PoisonError::into_inner);
        let ended = content.ended;
        let taken = std::mem::take(&mut *content);
        content.ended = ended;
        self.changed.notify_all();
        taken
    }

    fn lock(&self) -> MutexGuard<'_, Content> {
        self.content.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use rusty_core_sctp::{AssociationId, Message};

    use super::*;

    const SOMEBODY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2152);

    #[test]
    fn packets_that_find_no_room_are_counted() {
        let inbox = Inbox::default();
        // Four of these fill it.
        let long = vec![0; ROOM / 4];
        for _ in 0..4 + 3 {
            inbox.add_n3(SOMEBODY, &long);
        }
        for _ in 0..4 + 2 {
            inbox.add_n6(long.clone());
        }
        let content = inbox.take(Duration::ZERO);
        assert_eq!((content.n3.len(), content.lost), (4, 3));
        assert_eq!((content.n6.len(), content.lost_on_n6), (4, 2));
        let content = inbox.take(Duration::ZERO);
        assert_eq!((content.n3.len(), content.lost), (0, 0));
        assert_eq!((content.n6.len(), content.lost_on_n6), (0, 0));
    }

    /// Then the transport fills up, and SCTP makes the gNBs wait.
    #[test]
    fn messages_wait_for_room_and_none_is_lost() {
        let message = Message {
            stream: 0,
            protocol: 60,
            unordered: false,
            payload: vec![0; ROOM / 4],
        };
        let received = Report::Event(Event::Received {
            association: AssociationId::default(),
            message,
        });
        let unblocks: [fn(&Inbox); 2] = [|inbox| drop(inbox.take(Duration::ZERO)), Inbox::end];
        for unblock in unblocks {
            let inbox = Inbox::default();
            for _ in 0..4 {
                inbox.add_n2(received.clone());
            }
            thread::scope(|scope| {
                let waits = scope.spawn(|| inbox.add_n2(received.clone()));
                thread::sleep(Duration::from_millis(50));
                assert!(!waits.is_finished());
                assert_eq!(inbox.lock().n2.len(), 4);
                unblock(&inbox);
                waits.join().unwrap();
            });
            assert_eq!(inbox.take(Duration::ZERO).n2.back(), Some(&received));
        }
    }

    #[test]
    fn the_threads_hear_of_the_end() {
        let inbox = Inbox::default();
        inbox.end();
        inbox.take(Duration::ZERO);
        assert!(!inbox.is_open());
    }
}
