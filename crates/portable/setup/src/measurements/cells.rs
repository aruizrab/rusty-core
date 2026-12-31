//! The connections and data sessions of each gNB, and what is lost between gNBs and UPFs.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_codec::{
    gtpu,
    ngap::Cause,
    traffic::{TunnelDatagram, amount_of},
};
use rusty_core_gnb as gnb;
use rusty_core_node::{EventId, NodeId};
use rusty_core_sim::pairs;
use rusty_core_types::Gather as _;
use serde::{Deserialize, Serialize};

use super::{
    Add, AddOf, Measurement, Part,
    count::{Counter, Gauge, Now},
};

/// Each gNB of the simulation.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Cells {
    #[serde(with = "pairs")]
    gnbs: BTreeMap<NodeId, OfGnb>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct OfGnb {
    /// The phones that use its radio. Those that rest do not.
    phones: BTreeSet<NodeId>,
    connected: Gauge,
    /// Phones that it turned away, from the first one on.
    rejected: Option<Counter>,
    #[serde(with = "pairs")]
    sessions_not_set_up: BTreeMap<Cause, Counter>,
    /// Packets that a UPF sent and that did not get here, from the first one on.
    lost: Option<Counter>,
}

impl Cells {
    pub(super) fn new(gnbs: impl Iterator<Item = NodeId>) -> Self {
        Self {
            gnbs: gnbs.map(|gnb| (gnb, OfGnb::default())).gather(),
        }
    }

    pub(super) fn reported(&mut self, gnb: NodeId, report: &gnb::Event, now: Now) {
        match report {
            gnb::Event::PhoneConnected { phone, .. }
            | gnb::Event::PhoneArrived { phone, .. }
            | gnb::Event::PhoneResumed { phone, .. } => {
                let of = self.of(gnb);
                of.phones.insert(*phone);
                of.count_phones(now);
            }
            // One that was told to go to another cell does not come back without connecting again.
            gnb::Event::PhoneReleased { phone, .. }
            | gnb::Event::PhoneSentAway { phone, .. }
            | gnb::Event::PhoneRests { phone } => {
                let of = self.of(gnb);
                of.phones.remove(phone);
                of.count_phones(now);
            }
            gnb::Event::PhoneRejected { .. } => {
                let rejected = &mut self.of(gnb).rejected;
                rejected.get_or_insert_default().add(1, now);
            }
            gnb::Event::SessionNotSetUp { cause, .. } => {
                let failures = &mut self.of(gnb).sessions_not_set_up;
                failures.entry(*cause).or_default().add(1, now);
            }
            _ => {}
        }
    }

    fn of(&mut self, gnb: NodeId) -> &mut OfGnb {
        self.gnbs.entry(gnb).or_default()
    }

    /// Packets for this gNB are lost on N3.
    pub(super) fn lost(&mut self, gnb: NodeId, packets: u64, now: Now) {
        // One that is not simulated counts for itself.
        if let Some(of) = self.gnbs.get_mut(&gnb) {
            of.lost.get_or_insert_default().add(packets, now);
        }
    }

    pub(super) fn restarted(&mut self, gnb: NodeId, now: Now) {
        if let Some(of) = self.gnbs.get_mut(&gnb) {
            of.phones.clear();
            of.count_phones(now);
        }
    }

    pub(super) fn close(&mut self, start: u64, end: u64, add: AddOf<'_>) {
        for (gnb, of) in &mut self.gnbs {
            of.close(start, end, &mut |what, part, value| {
                add(*gnb, what, part, value);
            });
        }
    }
}

impl OfGnb {
    fn count_phones(&mut self, now: Now) {
        self.connected.set(self.phones.len() as u64, now);
    }

    fn close(&mut self, start: u64, end: u64, add: Add<'_>) {
        let (mean, max) = self.connected.close(start, end);
        add(Measurement::ConnectionsMean, Part::Whole, mean);
        add(Measurement::ConnectionsMax, Part::Whole, max);
        for (what, counter) in [
            (Measurement::ConnectionsRejected, &mut self.rejected),
            (Measurement::PacketsLostToGnb, &mut self.lost),
        ] {
            if let Some(counter) = counter {
                add(what, Part::Whole, counter.close());
            }
        }
        for (cause, failures) in &mut self.sessions_not_set_up {
            let part = Part::NotSetUp(*cause);
            add(Measurement::SetupFailures, part, failures.close());
        }
    }
}

/// The user packets of the last message on N3. What strikes it comes right after it, and does not say what is in it.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(super) struct LastSent(Option<(EventId, NodeId, u64)>);

impl LastSent {
    /// Something was sent, if on N3 this datagram.
    pub(super) fn sent(&mut self, event: EventId, to: NodeId, datagram: Option<&TunnelDatagram>) {
        self.0 = datagram.map(|datagram| (event, to, packets_in(datagram)));
    }

    /// To whom it went, and how many packets it stands for. It is lost only once.
    pub(super) fn take(&mut self) -> Option<(NodeId, u64)> {
        self.0.take().map(|(_, to, packets)| (to, packets))
    }

    /// Whether this event sent signaling of a tunnel.
    pub(super) fn is_signaling(self, event: Option<EventId>) -> bool {
        self.0
            .is_some_and(|(sent, _, packets)| Some(sent) == event && packets == 0)
    }
}

/// How many user packets this stands for. None if it is signaling of the tunnel.
pub(super) fn packets_in(datagram: &TunnelDatagram) -> u64 {
    match gtpu::Packet::decode(&datagram.octets).map(|packet| packet.message) {
        Ok(gtpu::Message::Data(_)) => amount_of(datagram.stands_for, 0).packets,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::ngap::{CauseRadioNetwork, RanUeNgapId};
    use rusty_core_gnb::{Event, ReleaseReason, ResumeCause};
    use rusty_core_types::PduSessionId;

    use super::*;

    const GNB: NodeId = NodeId::new(100, 1);
    const PHONE: NodeId = NodeId::new(200, 1);
    const OTHER: NodeId = NodeId::new(200, 2);
    const SECOND: u64 = 1_000_000_000;

    fn now(time: u64) -> Now {
        Now {
            time,
            event: serde_json::from_value(time.into()).unwrap(),
        }
    }

    /// What is not 0 of the next interval.
    fn closed(cells: &mut Cells, start: u64) -> Vec<(Measurement, Part, u64)> {
        let mut values = Vec::new();
        cells.close(start, start + SECOND, &mut |_, what, part, (value, _)| {
            if value > 0 {
                values.push((what, part, value));
            }
        });
        values
    }

    fn most(cells: &mut Cells, start: u64) -> u64 {
        let values = closed(cells, start).into_iter();
        let mut values = values.filter(|(what, ..)| *what == Measurement::ConnectionsMax);
        values.next().map_or(0, |(.., value)| value)
    }

    #[test]
    fn only_phones_that_use_the_radio_are_connected() {
        let ran_ue_id = RanUeNgapId(1);
        let connected = |phone| Event::PhoneConnected { phone, ran_ue_id };
        let phone = PHONE;
        let ways = [
            Event::PhoneRests { phone },
            Event::PhoneSentAway { phone, to: GNB },
            Event::PhoneReleased {
                phone,
                ran_ue_id,
                reason: ReleaseReason::PhoneLost,
            },
        ];
        for leaves in ways {
            let mut cells = Cells::new([GNB].into_iter());
            cells.reported(GNB, &connected(PHONE), now(1));
            // Twice is the same phone.
            cells.reported(GNB, &connected(PHONE), now(2));
            cells.reported(GNB, &connected(OTHER), now(3));
            assert_eq!(most(&mut cells, 0), 2);
            cells.reported(GNB, &leaves, now(SECOND));
            assert_eq!(most(&mut cells, SECOND), 2, "at the start of the interval");
            assert_eq!(most(&mut cells, 2 * SECOND), 1, "{leaves:?}");
            let comes = [
                Event::PhoneResumed {
                    phone,
                    from: None,
                    cause: ResumeCause::Called,
                },
                Event::PhoneArrived { phone, ran_ue_id },
            ];
            for comes in comes {
                let mut cells = cells.clone();
                cells.reported(GNB, &comes, now(3 * SECOND));
                assert_eq!(most(&mut cells, 3 * SECOND), 2, "{comes:?}");
            }
            cells.restarted(GNB, now(3 * SECOND));
            closed(&mut cells, 3 * SECOND);
            assert_eq!(closed(&mut cells, 4 * SECOND), []);
        }
    }

    #[test]
    fn each_failed_session_has_its_cause() {
        let mut cells = Cells::new([GNB].into_iter());
        let cause = Cause::RadioNetwork(CauseRadioNetwork::MultiplePduSessionIdInstances);
        let failed = Event::SessionNotSetUp {
            phone: PHONE,
            session: PduSessionId::new(1).unwrap(),
            cause,
        };
        cells.reported(GNB, &failed, now(1));
        cells.reported(GNB, &failed, now(2));
        let part = Part::NotSetUp(cause);
        assert_eq!(
            closed(&mut cells, 0),
            [(Measurement::SetupFailures, part, 2)]
        );
        // From then on there is a value for this cause, also if it is 0.
        let mut count = 0;
        cells.close(SECOND, 2 * SECOND, &mut |_, what, _, _| {
            count += u32::from(what == Measurement::SetupFailures);
        });
        assert_eq!(count, 1);
    }

    #[test]
    fn a_gnb_that_is_not_simulated_is_not_measured() {
        let mut cells = Cells::new([].into_iter());
        cells.lost(GNB, 5, now(1));
        assert_eq!(closed(&mut cells, 0), []);
    }
}
