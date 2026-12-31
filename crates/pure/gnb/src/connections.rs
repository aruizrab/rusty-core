//! The phones that are connected, and the numbers that N2 has for them.

use alloc::vec::Vec;

use rusty_core_codec::{
    nas::Pdu,
    ngap::{AmfUeNgapId, CauseRadioNetwork, NasPdu, RanUeNgapId},
    rate::BothWays,
    session::Ambr,
};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::{
    Gather as _, PduSessionId,
    collections::{BTreeMap, BTreeSet},
    mix,
};
use serde::{Deserialize, Serialize};

use crate::slice_rates::InSlices;

/// A connection of a phone. If the phone is gone, it only exists on N2, until the AMF
/// ends it there too. The same holds for a phone that is still at another gNB, until it arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Connection {
    /// `None` if the phone is gone or not there yet.
    pub(crate) phone: Option<NodeId>,
    /// The number that this gNB gave the phone.
    pub(crate) ran_id: RanUeNgapId,
    /// The number that the AMF gave it. The first answer of the AMF brings it.
    pub(crate) amf_id: Option<AmfUeNgapId>,
    /// Since when it is here.
    pub(crate) since: Time,
    /// The most that all its data sessions may use together, if the AMF or another gNB said so.
    pub(crate) limit: Option<Ambr>,
    /// What these sessions used of it so far, if the gNB keeps phones to it.
    #[serde(default)]
    pub(crate) used: BothWays,
    /// Whether it can use a second gNB.
    #[serde(default)]
    pub(crate) can_use_two: bool,
    /// Made of the message that it connected with, to know a copy.
    #[serde(default)]
    first: Option<u64>,
}

/// A number that differs for different messages, almost always. There is none for a message without
/// protection, because a phone may send the same one again. One with protection has a count, and our
/// phones use each count once. A phone may only use one again if it got no connection (TS 24.501
/// §4.4.3.1), and then the gNB has none to compare it with.
fn digest(NasPdu(octets): &NasPdu) -> Option<u64> {
    let Ok(Pdu::Protected(_)) = Pdu::decode(octets) else {
        return None;
    };
    let mixed = octets
        .iter()
        .fold(0, |mixed, it| mix(mixed ^ u64::from(*it)));
    Some(mixed)
}

/// What the gNB needs to ask the AMF again to let a phone go that is gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Lost {
    /// Runs until the next try.
    pub(crate) timer: TimerId,
    /// How often it expired already.
    pub(crate) expired: u8,
    /// The data sessions that the phone had.
    pub(crate) sessions: Vec<PduSessionId>,
}

/// All connections. Each phone and each number belongs to at most one.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(from = "Saved", into = "Saved")]
pub(crate) struct Connections {
    next_id: u32,
    /// The numbers of phones without a connection, for which this gNB is the second one.
    held: BTreeSet<RanUeNgapId>,
    by_ran_id: BTreeMap<RanUeNgapId, Connection>,
    by_amf_id: BTreeMap<AmfUeNgapId, RanUeNgapId>,
    by_phone: BTreeMap<NodeId, RanUeNgapId>,
    /// One entry for each connection whose phone is gone or not there yet.
    lost: BTreeMap<RanUeNgapId, Lost>,
    /// When each phone last sent or got something, if the gNB wants to know.
    last_used: BTreeMap<RanUeNgapId, Time>,
    /// What the phones may use in some slices. A phone that comes from another gNB can be there before its
    /// connection.
    pub(crate) in_slices: InSlices,
}

impl Connections {
    /// Gives no number again that was given before a restart.
    pub(crate) const fn count_on_from(&mut self, before: &Self) {
        self.next_id = before.next_id;
    }

    pub(crate) fn len(&self) -> usize {
        self.by_ran_id.len()
    }

    /// How many phones are there. Those that are gone or on their way do not count.
    pub(crate) fn phones(&self) -> usize {
        self.by_phone.len()
    }

    /// Connects a phone that is not connected, and gives it a number.
    ///
    /// Numbers count up, so that one is not used again soon after it became free
    /// (TS 38.413 §10.6).
    pub(crate) fn add(
        &mut self,
        phone: NodeId,
        first: &NasPdu,
        can_use_two: bool,
        now: Time,
    ) -> RanUeNgapId {
        let ran_id = self.reserve();
        self.insert(Connection {
            phone: Some(phone),
            ran_id,
            amf_id: None,
            since: now,
            limit: None,
            used: BothWays::default(),
            can_use_two,
            first: digest(first),
        });
        ran_id
    }

    /// Whether this is a copy of the message that the phone connected with.
    pub(crate) fn is_copy(&self, phone: NodeId, first: &NasPdu) -> bool {
        let digest = digest(first);
        digest.is_some() && self.of_phone(phone).is_some_and(|it| it.first == digest)
    }

    /// Takes a number for a phone that may get no connection.
    pub(crate) fn reserve(&mut self) -> RanUeNgapId {
        let is_used = |id| self.by_ran_id.contains_key(&id) || self.held.contains(&id);
        while is_used(RanUeNgapId(self.next_id)) {
            self.next_id = self.next_id.wrapping_add(1);
        }
        let ran_id = RanUeNgapId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        ran_id
    }

    /// Keeps a number from [`Self::reserve`] in use for a phone without a connection.
    pub(crate) fn hold(&mut self, ran_id: RanUeNgapId) {
        self.held.insert(ran_id);
    }

    /// Ends [`Self::hold`].
    pub(crate) fn let_go(&mut self, ran_id: RanUeNgapId) {
        self.held.remove(&ran_id);
    }

    /// Adds a phone that is still at another gNB, with a number from [`Self::reserve`]. The AMF has
    /// one for it already, which no other phone here may have.
    ///
    /// Call [`Self::wait_for`], [`Self::is_here`] or [`Self::remove`] next.
    pub(crate) fn expect(
        &mut self,
        ran_id: RanUeNgapId,
        amf_id: AmfUeNgapId,
        limit: Ambr,
        can_use_two: bool,
        now: Time,
    ) {
        self.insert(Connection {
            phone: None,
            ran_id,
            amf_id: Some(amf_id),
            since: now,
            limit: Some(limit),
            used: BothWays::default(),
            can_use_two,
            first: None,
        });
    }

    /// The AMF says how much the sessions of a phone may use together.
    pub(crate) fn set_limit(&mut self, ran_id: RanUeNgapId, limit: Ambr) {
        if let Some(connection) = self.by_ran_id.get_mut(&ran_id) {
            connection.limit = Some(limit);
        }
    }

    /// What a phone used so far of what its sessions may use together.
    pub(crate) fn used(&mut self, ran_id: RanUeNgapId) -> Option<&mut BothWays> {
        Some(&mut self.by_ran_id.get_mut(&ran_id)?.used)
    }

    /// Waits for a phone that is still at another gNB, like for the end of one that is gone.
    pub(crate) fn wait_for(&mut self, ran_id: RanUeNgapId, lost: Lost) {
        self.lost.insert(ran_id, lost);
    }

    /// A phone is there for which the gNB waited, and which has no other connection. Returns its
    /// numbers. The timer in [`Lost`] has to be stopped.
    pub(crate) fn arrive(
        &mut self,
        ran_id: RanUeNgapId,
        phone: NodeId,
        now: Time,
    ) -> Option<(AmfUeNgapId, RanUeNgapId, Lost)> {
        let connection = self.by_ran_id.get_mut(&ran_id)?;
        let amf_id = connection.amf_id?;
        let lost = self.lost.remove(&ran_id)?;
        connection.phone = Some(phone);
        connection.since = now;
        self.by_phone.insert(phone, ran_id);
        Some((amf_id, ran_id, lost))
    }

    /// A phone that [`Self::expect`] added is here already.
    pub(crate) fn is_here(&mut self, ran_id: RanUeNgapId, phone: NodeId) {
        if let Some(connection) = self.by_ran_id.get_mut(&ran_id) {
            connection.phone = Some(phone);
            self.by_phone.insert(phone, ran_id);
        }
    }

    fn insert(&mut self, connection: Connection) {
        let Connection {
            phone,
            ran_id,
            amf_id,
            since: _,
            limit: _,
            used: _,
            can_use_two: _,
            first: _,
        } = connection;
        self.by_ran_id.insert(ran_id, connection);
        if let Some(phone) = phone {
            self.by_phone.insert(phone, ran_id);
        }
        if let Some(amf_id) = amf_id {
            self.by_amf_id.insert(amf_id, ran_id);
        }
    }

    /// Finds the connection that a message of the AMF is about.
    ///
    /// The first message that names a connection also brings the number that the
    /// AMF gave it (TS 38.413 §8.6.2.2).
    ///
    /// # Errors
    ///
    /// If the numbers do not belong together (§10.6), with the cause to report.
    pub(crate) fn identify(
        &mut self,
        amf_id: AmfUeNgapId,
        ran_id: RanUeNgapId,
    ) -> Result<Connection, CauseRadioNetwork> {
        let connection = self
            .by_ran_id
            .get_mut(&ran_id)
            .ok_or(CauseRadioNetwork::UnknownLocalUeNgapId)?;
        if connection.amf_id.is_none() && !self.by_amf_id.contains_key(&amf_id) {
            connection.amf_id = Some(amf_id);
            self.by_amf_id.insert(amf_id, ran_id);
        }
        if connection.amf_id != Some(amf_id) {
            return Err(CauseRadioNetwork::InconsistentRemoteUeNgapId);
        }
        Ok(*connection)
    }

    pub(crate) fn of_phone(&self, phone: NodeId) -> Option<Connection> {
        let ran_id = self.by_phone.get(&phone)?;
        self.by_ran_id.get(ran_id).copied()
    }

    pub(crate) fn of_ran_id(&self, ran_id: RanUeNgapId) -> Option<Connection> {
        self.by_ran_id.get(&ran_id).copied()
    }

    pub(crate) fn of_amf_id(&self, amf_id: AmfUeNgapId) -> Option<Connection> {
        let ran_id = self.by_amf_id.get(&amf_id)?;
        self.by_ran_id.get(ran_id).copied()
    }

    /// All connections, also those whose phone is gone or on its way.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Connection> {
        self.by_ran_id.values()
    }

    /// The numbers of all connections, also of those whose phone is gone.
    pub(crate) fn all(&self) -> Vec<RanUeNgapId> {
        self.by_ran_id.keys().copied().collect()
    }

    /// Notes that a phone sends or gets something. From the first time on, the gNB wants to know.
    pub(crate) fn use_now(&mut self, ran_id: RanUeNgapId, now: Time) {
        self.last_used.insert(ran_id, now);
    }

    /// When a phone that is there last sent or got something.
    pub(crate) fn last_used(&self, ran_id: RanUeNgapId) -> Option<Time> {
        self.last_used.get(&ran_id).copied()
    }

    /// Forgets that until the phone sends or gets something again.
    pub(crate) fn note_quiet(&mut self, ran_id: RanUeNgapId) {
        self.last_used.remove(&ran_id);
    }

    /// Marks that a phone is gone. Its numbers stay in use.
    pub(crate) fn lose_phone(&mut self, phone: NodeId, lost: Lost) {
        let ran_id = self.by_phone.remove(&phone);
        if let Some(connection) = ran_id.and_then(|id| self.by_ran_id.get_mut(&id)) {
            connection.phone = None;
            self.last_used.remove(&connection.ran_id);
            self.lost.insert(connection.ran_id, lost);
        }
    }

    /// A phone that is gone, with the number that the AMF gave it.
    pub(crate) fn lost(&mut self, ran_id: RanUeNgapId) -> Option<(AmfUeNgapId, &mut Lost)> {
        let amf_id = self.by_ran_id.get(&ran_id)?.amf_id?;
        Some((amf_id, self.lost.get_mut(&ran_id)?))
    }

    /// Forgets a connection. If its phone was gone already, the timer in [`Lost`] has to be
    /// stopped.
    pub(crate) fn remove(&mut self, ran_id: RanUeNgapId) -> Option<(Connection, Option<Lost>)> {
        let connection = self.by_ran_id.remove(&ran_id)?;
        self.last_used.remove(&ran_id);
        self.in_slices.forget(ran_id);
        if let Some(phone) = connection.phone {
            self.by_phone.remove(&phone);
        }
        if let Some(amf_id) = connection.amf_id {
            self.by_amf_id.remove(&amf_id);
        }
        Some((connection, self.lost.remove(&ran_id)))
    }
}

/// What is saved of [`Connections`]. The rest follows from it.
#[derive(Serialize, Deserialize)]
struct Saved {
    next_id: u32,
    #[serde(default)]
    held: BTreeSet<RanUeNgapId>,
    connections: Vec<Connection>,
    lost: Vec<(RanUeNgapId, Lost)>,
    last_used: Vec<(RanUeNgapId, Time)>,
    #[serde(default)]
    in_slices: InSlices,
}

impl From<Connections> for Saved {
    fn from(all: Connections) -> Self {
        Self {
            next_id: all.next_id,
            held: all.held,
            connections: all.by_ran_id.into_values().collect(),
            lost: all.lost.into_iter().collect(),
            last_used: all.last_used.into_iter().collect(),
            in_slices: all.in_slices,
        }
    }
}

impl From<Saved> for Connections {
    fn from(saved: Saved) -> Self {
        let mut all = Self {
            next_id: saved.next_id,
            held: saved.held,
            lost: saved.lost.into_iter().gather(),
            last_used: saved.last_used.into_iter().gather(),
            in_slices: saved.in_slices,
            ..Self::default()
        };
        for connection in saved.connections {
            all.insert(connection);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_wrap_around_and_skip_those_in_use() {
        let mut connections = Connections::default();
        assert_eq!(
            connections.add(NodeId::new(1, 0), &NasPdu(Vec::new()), false, Time::ZERO),
            RanUeNgapId(0)
        );
        connections.next_id = u32::MAX;
        assert_eq!(
            connections.add(NodeId::new(1, 1), &NasPdu(Vec::new()), false, Time::ZERO),
            RanUeNgapId(u32::MAX)
        );
        assert_eq!(
            connections.add(NodeId::new(1, 2), &NasPdu(Vec::new()), false, Time::ZERO),
            RanUeNgapId(1)
        );
    }

    #[test]
    fn a_number_is_not_reused_at_once() {
        let mut connections = Connections::default();
        let first = connections.add(NodeId::new(1, 0), &NasPdu(Vec::new()), false, Time::ZERO);
        connections.remove(first);
        assert_ne!(
            connections.add(NodeId::new(1, 0), &NasPdu(Vec::new()), false, Time::ZERO),
            first
        );
    }
}
