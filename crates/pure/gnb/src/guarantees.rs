//! Which flows with a guaranteed rate a cell takes ([ADR 22](https://github.com/aruizrab/rusty-core/blob/main/docs/adr/0022-limits-and-congestion.md),
//! TS 23.501 §5.7.2.2 and §5.7.2.5).
//!
//! All guaranteed rates together are no more than the cell carries to and from phones that hear it as well as
//! possible, unless it carries less since. Then the gNB keeps to as many as it can, and the others count as if they had
//! none (§5.7.2.4). What a phone has at its second gNB does not count at the first one, and a second gNB that cannot
//! keep a rate gives the session back. A flow that finds no room takes that of less important ones, if that is enough. How a gNB counts and
//! which flows it ends is up to the operator (TS 38.413 §9.3.1.19).

use alloc::vec::Vec;
use core::cmp::Reverse;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, Cause, CauseRadioNetwork, NotifyTransfer, PduSessionResourceNotify, QosFlow,
        RanUeNgapId, SessionItem, Tunnel,
    },
    session::{ArpPriority, FlowRates},
    xnap,
};
use rusty_core_node::NodeId;
use rusty_core_types::{Gather as _, PduSessionId, Qfi, Snssai, collections::BTreeMap};

use crate::{Capacity, Ctx, Event, Gnb, Room};

const NO_ROOM: Cause = Cause::RadioNetwork(CauseRadioNetwork::RadioResourcesNotAvailable);
const NO_ROOM_IN_SLICE: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::ResourcesNotAvailableForTheSlice);
const FOR_ANOTHER: Cause = Cause::RadioNetwork(CauseRadioNetwork::ReleaseDueToPreEmption);

/// Guaranteed rates together, in bits per second.
#[derive(Clone, Copy, Default)]
struct Sum {
    downlink: u64,
    uplink: u64,
}

impl Sum {
    const fn with(self, rates: FlowRates) -> Self {
        Self {
            downlink: (self.downlink).saturating_add(rates.guaranteed_downlink.get()),
            uplink: self.uplink.saturating_add(rates.guaranteed_uplink.get()),
        }
    }

    const fn without(self, rates: FlowRates) -> Self {
        Self {
            downlink: (self.downlink).saturating_sub(rates.guaranteed_downlink.get()),
            uplink: self.uplink.saturating_sub(rates.guaranteed_uplink.get()),
        }
    }

    fn fits(self, capacity: Capacity) -> bool {
        capacity
            .downlink
            .is_none_or(|most| self.downlink <= most.get())
            && capacity.uplink.is_none_or(|most| self.uplink <= most.get())
    }
}

/// Where a flow is.
pub(crate) type Place = (RanUeNgapId, PduSessionId, Qfi);

/// A flow that has a place.
#[derive(Clone, Copy)]
struct Placed {
    phone: RanUeNgapId,
    session: PduSessionId,
    slice: Snssai,
    /// Where the session sends. No other session of the network does.
    uplink: Tunnel,
    flow: QosFlow,
    rates: FlowRates,
    /// Whether the second gNB of the phone has the session.
    is_elsewhere: bool,
}

impl Placed {
    fn is(&self, other: &Self) -> bool {
        let place = |it: &Self| (it.phone, it.session, it.flow.id);
        place(self) == place(other)
    }
}

/// Whether a flow is not in this list, which is sorted.
pub(crate) fn is_kept(not_kept: &[(Place, bool)], flow: Place) -> bool {
    not_kept.binary_search_by_key(&flow, |it| it.0).is_err()
}

impl Gnb {
    /// Changes what the cell carries. Flows that have a place keep it.
    pub const fn set_capacity(&mut self, capacity: Capacity) {
        self.config.capacity = capacity;
    }

    /// The cell carries something else now.
    pub(crate) const fn carry(&mut self, capacity: Capacity) {
        self.set_capacity(capacity);
        self.sessions.has_other_room = true;
    }

    /// How important the most important flow with a guaranteed rate is. Whoever wants the lowest looks for room first.
    pub(crate) fn importance(flows: &[QosFlow]) -> u8 {
        let flows = flows.iter().filter(|flow| flow.rates.is_some());
        let all = flows.map(|flow| flow.arp.priority.get());
        all.min().unwrap_or(u8::MAX)
    }

    /// Whether a flow with a guaranteed rate may not get in here, so that it matters who is first. Otherwise, data
    /// sessions stay in the order in which they come.
    pub(crate) fn can_be_full(&self) -> bool {
        self.config.capacity != Capacity::default() || !self.connections.in_slices.is_empty()
    }

    /// Whether the gNB keeps to the guaranteed rate of a flow, if it has one.
    #[must_use]
    pub fn keeps_rate(&self, phone: NodeId, session: PduSessionId, flow: Qfi) -> bool {
        self.not_kept.is_empty()
            || (self.id_of(phone)).is_none_or(|id| is_kept(&self.not_kept, (id, session, flow)))
    }

    /// Looks which guaranteed rates the gNB can keep, if that can have changed, and tells the SMF.
    pub(crate) fn check_guarantees(&mut self, ctx: &mut Ctx<'_>) {
        let has_changed = core::mem::take(&mut self.sessions.has_changed);
        let has_other_room = core::mem::take(&mut self.sessions.has_other_room)
            | core::mem::take(&mut self.seconds.has_moved);
        // A new flow never takes more than there is, so only another cell can have too little.
        let is_open = !self.not_kept.is_empty()
            && (has_changed || self.not_kept.iter().any(|(_, is_told)| !is_told));
        if !(has_other_room || is_open) {
            return;
        }
        if !self.can_be_full() && self.not_kept.is_empty() {
            return;
        }
        let mut placed = self.placed();
        // The most important ones first, and of those, the ones of the phones that came first.
        placed.sort_by_key(|it| (it.flow.arp.priority, it.phone, it.session, it.flow.id));
        let (mut sum, mut not_kept) = (Sum::default(), BTreeMap::new());
        let mut of_slices = BTreeMap::<(RanUeNgapId, Snssai), Sum>::new();
        let before: BTreeMap<_, _> = core::mem::take(&mut self.not_kept).into_iter().gather();
        for it in placed {
            // The second gNB keeps to the rate then, or gives the session back.
            let full = if it.is_elsewhere {
                None
            } else {
                self.take_place(&it, &mut sum, &mut of_slices)
            };
            let is_kept = full.is_none();
            let place = (it.phone, it.session, it.flow.id);
            let known = before.get(&place).copied();
            let was_told = known.unwrap_or_default();
            let is_told = if is_kept == was_told {
                self.tell_guarantee(&it, full, known.is_none(), ctx)
            } else {
                was_told
            };
            if !is_kept {
                not_kept.insert(place, is_told);
            }
        }
        self.not_kept = not_kept.into_iter().collect();
    }

    /// Adds a flow to those that the gNB keeps to, in the cell and in what its phone may use in the slice. Returns
    /// where there is no room for it, if so.
    fn take_place(
        &self,
        it: &Placed,
        of_cell: &mut Sum,
        of_slices: &mut BTreeMap<(RanUeNgapId, Snssai), Sum>,
    ) -> Option<Room> {
        let in_cell = of_cell.with(it.rates);
        if !in_cell.fits(self.config.capacity) {
            return Some(Room::Cell);
        }
        let of_slice = self.connections.in_slices.capacity(it.phone, it.slice);
        if let Some(of_slice) = of_slice {
            let place = (it.phone, it.slice);
            let before = of_slices.get(&place).copied().unwrap_or_default();
            let in_slice = before.with(it.rates);
            if !in_slice.fits(of_slice) {
                return Some(Room::SliceRate);
            }
            of_slices.insert(place, in_slice);
        }
        *of_cell = in_cell;
        None
    }

    /// Tells the SMF whether a guaranteed rate is kept (TS 38.413 §8.2.4.2), if it wants to know. It is not if
    /// something is `full`. Returns whether that is done. If not, the phone is on its way to or from this gNB.
    fn tell_guarantee(
        &mut self,
        it: &Placed,
        full: Option<Room>,
        is_new: bool,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Placed {
            phone: id,
            session,
            slice,
            flow,
            ..
        } = *it;
        let is_kept = full.is_none();
        let emit = |phone, ctx: &mut Ctx<'_>| {
            let (flow, importance) = (flow.id, flow.arp.priority);
            ctx.emit(|| {
                let Some(full) = full else {
                    return Event::RateKeptAgain {
                        phone,
                        session,
                        slice,
                        flow,
                        importance,
                    };
                };
                Event::RateNotKept {
                    full,
                    phone,
                    session,
                    slice,
                    flow,
                    importance,
                }
            });
        };
        if self.guests.has(id) {
            // The first gNB may have room for it. If not, it tells the core. That is our choice: it could also stay
            // here, and the first one hear of it (TS 38.423 §8.3.10).
            let Some(phone) = self.guests.phone_of(id) else {
                return false;
            };
            if is_kept || is_new {
                emit(phone, ctx);
            }
            let cause =
                xnap::Cause::RadioNetwork(xnap::CauseRadioNetwork::NoRadioResourcesAvailable);
            return is_kept || self.give_back(phone, &[session], cause, ctx);
        }
        let known = self.connections.of_ran_id(id);
        let known = known.and_then(|it| Some((it.phone?, it.amf_id?)));
        let Some((phone, amf_ue_id)) = known.filter(|_| !self.handovers.has_left(id)) else {
            return false;
        };
        emit(phone, ctx);
        if flow.notifies {
            let notice = NotifyTransfer {
                kept: [(flow.id, is_kept)].into(),
                released: Vec::new(),
            };
            self.notify((id, amf_ue_id), session, &notice, ctx);
        }
        true
    }

    /// Whether a guest has a flow here whose guaranteed rate the gNB cannot keep.
    pub(crate) fn has_untenable(&self, id: RanUeNgapId) -> bool {
        self.not_kept.iter().any(|((phone, ..), _)| *phone == id)
    }

    /// Asks the first gNB of a guest once more to take sessions back, if that is still necessary.
    pub(crate) fn ask_again(&mut self, id: RanUeNgapId) {
        for ((phone, ..), is_told) in &mut self.not_kept {
            *is_told &= *phone != id;
        }
    }

    /// Leaves only those flows for a session for which there is room, or for which less important ones of others
    /// make room now: in the cell, and in what the phone may use in the slice. Returns the rest, which stay as they
    /// were if the session has them already. The more important ones choose first. The session gives the `released`
    /// ones back. If it `needs_all` flows, nobody makes room unless all of them fit.
    pub(crate) fn find_room(
        &mut self,
        (phone, session, slice, uplink): (RanUeNgapId, PduSessionId, Snssai, Tunnel),
        flows: &mut Vec<QosFlow>,
        released: &[Qfi],
        needs_all: bool,
        ctx: &mut Ctx<'_>,
    ) -> Vec<(Qfi, Cause)> {
        let capacity = self.config.capacity;
        let of_slice = self.connections.in_slices.capacity(phone, slice);
        let has_rates = flows.iter().any(|flow| flow.rates.is_some());
        let is_limited = capacity != Capacity::default() || of_slice.is_some();
        if !(is_limited && has_rates) {
            return Vec::new();
        }
        let mut placed = self.placed();
        placed.retain(|it| {
            // The phone can be here already because this is its second gNB. It does not need both places.
            let is_same = (it.uplink, it.session) == (uplink, session);
            if (it.phone, it.session) == (phone, session) {
                !released.contains(&it.flow.id)
            } else {
                !it.is_elsewhere && !is_same
            }
        });
        // The request says how important its flows are from now on.
        for it in &mut placed {
            let is_own = (it.phone, it.session) == (phone, session);
            if let Some(flow) = flows.iter().find(|flow| is_own && flow.id == it.flow.id) {
                it.flow.arp = flow.arp;
            }
        }
        // The least important ones first, and of those, the ones of the phones that came last.
        placed.sort_by_key(|it| Reverse((it.flow.arp.priority, it.phone, it.session, it.flow.id)));

        let new = flows.iter().filter_map(|it| {
            Some(Placed {
                phone,
                session,
                slice,
                uplink,
                flow: *it,
                rates: it.rates?,
                is_elsewhere: false,
            })
        });
        let mut wanted: Vec<_> = new.collect();
        wanted.sort_by_key(|it| it.flow.arp.priority);
        let (mut refused, mut to_end) = (Vec::new(), Vec::<(Placed, ArpPriority, Room)>::new());
        for new in wanted {
            let importance = new.flow.arp.priority;
            let before = placed.iter().position(|it| it.is(&new));
            if let Some(before) = before.and_then(|at| placed.get_mut(at))
                && before.rates.guarantee(new.rates)
            {
                // It keeps its place, also in a cell that carries less by now.
                *before = new;
                continue;
            }
            let others = || placed.iter().filter(|it| !it.is(&new));
            let in_slice = |it: &&Placed| (it.phone, it.slice) == (phone, slice);
            let of_phone: Vec<_> = others().filter(in_slice).copied().collect();
            let rooms = [
                (Room::SliceRate, of_slice.unwrap_or_default(), of_phone),
                (Room::Cell, capacity, others().copied().collect()),
            ];
            let (ended, full) = self.places_in(rooms, &new);
            // A more important one of this session may just have taken its place.
            let lost = to_end.iter().position(|(it, ..)| it.is(&new));
            if let Some(full) = full {
                if lost.is_some() {
                    refused.push((new.flow.id, FOR_ANOTHER));
                    continue;
                }
                let why = match full {
                    Room::Cell => NO_ROOM,
                    Room::SliceRate => NO_ROOM_IN_SLICE,
                };
                refused.push((new.flow.id, why));
                let phone = self.connections.of_ran_id(phone).and_then(|it| it.phone);
                ctx.emit(|| Event::FlowRefused {
                    full,
                    phone,
                    session,
                    slice,
                    flow: new.flow.id,
                    stays: before.is_some(),
                    importance,
                });
                continue;
            }
            if let Some(lost) = lost {
                to_end.remove(lost);
            }
            placed.retain(|it| !it.is(&new) && !ended.iter().any(|(gone, _)| gone.is(it)));
            placed.push(new);
            to_end.extend(ended.into_iter().map(|(it, room)| (it, importance, room)));
        }
        if needs_all && !refused.is_empty() {
            flows.clear();
            return refused;
        }
        for (it, other, room) in to_end {
            self.end_flow(it, other, room, ctx);
        }
        flows.retain(|flow| !refused.iter().any(|(id, _)| *id == flow.id));
        refused
    }

    /// All flows with a guaranteed rate that have a place, also those of phones that are on their way. Nobody has two
    /// places for one.
    fn placed(&self) -> Vec<Placed> {
        let here = self.sessions.all();
        let here = here.filter(|(phone, session, _)| !self.guests.has_gone_back(*phone, *session));
        let placed = here.flat_map(|(phone, session, data)| {
            let is_elsewhere = self.seconds.has_there(phone, session);
            data.flows.iter().filter_map(move |flow| {
                Some(Placed {
                    phone,
                    session,
                    slice: data.slice,
                    uplink: data.uplink,
                    flow: *flow,
                    rates: flow.rates?,
                    is_elsewhere,
                })
            })
        });
        let mut placed: Vec<_> = placed.collect();
        // A phone goes to its second gNB, or gets the one that it has just left as its second one. The newer number
        // of the phone counts.
        let flow = |it: &Placed| (it.uplink, it.session, it.flow.id);
        placed.sort_by_key(|it| (flow(it), Reverse(it.phone)));
        placed.dedup_by_key(|it| flow(it));
        placed
    }

    /// Which flows have to end for a new one in which room, one room after the other, and which room is full
    /// nevertheless.
    fn places_in(
        &self,
        rooms: [(Room, Capacity, Vec<Placed>); 2],
        new: &Placed,
    ) -> (Vec<(Placed, Room)>, Option<Room>) {
        let mut ended = Vec::<(Placed, Room)>::new();
        for (room, capacity, mut others) in rooms {
            others.retain(|it| !ended.iter().any(|(gone, _)| gone.is(it)));
            let Some(more) = self.places_for(new, &others, capacity) else {
                return (ended, Some(room));
            };
            ended.extend(more.into_iter().map(|it| (it, room)));
        }
        (ended, None)
    }

    /// Which of the others have to end for a new flow, so that all fit. `None` if that is not enough.
    fn places_for(
        &self,
        new: &Placed,
        others: &[Placed],
        capacity: Capacity,
    ) -> Option<Vec<Placed>> {
        let mut ended = Vec::new();
        let sum = (others.iter()).fold(Sum::default(), |sum, it| sum.with(it.rates));
        let mut sum = sum.with(new.rates);
        if sum.fits(capacity) {
            return Some(ended);
        }
        if !new.flow.arp.may_preempt {
            return None;
        }
        for it in others {
            let is_less = it.flow.arp.priority > new.flow.arp.priority && it.flow.arp.preemptable;
            if is_less && self.can_end(it) {
                sum = sum.without(it.rates);
                ended.push(*it);
                if sum.fits(capacity) {
                    break;
                }
            }
        }
        if !sum.fits(capacity) {
            return None;
        }
        // One that ended before a larger one may not have to. The most important one stays first.
        for index in (0..ended.len()).rev() {
            let again = ended.get(index).map(|it| sum.with(it.rates));
            if let Some(again) = again.filter(|again| again.fits(capacity)) {
                sum = again;
                ended.remove(index);
            }
        }
        Some(ended)
    }

    /// Whether the gNB can tell the core of the end. It cannot if the phone is not here yet or on its way to
    /// another gNB, or if this is its second gNB. A session needs another flow, too.
    fn can_end(&self, it: &Placed) -> bool {
        let connection = self.connections.of_ran_id(it.phone);
        let is_here = connection.is_some_and(|it| it.phone.is_some() && it.amf_id.is_some());
        let session = self.sessions.get(it.phone, it.session);
        is_here
            && !self.handovers.has_left(it.phone)
            && session.is_some_and(|session| session.flows.len() > 1)
    }

    /// Ends a flow and tells the SMF (TS 38.413 §8.2.4.2). The SMF tells the phone.
    fn end_flow(&mut self, it: Placed, other: ArpPriority, full: Room, ctx: &mut Ctx<'_>) {
        let Placed {
            phone: id,
            session,
            flow,
            ..
        } = it;
        let connection = self.connections.of_ran_id(id);
        let known = connection.and_then(|it| Some((it.phone?, it.amf_id?)));
        let (Some((phone, amf_ue_id)), Some(data)) = (known, self.sessions.get_mut(id, session))
        else {
            return;
        };
        data.end_flow(flow.id);
        let slice = data.slice;
        self.seconds.note_change(id, session);
        self.seconds.note_ended_flows(id, session, &[flow.id]);
        ctx.emit(|| Event::FlowEnded {
            full,
            phone,
            session,
            slice,
            flow: flow.id,
            importance: flow.arp.priority,
            other,
        });
        let notice = NotifyTransfer {
            kept: Vec::new(),
            released: [(flow.id, FOR_ANOTHER)].into(),
        };
        self.notify((id, amf_ue_id), session, &notice, ctx);
    }

    fn notify(
        &mut self,
        (id, amf_ue_id): (RanUeNgapId, AmfUeNgapId),
        session: PduSessionId,
        notice: &NotifyTransfer,
        ctx: &mut Ctx<'_>,
    ) {
        match notice.encode() {
            Ok(transfer) => {
                let notify = PduSessionResourceNotify {
                    amf_ue_id,
                    ran_ue_id: id,
                    notified: Some([SessionItem { session, transfer }].into()),
                    released: None,
                    location: Some(self.config.location()),
                };
                self.send_n2(notify, ctx);
            }
            Err(error) => ctx.emit(|| Event::Unsendable(error)),
        }
    }
}
