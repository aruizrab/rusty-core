//! How large messages are, and what is left of them when only a part goes on.

use std::time::Duration;

use rusty_core_codec::{
    gtpu,
    traffic::{Amount, Example, IpPacket, TunnelDatagram, amount_of},
};
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_limits::{Arrival, Size};

use crate::Message;

/// The IPv4 and UDP headers around each packet in a tunnel.
const AROUND_TUNNEL: u64 = 20 + 8;

/// How much a message is for a limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Load {
    /// Without the headers of tunnels.
    pub(super) amount: Amount,
    /// The octets of the headers around each packet.
    pub(super) header: u64,
    over: Duration,
}

impl Load {
    pub(super) fn of(message: &Message) -> Self {
        match message {
            Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
                Self::in_tunnel(datagram)
            }
            _ => {
                let packet = packet(message);
                Self {
                    amount: packet.map_or_else(|| one(signaling_octets(message)), IpPacket::amount),
                    header: 0,
                    over: over(packet.and_then(|packet| packet.stands_for)),
                }
            }
        }
    }

    fn in_tunnel(datagram: &TunnelDatagram) -> Self {
        let all = datagram.octets.len();
        // Signaling of tunnels has no packet inside.
        let inside = match gtpu::Packet::decode(&datagram.octets).map(|packet| packet.message) {
            Ok(gtpu::Message::Data(inside)) => inside.len(),
            _ => all,
        };
        Self {
            amount: amount_of(datagram.stands_for, inside),
            // Every packet that this one stands for would have had such headers of its own.
            header: (all - inside) as u64 + AROUND_TUNNEL,
            over: over(datagram.stands_for),
        }
    }

    /// The octets of one packet with its headers, or of a message.
    pub(super) fn of_one(self) -> u64 {
        // Some signaling has no size.
        octets_of_one(self.amount) + self.header
    }

    /// The octets with all headers.
    pub(super) const fn octets(self) -> u64 {
        let headers = self.amount.packets.saturating_mul(self.header);
        self.amount.octets.saturating_add(headers)
    }

    /// The same for a rate.
    pub(super) fn traffic(self) -> Example {
        Example {
            over_ns: u32::try_from(self.over.as_nanos()).unwrap_or(u32::MAX),
            ..self.amount.into()
        }
    }

    pub(super) fn arrival(self) -> Arrival {
        Arrival {
            size: Size::burst(self.octets(), self.of_one()),
            over: self.over,
        }
    }

    /// As many of its packets as have room, from the first one on.
    pub(super) fn fitting(self, room: u64) -> Option<Self> {
        if self.octets() <= room {
            return Some(self);
        }
        let packets = room / self.of_one().max(1);
        let octets = packets.saturating_mul(octets_of_one(self.amount));
        let amount = Amount {
            packets,
            octets: octets.min(self.amount.octets),
        };
        (packets > 0).then_some(Self { amount, ..self })
    }
}

const fn one(octets: u64) -> Amount {
    Amount { packets: 1, octets }
}

fn over(stands_for: Option<Example>) -> Duration {
    Duration::from_nanos(stands_for.map_or(0, |example| example.over_ns.into()))
}

/// The octets of each packet but the last, which can be smaller.
fn octets_of_one(amount: Amount) -> u64 {
    amount.octets.div_ceil(amount.packets.max(1))
}

/// Changes a message for a burst to one for a part of it: so many octets, after so many others. Both count the
/// `header` of each packet.
pub(super) fn cut(message: &mut Message, header: u64, before: u64, octets: u64) {
    // A single packet is never cut.
    let Some(example) = stands_for_mut(message).and_then(Option::as_mut) else {
        return;
    };
    let all = example.amount;
    let load = Load {
        amount: all,
        header,
        over: Duration::ZERO,
    };
    let [each, each_with_header] = [octets_of_one(all), load.of_one().max(1)];
    let packets_before = before / each_with_header;
    // If the sizes of packets are uneven, the average can be more than what is left.
    let octets_before = packets_before.saturating_mul(each).min(all.octets);
    let left = Amount {
        packets: all.packets.saturating_sub(packets_before),
        octets: all.octets - octets_before,
    };
    example.amount = if before.saturating_add(octets) < load.octets() {
        let packets = octets / each_with_header;
        Amount {
            packets,
            octets: packets.saturating_mul(each).min(left.octets),
        }
    } else {
        left
    };
    let packets_before = u32::try_from(packets_before).unwrap_or(u32::MAX);
    example.before = example.before.saturating_add(packets_before);
}

/// The packets of a burst went through a limit over this time.
pub(super) fn sent_over(message: &mut Message, over: Duration) {
    if let Some(example) = stands_for_mut(message).and_then(Option::as_mut) {
        example.over_ns = u32::try_from(over.as_nanos()).unwrap_or(u32::MAX);
    }
}

/// What a message stands for, if it is an example.
pub(super) fn stands_for(message: &Message) -> Option<Example> {
    match message {
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            datagram.stands_for
        }
        _ => packet(message)?.stands_for,
    }
}

/// The same to change it. There is no such place for signaling.
pub(super) const fn stands_for_mut(message: &mut Message) -> Option<&mut Option<Example>> {
    match message {
        Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. })
        | Message::N6(packet) => Some(&mut packet.stands_for),
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            Some(&mut datagram.stands_for)
        }
        _ => None,
    }
}

/// The user packet in a message outside of tunnels.
pub(super) const fn packet(message: &Message) -> Option<&IpPacket> {
    match message {
        Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. })
        | Message::N6(packet) => Some(packet),
        _ => None,
    }
}

/// The octets that a message really has, however many it stands for. What has no encoded form counts with
/// nothing.
pub(crate) fn encoded_octets(message: &Message) -> usize {
    match message {
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            datagram.octets.len()
        }
        Message::UplinkNotSent(Uplink::Data { packet, .. })
        | Message::DownlinkNotSent(Downlink::Data { packet, .. }) => packet.octets.len(),
        _ => match packet(message) {
            Some(packet) => packet.octets.len(),
            None => usize::try_from(signaling_octets(message)).unwrap_or(usize::MAX),
        },
    }
}

/// Only NAS messages are encoded on the radio, so nothing else there has a size.
fn signaling_octets(message: &Message) -> u64 {
    let octets = match message {
        Message::Uplink(Uplink::Connect { nas, .. } | Uplink::Nas(nas))
        | Message::Downlink(Downlink::Nas(nas)) => &nas.0,
        Message::N2(octets) | Message::Xn(octets) => octets,
        Message::N4(datagram) => &datagram.0,
        _ => return 0,
    };
    octets.len() as u64
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::gtpu::Packet;
    use rusty_core_types::Teid;

    use super::*;

    fn burst(packets: u64, octets: u64) -> Message {
        let amount = Amount { packets, octets };
        Message::N6(IpPacket {
            octets: vec![0; 60],
            stands_for: Some(amount.into()),
            departure: None,
        })
    }

    #[test]
    fn parts_are_together_as_much_as_the_whole() {
        for (packets, octets) in [(10, 1000), (10, 951), (100, 2801), (3, 250), (1, 77)] {
            for header in [0, 44] {
                let whole = burst(packets, octets);
                let load = Load {
                    header,
                    ..Load::of(&whole)
                };
                let part = 3 * load.of_one();
                let (mut before, mut sum) = (0, Amount::default());
                while before < load.octets() {
                    let mut message = whole.clone();
                    let octets = part.min(load.octets() - before);
                    cut(&mut message, header, before, octets);
                    let example = stands_for(&message).unwrap();
                    assert_eq!(u64::from(example.before), sum.packets);
                    sum.packets += example.amount.packets;
                    sum.octets += example.amount.octets;
                    before += octets;
                }
                assert_eq!(sum, Amount { packets, octets });
            }
        }
    }

    #[test]
    fn a_tunnel_costs_the_same_for_every_packet() {
        let inside = Packet {
            teid: Teid(1),
            sequence: None,
            container: None,
            message: gtpu::Message::Data(&[0; 100]),
        };
        let mut datagram = TunnelDatagram::new(inside.encode().unwrap());
        // GTP-U has 8 octets without options (TS 29.281 §5.1).
        let one = 100 + 8 + 28;
        assert_eq!(Load::of(&Message::N3(datagram.clone())).octets(), one);
        let amount = Amount {
            packets: 7,
            octets: 700,
        };
        datagram.stands_for = Some(amount.into());
        let load = Load::of(&Message::N3(datagram));
        assert_eq!((load.octets(), load.of_one()), (7 * one, one));
        assert_eq!(load.amount, amount);
        assert_eq!(load.fitting(one - 1), None);
        assert_eq!(load.fitting(3 * one).unwrap().amount.packets, 3);
    }
}
