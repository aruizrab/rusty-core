//! Phones for which this gNB is the second one (TS 38.423 §8.3, TS 37.340 §10). They are guests:
//! another gNB talks to the AMF about them, and this one only has some of their sessions.
//!
//! So a guest has no [connection](crate::connections), and nothing about it goes to the AMF. What the
//! first gNB does is in [`second`](crate::second).
//!
//! A session that goes back to the first gNB stays here for a while. The phone may still send
//! something in it, and the UPF too. The first gNB says where it wants the latter (see
//! [`paths`](crate::paths)).

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    ngap::{self, CriticalityDiagnostics, QosFlow, RanUeNgapId, Transfer, Tunnel},
    rrc::{self, SecondGnbCommand},
    xnap::{
        Activity, ActivityNotification, AddedSession, AdmittedSession, Cause, CauseMisc,
        CauseRadioNetwork, CauseTransport, Changed, Forwarding, NotAdded, NotChanged, Outcome,
        PhoneChange, RefusedSession, ReleasedSessions, SNodeAdditionRequest,
        SNodeAdditionRequestAcknowledge, SNodeAdditionRequestReject, SNodeChangeConfirm,
        SNodeChangeRefuse, SNodeChangeRequired, SNodeModificationConfirm, SNodeModificationRefuse,
        SNodeModificationRequest, SNodeModificationRequestAcknowledge,
        SNodeModificationRequestReject, SNodeModificationRequired, SNodeReconfigurationComplete,
        SNodeReleaseConfirm, SNodeReleaseRequest, SNodeReleaseRequestAcknowledge,
        SNodeReleaseRequired, Sender, SessionForwarding, SessionToAdd, SessionToChange,
        UeContextRelease, UeXnapId, XnUAddressIndication,
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::{
    Gather as _, PduSessionId,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, DataSession, Downlink, Event, Gnb, Message, OverTwo, Timer,
    forwarding::Onward,
    user_plane::Link,
    xn::{WRONG_STATE, send_xn},
};

/// `TXnDCoverall`: how long the gNB waits for a guest and for the answers of the first gNB. TS 38.423
/// leaves the value to us. The first gNB may have to wait for a third one and then for the phone, so
/// this is longer than both.
const OVERALL_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a session stays that goes back to the first gNB, while the guest has others here. Our
/// choice: longer than the core takes to send the packets there, also if a message is lost.
const LONGEST_FORWARDING: Duration = Duration::from_secs(15);
/// How long the gNB passes on what still comes for a guest that it does not serve any more, if the first gNB does
/// not say that it needs nothing more. Our choice: until that one has asked the core a second time (see
/// `paths.rs`), because the answer to the first request can be lost.
const LONGEST_FORWARDING_FOR_ALL: Duration = Duration::from_secs(40);
/// How long the gNB waits until it asks again to give a session back whose guaranteed rate it cannot keep, if the
/// first gNB was busy. Our choice.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// How often the gNB says that it stops, before it forgets the guest. Our choice. The specification
/// says so once.
const RELEASE_TRIES: u8 = 3;

/// All guests, by the number under which this gNB has their sessions. No connection has the same.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Guests {
    all: BTreeMap<RanUeNgapId, Guest>,
    /// By the number that this gNB gave them on Xn.
    numbers: BTreeMap<UeXnapId, RanUeNgapId>,
    /// Those that are here.
    phones: BTreeMap<NodeId, RanUeNgapId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Guest {
    /// The first gNB of the phone.
    first: NodeId,
    /// The number that the phone has there.
    first_id: UeXnapId,
    /// The number that it has here.
    second_id: UeXnapId,
    /// Once it is here.
    phone: Option<NodeId>,
    stage: Stage,
    /// Runs in each stage but one.
    timer: Option<TimerId>,
    /// Whether the first gNB has heard that the guest sends and gets nothing here.
    #[serde(default)]
    is_quiet: bool,
    /// Where the first gNB wants the packets of sessions that are about to go back.
    #[serde(default)]
    addresses: BTreeMap<PduSessionId, Onward>,
    /// The sessions that have gone back, unless all have.
    #[serde(default)]
    gone_back: BTreeSet<PduSessionId>,
    /// Runs while there are some.
    #[serde(default)]
    gone_back_timer: Option<TimerId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    /// The phone is told to come.
    Expected {
        /// Whether the first gNB has said that the phone does.
        is_applied: bool,
        /// Whether the phone has shown that it has the key.
        is_here: bool,
    },
    /// The only stage without a timer.
    Served,
    /// The gNB wants to give these sessions back.
    GivingBack(Vec<PduSessionId>),
    /// The gNB wanted to give sessions back, but the first one wants something else at the same time.
    /// It is about to refuse.
    Crossed,
    /// The gNB wants another one to take its place.
    Replacing,
    /// The gNB has said this many times that it stops.
    Leaving(u8),
    /// The gNB has stopped, and the first one has not said yet that it needs nothing more.
    Left,
}

const EXPECTED: Stage = Stage::Expected {
    is_applied: false,
    is_here: false,
};

impl Guests {
    pub(crate) fn uses(&self, number: UeXnapId) -> bool {
        self.numbers.contains_key(&number)
    }

    pub(crate) fn has(&self, id: RanUeNgapId) -> bool {
        self.all.contains_key(&id)
    }

    pub(crate) fn is_here(&self, phone: NodeId) -> bool {
        let guest = self.phones.get(&phone).and_then(|id| self.all.get(id));
        guest.is_some_and(|guest| guest.stage != Stage::Left)
    }

    /// Whether this guest has gone back to its first gNB with all sessions.
    pub(crate) fn is_over(&self, id: RanUeNgapId) -> bool {
        self.all.get(&id).is_some_and(|guest| !guest.is_served())
    }

    /// Whether the first gNB serves this session of a guest again.
    pub(crate) fn has_gone_back(&self, id: RanUeNgapId, session: PduSessionId) -> bool {
        let guest = self.all.get(&id);
        guest.is_some_and(|guest| !guest.is_served() || guest.gone_back.contains(&session))
    }

    /// How many are here.
    pub(crate) fn here(&self) -> usize {
        let is_here =
            |id: &&RanUeNgapId| self.all.get(id).is_some_and(|it| it.stage != Stage::Left);
        self.phones.values().filter(is_here).count()
    }

    pub(crate) fn id_of(&self, phone: NodeId) -> Option<RanUeNgapId> {
        self.phones.get(&phone).copied()
    }

    /// The guest with this number, if it has come.
    pub(crate) fn phone_of(&self, id: RanUeNgapId) -> Option<NodeId> {
        self.all.get(&id)?.phone
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Whether this was a guest that is not here any more, while the first gNB may still want its packets.
    pub(crate) fn has_gone(&self, id: RanUeNgapId) -> bool {
        let guest = self.all.get(&id);
        guest.is_some_and(|guest| guest.phone.is_none() && !guest.is_served())
    }

    /// The guest that another gNB talks about. It may not know the number from here yet.
    fn find(
        &mut self,
        gnb: NodeId,
        first_id: UeXnapId,
        second_id: Option<UeXnapId>,
    ) -> Option<(RanUeNgapId, &mut Guest)> {
        let is_named = |guest: &Guest| (guest.first, guest.first_id) == (gnb, first_id);
        let id = if let Some(second_id) = second_id {
            *self.numbers.get(&second_id)?
        } else {
            *(self.all.iter().find(|(_, guest)| is_named(guest))?).0
        };
        let guest = self.all.get_mut(&id).filter(|guest| is_named(guest))?;
        Some((id, guest))
    }

    /// The guest that is this phone, unless something is under way.
    fn served(&mut self, phone: NodeId) -> Option<(RanUeNgapId, &mut Guest)> {
        let id = *self.phones.get(&phone)?;
        let guest = self.all.get_mut(&id)?;
        (guest.stage == Stage::Served).then_some((id, guest))
    }

    fn remove(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<Guest> {
        let guest = self.all.remove(&id)?;
        self.numbers.remove(&guest.second_id);
        self.leave(&guest, id);
        for timer in guest.timer.into_iter().chain(guest.gone_back_timer) {
            ctx.cancel_timer(timer);
        }
        Some(guest)
    }

    /// The phone may be a guest again already, with another number.
    fn leave(&mut self, guest: &Guest, id: RanUeNgapId) {
        if let Some(phone) = guest.phone
            && self.phones.get(&phone) == Some(&id)
        {
            self.phones.remove(&phone);
        }
    }
}

impl Guest {
    fn enter(&mut self, id: RanUeNgapId, stage: Stage, ctx: &mut Ctx<'_>) {
        if let Some(timer) = self.timer.take() {
            ctx.cancel_timer(timer);
        }
        self.stage = match stage {
            Stage::Expected {
                is_applied: true,
                is_here: true,
            } => Stage::Served,
            stage => stage,
        };
        if self.stage != Stage::Served {
            let time = if self.stage == Stage::Left {
                LONGEST_FORWARDING_FOR_ALL
            } else {
                OVERALL_TIMEOUT
            };
            self.timer = Some(ctx.set_timer(time, Timer::Guest(id)));
        }
    }

    /// Whether the gNB still does something for the guest.
    fn is_served(&self) -> bool {
        !matches!(self.stage, Stage::Leaving(_) | Stage::Left)
    }
}

impl Gnb {
    /// The phones for which this gNB is the second one, with the first one of each. They are here.
    pub fn guests(&self) -> impl Iterator<Item = (NodeId, NodeId)> {
        let all = self.guests.all.values();
        let served = all.filter(|guest| guest.is_served());
        served.filter_map(|guest| Some((guest.phone?, guest.first)))
    }

    /// Each phone for which this gNB is the second one, is about to be, or was until just now, with the number under
    /// which it has its [`Self::tunnels`].
    pub fn as_second(&self) -> impl Iterator<Item = (RanUeNgapId, OverTwo)> {
        self.guests.all.iter().map(|(id, guest)| {
            let over_two = OverTwo {
                other: guest.first,
                first_id: guest.first_id,
                second_id: Some(guest.second_id),
                phone: guest.phone,
            };
            (*id, over_two)
        })
    }

    /// How many phones the gNB keeps a number for because it is or was their second gNB.
    #[must_use]
    pub fn known_guests(&self) -> usize {
        self.guests.all.len()
    }

    /// The sessions that a guest has here.
    pub fn guest_sessions(
        &self,
        phone: NodeId,
    ) -> impl Iterator<Item = (PduSessionId, &DataSession)> {
        let id = self.guests.phones.get(&phone);
        let guest = id.and_then(|id| Some((*id, self.guests.all.get(id)?)));
        let guest = guest.filter(|(_, guest)| guest.is_served());
        guest.into_iter().flat_map(|(id, guest)| {
            let sessions = self.sessions.of(id);
            sessions.filter(|(session, _)| !guest.gone_back.contains(session))
        })
    }

    /// Another gNB wants this one to serve a phone too (§8.3.1.2). It does if at least one of the
    /// sessions works.
    pub(crate) fn expect_guest(
        &mut self,
        gnb: NodeId,
        request: SNodeAdditionRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let first_id = request.first_id;
        if !self.handovers.is_new(gnb, first_id, ctx.now()) {
            // It came twice, or later than its end.
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        }
        let id = self.connections.reserve();
        // A refusal has a number too (§9.1.2.3).
        let second_id = self.new_xnap_id();
        let refuse = |cause, ctx: &mut Ctx<'_>| {
            let refusal = SNodeAdditionRequestReject {
                first_id,
                second_id,
                cause: Some(cause),
                diagnostics: ignored.clone(),
            };
            send_xn(gnb, refusal, ctx);
            ctx.emit(|| Event::GuestNotTaken { gnb, cause });
        };
        if self.goodbye.is_some() {
            refuse(
                Cause::RadioNetwork(CauseRadioNetwork::SwitchOffOngoing),
                ctx,
            );
            return;
        }
        if !self.takes_phones() || !self.links.is_up(gnb) {
            refuse(WRONG_STATE, ctx);
            return;
        }
        if self.handovers.is_full() || !self.finds_room(ctx) {
            let cause = CauseRadioNetwork::NoRadioResourcesAvailable;
            refuse(Cause::RadioNetwork(cause), ctx);
            return;
        }
        let (added, refused) = self.serve_sessions(id, request.sessions, ctx);
        if added.is_empty() {
            let cause = refused.first().and_then(|session| session.cause);
            refuse(cause.unwrap_or(Cause::Misc(CauseMisc::Unspecified)), ctx);
            return;
        }
        let mut guest = Guest {
            first: gnb,
            first_id,
            second_id,
            phone: None,
            stage: EXPECTED,
            timer: None,
            is_quiet: false,
            addresses: BTreeMap::new(),
            gone_back: BTreeSet::new(),
            gone_back_timer: None,
        };
        guest.enter(id, EXPECTED, ctx);
        self.guests.all.insert(id, guest);
        self.guests.numbers.insert(second_id, id);
        self.connections.hold(id);
        let answer = SNodeAdditionRequestAcknowledge {
            first_id,
            second_id,
            added: Some(added),
            not_added: (!refused.is_empty()).then_some(NotAdded(refused)),
            container: self.invite(id, &request.key),
            diagnostics: ignored,
        };
        send_xn(gnb, answer, ctx);
        ctx.emit(|| Event::GuestExpected { gnb });
    }

    /// Lets a phone come that has this key, and returns what the first gNB tells it.
    fn invite(&mut self, id: RanUeNgapId, key: &ngap::KGnb) -> Transfer {
        let key = KGnb::from_bytes(*key.as_bytes());
        let identity = self.handovers.expect_key(id, &key);
        Transfer(SecondGnbCommand { identity }.encode().to_vec())
    }

    /// Serves sessions of a guest. Returns those that work, and those that do not.
    fn serve_sessions(
        &mut self,
        id: RanUeNgapId,
        sessions: Vec<SessionToAdd>,
        ctx: &mut Ctx<'_>,
    ) -> (Vec<AddedSession>, Vec<RefusedSession>) {
        for SessionToAdd(session) in &sessions {
            let guest = self.guests.all.get_mut(&id);
            // It comes again as a new one.
            if guest.is_some_and(|guest| guest.gone_back.remove(&session.session)) {
                self.remove_session(id, session.session, true, ctx);
            }
        }
        let sessions = sessions.into_iter().map(|SessionToAdd(session)| session);
        let (new, known): (Vec<_>, Vec<_>) =
            sessions.partition(|it| self.sessions.get(id, it.session).is_none());
        // The request has come twice. Both answers are the same, because the first gNB takes the one
        // that it gets first, and that can be this one.
        let known = known.into_iter().filter_map(|known| {
            let here = self.sessions.get(id, known.session)?;
            Some(AddedSession {
                session: known.session,
                downlink: self.tunnel_to(here.downlink),
                forwarding: self.accepted_forwarding(here.downlink, known.forwarding),
                failed_flows: Vec::new(),
                protected: here.report(),
            })
        });
        let known: Vec<_> = known.collect();
        // A session without some of its flows would not be what the core wants, and the first gNB can still have
        // room for them.
        let (admitted, refused) = self.take_sessions(id, new, true, ctx);
        let refused = refused.into_iter().map(|(session, _)| session);
        let added = admitted.into_iter().filter_map(|admitted| {
            let AdmittedSession {
                session,
                failed_flows,
                forwarding,
                ..
            } = admitted;
            let data = self.sessions.get(id, session)?;
            Some(AddedSession {
                session,
                downlink: self.tunnel_to(data.downlink),
                forwarding,
                failed_flows,
                protected: data.report(),
            })
        });
        (added.chain(known).collect(), refused.collect())
    }

    /// The phone uses this gNB, or the first one does not want that (§8.3.2.2).
    pub(crate) fn guest_told(
        &mut self,
        gnb: NodeId,
        message: &SNodeReconfigurationComplete,
        ctx: &mut Ctx<'_>,
    ) {
        let named = self
            .guests
            .find(gnb, message.first_id, Some(message.second_id));
        let expected = named.and_then(|(id, guest)| match guest.stage {
            Stage::Expected { is_here, .. } => Some((id, guest, is_here)),
            _ => None,
        });
        let Some((id, guest, is_here)) = expected else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        if matches!(message.outcome, Some(Outcome::Rejected(_))) {
            self.forget_guest(id, ctx);
            return;
        }
        let stage = Stage::Expected {
            is_applied: true,
            is_here,
        };
        guest.enter(id, stage, ctx);
    }

    /// A guest has shown that it has the key.
    pub(crate) fn guest_arrives(&mut self, id: RanUeNgapId, phone: NodeId, ctx: &mut Ctx<'_>) {
        // It may have been here because of an earlier try.
        self.leave_phone(phone, CauseRadioNetwork::Unspecified, ctx);
        let Some(guest) = self.guests.all.get_mut(&id) else {
            return;
        };
        guest.phone = Some(phone);
        if let Stage::Expected { is_applied, .. } = guest.stage {
            let stage = Stage::Expected {
                is_applied,
                is_here: true,
            };
            guest.enter(id, stage, ctx);
        }
        self.guests.phones.insert(phone, id);
        ctx.send(phone, Message::Downlink(Downlink::Arrived));
        ctx.emit(|| Event::GuestArrived { phone });
        self.use_connection(id, ctx);
        self.deliver_forwarded(phone, id, ctx);
    }

    /// A guest has not sent or got anything for a while. Only the first gNB can let it go (§8.3.11.2).
    pub(crate) fn guest_is_quiet(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        self.report_activity(id, Activity::Inactive, ctx);
    }

    /// If this is a guest that was quiet, it is not any more.
    pub(crate) fn guest_wakes_up(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        self.report_activity(id, Activity::Reactivated, ctx);
    }

    fn report_activity(&mut self, id: RanUeNgapId, activity: Activity, ctx: &mut Ctx<'_>) {
        let is_quiet = activity == Activity::Inactive;
        let guest = self.guests.all.get_mut(&id);
        let Some(guest) = guest.filter(|it| it.is_quiet != is_quiet) else {
            return;
        };
        guest.is_quiet = is_quiet;
        let report = ActivityNotification {
            first_id: guest.first_id,
            second_id: guest.second_id,
            activity: Some(activity),
        };
        send_xn(guest.first, report, ctx);
    }

    /// The first gNB changes something (§8.3.3.2). If this gNB has asked for a change, that one refuses
    /// it (§8.3.4.4).
    pub(crate) fn change_guest(
        &mut self,
        gnb: NodeId,
        request: SNodeModificationRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (first_id, second_id) = (request.first_id, request.second_id);
        let named = self.guests.find(gnb, first_id, Some(second_id));
        let named = named.filter(|(_, guest)| guest.is_served());
        let refuse = |cause, diagnostics, ctx: &mut Ctx<'_>| {
            let refusal = SNodeModificationRequestReject {
                first_id,
                second_id,
                cause: Some(cause),
                diagnostics,
            };
            send_xn(gnb, refusal, ctx);
        };
        let Some((id, guest)) = named else {
            refuse(WRONG_STATE, ignored, ctx);
            return;
        };
        let change = request.change.unwrap_or_default();
        if change.key.is_some() {
            // Our gNBs never ask for that, because their own keys stay the same while a phone has
            // two of them.
            let unspecified = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);
            refuse(unspecified, ignored, ctx);
            return;
        }
        if matches!(guest.stage, Stage::GivingBack(_)) {
            guest.enter(id, Stage::Crossed, ctx);
        }
        let PhoneChange {
            key: _,
            ambr: _,
            to_add,
            to_change,
            to_release,
        } = change;
        // They are gone also if they were not here.
        let released: Vec<_> = to_release.iter().map(|it| it.session).collect();
        self.send_back(id, &released, ctx);
        let (changed, not_changed): (Vec<_>, Vec<_>) = to_change
            .into_iter()
            .partition(|it| self.change_session(id, it, ctx));
        let (added, refused) = self.serve_sessions(id, to_add, ctx);
        let changed: Vec<_> = changed.iter().map(|it| it.session).collect();
        let not_changed = not_changed.iter().map(|it| it.session);
        let not_changed: Vec<_> = not_changed
            .chain(refused.iter().map(|it| it.session))
            .collect();
        let is_nothing = released.is_empty() && changed.is_empty() && added.is_empty();
        if is_nothing && !not_changed.is_empty() {
            let cause = refused.first().and_then(|refused| refused.cause);
            let unknown = Cause::RadioNetwork(CauseRadioNetwork::UnknownPduSessionId);
            refuse(cause.unwrap_or(unknown), ignored, ctx);
            return;
        }
        let answer = SNodeModificationRequestAcknowledge {
            first_id,
            second_id,
            changed: Some(Changed {
                added,
                changed,
                released,
            }),
            not_changed: (!not_changed.is_empty()).then_some(NotChanged(not_changed)),
            container: None,
            diagnostics: ignored,
        };
        send_xn(gnb, answer, ctx);
        ctx.emit(|| Event::GuestChanged { gnb });
    }

    /// Changes a session as the core wants. Returns whether the guest has it, with these flows.
    fn change_session(
        &mut self,
        id: RanUeNgapId,
        change: &SessionToChange,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        // An address that this gNB cannot use is as good as no session.
        let guest = self.guests.all.get(&id);
        if guest.is_some_and(|guest| guest.gone_back.contains(&change.session)) {
            return false;
        }
        let is_usable = |uplink: &Tunnel| self.upf_at(uplink.address).is_some();
        let is_usable = change.uplink.iter().all(is_usable);
        let Some(data) = self.sessions.get(id, change.session) else {
            return false;
        };
        let has_flow = |new: &QosFlow| data.flows.iter().any(|flow| flow.id == new.id);
        if !is_usable || !change.flows.iter().all(has_flow) {
            return false;
        }
        let place = (id, change.session, data.slice, data.uplink);
        let mut flows = change.flows.clone();
        let refused = self.find_room(place, &mut flows, &change.released, true, ctx);
        let Some(data) = (self.sessions.get_mut(id, change.session)).filter(|_| refused.is_empty())
        else {
            return false;
        };
        for flow in &change.released {
            data.end_flow(*flow);
        }
        data.ambr = change.ambr.or(data.ambr);
        data.uplink = change.uplink.unwrap_or(data.uplink);
        for new in &change.flows {
            if let Some(flow) = data.flows.iter_mut().find(|flow| flow.id == new.id) {
                *flow = *new;
            }
        }
        true
    }

    /// A UPF does not know the tunnel of a session of a guest any more. TS 23.527 §5.3.3.1 leaves out
    /// what a second gNB does. It gives the session back, so that the first one finds out as well when
    /// the phone sends something there, and tells the core. If the first gNB is busy, the next packet
    /// makes this one ask again.
    pub(crate) fn guest_lost_uplink(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) {
        if let Some(phone) = self.guests.phone_of(id) {
            let cause = Cause::Transport(CauseTransport::TransportResourceUnavailable);
            self.give_back(phone, &[session], cause, ctx);
        }
    }

    /// Gives sessions of a guest back to its first gNB (§8.3.4.2). Returns whether the gNB can ask
    /// for that now.
    pub(crate) fn give_back(
        &mut self,
        phone: NodeId,
        sessions: &[PduSessionId],
        cause: Cause,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some((id, guest)) = self.guests.served(phone) else {
            return false;
        };
        let sessions: BTreeSet<_> = sessions.iter().copied().gather();
        let mut wanted = sessions.iter();
        let has_all = wanted.all(|session| {
            let is_here = self.sessions.get(id, *session).is_some();
            is_here && !guest.gone_back.contains(session)
        });
        if sessions.is_empty() || !has_all {
            return false;
        }
        let sessions: Vec<_> = sessions.into_iter().collect();
        let request = SNodeModificationRequired {
            first_id: guest.first_id,
            second_id: guest.second_id,
            cause: Some(cause),
            released: Some(ReleasedSessions(sessions.clone())),
        };
        send_xn(guest.first, request, ctx);
        guest.enter(id, Stage::GivingBack(sessions), ctx);
        true
    }

    /// The first gNB takes the sessions back (§8.3.4.2).
    pub(crate) fn taken_back(
        &mut self,
        gnb: NodeId,
        answer: &SNodeModificationConfirm,
        ctx: &mut Ctx<'_>,
    ) {
        let (first_id, second_id) = (answer.first_id, answer.second_id);
        let released = answer.released.as_ref().map(|it| &it.0);
        self.note_where(gnb, (first_id, second_id), of_sessions(released), ctx);
        let named = self.guests.find(gnb, first_id, Some(second_id));
        let Some((id, guest)) = named.filter(|(_, guest)| guest.is_served()) else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        let Stage::GivingBack(sessions) = &guest.stage else {
            self.leave_in_doubt(id, gnb, ctx);
            return;
        };
        let sessions = sessions.clone();
        guest.enter(id, Stage::Served, ctx);
        self.send_back(id, &sessions, ctx);
        ctx.emit(|| Event::GuestChanged { gnb });
    }

    /// The first gNB does not take the sessions back now (§8.3.4.3).
    pub(crate) fn not_taken_back(
        &mut self,
        gnb: NodeId,
        answer: &SNodeModificationRefuse,
        ctx: &mut Ctx<'_>,
    ) {
        let named = self
            .guests
            .find(gnb, answer.first_id, Some(answer.second_id));
        let Some((id, guest)) = named.filter(|(_, guest)| guest.is_served()) else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        if matches!(guest.stage, Stage::GivingBack(_) | Stage::Crossed) {
            self.goes_on(gnb, Some(id), answer.cause, ctx);
            if self.has_untenable(id) {
                ctx.set_timer(ASK_AGAIN_AFTER, Timer::GiveBack(id));
            }
        } else {
            self.leave_in_doubt(id, gnb, ctx);
        }
    }

    /// The first gNB answers something that this one does not wait for. Then a message was lost, came
    /// twice or came too late, and nobody knows whether both mean the same sessions.
    fn leave_in_doubt(&mut self, id: RanUeNgapId, gnb: NodeId, ctx: &mut Ctx<'_>) {
        ctx.emit(|| Event::Unexpected { from: gnb });
        self.leave_guest(id, CauseRadioNetwork::Unspecified, ctx);
    }

    /// A guest stays as it is, although the gNB wanted something else. That is no news if the first
    /// gNB wanted something at the same time.
    fn goes_on(
        &mut self,
        gnb: NodeId,
        asked: Option<RanUeNgapId>,
        cause: Option<Cause>,
        ctx: &mut Ctx<'_>,
    ) {
        let guest = asked.and_then(|id| Some((id, self.guests.all.get_mut(&id)?)));
        let Some((id, guest)) = guest else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        guest.enter(id, Stage::Served, ctx);
        ctx.emit(|| Event::GuestNotChanged { gnb, cause });
    }

    /// Asks the first gNB of a guest to have another gNB take the place of this one (§8.3.5.2).
    /// Returns whether it can ask for that now.
    pub(crate) fn ask_for_successor(
        &mut self,
        phone: NodeId,
        to: NodeId,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some(neighbor) = self.config.neighbors.get(&to) else {
            return false;
        };
        let target = Sender(neighbor.target().gnb);
        let Some((id, guest)) = self.guests.served(phone) else {
            return false;
        };
        let request = SNodeChangeRequired {
            first_id: guest.first_id,
            second_id: guest.second_id,
            target,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::SnMobility)),
            // An empty `CG-Config`, because the new gNB sets up its radio by itself.
            container: Transfer(rrc::SECOND_GNB_STATE.to_vec()),
        };
        send_xn(guest.first, request, ctx);
        guest.enter(id, Stage::Replacing, ctx);
        true
    }

    /// Another gNB has taken the place of this one, which stops (§8.3.5.2).
    pub(crate) fn succeeded(
        &mut self,
        gnb: NodeId,
        answer: &SNodeChangeConfirm,
        ctx: &mut Ctx<'_>,
    ) {
        let (first_id, second_id) = (answer.first_id, answer.second_id);
        let moved = answer.moved.iter().flat_map(|it| &it.0);
        let moved = moved.filter_map(|it| Some((it.session, it.forwarding.as_ref()?)));
        self.note_where(gnb, (first_id, second_id), moved, ctx);
        let named = self.guests.find(gnb, first_id, Some(second_id));
        if let Some((id, _)) = named.filter(|(_, guest)| guest.is_served()) {
            self.stop_serving(id, ctx);
        } else {
            ctx.emit(|| Event::Unexpected { from: gnb });
        }
    }

    /// This gNB has to go on (§8.3.5.3).
    pub(crate) fn not_succeeded(
        &mut self,
        gnb: NodeId,
        answer: &SNodeChangeRefuse,
        ctx: &mut Ctx<'_>,
    ) {
        let named = self
            .guests
            .find(gnb, answer.first_id, Some(answer.second_id));
        let asked = named.filter(|(_, guest)| guest.stage == Stage::Replacing);
        let id = asked.map(|(id, _)| id);
        self.goes_on(gnb, id, answer.cause, ctx);
    }

    /// The first gNB does not need this one any more (§8.3.6.2).
    pub(crate) fn release_guest(
        &mut self,
        gnb: NodeId,
        request: &SNodeReleaseRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let (first_id, second_id) = (request.first_id, request.second_id);
        let named = self.guests.find(gnb, first_id, second_id);
        let number = named.as_ref().map(|(_, guest)| guest.second_id);
        if let Some((id, _)) = named {
            self.stop_serving(id, ctx);
        } else if !self.links.is_up(gnb) || self.handovers.is_new(gnb, first_id, ctx.now()) {
            // It is ignored (§8.3.6.4), and so is the request to serve the phone if that comes later.
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        }
        // Also if the guest is gone already, because an earlier answer may be lost. That is our choice:
        // §8.3.6.4 says to ignore a request about a phone that is not here.
        let answer = SNodeReleaseRequestAcknowledge {
            first_id,
            second_id: number.or(second_id),
            diagnostics: ignored,
        };
        send_xn(gnb, answer, ctx);
    }

    /// The first gNB says where it wants the packets of sessions that go back soon (§8.2.6.2).
    pub(crate) fn note_addresses(
        &mut self,
        gnb: NodeId,
        message: &XnUAddressIndication,
        ctx: &mut Ctx<'_>,
    ) {
        let named = (message.target_id, message.source_id);
        let sessions = message.sessions.iter();
        let sessions = sessions.filter_map(|it| Some((it.session, it.forwarding.as_ref()?)));
        if !self.note_where(gnb, named, sessions, ctx) {
            ctx.emit(|| Event::Unexpected { from: gnb });
        }
    }

    /// The first gNB wants the packets of these sessions there. It says so only once, so this counts whatever
    /// this gNB waits for, and also if it has given the sessions back already. Returns whether there is such a guest.
    fn note_where<'a>(
        &mut self,
        gnb: NodeId,
        (first_id, second_id): (UeXnapId, UeXnapId),
        sessions: impl Iterator<Item = (PduSessionId, &'a Forwarding)>,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some((id, guest)) = self.guests.find(gnb, first_id, Some(second_id)) else {
            return false;
        };
        let mut late = Vec::new();
        for (session, forwarding) in sessions {
            let Some(there) = Onward::to(forwarding) else {
                continue;
            };
            guest.addresses.insert(session, there);
            if guest.stage == Stage::Left || guest.gone_back.contains(&session) {
                late.push(session);
            }
        }
        self.send_packets_back(id, &late, ctx);
        true
    }

    /// The first gNB serves these sessions again.
    fn send_back(&mut self, id: RanUeNgapId, sessions: &[PduSessionId], ctx: &mut Ctx<'_>) {
        self.send_packets_back(id, sessions, ctx);
        let here = sessions.iter().copied();
        let here: Vec<_> = here
            .filter(|session| self.sessions.get(id, *session).is_some())
            .collect();
        let Some(guest) = self.guests.all.get_mut(&id).filter(|_| !here.is_empty()) else {
            return;
        };
        guest.gone_back.extend(here);
        self.sessions.has_changed = true;
        let timer = ctx.set_timer(LONGEST_FORWARDING, Timer::GuestSessions(id));
        if let Some(before) = guest.gone_back_timer.replace(timer) {
            ctx.cancel_timer(before);
        }
    }

    /// Sends the packets that still come for these sessions to the first gNB, if that wants them.
    fn send_packets_back(&mut self, id: RanUeNgapId, sessions: &[PduSessionId], ctx: &mut Ctx<'_>) {
        for session in sessions {
            let Some(data) = self.sessions.get(id, *session) else {
                continue;
            };
            let downlink = data.downlink;
            let Some(guest) = self.guests.all.get_mut(&id) else {
                return;
            };
            let phone = guest.phone;
            if let Some(there) = guest.addresses.remove(session) {
                let to = (Link::Xn, guest.first);
                self.send_away((downlink, phone), to, there, (None, false), ctx);
            }
            if phone.is_none() {
                self.stop_keeping(downlink, None, ctx);
            }
        }
    }

    /// Nothing more comes for the sessions that have gone back.
    pub(crate) fn guest_sessions_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let Some(guest) = self.guests.all.get_mut(&id) else {
            return;
        };
        guest.gone_back_timer = None;
        for session in core::mem::take(&mut guest.gone_back) {
            self.remove_session(id, session, true, ctx);
        }
    }

    /// The first gNB serves all sessions of a guest from now on. They stay here until that one needs
    /// nothing more.
    fn stop_serving(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let Some(guest) = self.guests.all.get_mut(&id) else {
            return;
        };
        if guest.stage == Stage::Left {
            return;
        }
        let was_served = guest.is_served();
        guest.enter(id, Stage::Left, ctx);
        self.sessions.has_changed = true;
        let (gnb, phone) = (guest.first, guest.phone);
        self.handovers.stop_expecting(id);
        let sessions: Vec<_> = self.sessions.of(id).map(|(session, _)| session).collect();
        self.send_packets_back(id, &sessions, ctx);
        if was_served {
            self.connections.note_quiet(id);
            ctx.emit(|| Event::GuestLeft { gnb, phone });
        }
    }

    /// The phone does not use this gNB as its second one any more, and the first one hears of it
    /// (§8.3.7.2). Returns whether it did.
    pub(crate) fn leave_phone(
        &mut self,
        phone: NodeId,
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some(id) = self.guests.phones.remove(&phone) else {
            return false;
        };
        let was_served = self.leave_guest(id, cause, ctx);
        if let Some(guest) = self.guests.all.get_mut(&id) {
            guest.phone = None;
        }
        was_served
    }

    /// The gNB does not want to serve this guest any more. It goes on until the first one knows.
    /// Returns whether there is one.
    pub(crate) fn stop_for_guest(
        &mut self,
        phone: NodeId,
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let id = self.guests.id_of(phone);
        id.is_some_and(|id| self.leave_guest(id, cause, ctx))
    }

    /// Returns whether the gNB did not want to leave the guest before.
    fn leave_guest(
        &mut self,
        id: RanUeNgapId,
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let guest = self.guests.all.get_mut(&id);
        let Some(guest) = guest.filter(|guest| guest.is_served()) else {
            return false;
        };
        guest.enter(id, Stage::Leaving(1), ctx);
        self.sessions.has_changed = true;
        let (gnb, phone) = (guest.first, guest.phone);
        self.handovers.stop_expecting(id);
        self.connections.note_quiet(id);
        ctx.emit(|| Event::GuestLeft { gnb, phone });
        self.say_stop(id, cause, ctx);
        true
    }

    fn say_stop(&self, id: RanUeNgapId, cause: CauseRadioNetwork, ctx: &mut Ctx<'_>) {
        if let Some(guest) = self.guests.all.get(&id) {
            let request = SNodeReleaseRequired {
                first_id: guest.first_id,
                second_id: guest.second_id,
                cause: Some(Cause::RadioNetwork(cause)),
            };
            send_xn(guest.first, request, ctx);
        }
    }

    /// The first gNB goes on without this one (§8.3.7.2).
    pub(crate) fn may_stop(
        &mut self,
        gnb: NodeId,
        answer: &SNodeReleaseConfirm,
        ctx: &mut Ctx<'_>,
    ) {
        let (first_id, second_id) = (answer.first_id, answer.second_id);
        let released = answer.released.as_ref().map(|it| &it.0);
        self.note_where(gnb, (first_id, second_id), of_sessions(released), ctx);
        let named = self.guests.find(gnb, first_id, Some(second_id));
        let asked = named.filter(|(_, guest)| matches!(guest.stage, Stage::Leaving(_)));
        if let Some((id, _)) = asked {
            self.stop_serving(id, ctx);
        } else {
            ctx.emit(|| Event::Unexpected { from: gnb });
        }
    }

    /// The first gNB needs nothing more about a guest (§8.2.7.2). Returns whether there was one that
    /// this gNB does not serve any more.
    pub(crate) fn may_forget_guest(
        &mut self,
        gnb: NodeId,
        message: &UeContextRelease,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let named = self
            .guests
            .find(gnb, message.target_id, Some(message.source_id));
        let Some((id, _)) = named.filter(|(_, guest)| !guest.is_served()) else {
            return false;
        };
        self.forget_guest(id, ctx);
        true
    }

    /// The core does not send anything here any more. What it has sent still goes to the first gNB (TS
    /// 37.340 §10.4.2, step 9).
    fn forget_guest(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        self.stop_serving(id, ctx);
        self.remove_sessions(id, true, ctx);
        self.guests.remove(id, ctx);
        self.connections.let_go(id);
    }

    /// The first gNB or the phone did not do in time what it should.
    pub(crate) fn guest_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let Some(guest) = self.guests.all.get_mut(&id) else {
            return;
        };
        guest.timer = None;
        let gnb = guest.first;
        let cause = CauseRadioNetwork::TxnDcOverallExpiry;
        match guest.stage {
            Stage::Expected { .. } | Stage::GivingBack(_) | Stage::Crossed | Stage::Replacing => {
                self.leave_guest(id, cause, ctx);
            }
            Stage::Leaving(tries) if tries < RELEASE_TRIES => {
                guest.enter(id, Stage::Leaving(tries + 1), ctx);
                self.say_stop(id, cause, ctx);
            }
            Stage::Leaving(_) => {
                self.forget_guest(id, ctx);
                ctx.emit(|| Event::SecondGnbNotAnswered { gnb });
            }
            Stage::Served | Stage::Left => self.forget_guest(id, ctx),
        }
    }

    /// The gNB serves no guest any more. The first gNB of each goes on without this one.
    pub(crate) fn leave_guests(&mut self, ctx: &mut Ctx<'_>) {
        let guests = self.guests.all.iter();
        let served = guests.filter(|(_, guest)| guest.is_served());
        let ids: Vec<_> = served.map(|(id, _)| *id).collect();
        for id in ids {
            self.leave_guest(id, CauseRadioNetwork::SwitchOffOngoing, ctx);
        }
    }

    /// Whether the first gNB of every guest knows that this one does not serve it any more.
    pub(crate) fn has_left_guests(&self) -> bool {
        let mut guests = self.guests.all.values();
        guests.all(|guest| matches!(guest.stage, Stage::Left))
    }

    /// The first gNB of these guests started anew.
    pub(crate) fn forget_guests_from(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        let guests = self.guests.all.iter();
        let ids = guests.filter(|(_, guest)| guest.first == gnb);
        let ids: Vec<_> = ids.map(|(id, _)| *id).collect();
        for id in ids {
            self.forget_guest(id, ctx);
        }
    }
}

/// Where the packets of each session go that an answer names.
fn of_sessions(
    named: Option<&Vec<SessionForwarding>>,
) -> impl Iterator<Item = (PduSessionId, &Forwarding)> {
    let named = named.into_iter().flatten();
    named.map(|it| (it.session, &it.forwarding))
}
