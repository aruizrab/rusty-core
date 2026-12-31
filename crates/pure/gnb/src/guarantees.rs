//! Which flows with a guaranteed rate a cell takes ([ADR 22](https://github.com/aruizrab/rusty-core/blob/main/docs/adr/0022-limits-and-congestion.md),
//! TS 23.501 §5.7.2.2 and §5.7.2.5).
//!
//! All guaranteed rates together are no more than the cell carries to and from phones that hear it as well as
//! possible, unless it carries less since. Then the gNB keeps to as many as it can, and the others count as if they had
//! none (§5.7.2.4). A flow that finds no room takes that of less important ones, if that is enough. How a gNB counts and
//! which flows it ends is up to the operator (TS 38.413 §9.3.1.19).

use alloc::{collections::BTreeMap, vec::Vec};
use core::cmp::Reverse;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, Cause, CauseRadioNetwork, NotifyTransfer, PduSessionResourceNotify, QosFlow,
        RanUeNgapId, SessionItem,
    },
    session::{ArpPriority, FlowRates},
};
use rusty_core_node::NodeId;
use rusty_core_types::{Gather as _, PduSessionId, Qfi, Snssai};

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
    flow: QosFlow,
    rates: FlowRates,
}

impl Placed {
    fn is(&self, other: &Self) -> bool {
        let place = |it: &Self| (it.phone, it.session, it.flow.id);
        place(self) == place(other)
    }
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

    /// Whether the gNB keeps to the guaranteed rate of a flow, if it has one.
    #[must_use]
    pub fn keeps_rate(&self, phone: NodeId, session: PduSessionId, flow: Qfi) -> bool {
        self.not_kept.is_empty()
            || (self.id_of(phone)).is_none_or(|id| {
                let place = (id, session, flow);
                self.not_kept
                    .binary_search_by_key(&place, |it| it.0)
                    .is_err()
            })
    }

    /// Looks which guaranteed rates the gNB can keep, if that can have changed, and tells the SMF.
    pub(crate) fn check_guarantees(&mut self, ctx: &mut Ctx<'_>) {
        let has_changed = core::mem::take(&mut self.sessions.has_changed);
        let has_other_room = core::mem::take(&mut self.sessions.has_other_room);
        // A new flow never takes more than there is, so only another cell can have too little.
        let is_open = !self.not_kept.is_empty()
            && (has_changed || self.not_kept.iter().any(|(_, is_told)| !is_told));
        if !(has_other_room || is_open) {
            return;
        }
        let capacity = self.config.capacity;
        let mut placed: Vec<_> = self.placed().collect();
        // The most important ones first, and of those, the ones of the phones that came first.
        placed.sort_by_key(|it| (it.flow.arp.priority, it.phone, it.session, it.flow.id));
        let (mut sum, mut not_kept) = (Sum::default(), BTreeMap::new());
        let before: BTreeMap<_, _> = core::mem::take(&mut self.not_kept).into_iter().gather();
        for it in placed {
            let with = sum.with(it.rates);
            let is_kept = with.fits(capacity);
            if is_kept {
                sum = with;
            }
            let place = (it.phone, it.session, it.flow.id);
            let was_told = before.get(&place).copied().unwrap_or_default();
            let is_told = if is_kept == was_told {
                self.tell_guarantee(&it, is_kept, ctx)
            } else {
                was_told
            };
            if !is_kept {
                not_kept.insert(place, is_told);
            }
        }
        self.not_kept = not_kept.into_iter().collect();
    }

    /// Tells the SMF whether a guaranteed rate is kept (TS 38.413 §8.2.4.2), if it wants to know. Returns whether
    /// that is done. If not, the phone is on its way to or from this gNB.
    fn tell_guarantee(&mut self, it: &Placed, is_kept: bool, ctx: &mut Ctx<'_>) -> bool {
        let Placed {
            phone: id,
            session,
            flow,
            ..
        } = *it;
        if self.guests.has(id) {
            // The first gNB of the phone would have to tell it, which is not implemented.
            return true;
        }
        let known = self.connections.of_ran_id(id);
        let known = known.and_then(|it| Some((it.phone?, it.amf_id?)));
        let Some((phone, amf_ue_id)) = known.filter(|_| !self.handovers.has_left(id)) else {
            return false;
        };
        let slice = self.sessions.get(id, session).map(|data| data.slice);
        if let Some(slice) = slice {
            let (flow, importance) = (flow.id, flow.arp.priority);
            ctx.emit(|| {
                if is_kept {
                    Event::RateKeptAgain {
                        phone,
                        session,
                        slice,
                        flow,
                        importance,
                    }
                } else {
                    Event::RateNotKept {
                        phone,
                        session,
                        slice,
                        flow,
                        importance,
                    }
                }
            });
        }
        if flow.notifies {
            let notice = NotifyTransfer {
                kept: [(flow.id, is_kept)].into(),
                released: Vec::new(),
            };
            self.notify((id, amf_ue_id), session, &notice, ctx);
        }
        true
    }

    /// Leaves only those flows for a session for which there is room, or for which less important ones of others
    /// make room now: in the cell, and in what the phone may use in the slice. Returns the rest, which stay as they
    /// were if the session has them already. The more important ones choose first. The session gives the `released`
    /// ones back.
    pub(crate) fn find_room(
        &mut self,
        (phone, session, slice): (RanUeNgapId, PduSessionId, Snssai),
        flows: &mut Vec<QosFlow>,
        released: &[Qfi],
        ctx: &mut Ctx<'_>,
    ) -> Vec<(Qfi, Cause)> {
        let capacity = self.config.capacity;
        let of_slice = self.connections.in_slices.capacity(phone, slice);
        let has_rates = flows.iter().any(|flow| flow.rates.is_some());
        let is_limited = capacity != Capacity::default() || of_slice.is_some();
        if !(is_limited && has_rates) {
            return Vec::new();
        }
        let mut placed: Vec<_> = self.placed().collect();
        placed.retain(|it| {
            (it.phone, it.session) != (phone, session) || !released.contains(&it.flow.id)
        });
        // The least important ones first, and of those, the ones of the phones that came last.
        placed.sort_by_key(|it| Reverse((it.flow.arp.priority, it.phone, it.session, it.flow.id)));

        let new = flows.iter().filter_map(|it| {
            Some(Placed {
                phone,
                session,
                slice,
                flow: *it,
                rates: it.rates?,
            })
        });
        let mut wanted: Vec<_> = new.collect();
        wanted.sort_by_key(|it| it.flow.arp.priority);
        let mut refused = Vec::new();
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
            let mut ended: Vec<(Placed, Room)> = Vec::new();
            let full = rooms.into_iter().find_map(|(room, capacity, mut others)| {
                others.retain(|it| !ended.iter().any(|(gone, _)| gone.is(it)));
                match self.places_for(&new, &others, capacity) {
                    Some(more) => {
                        ended.extend(more.into_iter().map(|it| (it, room)));
                        None
                    }
                    None => Some(room),
                }
            });
            if let Some(full) = full {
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
                    importance,
                });
                continue;
            }
            placed.retain(|it| !it.is(&new) && !ended.iter().any(|(gone, _)| gone.is(it)));
            placed.push(new);
            for (it, full) in ended {
                self.end_flow(it, importance, full, ctx);
            }
        }
        flows.retain(|flow| !refused.iter().any(|(id, _)| *id == flow.id));
        refused
    }

    /// All flows with a guaranteed rate that have a place, also those of phones that are on their way.
    fn placed(&self) -> impl Iterator<Item = Placed> {
        self.sessions.all().flat_map(|(phone, session, data)| {
            data.flows.iter().filter_map(move |flow| {
                Some(Placed {
                    phone,
                    session,
                    slice: data.slice,
                    flow: *flow,
                    rates: flow.rates?,
                })
            })
        })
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
            let is_same_session = (it.phone, it.session) == (new.phone, new.session);
            if is_less && !is_same_session && self.can_end(it) {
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
