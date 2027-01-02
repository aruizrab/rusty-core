//! What a UPF at the data network exchanges with other UPFs (TS 28.552 §5.4.4).

use rusty_core_codec::{
    gtpu::{self, PduSessionContainer},
    traffic::TunnelDatagram,
};
use rusty_core_upf::{self as upf, Role};
use serde::{Deserialize, Serialize};

use super::{
    Add, Measurement, Part, Volume,
    count::{Now, Times},
};
use crate::Message;

/// The traffic and the delays of one UPF.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Paths {
    /// Whether it reaches the data network. Otherwise it is never the anchor of a session.
    can_be_anchor: bool,
    received: Volume,
    sent: Volume,
    as_anchor: Times,
    in_between: Times,
    now: Handling,
}

/// The input that a UPF handles now. What it does with a packet shows whether it is the anchor of the
/// session.
#[derive(Clone, Default, Serialize, Deserialize)]
enum Handling {
    /// A packet of a phone, and when it came. `is_counted` is false if it came from another UPF.
    FromPhone {
        datagram: TunnelDatagram,
        then: Now,
        is_counted: bool,
    },
    /// A packet from the data network.
    FromNetwork,
    #[default]
    Other,
}

fn is_from_phone(datagram: &TunnelDatagram) -> bool {
    let packet = gtpu::Packet::decode(&datagram.octets);
    packet.is_ok_and(|packet| matches!(packet.container, Some(PduSessionContainer::Uplink { .. })))
}

impl Paths {
    pub(super) fn new(can_be_anchor: bool) -> Self {
        Self {
            can_be_anchor,
            ..Self::default()
        }
    }

    /// The UPF does something because of this message, or for another reason.
    pub(super) fn handles(&mut self, message: Option<Message>, now: Now) {
        self.now = match message {
            Some(Message::N9(datagram)) if is_from_phone(&datagram) => Handling::FromPhone {
                datagram,
                then: now,
                is_counted: false,
            },
            Some(Message::N3(datagram)) => Handling::FromPhone {
                datagram,
                then: now,
                is_counted: true,
            },
            Some(Message::N6(_)) => Handling::FromNetwork,
            _ => Handling::Other,
        };
    }

    /// Returns a packet of a phone if this shows that the UPF is the anchor of its session, and when it came.
    pub(super) fn sent(&mut self, message: &Message, now: Now) -> Option<(TunnelDatagram, Now)> {
        match message {
            Message::N6(_) => return self.is_anchor(),
            Message::N9(datagram) if matches!(self.now, Handling::FromNetwork) => {
                self.sent.add(datagram, now);
            }
            _ => {}
        }
        None
    }

    /// Returns the same as [`Self::sent`].
    pub(super) fn reported(
        &mut self,
        report: &upf::Event,
        now: Now,
    ) -> Option<(TunnelDatagram, Now)> {
        match report {
            upf::Event::Dropped { .. }
            | upf::Event::Stopped { .. }
            | upf::Event::AboveRate { .. }
                if self.can_be_anchor =>
            {
                return self.is_anchor();
            }
            upf::Event::PathMeasured {
                role, round_trip, ..
            } => {
                let times = match role {
                    Role::Anchor => &mut self.as_anchor,
                    Role::Intermediate => &mut self.in_between,
                };
                times.add(
                    u64::try_from(round_trip.as_nanos()).unwrap_or(u64::MAX),
                    now,
                );
            }
            _ => {}
        }
        None
    }

    /// The packet of a phone does not go on to another UPF. One that is dropped counts here, as
    /// it does on N3, even if the UPF would have passed it on: with its tunnel gone, nobody knows.
    fn is_anchor(&mut self) -> Option<(TunnelDatagram, Now)> {
        let Handling::FromPhone {
            datagram,
            then,
            is_counted,
        } = std::mem::take(&mut self.now)
        else {
            return None;
        };
        if !is_counted {
            self.received.add(&datagram, then);
        }
        Some((datagram, then))
    }

    pub(super) fn close(&mut self, add: Add<'_>) {
        self.received
            .close([Measurement::N9PacketsIn, Measurement::N9OctetsIn], add);
        self.sent
            .close([Measurement::N9PacketsOut, Measurement::N9OctetsOut], add);
        for (times, what) in [
            (&mut self.as_anchor, Measurement::AnchorDelayMean),
            (&mut self.in_between, Measurement::IntermediateDelayMean),
        ] {
            if let Some(mean) = times.close_microseconds() {
                add(what, Part::Whole, mean);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::{
        gtpu::{Downlink, Packet, Uplink},
        pfcp::Seid,
        rate::Way,
        traffic::{Amount, IpPacket},
    };
    use rusty_core_types::{Qfi, Teid};
    use rusty_core_upf::DropReason;

    use super::*;

    fn now() -> Now {
        let event = serde_json::from_value(1.into()).unwrap();
        Now { time: 0, event }
    }

    /// A user packet between two UPFs.
    fn packet(container: PduSessionContainer) -> Message {
        let packet = Packet {
            teid: Teid(1),
            sequence: None,
            container: Some(container),
            message: gtpu::Message::Data(&[0; 40]),
        };
        Message::N9(TunnelDatagram::new(packet.encode().unwrap()))
    }

    /// How many packets of others count as received and as sent.
    fn counts(paths: &mut Paths) -> [u64; 2] {
        let mut counts = [0; 2];
        paths.close(&mut |what, _, (value, _)| match what {
            Measurement::N9PacketsIn => counts[0] = value,
            Measurement::N9PacketsOut => counts[1] = value,
            _ => {}
        });
        counts
    }

    #[test]
    fn only_packets_of_an_anchor_count() {
        let flow = Qfi::new(1).unwrap();
        let up = || packet(PduSessionContainer::Uplink(Uplink::new(flow)));
        let down = || packet(PduSessionContainer::Downlink(Downlink::new(flow)));
        let network = || {
            Message::N6(IpPacket {
                octets: vec![0; 40],
                stands_for: None,
                departure: None,
            })
        };
        let amount = Amount {
            packets: 1,
            octets: 40,
        };
        let (session, phone, way) = (Seid(1), None, Way::Uplink);
        let dropped = upf::Event::Dropped {
            session: None,
            reason: DropReason::NoRoute,
            amount,
        };
        let stopped = upf::Event::Stopped {
            session,
            phone,
            way,
            amount,
        };
        let above_rate = upf::Event::AboveRate {
            session,
            phone,
            way,
            flow: None,
            amount,
        };

        for report in [&dropped, &stopped, &above_rate] {
            for (can_be_anchor, expected) in [(true, [1, 0]), (false, [0, 0])] {
                let mut paths = Paths::new(can_be_anchor);
                paths.handles(Some(up()), now());
                paths.reported(report, now());
                assert_eq!(counts(&mut paths), expected, "{report:?}");
            }
        }

        let mut paths = Paths::new(true);
        paths.handles(Some(up()), now());
        let arrived = paths.sent(&network(), now());
        assert!(arrived.is_some());
        assert_eq!(counts(&mut paths), [1, 0]);
        // One from a gNB is for the anchor too, but did not come over N9.
        let Message::N9(from_gnb) = up() else {
            unreachable!("it goes there");
        };
        paths.handles(Some(Message::N3(from_gnb.clone())), now());
        let arrived = paths.sent(&network(), now());
        assert_eq!(arrived.map(|(datagram, _)| datagram), Some(from_gnb));
        assert_eq!(counts(&mut paths), [0, 0]);
        paths.handles(Some(network()), now());
        paths.sent(&down(), now());
        assert_eq!(counts(&mut paths), [0, 1]);
        // It passes these on, and drops another one later.
        paths.handles(Some(up()), now());
        assert!(paths.sent(&up(), now()).is_none());
        paths.handles(None, now());
        paths.reported(&dropped, now());
        paths.handles(Some(down()), now());
        paths.sent(&down(), now());
        assert_eq!(counts(&mut paths), [0, 0]);
    }
}
