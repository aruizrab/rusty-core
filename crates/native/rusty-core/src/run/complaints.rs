//! Messages for the user about what others send too much of, or should not send. There are few,
//! however often that happens.

use std::net::IpAddr;
use std::time::Duration;

/// The shortest time between two reports.
const PAUSE: Duration = Duration::from_secs(1);

/// Addresses with which something was refused.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Strangers {
    count: u64,
    last: Option<IpAddr>,
}

impl Strangers {
    pub(super) fn add(&mut self, address: IpAddr) {
        self.count += 1;
        self.last = Some(address);
    }

    /// Adds those of `other`, which are later, and leaves none there.
    pub(super) fn take(&mut self, other: &mut Self) {
        self.count += std::mem::take(&mut other.count);
        self.last = other.last.take().or(self.last);
    }
}

/// What the user does not know yet.
#[derive(Default)]
pub(super) struct Complaints {
    /// How many packets on N3 found no room.
    pub(super) lost: u64,
    /// The same on N6.
    pub(super) lost_on_n6: u64,
    /// Where phones wanted to go and are not let.
    pub(super) closed: Strangers,
    /// Where phones sent packets to the port of GTP-U.
    pub(super) tunnels: Strangers,
    /// How many packets of phones were of a kind that cannot leave.
    pub(super) unsupported: u64,
    /// Those who tried to connect.
    pub(super) on_n2: Strangers,
    /// Addresses of which those who tried to connect did not show that they have them.
    pub(super) unproven: Strangers,
    /// Those who sent packets of phones.
    pub(super) on_n3: Strangers,
    /// When there can be a report again.
    next: Duration,
}

impl Complaints {
    /// Returns what to tell the user at this time, with the interface that it is about.
    pub(super) fn report(&mut self, now: Duration) -> Vec<(&'static str, String)> {
        let mut texts = Vec::new();
        if now < self.next {
            return texts;
        }
        let Self {
            lost,
            lost_on_n6,
            closed,
            tunnels,
            unsupported,
            on_n2,
            unproven,
            on_n3,
            next: _,
        } = self;
        for (interface, lost) in [("n3", lost), ("n6", lost_on_n6)] {
            if *lost > 0 {
                let text = format!("lost {lost} packets, because the core is too slow");
                texts.push((interface, text));
            }
        }
        if let Some(last) = closed.last {
            let count = closed.count;
            let text = format!(
                "refused packets to addresses that are not open to phones: {count}, the last to \
                 {last}"
            );
            texts.push(("n6", text));
        }
        if let Some(last) = tunnels.last {
            let count = tunnels.count;
            let text = format!(
                "refused packets to UDP port 2152, which is closed to phones at every address: \
                 {count}, the last to {last}"
            );
            texts.push(("n6", text));
        }
        if let Some(last) = unproven.last {
            let count = unproven.count;
            let text = format!(
                "refused connections that asked to be reached at an address that they have not shown \
                 to be theirs, see docs/sctp.md: {count}, the last for {last}"
            );
            texts.push(("n2", text));
        }
        if *unsupported > 0 {
            let text = format!(
                "dropped {unsupported} packets of a kind that cannot leave, see docs/run.md"
            );
            texts.push(("n6", text));
        }
        for (interface, what, strangers) in [("n2", "connections", on_n2), ("n3", "packets", on_n3)]
        {
            let Strangers { count, last } = strangers;
            if let Some(last) = last {
                let text = format!(
                    "refused {what} from addresses that are not on the list of gNBs: {count}, the \
                     last from {last}"
                );
                texts.push((interface, text));
            }
        }
        if !texts.is_empty() {
            *self = Self {
                next: now + PAUSE,
                ..Self::default()
            };
        }
        texts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flood_is_reported_once_a_second() {
        let mut complaints = Complaints::default();
        let mut report = |is_flood: bool, millis| {
            if is_flood {
                complaints.lost += 1;
                complaints.lost_on_n6 += 2;
                complaints.closed.add([10, 0, 0, 1].into());
                complaints.tunnels.add([192, 0, 2, 9].into());
                complaints.unproven.add([192, 0, 2, 8].into());
                complaints.unsupported += 3;
                for last in 1..=2 {
                    let mut strangers = Strangers::default();
                    strangers.add([192, 0, 2, last].into());
                    complaints.on_n2.take(&mut strangers);
                    complaints.on_n3.add([192, 0, 2, last].into());
                    assert_eq!(strangers, Strangers::default());
                }
            }
            complaints.report(Duration::from_millis(millis))
        };
        assert_eq!(report(true, 0).len(), 8);
        assert_eq!(report(true, 1), []);
        assert_eq!(report(true, 999), []);
        let refused = |what| {
            format!(
                "refused {what} from addresses that are not on the list of gNBs: 4, the last from \
                 192.0.2.2"
            )
        };
        let expected = [
            (
                "n3",
                "lost 2 packets, because the core is too slow".to_owned(),
            ),
            (
                "n6",
                "lost 4 packets, because the core is too slow".to_owned(),
            ),
            (
                "n6",
                "refused packets to addresses that are not open to phones: 2, the last to 10.0.0.1"
                    .to_owned(),
            ),
            (
                "n6",
                "refused packets to UDP port 2152, which is closed to phones at every address: 2, \
                 the last to 192.0.2.9"
                    .to_owned(),
            ),
            (
                "n2",
                "refused connections that asked to be reached at an address that they have not shown \
                 to be theirs, see docs/sctp.md: 2, the last for 192.0.2.8"
                    .to_owned(),
            ),
            (
                "n6",
                "dropped 6 packets of a kind that cannot leave, see docs/run.md".to_owned(),
            ),
            ("n2", refused("connections")),
            ("n3", refused("packets")),
        ];
        assert_eq!(report(false, 1000), expected);
        assert_eq!(report(false, 3000), []);
    }
}
