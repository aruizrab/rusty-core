//! What the threads that read the sockets hand to the one that runs the core.

use std::collections::VecDeque;
use std::net::SocketAddrV4;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusty_core_transport::Report;

/// How much can wait, for each of the two interfaces.
const ROOM: usize = 4096;

/// A place where both threads leave what arrives.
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
    ended: bool,
}

impl Inbox {
    /// Adds what the transport reported. If there is no room, it waits, so that SCTP makes the
    /// gNBs wait.
    pub(super) fn add_n2(&self, report: Report) {
        let full = |content: &mut Content| content.n2.len() >= ROOM && !content.ended;
        let content = self.changed.wait_while(self.lock(), full);
        let mut content = content.unwrap_or_else(PoisonError::into_inner);
        content.n2.push_back(report);
        self.changed.notify_all();
    }

    /// Adds a packet. If there is no room it is lost, as in any router.
    pub(super) fn add_n3(&self, from: SocketAddrV4, octets: &[u8]) {
        let mut content = self.lock();
        if content.n3.len() < ROOM {
            content.n3.push_back((from, octets.to_vec()));
            self.changed.notify_all();
        } else {
            content.lost += 1;
        }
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
        let empty = |content: &mut Content| content.n2.is_empty() && content.n3.is_empty();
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
    use std::net::Ipv4Addr;

    use super::*;

    const SOMEBODY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2152);

    #[test]
    fn packets_that_find_no_room_are_counted() {
        let inbox = Inbox::default();
        for _ in 0..ROOM + 3 {
            inbox.add_n3(SOMEBODY, &[1]);
        }
        let content = inbox.take(Duration::ZERO);
        assert_eq!((content.n3.len(), content.lost), (ROOM, 3));
        let content = inbox.take(Duration::ZERO);
        assert_eq!((content.n3.len(), content.lost), (0, 0));
    }

    #[test]
    fn the_threads_hear_of_the_end() {
        let inbox = Inbox::default();
        inbox.end();
        inbox.take(Duration::ZERO);
        assert!(!inbox.is_open());
    }
}
