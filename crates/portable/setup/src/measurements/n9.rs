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
    /// A packet of a phone from another UPF, that has not been counted, and when it came.
    FromUpf(TunnelDatagram, Now),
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

    pub(super) fn got(&mut self, message: Message, now: Now) {
        self.now = match message {
            Message::N9(datagram) if is_from_phone(&datagram) => Handling::FromUpf(datagram, now),
            Message::N6(_) => Handling::FromNetwork,
            _ => Handling::Other,
        };
    }

    /// The UPF does something for another reason than a message.
    pub(super) fn got_nothing(&mut self) {
        self.now = Handling::Other;
    }

    pub(super) fn sent(&mut self, message: &Message, now: Now) {
        match message {
            Message::N6(_) => self.is_anchor(),
            Message::N9(datagram) if matches!(self.now, Handling::FromNetwork) => {
                self.sent.add(datagram, now);
            }
            _ => {}
        }
    }

    pub(super) fn reported(&mut self, report: &upf::Event, now: Now) {
        match report {
            upf::Event::Dropped { .. } if self.can_be_anchor => self.is_anchor(),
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
    }

    /// The packet from another UPF does not go on to a third one. One that is dropped counts here, as
    /// it does on N3, even if the UPF would have passed it on: with its tunnel gone, nobody knows.
    fn is_anchor(&mut self) {
        if let Handling::FromUpf(datagram, then) = std::mem::take(&mut self.now) {
            self.received.add(&datagram, then);
        }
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
