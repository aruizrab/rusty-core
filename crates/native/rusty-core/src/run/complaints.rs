//! Messages for the user about what others send too much of, or should not send. There are few,
//! however often that happens.

use std::net::IpAddr;
use std::time::Duration;

/// The shortest time between two reports.
const PAUSE: Duration = Duration::from_secs(1);

/// Who is not on the list of gNBs, and tried all the same.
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
    /// How many connections were refused because there are too many.
    pub(super) crowded: u64,
    /// Those who tried to connect.
    pub(super) on_n2: Strangers,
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
            crowded,
            on_n2,
            on_n3,
            ..
        } = self;
        if *lost > 0 {
            let text = format!("lost {lost} packets, because the core is too slow");
            texts.push(("n3", text));
        }
        if *crowded > 0 {
            let text = format!("refused {crowded} connections, because there are too many");
            texts.push(("n2", text));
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
                complaints.crowded += 1;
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
        assert_eq!(report(true, 0).len(), 4);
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
                "n2",
                "refused 2 connections, because there are too many".to_owned(),
            ),
            ("n2", refused("connections")),
            ("n3", refused("packets")),
        ];
        assert_eq!(report(false, 1000), expected);
        assert_eq!(report(false, 3000), []);
    }
}
