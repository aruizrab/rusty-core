//! Phones that use a second gNB, as the first one sees it (TS 38.423 §8.3, TS 37.340 §10).
//!
//! The first gNB keeps all signaling with the phone and with the AMF. The second one gets some of
//! the sessions. The gNBs talk about the phone with the numbers of Xn, of which every try has a new
//! one. So an answer that comes late is never taken for that to another try.
//!
//! There is one procedure at a time for each phone. Meanwhile, the first gNB refuses what the second
//! one asks for, but not that it wants to stop. What the second one does is in
//! [`guests`](crate::guests), and how the packets follow the sessions in [`paths`](crate::paths).

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    ngap::{RanUeNgapId, Transfer, Tunnel},
    rrc::{self, SecondGnbCommand},
    session::{Ambr, BitRate},
    xnap::{
        Activity, ActivityNotification, AddedSession, AddressForSession, AfterChange,
        AfterModification, AfterRelease, Algorithms, Bearers, Cause, CauseProtocol,
        CauseRadioNetwork, Outcome, PhoneChange, RefusedSession, SNodeAdditionRequest,
        SNodeAdditionRequestAcknowledge, SNodeAdditionRequestReject, SNodeChangeConfirm,
        SNodeChangeRefuse, SNodeChangeRequired, SNodeModificationConfirm, SNodeModificationRefuse,
        SNodeModificationRequest, SNodeModificationRequestAcknowledge,
        SNodeModificationRequestReject, SNodeModificationRequired, SNodeReconfigurationComplete,
        SNodeReleaseConfirm, SNodeReleaseRequest, SNodeReleaseRequestAcknowledge,
        SNodeReleaseRequired, SessionForwarding, SessionToAdd, SessionToChange, UeXnapId,
        XnUAddressIndication,
    },
};
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::{
    Gather as _, PduSessionId, Qfi,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{
    Command, Ctx, Downlink, Event, Gnb, Message, OverTwo, Timer, WhyNoHandover,
    forwarding::Onward,
    handover::{Reason, Refusals},
    paths::Paths,
    xn::{WRONG_STATE, send_xn},
};

/// `TXnDCprep`: how long the other gNB may take to answer, and how long the phone may take. TS
/// 38.423 leaves the value to us.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the gNB asks a second one to stop. Our choice. The specification asks once.
const RELEASE_TRIES: u8 = 3;

type Sessions = BTreeSet<PduSessionId>;

/// The phones of this gNB that use a second one or are about to.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Seconds {
    phones: BTreeMap<RanUeNgapId, Pair>,
    /// The phone of each number that is in one of those.
    by_number: BTreeMap<UeXnapId, RanUeNgapId>,
    /// The gNBs that have not said yet that they stop. Their phones may be gone.
    ending: BTreeMap<UeXnapId, Ending>,
    /// Where the core sends the packets of these phones.
    #[serde(default)]
    pub(crate) paths: BTreeMap<RanUeNgapId, Paths>,
    /// The gNBs that could not serve a phone as its second one.
    #[serde(default)]
    pub(crate) refusals: Refusals,
    /// Whether a session went to a second gNB or came back since the last look at the guaranteed rates.
    #[serde(skip)]
    pub(crate) has_moved: bool,
}

/// Where the second gNB wants the packets of a session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Place {
    /// Those from the UPF.
    pub(crate) downlink: Tunnel,
    /// Those that this gNB still gets.
    pub(crate) onward: Option<Onward>,
}

type Places = BTreeMap<PduSessionId, Place>;

/// What a gNB knows about a phone that uses another one too.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Pair {
    now: Option<Second>,
    /// The gNB that was asked to become the second one.
    next: Option<Next>,
    /// What the second gNB was asked to change.
    change: Option<Change>,
    /// The sessions that the core has changed, which the second gNB does not know yet.
    changed: Sessions,
    /// The flows that ended in those.
    #[serde(default)]
    ended_flows: BTreeMap<PduSessionId, BTreeSet<Qfi>>,
    /// The sessions that the core has ended since no procedure was under way. New ones can have the
    /// same numbers, and are only at this gNB.
    ended: Sessions,
}

/// How the two gNBs name a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Peer {
    pub(crate) gnb: NodeId,
    pub(crate) first_id: UeXnapId,
    pub(crate) second_id: UeXnapId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Second {
    peer: Peer,
    sessions: Places,
    /// The identity that the phone has there.
    identity: u16,
    /// Runs until the phone has said that it uses this gNB.
    awaited: Option<TimerId>,
    /// The gNB that wanted this one to take its place, until the phone has done so.
    replaces: Option<Peer>,
    /// Whether the phone sends and gets nothing there.
    #[serde(default)]
    is_quiet: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Next {
    gnb: NodeId,
    first_id: UeXnapId,
    sessions: Sessions,
    timer: TimerId,
    /// From which the phone makes the key.
    counter: u16,
    /// Whether the present second gNB wants this one to take its place.
    is_wanted_by_second: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Change {
    timer: TimerId,
    to_add: Sessions,
    to_release: Sessions,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Ending {
    /// The phone, if it is known here.
    #[serde(default)]
    id: Option<RanUeNgapId>,
    gnb: NodeId,
    /// If the gNB knows it.
    second_id: Option<UeXnapId>,
    timer: TimerId,
    tries: u8,
    cause: CauseRadioNetwork,
}

impl Pair {
    /// Whether a procedure is under way.
    fn is_busy(&self) -> bool {
        let is_awaited = (self.now.as_ref()).is_some_and(|second| second.awaited.is_some());
        self.next.is_some() || self.change.is_some() || is_awaited
    }
}

impl Second {
    /// The sessions whose packets the phone sends to this gNB. New ones that have the numbers of
    /// ended ones are not here.
    fn for_phone(&self, ended: &Sessions) -> Vec<PduSessionId> {
        let there = self.sessions.keys().copied();
        there.filter(|session| !ended.contains(session)).collect()
    }
}

impl Change {
    /// Whether this is the answer. One to an earlier change may have come twice, and the messages do
    /// not say to which request they belong.
    fn is_answered_by(&self, answer: &SNodeModificationRequestAcknowledge) -> bool {
        let released = answer.changed.iter().flat_map(|it| &it.released);
        let released: Sessions = released.copied().gather();
        let mut added = added_by(answer);
        let refused = answer.not_changed.iter().flat_map(|it| &it.0);
        let known: Sessions = added_by(answer).chain(refused.copied()).gather();
        released == self.to_release
            && added.all(|session| self.to_add.contains(&session))
            && self.to_add.is_subset(&known)
            && answer.container.is_none()
    }
}

fn places(added: &[AddedSession]) -> impl Iterator<Item = (PduSessionId, Place)> {
    added.iter().map(|added| {
        let place = Place {
            downlink: added.downlink,
            onward: added.forwarding.as_ref().and_then(Onward::to),
        };
        (added.session, place)
    })
}

/// The sessions that the second gNB has now, too.
fn added_by(answer: &SNodeModificationRequestAcknowledge) -> impl Iterator<Item = PduSessionId> {
    let added = answer.changed.iter().flat_map(|it| &it.added);
    added.map(|added| added.session)
}

/// Whether the second gNB took the sessions as they are.
fn has_all_flows(added: &[AddedSession]) -> bool {
    added.iter().all(|added| added.failed_flows.is_empty())
}

impl Seconds {
    pub(crate) fn uses(&self, number: UeXnapId) -> bool {
        self.by_number.contains_key(&number) || self.ending.contains_key(&number)
    }

    /// The phone that a gNB talks about, if it is the second one.
    fn named_by(&self, peer: Peer) -> Option<(RanUeNgapId, &Pair)> {
        let id = self.by_number.get(&peer.first_id)?;
        let pair = self.phones.get(id)?;
        let is_named = pair.now.as_ref().is_some_and(|second| second.peer == peer);
        is_named.then_some((*id, pair))
    }

    /// The same, if the gNB was asked for a change.
    fn asked_to_change(&self, peer: Peer) -> Option<RanUeNgapId> {
        let (id, pair) = self.named_by(peer)?;
        pair.change.is_some().then_some(id)
    }

    /// Whether the phone sends or gets something at its second gNB, as far as that one has said.
    pub(crate) fn is_used(&self, id: RanUeNgapId) -> bool {
        let second = self.phones.get(&id).and_then(|pair| pair.now.as_ref());
        second.is_some_and(|second| !second.is_quiet)
    }

    /// The second gNB of a phone, or the one that the phone is about to use, with the sessions that
    /// it has. New ones that have the numbers of ended ones are not there.
    pub(crate) fn places(
        &self,
        id: RanUeNgapId,
    ) -> Option<(NodeId, impl Iterator<Item = (PduSessionId, &Place)>)> {
        let pair = self.phones.get(&id)?;
        let second = pair.now.as_ref()?;
        let there = second.sessions.iter();
        let there = there.filter(|(session, _)| !pair.ended.contains(session));
        Some((
            second.peer.gnb,
            there.map(|(session, place)| (*session, place)),
        ))
    }

    /// Whether the phone has not said yet that it uses its second gNB.
    pub(crate) fn is_awaited(&self, id: RanUeNgapId) -> bool {
        let second = self.phones.get(&id).and_then(|pair| pair.now.as_ref());
        second.is_some_and(|second| second.awaited.is_some())
    }

    /// Whether this second gNB waits for another one to take its place.
    fn is_replacing(&self, peer: Peer) -> bool {
        self.phones.values().any(|pair| {
            let now = pair.now.as_ref();
            let is_wanted = pair.next.as_ref().is_some_and(|it| it.is_wanted_by_second);
            is_wanted && now.is_some_and(|second| second.peer == peer)
                || now.is_some_and(|second| second.replaces == Some(peer))
        })
    }

    /// The phone that this gNB served until another one took its place, if it has not heard of that yet.
    fn replaced(&self, peer: Peer) -> Option<RanUeNgapId> {
        let mut phones = self.phones.iter();
        let is_replaced = |pair: &Pair| {
            let now = pair.now.as_ref();
            now.is_some_and(|second| second.replaces == Some(peer))
        };
        Some(*phones.find(|(_, pair)| is_replaced(pair))?.0)
    }

    /// The phone that a gNB was asked to serve too.
    fn asked_to_join(&self, gnb: NodeId, first_id: UeXnapId) -> Option<RanUeNgapId> {
        let id = self.by_number.get(&first_id)?;
        let next = self.phones.get(id)?.next.as_ref()?;
        ((next.gnb, next.first_id) == (gnb, first_id)).then_some(*id)
    }

    /// Nobody is asked any more to become the second gNB.
    fn end_next(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<Next> {
        let next = self.phones.get_mut(&id)?.next.take()?;
        ctx.cancel_timer(next.timer);
        self.by_number.remove(&next.first_id);
        Some(next)
    }

    fn end_now(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<Second> {
        let pair = self.phones.get_mut(&id)?;
        let second = pair.now.take()?;
        self.has_moved = true;
        let change = pair.change.take().map(|change| change.timer);
        for timer in change.into_iter().chain(second.awaited) {
            ctx.cancel_timer(timer);
        }
        self.by_number.remove(&second.peer.first_id);
        Some(second)
    }

    /// The core has changed a session.
    pub(crate) fn note_change(&mut self, id: RanUeNgapId, session: PduSessionId) {
        if let Some(pair) = self.phones.get_mut(&id) {
            pair.changed.insert(session);
        }
    }

    /// The core or this gNB has ended flows of a session.
    pub(crate) fn note_ended_flows(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        flows: &[Qfi],
    ) {
        if let Some(pair) = (self.phones.get_mut(&id)).filter(|_| !flows.is_empty()) {
            let ended = pair.ended_flows.entry(session).or_default();
            ended.extend(flows);
        }
    }

    /// Whether the phone has the session at its second gNB, or is about to.
    pub(crate) fn has_there(&self, id: RanUeNgapId, session: PduSessionId) -> bool {
        self.phones.get(&id).is_some_and(|pair| {
            let there = pair.now.as_ref();
            let is_there = there.is_some_and(|second| second.sessions.contains_key(&session));
            is_there && !pair.ended.contains(&session)
        })
    }

    /// The core has ended a session.
    pub(crate) fn note_end(&mut self, id: RanUeNgapId, session: PduSessionId) {
        if let Some(pair) = self.phones.get_mut(&id) {
            pair.ended.insert(session);
        }
    }
}

impl Gnb {
    /// The gNB that a phone of this one uses too, with the sessions that it has there. The phone has
    /// said that it does.
    #[must_use]
    pub fn second_of(&self, phone: NodeId) -> Option<(NodeId, impl Iterator<Item = PduSessionId>)> {
        let connection = self.connections.of_phone(phone)?;
        let pair = self.seconds.phones.get(&connection.ran_id)?;
        let second = pair.now.as_ref().filter(|it| it.awaited.is_none())?;
        Some((second.peer.gnb, second.sessions.keys().copied()))
    }

    /// Each phone for which this gNB has a second one, asks another to be that, or waits for one to stop.
    pub fn as_first(&self) -> impl Iterator<Item = OverTwo> {
        let over_two = |id, other, first_id, second_id| OverTwo {
            other,
            first_id,
            second_id,
            phone: self.connections.of_ran_id(id).and_then(|it| it.phone),
        };
        let pairs = self.seconds.phones.iter().flat_map(move |(id, pair)| {
            let now = pair.now.as_ref().map(|it| it.peer);
            let now = now.map(|it| over_two(*id, it.gnb, it.first_id, Some(it.second_id)));
            let next = pair.next.as_ref();
            let next = next.map(|it| over_two(*id, it.gnb, it.first_id, None));
            now.into_iter().chain(next)
        });
        let ending = self.seconds.ending.iter();
        pairs.chain(ending.map(|(first_id, it)| OverTwo {
            other: it.gnb,
            first_id: *first_id,
            second_id: it.second_id,
            phone: (it.id.and_then(|id| self.connections.of_ran_id(id))).and_then(|it| it.phone),
        }))
    }

    /// Whether the gNB waits for others because of phones that use or used a second one.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        let Seconds {
            phones,
            by_number,
            ending,
            paths,
            refusals: _,
            has_moved: _,
        } = &self.seconds;
        let is_busy = phones.values().any(Pair::is_busy) || !paths.values().all(Paths::is_settled);
        // Each phone has one second gNB then, and a number there.
        ending.is_empty() && !is_busy && by_number.len() == phones.len()
    }

    /// Whoever operates the network wants something.
    pub(crate) fn obey(&mut self, command: Command, ctx: &mut Ctx<'_>) {
        if self.keeps_command(&command, ctx) {
            return;
        }
        match command {
            Command::SwitchOff => self.switch_off(ctx),
            Command::AddNeighbor { gnb, neighbor } => self.add_neighbor(gnb, neighbor, ctx),
            Command::TakePhones(most) => self.set_most_phones(most),
            Command::HandOver { phone, to, hears } => {
                let is_possible = hears.then_some(()).ok_or(WhyNoHandover::NotHeard);
                let started =
                    is_possible.and_then(|()| self.hand_over(phone, to, Reason::Operator, ctx));
                if let Err(why) = started {
                    ctx.emit(|| Event::HandoverNotStarted { phone, to, why });
                }
            }
            Command::Carry(capacity) => self.carry(capacity),
            Command::AddSecond {
                phone,
                gnb,
                sessions,
                hears,
            } => {
                let sessions = (!sessions.is_empty()).then(|| sessions.into_iter().gather());
                let own = self.connections.of_phone(phone);
                let not_heard = Cause::RadioNetwork(CauseRadioNetwork::TargetNotAllowed);
                let asked = hears.then_some(()).ok_or(not_heard);
                let asked = asked.and(own.ok_or(WRONG_STATE));
                let asked = asked.and_then(|it| self.ask_second(it.ran_id, gnb, sessions, ctx));
                match asked {
                    Ok(()) => ctx.emit(|| Event::SecondGnbRequested { phone, gnb }),
                    Err(cause) => {
                        let cause = Some(cause);
                        ctx.emit(|| Event::SecondGnbNotAdded { phone, gnb, cause });
                    }
                }
            }
            Command::MoveSessions {
                phone,
                to_second,
                to_first,
            } => {
                let own = self.connections.of_phone(phone);
                let is_done = own.is_some_and(|connection| {
                    self.move_sessions(connection.ran_id, &to_second, &to_first, ctx)
                });
                let cause = Cause::RadioNetwork(CauseRadioNetwork::ReduceLoad);
                let is_done = is_done || self.give_back(phone, &to_first, cause, ctx);
                if !is_done {
                    ctx.emit(|| Event::CommandIgnored { phone });
                }
            }
            Command::ReleaseSecond { phone } => {
                let own = self.connections.of_phone(phone);
                let cause = CauseRadioNetwork::NormalRelease;
                let is_done = own.is_some_and(|it| self.end_second(it.ran_id, cause, ctx));
                if !is_done && !self.stop_for_guest(phone, cause, ctx) {
                    ctx.emit(|| Event::CommandIgnored { phone });
                }
            }
            Command::ReplaceSecond { phone, gnb } => {
                if !self.ask_for_successor(phone, gnb, ctx) {
                    ctx.emit(|| Event::CommandIgnored { phone });
                }
            }
        }
    }

    /// The phone hears other gNBs well enough to use one of them too, the best one first, or it hears its
    /// second gNB too badly. It says so again as long as that is so.
    pub(crate) fn hears_second(
        &mut self,
        phone: NodeId,
        others: &[NodeId],
        is_weak: bool,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(id) = self.connections.of_phone(phone).map(|it| it.ran_id) else {
            ctx.send(phone, Message::Downlink(Downlink::NoConnection));
            ctx.emit(|| Event::Unexpected { from: phone });
            return;
        };
        // A phone that rests said this before it knew. One that is about to go to another gNB leaves
        // its second one anyway.
        let is_busy = self.seconds.phones.get(&id).is_some_and(Pair::is_busy);
        if self.rests.has(id) || self.is_moving(id) || is_busy {
            return;
        }
        for gnb in others {
            let has_to_wait = self.seconds.refusals.has_to_wait(id, *gnb, ctx.now());
            if !has_to_wait && self.ask_second(id, *gnb, None, ctx).is_ok() {
                ctx.emit(|| Event::SecondGnbRequested { phone, gnb: *gnb });
                return;
            }
        }
        if is_weak {
            self.end_second(id, CauseRadioNetwork::HandoverDesirableForRadioReasons, ctx);
        }
    }

    /// Asks another gNB to serve a phone too (§8.3.1.2). If the phone has a second gNB, the other one
    /// takes its place (TS 37.340 §10.5.2), and gets the same sessions unless others are named.
    fn ask_second(
        &mut self,
        id: RanUeNgapId,
        gnb: NodeId,
        sessions: Option<Sessions>,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), Cause> {
        let pair = self.seconds.phones.get(&id);
        let now = pair.and_then(|pair| pair.now.as_ref());
        let present = now.map(|second| second.peer.gnb);
        let is_known = self.config.neighbors.contains_key(&gnb) && self.links.is_up(gnb);
        let connection = self.connections.of_ran_id(id);
        let can_use_two = connection.is_some_and(|connection| connection.can_use_two);
        if !is_known || !can_use_two || present == Some(gnb) {
            return Err(Cause::RadioNetwork(CauseRadioNetwork::TargetNotAllowed));
        }
        if pair.is_some_and(Pair::is_busy) || self.is_moving(id) {
            return Err(WRONG_STATE);
        }
        let sessions =
            sessions.or_else(|| now.map(|second| second.sessions.keys().copied().gather()));
        let own: Sessions = self.sessions.of(id).map(|(session, _)| session).gather();
        let sessions = sessions.unwrap_or_else(|| own.clone());
        if sessions.is_empty() || !sessions.is_subset(&own) {
            let cause = CauseRadioNetwork::UnknownPduSessionId;
            return Err(Cause::RadioNetwork(cause));
        }
        let to_add = self.sessions_to_add(id, &sessions);
        let first_id = self.new_xnap_id();
        let limit = self.connections.of_ran_id(id).and_then(|it| it.limit);
        // The gNB knows the keys of a phone once the AMF has set up its context.
        let context = self.handovers.contexts.get_mut(&id).ok_or(WRONG_STATE)?;
        let cause = Cause::RadioNetwork(CauseRadioNetwork::CountReachesMaxValue);
        let (counter, key) = context.key_for_second().ok_or(cause)?;
        let no_limit = Ambr {
            downlink: BitRate::MAX,
            uplink: BitRate::MAX,
        };
        let request = SNodeAdditionRequest {
            first_id,
            algorithms: Algorithms(context.capabilities),
            key,
            ambr: limit.unwrap_or(no_limit),
            sessions: to_add,
            container: Transfer(rrc::SECOND_GNB_REQUEST.to_vec()),
            // The simulated radio has no bearers, so all are free.
            bearers: Bearers((1..=32).collect()),
        };
        if !send_xn(gnb, request, ctx) {
            return Err(Cause::Protocol(CauseProtocol::Unspecified));
        }
        let next = Next {
            gnb,
            first_id,
            sessions,
            timer: ctx.set_timer(ANSWER_TIMEOUT, Timer::SecondGnb(first_id)),
            counter,
            is_wanted_by_second: false,
        };
        self.seconds.by_number.insert(first_id, id);
        self.seconds.phones.entry(id).or_default().next = Some(next);
        Ok(())
    }

    fn sessions_to_add(&self, id: RanUeNgapId, sessions: &Sessions) -> Vec<SessionToAdd> {
        let own = self.sessions.of(id);
        let own = own.filter(|(session, _)| sessions.contains(session));
        own.map(|(session, data)| {
            let flows = data.flows.iter().map(|flow| flow.id).collect();
            SessionToAdd(data.to_set_up(session, flows))
        })
        .collect()
    }

    /// The gNB that was asked serves the phone too (§8.3.1.2), so the phone is told.
    pub(crate) fn second_joins(
        &mut self,
        gnb: NodeId,
        answer: &SNodeAdditionRequestAcknowledge,
        ctx: &mut Ctx<'_>,
    ) {
        let peer = Peer {
            gnb,
            first_id: answer.first_id,
            second_id: answer.second_id,
        };
        let Some(id) = self.seconds.asked_to_join(gnb, answer.first_id) else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            self.end_unknown(peer, ctx);
            return;
        };
        let phone = self.connections.of_ran_id(id).and_then(|it| it.phone);
        let Some((next, phone)) = self.seconds.end_next(id, ctx).zip(phone) else {
            return;
        };
        let command = SecondGnbCommand::decode(&answer.container.0);
        let added = answer.added.as_deref().unwrap_or_default();
        let sessions: Sessions = added.iter().map(|added| added.session).gather();
        // One that it takes twice or does not take either is not clear. Only its setup would have
        // failed (§8.3.1.4). Our choice is to do without this gNB, because the two would not agree.
        // The same goes for one without some of its flows.
        let refused = answer.not_added.iter().flat_map(|it| &it.0);
        let is_clear = sessions.len() == added.len()
            && sessions.is_subset(&next.sessions)
            && has_all_flows(added)
            && refused
                .into_iter()
                .all(|it| !sessions.contains(&it.session));
        let command = command.filter(|_| is_clear && !sessions.is_empty());
        let Some(SecondGnbCommand { identity }) = command else {
            let cause = CauseRadioNetwork::Unspecified;
            self.begin_end(
                Some(id),
                (gnb, next.first_id, Some(answer.second_id)),
                cause,
                ctx,
            );
            let cause = Cause::Protocol(CauseProtocol::SemanticError);
            self.not_joined(id, &next, Some(cause), ctx);
            self.go_on(id, ctx);
            return;
        };
        let before = self.seconds.end_now(id, ctx).map(|second| second.peer);
        if let Some(before) = before.filter(|_| !next.is_wanted_by_second) {
            self.let_second_go(id, before, CauseRadioNetwork::SnMobility, ctx);
        }
        let first_id = next.first_id;
        let second = Second {
            peer,
            sessions: places(added).gather(),
            identity,
            awaited: Some(ctx.set_timer(ANSWER_TIMEOUT, Timer::SecondGnb(first_id))),
            replaces: before.filter(|_| next.is_wanted_by_second),
            is_quiet: false,
        };
        self.seconds.by_number.insert(first_id, id);
        self.seconds.has_moved = true;
        let pair = self.seconds.phones.entry(id).or_default();
        let for_phone = second.for_phone(&pair.ended);
        pair.now = Some(second);
        let downlink = Downlink::UseSecond {
            gnb,
            command: SecondGnbCommand { identity },
            counter: next.counter,
            sessions: for_phone,
        };
        ctx.send(phone, Message::Downlink(downlink));
    }

    /// A gNB serves a phone that this one does not know, or not any more. It has to stop.
    fn end_unknown(&mut self, peer: Peer, ctx: &mut Ctx<'_>) {
        let Peer {
            gnb,
            first_id,
            second_id,
        } = peer;
        if !self.seconds.uses(first_id) {
            let cause = CauseRadioNetwork::ProcedureCancelled;
            self.begin_end(None, (gnb, first_id, Some(second_id)), cause, ctx);
            return;
        }
        let ending = self.seconds.ending.get_mut(&first_id);
        if let Some(ending) = ending.filter(|ending| ending.gnb == gnb) {
            // It did not know this number when it was asked, or that is still on its way.
            ending.second_id = Some(second_id);
        }
    }

    /// The gNB that was asked does not serve the phone (§8.3.1.3).
    pub(crate) fn second_refuses(
        &mut self,
        gnb: NodeId,
        answer: &SNodeAdditionRequestReject,
        ctx: &mut Ctx<'_>,
    ) {
        let id = self.seconds.asked_to_join(gnb, answer.first_id);
        let next = id.and_then(|id| Some((id, self.seconds.end_next(id, ctx)?)));
        let Some((id, next)) = next else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        self.not_joined(id, &next, answer.cause, ctx);
        self.go_on(id, ctx);
    }

    /// The phone does not get this second gNB, and keeps the one that it had.
    fn not_joined(
        &mut self,
        id: RanUeNgapId,
        next: &Next,
        cause: Option<Cause>,
        ctx: &mut Ctx<'_>,
    ) {
        let pair = self.seconds.phones.get(&id);
        let present = pair.and_then(|pair| pair.now.as_ref()).map(|it| it.peer);
        if let Some(present) = present.filter(|_| next.is_wanted_by_second) {
            let cause = cause.unwrap_or(Cause::RadioNetwork(CauseRadioNetwork::Unspecified));
            refuse_change(present, cause, ctx);
        }
        self.seconds.refusals.note(id, next.gnb, ctx.now());
        if let Some(phone) = self.connections.of_ran_id(id).and_then(|it| it.phone) {
            let gnb = next.gnb;
            ctx.emit(|| Event::SecondGnbNotAdded { phone, gnb, cause });
        }
    }

    /// The phone has done what the second gNB wanted, which hears of it (§8.3.2).
    pub(crate) fn uses_second(&mut self, phone: NodeId, identity: u16, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_phone(phone);
        let pair = connection.and_then(|it| self.seconds.phones.get_mut(&it.ran_id));
        let second = pair.and_then(|pair| pair.now.as_mut());
        let second = second.filter(|second| second.identity == identity);
        let awaited = second.and_then(|second| Some((second.awaited.take()?, second)));
        let (Some((timer, second)), Some(connection)) = (awaited, connection) else {
            ctx.emit(|| Event::Unexpected { from: phone });
            return;
        };
        ctx.cancel_timer(timer);
        let Peer {
            gnb,
            first_id,
            second_id,
        } = second.peer;
        let id = connection.ran_id;
        if let Some(before) = second.replaces.take() {
            self.confirm_change(id, before, ctx);
        }
        let container = Transfer(rrc::SECOND_GNB_COMPLETE.to_vec());
        let complete = SNodeReconfigurationComplete {
            first_id,
            second_id,
            outcome: Some(Outcome::Applied(Some(container))),
        };
        send_xn(gnb, complete, ctx);
        ctx.emit(|| Event::SecondGnbAdded { phone, gnb });
        self.pass_on(id, ctx);
        self.forget_refusals(id);
        self.settle_paths(id, ctx);
        self.go_on(id, ctx);
    }

    /// The phone does not hear its second gNB any more, or that one does not know it (TS 37.340
    /// §7.7).
    pub(crate) fn lost_second(&mut self, phone: NodeId, identity: u16, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_phone(phone);
        let pair = connection.and_then(|it| self.seconds.phones.get(&it.ran_id));
        let second = pair.and_then(|pair| pair.now.as_ref());
        let second = second.filter(|second| second.identity == identity);
        if let Some((connection, second)) = connection.zip(second) {
            let gnb = second.peer.gnb;
            let refusals = &mut self.seconds.refusals;
            refusals.note(connection.ran_id, gnb, ctx.now());
            let cause = CauseRadioNetwork::RadioConnectionWithUeLost;
            self.end_second(connection.ran_id, cause, ctx);
        } else {
            ctx.emit(|| Event::Unexpected { from: phone });
        }
    }

    /// Whether the phone is about to go to another gNB, or has just come from there.
    fn is_moving(&self, id: RanUeNgapId) -> bool {
        self.handovers.stage(id).is_some() || self.handovers.is_from_xn(id)
    }

    /// Moves sessions between the two gNBs. Returns whether that was possible.
    fn move_sessions(
        &mut self,
        id: RanUeNgapId,
        to_second: &[PduSessionId],
        to_first: &[PduSessionId],
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some(pair) = self.seconds.phones.get(&id) else {
            return false;
        };
        let Some(second) = pair.now.as_ref().filter(|_| !pair.is_busy()) else {
            return false;
        };
        let to_add: Sessions = to_second.iter().copied().gather();
        let to_release: Sessions = to_first.iter().copied().gather();
        let there: Sessions = second.sessions.keys().copied().gather();
        let is_possible = to_release.is_subset(&there)
            && to_add.is_disjoint(&there)
            && to_add.iter().all(|it| self.sessions.get(id, *it).is_some());
        if !is_possible || to_add.is_empty() && to_release.is_empty() || self.is_moving(id) {
            return false;
        }
        if to_add.is_empty() && to_release == there {
            return self.end_second(id, CauseRadioNetwork::NormalRelease, ctx);
        }
        self.ask_for_change(id, to_add, &to_release, ctx);
        true
    }

    /// Asks the second gNB for changes (§8.3.3.2), and for those that wait. No procedure may be under
    /// way.
    fn ask_for_change(
        &mut self,
        id: RanUeNgapId,
        to_add: Sessions,
        to_release: &Sessions,
        ctx: &mut Ctx<'_>,
    ) {
        let back = self.take_sessions_back(id, Some(to_release), ctx);
        let sessions_to_add = self.sessions_to_add(id, &to_add);
        let Some(pair) = self.seconds.phones.get_mut(&id) else {
            return;
        };
        let Some(Second { peer, sessions, .. }) = &pair.now else {
            return;
        };
        let Peer {
            gnb,
            first_id,
            second_id,
        } = *peer;
        let mut changed = core::mem::take(&mut pair.changed);
        let ended_flows = core::mem::take(&mut pair.ended_flows);
        changed.retain(|session| sessions.contains_key(session) && !to_release.contains(session));
        let to_change = changed.iter().filter_map(|session| {
            let data = self.sessions.get(id, *session)?;
            let has = |flow: &Qfi| data.flows.iter().any(|it| it.id == *flow);
            let released = ended_flows.get(session).into_iter().flatten();
            Some(SessionToChange {
                session: *session,
                ambr: data.ambr,
                uplink: Some(data.uplink),
                flows: data.flows.clone(),
                released: released.copied().filter(|flow| !has(flow)).collect(),
            })
        });
        let to_change: Vec<_> = to_change.collect();
        let released = to_release.iter().map(|session| RefusedSession {
            session: *session,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::NormalRelease)),
        });
        let request = SNodeModificationRequest {
            first_id,
            second_id,
            cause: Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified)),
            change: Some(PhoneChange {
                key: None,
                ambr: None,
                to_add: sessions_to_add,
                to_change,
                to_release: released.collect(),
            }),
        };
        pair.change = Some(Change {
            timer: ctx.set_timer(ANSWER_TIMEOUT, Timer::SecondGnb(first_id)),
            to_add,
            to_release: to_release.clone(),
        });
        say_where(*peer, back, ctx);
        send_xn(gnb, request, ctx);
    }

    /// Tells the second gNB of a phone what the core has changed in the meantime, unless a procedure
    /// is under way. Then this comes after it.
    pub(crate) fn go_on(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let Some(pair) = self.seconds.phones.get_mut(&id) else {
            return;
        };
        if pair.is_busy() {
            return;
        }
        let Some(second) = &pair.now else {
            self.seconds.phones.remove(&id);
            return;
        };
        let paths = self.seconds.paths.get(&id);
        // Also if the core does not send the packets there.
        let is_gone = |session: &&PduSessionId| {
            pair.ended.contains(*session) || paths.is_some_and(|paths| paths.is_refused(**session))
        };
        let gone: Sessions = second.sessions.keys().filter(is_gone).copied().gather();
        let mut changed = pair.changed.iter();
        if gone.len() == second.sessions.len() {
            if gone.iter().any(|it| !pair.ended.contains(it)) {
                let gnb = second.peer.gnb;
                self.seconds.refusals.note(id, gnb, ctx.now());
            }
            self.end_second(id, CauseRadioNetwork::NormalRelease, ctx);
        } else if !gone.is_empty() || changed.any(|it| second.sessions.contains_key(it)) {
            self.ask_for_change(id, Sessions::new(), &gone, ctx);
        } else {
            // They were about sessions that only this gNB has.
            pair.changed.clear();
            pair.ended_flows.clear();
            pair.ended.clear();
        }
    }

    /// The second gNB has changed what it was asked for (§8.3.3.2).
    pub(crate) fn second_changed(
        &mut self,
        gnb: NodeId,
        answer: &SNodeModificationRequestAcknowledge,
        ctx: &mut Ctx<'_>,
    ) {
        let peer = Peer {
            gnb,
            first_id: answer.first_id,
            second_id: answer.second_id,
        };
        let id = self.seconds.asked_to_change(peer);
        let phone = id.and_then(|id| self.connections.of_ran_id(id)?.phone);
        let pair = id.and_then(|id| self.seconds.phones.get_mut(&id));
        let parts = pair.and_then(|pair| {
            let change = pair
                .change
                .take_if(|change| change.is_answered_by(answer))?;
            Some((change, pair.now.as_mut()?, &pair.ended))
        });
        let (Some(id), Some(phone), Some((change, second, ended))) = (id, phone, parts) else {
            self.end_disagreement(peer, ctx);
            return;
        };
        ctx.cancel_timer(change.timer);
        let before: Vec<_> = second.sessions.keys().copied().collect();
        second
            .sessions
            .retain(|it, _| !change.to_release.contains(it));
        let added = answer.changed.iter().flat_map(|it| places(&it.added));
        second.sessions.extend(added);
        self.seconds.has_moved = true;
        if !second.sessions.keys().eq(&before) {
            let sessions = second.for_phone(ended);
            ctx.send(phone, Message::Downlink(Downlink::SecondServes(sessions)));
        }
        ctx.emit(|| Event::SecondGnbChanged { phone, gnb });
        if answer.not_changed.is_some() {
            let cause = None;
            ctx.emit(|| Event::SecondGnbNotChanged { phone, gnb, cause });
        }
        let refused = answer.not_changed.iter().flat_map(|it| &it.0);
        let has_all = answer.changed.iter().all(|it| has_all_flows(&it.added));
        if has_all && refused.into_iter().all(|it| change.to_add.contains(it)) {
            self.pass_on(id, ctx);
            self.forget_refusals(id);
            self.settle_paths(id, ctx);
            self.go_on(id, ctx);
        } else {
            // The core wants it otherwise, so the second gNB cannot go on.
            self.end_second(id, CauseRadioNetwork::Unspecified, ctx);
        }
    }

    /// The second gNB has changed nothing (§8.3.3.3). If the core wanted it, that one cannot go on.
    pub(crate) fn second_unchanged(
        &mut self,
        gnb: NodeId,
        answer: &SNodeModificationRequestReject,
        ctx: &mut Ctx<'_>,
    ) {
        let peer = Peer {
            gnb,
            first_id: answer.first_id,
            second_id: answer.second_id,
        };
        let id = self.seconds.asked_to_change(peer);
        let pair = id.and_then(|id| Some((id, self.seconds.phones.get_mut(&id)?)));
        let change = pair.and_then(|(id, pair)| Some((id, pair.change.take()?)));
        let Some((id, change)) = change else {
            self.end_disagreement(peer, ctx);
            return;
        };
        ctx.cancel_timer(change.timer);
        self.leave_there(id, &change.to_release);
        if let Some(phone) = self.connections.of_ran_id(id).and_then(|it| it.phone) {
            let cause = answer.cause;
            ctx.emit(|| Event::SecondGnbNotChanged { phone, gnb, cause });
        }
        // Our gNBs say the latter if they do not serve the phone.
        if change.to_add.is_empty() || answer.cause == Some(WRONG_STATE) {
            self.end_second(id, CauseRadioNetwork::Unspecified, ctx);
        } else {
            self.go_on(id, ctx);
        }
    }

    /// The second gNB answers something that this one does not wait for. Then a message was lost, came
    /// twice or came too late. No message says which request it answers, and a request that comes twice
    /// is carried out twice, so nobody knows whether both gNBs mean the same sessions.
    fn end_disagreement(&mut self, peer: Peer, ctx: &mut Ctx<'_>) {
        ctx.emit(|| Event::Unexpected { from: peer.gnb });
        if let Some((id, _)) = self.seconds.named_by(peer) {
            self.end_second(id, CauseRadioNetwork::Unspecified, ctx);
        }
    }

    /// The second gNB gives sessions back (§8.3.4.2).
    pub(crate) fn second_gives_back(
        &mut self,
        gnb: NodeId,
        request: &SNodeModificationRequired,
        ctx: &mut Ctx<'_>,
    ) {
        let (first_id, second_id) = (request.first_id, request.second_id);
        let peer = Peer {
            gnb,
            first_id,
            second_id,
        };
        let named = self.seconds.named_by(peer);
        let id = named.map(|(id, _)| id);
        let is_busy = named.is_none_or(|(id, pair)| pair.is_busy() || self.is_moving(id));
        let released = request.released.iter().flat_map(|released| &released.0);
        let released: Sessions = released.copied().gather();
        let second = id.and_then(|id| self.seconds.phones.get_mut(&id)?.now.as_mut());
        let has_all = (second.as_ref()).is_some_and(|it| {
            let mut released = released.iter();
            released.all(|session| it.sessions.contains_key(session))
        });
        let unknown = CauseRadioNetwork::UnknownPduSessionId;
        let cause = if is_busy || released.is_empty() {
            Some(WRONG_STATE)
        } else {
            (!has_all).then_some(Cause::RadioNetwork(unknown))
        };
        if cause.is_some() {
            let refusal = SNodeModificationRefuse {
                first_id,
                second_id,
                cause,
                diagnostics: None,
            };
            send_xn(gnb, refusal, ctx);
            match id {
                // The two do not agree on the sessions (§8.3.4.4).
                Some(id) if cause != Some(WRONG_STATE) => {
                    self.end_second(id, unknown, ctx);
                }
                Some(_) => {}
                None => self.end_unknown(peer, ctx),
            }
            return;
        }
        let (Some(id), Some(second)) = (id, second) else {
            return;
        };
        second
            .sessions
            .retain(|session, _| !released.contains(session));
        let sessions: Vec<_> = second.sessions.keys().copied().collect();
        self.seconds.has_moved = true;
        let back = self.take_sessions_back(id, Some(&released), ctx);
        let confirm = SNodeModificationConfirm {
            first_id,
            second_id,
            released: (!back.is_empty()).then_some(AfterModification(back)),
            diagnostics: None,
        };
        send_xn(gnb, confirm, ctx);
        if sessions.is_empty() {
            self.end_second(id, CauseRadioNetwork::NormalRelease, ctx);
        } else if let Some(phone) = self.connections.of_ran_id(id).and_then(|it| it.phone) {
            ctx.send(phone, Message::Downlink(Downlink::SecondServes(sessions)));
            ctx.emit(|| Event::SecondGnbChanged { phone, gnb });
            self.forget_refusals(id);
            self.settle_paths(id, ctx);
        }
    }

    /// The second gNB wants another one to take its place (§8.3.5.2).
    pub(crate) fn second_wants_successor(
        &mut self,
        gnb: NodeId,
        request: &SNodeChangeRequired,
        ctx: &mut Ctx<'_>,
    ) {
        let peer = Peer {
            gnb,
            first_id: request.first_id,
            second_id: request.second_id,
        };
        if self.seconds.is_replacing(peer) {
            // It came twice.
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        }
        let id = self.seconds.named_by(peer).map(|(id, _)| id);
        let mut neighbors = self.config.neighbors.iter();
        let target = neighbors.find(|(_, neighbor)| neighbor.target().gnb == request.target.0);
        let not_allowed = Cause::RadioNetwork(CauseRadioNetwork::TargetNotAllowed);
        let target = target.map(|(gnb, _)| *gnb).ok_or(not_allowed);
        let asked = id.ok_or(WRONG_STATE).and_then(|id| Ok((id, target?)));
        let asked = asked.and_then(|(id, target)| {
            self.ask_second(id, target, None, ctx)?;
            Ok((id, target))
        });
        let (id, target) = match asked {
            Ok(asked) => asked,
            Err(cause) => {
                refuse_change(peer, cause, ctx);
                self.end_unknown(peer, ctx);
                return;
            }
        };
        let pair = self.seconds.phones.get_mut(&id);
        if let Some(next) = pair.and_then(|pair| pair.next.as_mut()) {
            next.is_wanted_by_second = true;
        }
        if let Some(phone) = self.connections.of_ran_id(id).and_then(|it| it.phone) {
            let gnb = target;
            ctx.emit(|| Event::SecondGnbRequested { phone, gnb });
        }
    }

    /// The second gNB says whether the phone sends or gets something there (§8.3.11.2).
    pub(crate) fn second_reports(
        &mut self,
        gnb: NodeId,
        report: &ActivityNotification,
        ctx: &mut Ctx<'_>,
    ) {
        let peer = Peer {
            gnb,
            first_id: report.first_id,
            second_id: report.second_id,
        };
        let id = self.seconds.named_by(peer).map(|(id, _)| id);
        let pair = id.and_then(|id| Some((id, self.seconds.phones.get_mut(&id)?)));
        let second = pair.and_then(|(id, pair)| Some((id, pair.now.as_mut()?)));
        let (Some((id, second)), Some(activity)) = (second, report.activity) else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        second.is_quiet = activity == Activity::Inactive;
        if second.is_quiet {
            self.note_use_at_second(id, ctx.now());
        }
        self.second_has_reported(id, ctx);
    }

    /// The second gNB stops, and nobody can refuse that (§8.3.7.2).
    pub(crate) fn second_stops(
        &mut self,
        gnb: NodeId,
        request: &SNodeReleaseRequired,
        ctx: &mut Ctx<'_>,
    ) {
        let (first_id, second_id) = (request.first_id, request.second_id);
        let peer = Peer {
            gnb,
            first_id,
            second_id,
        };
        let present = self.seconds.named_by(peer).map(|(id, _)| id);
        let id = present.or_else(|| self.seconds.replaced(peer));
        let back = id.map_or_default(|id| self.take_sessions_back(id, None, ctx));
        // It also gets this answer if this gNB has forgotten the phone, or else it would ask again.
        let confirm = SNodeReleaseConfirm {
            first_id,
            second_id,
            released: (!back.is_empty()).then_some(AfterRelease(back)),
            diagnostics: None,
        };
        send_xn(gnb, confirm, ctx);
        let ending = self.seconds.ending.get(&first_id);
        let id = id.or_else(|| ending?.id);
        if let Some(id) = present {
            self.seconds.refusals.note(id, gnb, ctx.now());
            self.forget_second(id, ctx);
            self.settle_paths(id, ctx);
            self.go_on(id, ctx);
        } else if let Some(ending) = self.seconds.ending.get(&first_id).copied()
            && ending.gnb == gnb
        {
            ctx.cancel_timer(ending.timer);
            self.seconds.ending.remove(&first_id);
        } else {
            self.forget_replaced(peer);
        }
        self.let_go_later(id, peer, ctx);
    }

    /// The gNB that wanted another one to take its place does not have to hear of it any more.
    fn forget_replaced(&mut self, peer: Peer) {
        for pair in self.seconds.phones.values_mut() {
            if let Some(second) = &mut pair.now
                && second.replaces == Some(peer)
            {
                second.replaces = None;
            }
        }
    }

    /// The phone has no second gNB from now on, without telling that one. Returns which one it was.
    fn forget_second(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<Second> {
        let phone = self.connections.of_ran_id(id).and_then(|it| it.phone);
        if let Some(phone) = phone.filter(|_| self.seconds.places(id).is_some()) {
            ctx.send(phone, Message::Downlink(Downlink::LeaveSecond));
        }
        self.end_present(id, ctx)
    }

    /// The same without telling the phone.
    fn end_present(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<Second> {
        let second = self.seconds.end_now(id, ctx)?;
        if !second.is_quiet {
            // What the phone did there does not count any more, and this gNB does not know when that was.
            self.use_connection(id, ctx);
        }
        self.forget_refusals(id);
        if let Some(before) = second.replaces {
            // The phone does not go back to it.
            self.confirm_change(id, before, ctx);
        }
        if let Some(phone) = self.connections.of_ran_id(id).and_then(|it| it.phone) {
            let gnb = second.peer.gnb;
            ctx.emit(|| Event::SecondGnbReleased { phone, gnb });
        }
        Some(second)
    }

    /// The phone uses only this gNB from now on, and the second one hears of it (§8.3.6.2). Returns
    /// whether there was one, or one was asked.
    pub(crate) fn end_second(
        &mut self,
        id: RanUeNgapId,
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let was_asked = self.stop_asking(id, cause, ctx);
        let second = self.forget_second(id, ctx);
        self.seconds.phones.remove(&id);
        let Some(Second { peer, .. }) = second else {
            return was_asked;
        };
        self.let_second_go(id, peer, cause, ctx);
        self.settle_paths(id, ctx);
        true
    }

    /// The same for a phone that is about to go to another gNB. The command to go tells it so, and
    /// the core hears from the other gNB where the packets go.
    pub(crate) fn leave_second_behind(
        &mut self,
        id: RanUeNgapId,
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) {
        self.stop_asking(id, cause, ctx);
        let second = self.end_present(id, ctx);
        self.seconds.phones.remove(&id);
        if let Some(Second { peer, .. }) = second {
            self.let_second_go(id, peer, cause, ctx);
        }
    }

    /// Asks a gNB to stop that served sessions of the phone, whose packets come back.
    fn let_second_go(
        &mut self,
        id: RanUeNgapId,
        peer: Peer,
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) {
        let back = self.take_sessions_back(id, None, ctx);
        self.forget_refusals(id);
        say_where(peer, back, ctx);
        let named = (peer.gnb, peer.first_id, Some(peer.second_id));
        self.begin_end(Some(id), named, cause, ctx);
    }

    /// The gNB that wanted another one to take its place can stop (§8.3.5.2).
    fn confirm_change(&mut self, id: RanUeNgapId, before: Peer, ctx: &mut Ctx<'_>) {
        let back = self.take_sessions_back(id, None, ctx);
        let confirm = SNodeChangeConfirm {
            first_id: before.first_id,
            second_id: before.second_id,
            moved: (!back.is_empty()).then(|| AfterChange::from(back)),
            diagnostics: None,
        };
        send_xn(before.gnb, confirm, ctx);
        self.let_go_later(Some(id), before, ctx);
    }

    /// The gNB that was asked to become the second one of a phone does not have to any more.
    /// Returns whether there was one. Call [`Self::go_on`] next, if the phone keeps its second gNB.
    pub(crate) fn stop_asking(
        &mut self,
        id: RanUeNgapId,
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some(next) = self.seconds.end_next(id, ctx) else {
            return false;
        };
        self.begin_end(Some(id), (next.gnb, next.first_id, None), cause, ctx);
        self.not_joined(id, &next, Some(Cause::RadioNetwork(cause)), ctx);
        true
    }

    /// Asks a gNB to stop until it says that it does (§8.3.6.2).
    fn begin_end(
        &mut self,
        id: Option<RanUeNgapId>,
        (gnb, first_id, second_id): (NodeId, UeXnapId, Option<UeXnapId>),
        cause: CauseRadioNetwork,
        ctx: &mut Ctx<'_>,
    ) {
        let request = SNodeReleaseRequest {
            first_id,
            second_id,
            cause: Some(Cause::RadioNetwork(cause)),
        };
        send_xn(gnb, request, ctx);
        let ending = Ending {
            id,
            gnb,
            second_id,
            timer: ctx.set_timer(ANSWER_TIMEOUT, Timer::SecondGnb(first_id)),
            tries: 1,
            cause,
        };
        self.seconds.ending.insert(first_id, ending);
    }

    /// The second gNB has stopped, and may forget the phone (TS 37.340 §10.4.2).
    pub(crate) fn second_stopped(
        &mut self,
        gnb: NodeId,
        answer: &SNodeReleaseRequestAcknowledge,
        ctx: &mut Ctx<'_>,
    ) {
        let first_id = answer.first_id;
        let ending = self.seconds.ending.get(&first_id).copied();
        let Some(ending) = ending.filter(|ending| ending.gnb == gnb) else {
            ctx.emit(|| Event::Unexpected { from: gnb });
            return;
        };
        ctx.cancel_timer(ending.timer);
        self.seconds.ending.remove(&first_id);
        if let Some(second_id) = ending.second_id.or(answer.second_id) {
            let peer = Peer {
                gnb,
                first_id,
                second_id,
            };
            self.let_go_later(ending.id, peer, ctx);
        }
    }

    /// Somebody did not answer in time.
    pub(crate) fn second_expired(&mut self, number: UeXnapId, ctx: &mut Ctx<'_>) {
        if let Some(ending) = self.seconds.ending.get_mut(&number) {
            if ending.tries >= RELEASE_TRIES {
                let gnb = ending.gnb;
                self.seconds.ending.remove(&number);
                ctx.emit(|| Event::SecondGnbNotAnswered { gnb });
                return;
            }
            ending.tries += 1;
            ending.timer = ctx.set_timer(ANSWER_TIMEOUT, Timer::SecondGnb(number));
            let request = SNodeReleaseRequest {
                first_id: number,
                second_id: ending.second_id,
                cause: Some(Cause::RadioNetwork(ending.cause)),
            };
            send_xn(ending.gnb, request, ctx);
            return;
        }
        // The timers of all others that are gone were cancelled.
        let Some(id) = self.seconds.by_number.get(&number).copied() else {
            return;
        };
        let is_next = (self.seconds.phones.get(&id))
            .and_then(|pair| pair.next.as_ref())
            .is_some_and(|next| next.first_id == number);
        if is_next {
            self.stop_asking(id, CauseRadioNetwork::TxnDcPrepExpiry, ctx);
            self.go_on(id, ctx);
        } else {
            self.end_second(id, CauseRadioNetwork::TxnDcPrepExpiry, ctx);
        }
    }

    /// Another gNB started anew, and knows nothing of the phones of this one.
    pub(crate) fn forget_second_at(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        let ending = self.seconds.ending.iter();
        let ended: Vec<_> = ending
            .filter(|(_, it)| it.gnb == gnb)
            .map(|(number, it)| (*number, it.timer))
            .collect();
        for (number, timer) in ended {
            ctx.cancel_timer(timer);
            self.seconds.ending.remove(&number);
        }
        let ids: Vec<_> = self.seconds.phones.keys().copied().collect();
        for id in ids {
            let Some(pair) = self.seconds.phones.get_mut(&id) else {
                continue;
            };
            let is_next = pair.next.as_ref().is_some_and(|next| next.gnb == gnb);
            let is_now = pair.now.as_ref().is_some_and(|it| it.peer.gnb == gnb);
            let mut was_before = false;
            if let Some(second) = &mut pair.now {
                was_before = second.replaces.is_some_and(|before| before.gnb == gnb);
                second.replaces = second.replaces.filter(|before| before.gnb != gnb);
                was_before |= is_now && second.replaces.is_none();
            }
            if was_before {
                self.stop_passing_on(id, ctx);
            }
            if is_now {
                self.forget_second(id, ctx);
            }
            if let Some(next) = is_next.then(|| self.seconds.end_next(id, ctx)).flatten() {
                self.not_joined(id, &next, None, ctx);
            }
            self.settle_paths(id, ctx);
            self.go_on(id, ctx);
        }
    }
}

/// Tells the second gNB where the packets go that it still gets, before it stops to serve these
/// sessions (TS 37.340 §10.3.2, §10.4.2).
fn say_where(peer: Peer, addresses: Vec<SessionForwarding>, ctx: &mut Ctx<'_>) {
    if !addresses.is_empty() {
        let sessions = addresses.into_iter().map(|it| AddressForSession {
            session: it.session,
            forwarding: Some(it.forwarding),
        });
        let indication = XnUAddressIndication {
            target_id: peer.first_id,
            source_id: peer.second_id,
            sessions: sessions.collect(),
        };
        send_xn(peer.gnb, indication, ctx);
    }
}

/// The second gNB has to go on (§8.3.5.3).
fn refuse_change(peer: Peer, cause: Cause, ctx: &mut Ctx<'_>) {
    let refusal = SNodeChangeRefuse {
        first_id: peer.first_id,
        second_id: peer.second_id,
        cause: Some(cause),
        diagnostics: None,
    };
    send_xn(peer.gnb, refusal, ctx);
}
