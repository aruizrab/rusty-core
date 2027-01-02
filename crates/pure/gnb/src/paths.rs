//! Where the core sends the packets for phones that use a second gNB, as the first one sees it (TS
//! 37.340 §10.2.2, steps 8 to 12).
//!
//! The first gNB has them sent straight to the second one for the sessions that this one serves, and
//! back when that ends. The AMF hears of one change at a time for each phone. The next request says
//! what is true by then, so nothing waits for the answer.
//!
//! On its way, a packet can still be sent to the gNB before. That one passes it on, in this way:
//!
//! - The first gNB passes on what comes in the tunnel of the session, until the UPF says that nothing
//!   more does.
//! - A session that comes back gets a new tunnel, because the old one can still be in use for the
//!   other direction. The second gNB passes on what it gets, until the UPF says the same to it.
//! - If another second gNB follows, packets go from the one before it through the first gNB.
//!
//! - If the core was never asked to send to a second gNB, or refused to, the UPF says nothing to that
//!   gNB. Then the first one does, as soon as the UPF has said to it that nothing more comes.
//!
//! So each packet takes the way of those before it, and the phone gets them in order. A second gNB
//! may forget the phone only when nothing goes there any more.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        ModifyIndicationTransfer, PduSessionResourceModifyConfirm,
        PduSessionResourceModifyIndication, RanUeNgapId, SessionItem, Tunnel,
    },
    xnap::{SessionForwarding, UeContextRelease},
};
use rusty_core_node::{NodeId, TimerId};
use rusty_core_types::{
    Gather as _, PduSessionId,
    collections::{BTreeMap, BTreeSet, btree_map},
};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Event, Gnb, Timer, second::Peer, sessions::DataSession, user_plane::Link, xn::send_xn,
};

/// How long the core may take before the gNB asks it again. Our choice: all [`CORE_TRIES`] together take longer
/// than our AMF asks a silent SMF, which is 75 seconds, so that the gNB does not give up before.
const CORE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the gNB waits before it asks again for packets that have to come back to it, because it
/// cannot do without them. Our choice.
const PAUSE: Duration = Duration::from_secs(1);
/// How often the gNB asks the core before it changes its mind. Our choice.
const CORE_TRIES: u8 = 3;

/// The end of a tunnel from the UPF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct End {
    /// `None` is this gNB.
    gnb: Option<NodeId>,
    tunnel: Tunnel,
}

/// What a phone with a second gNB needs, or one that had one shortly before.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Paths {
    /// Where the UPF sends the packets of a session, if that is not its tunnel in this gNB.
    elsewhere: BTreeMap<PduSessionId, End>,
    /// The sessions of which packets went on to the second gNB, and its ends for the UPF.
    given: BTreeMap<PduSessionId, End>,
    asked: Option<Asked>,
    /// The sessions of which the gNB does not know where the core sends their packets, because it got no
    /// answer. Only a yes ends that. After a no, all is as before, which it does not know either.
    /// A new session with the number of one of them only makes the gNB ask once more than it has to.
    unsure: BTreeSet<PduSessionId>,
    /// The sessions that the core does not send where they belong.
    refused: BTreeSet<PduSessionId>,
    /// The gNBs that have stopped to be the second one, and still pass packets on.
    stopped: Vec<Peer>,
}

/// What the core was asked for.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Asked {
    /// After a refusal, only what the gNB is about to ask for again.
    wanted: BTreeMap<PduSessionId, End>,
    /// Whether that is so.
    is_refused: bool,
    timer: TimerId,
    tries: u8,
}

impl Paths {
    fn is_over(&self) -> bool {
        let Self {
            elsewhere,
            given,
            asked,
            // The gNB asks as long as there is one.
            unsure: _,
            refused,
            stopped,
        } = self;
        elsewhere.is_empty()
            && given.is_empty()
            && asked.is_none()
            && refused.is_empty()
            && stopped.is_empty()
    }

    /// Whether the gNB waits for the core or for the end of a tunnel.
    pub(crate) fn is_settled(&self) -> bool {
        self.asked.is_none() && self.stopped.is_empty()
    }

    /// Whether the UPF sends to this end, or may do so soon.
    fn may_use(&self, session: PduSessionId, there: End) -> bool {
        let asked = self.asked.iter();
        let wanted = asked.filter_map(|asked| asked.wanted.get(&session));
        let mut ends = wanted.chain(self.elsewhere.get(&session));
        self.unsure.contains(&session) || ends.any(|end| *end == there)
    }

    /// Whether the core refused to send the packets of a session to the second gNB.
    pub(crate) fn is_refused(&self, session: PduSessionId) -> bool {
        self.refused.contains(&session)
    }
}

impl Gnb {
    fn own_end(&self, data: &DataSession) -> End {
        End {
            gnb: None,
            tunnel: self.tunnel_to(data.downlink),
        }
    }

    /// Whether the UPF will send nothing in the tunnel that a session has in this gNB.
    pub(crate) fn is_unused(&self, id: RanUeNgapId, session: PduSessionId) -> bool {
        let paths = self.seconds.paths.get(&id);
        let Some((paths, data)) = paths.zip(self.sessions.get(id, session)) else {
            return false;
        };
        let asked = paths.asked.iter().filter(|asked| !asked.is_refused);
        let asked = asked.flat_map(|asked| &asked.wanted);
        let mut asked = asked.filter(|(wanted, _)| **wanted == session);
        let is_wanted = asked.any(|(_, end)| *end == self.own_end(data));
        paths.elsewhere.contains_key(&session) && !is_wanted
    }

    /// From now on, packets for the sessions of the second gNB go there (TS 37.340 §10.2.2, step 8).
    pub(crate) fn pass_on(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let phone = self.connections.of_ran_id(id).and_then(|it| it.phone);
        let (Some(phone), Some((gnb, places))) = (phone, self.seconds.places(id)) else {
            return;
        };
        let places: Vec<_> = places
            .map(|(session, place)| (session, place.downlink, place.onward.clone()))
            .collect();
        for (session, tunnel, onward) in places {
            let Some(downlink) = self.sessions.get(id, session).map(|data| data.downlink) else {
                continue;
            };
            let paths = self.seconds.paths.entry(id).or_default();
            let btree_map::Entry::Vacant(given) = paths.given.entry(session) else {
                continue;
            };
            given.insert(End {
                gnb: Some(gnb),
                tunnel,
            });
            if let Some(there) = onward {
                let to = (Link::Xn, gnb);
                let ends_with_old = self.is_unused(id, session);
                let about_ends = (Some(tunnel.teid), ends_with_old);
                self.send_away((downlink, Some(phone)), to, there, about_ends, ctx);
            }
        }
    }

    /// The first gNB serves these sessions of a phone again, or all. Returns where it wants the
    /// packets that the second one still gets (TS 37.340 §10.4.2, step 1).
    pub(crate) fn take_sessions_back(
        &mut self,
        id: RanUeNgapId,
        only: Option<&BTreeSet<PduSessionId>>,
        ctx: &mut Ctx<'_>,
    ) -> Vec<SessionForwarding> {
        let Some(paths) = self.seconds.paths.get_mut(&id) else {
            return Vec::new();
        };
        let is_meant = |session: &PduSessionId| only.is_none_or(|only| only.contains(session));
        let back: Vec<_> = paths.given.extract_if(.., |it, _| is_meant(it)).collect();
        let mut addresses = Vec::new();
        for (session, there) in back {
            let Some(data) = self.sessions.get(id, session) else {
                continue;
            };
            let before = data.downlink;
            let flows: Vec<_> = data.flows.iter().map(|flow| flow.id).collect();
            let end = self.own_end(data);
            if let Some(paths) = self.seconds.paths.get_mut(&id) {
                let is_unused = !paths.may_use(session, there);
                // The core still sends there until it is asked again.
                paths.elsewhere.entry(session).or_insert(end);
                if let Some(gnb) = there.gnb.filter(|_| is_unused) {
                    self.end_unused(Some(before), (gnb, there.tunnel.teid), ctx);
                }
            }
            let downlink = self.sessions.new_tunnel(&self.forwards);
            self.sessions.change_downlink(id, session, downlink);
            self.forwards.note_end(before, false);
            self.end_way_there(before, ctx);
            self.forwards.replace(before, downlink, ctx.now());
            let forwarding = self.accept_forwarding(&flows, &flows, (Link::Xn, downlink));
            addresses.extend(forwarding.map(|forwarding| SessionForwarding {
                session,
                forwarding,
            }));
        }
        addresses
    }

    /// The gNB can ask the core again for the sessions that the second gNB does not have any more.
    pub(crate) fn forget_refusals(&mut self, id: RanUeNgapId) {
        let places = self.seconds.places(id);
        let places =
            places.map_or_default(|(_, places)| places.map(|(session, _)| session).gather());
        if let Some(paths) = self.seconds.paths.get_mut(&id) {
            paths.refused = paths.refused.intersection(&places).copied().gather();
        }
    }

    /// The second gNB did not give these sessions back after all.
    pub(crate) fn leave_there(&mut self, id: RanUeNgapId, sessions: &BTreeSet<PduSessionId>) {
        let places = self.seconds.places(id).into_iter();
        let places = places.flat_map(|(gnb, places)| {
            places.map(move |(session, place)| {
                let end = End {
                    gnb: Some(gnb),
                    tunnel: place.downlink,
                };
                (session, end)
            })
        });
        let given: Vec<_> = places.filter(|(it, _)| sessions.contains(it)).collect();
        if let Some(paths) = self.seconds.paths.get_mut(&id) {
            paths.given.extend(given);
        }
    }

    /// The second gNB is gone, with the packets that it had. This one does not send any more there.
    pub(crate) fn stop_passing_on(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let given = self.seconds.paths.get_mut(&id);
        let given = given.map_or_default(|paths| core::mem::take(&mut paths.given));
        for session in given.into_keys() {
            if let Some(downlink) = self.sessions.get(id, session).map(|data| data.downlink) {
                self.stop_forwarding(downlink, ctx);
            }
        }
    }

    /// Has the core send packets where they belong, unless it was asked for something already. A phone that gets
    /// ready for another gNB takes them along soon, or stays, and then this comes again.
    pub(crate) fn settle_paths(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let is_moving = self.handovers.is_under_way(id);
        let is_asked = (self.seconds.paths.get(&id)).is_some_and(|paths| paths.asked.is_some());
        // The next second gNB gets the packets once the phone is there.
        if !is_moving && !is_asked && !self.seconds.is_awaited(id) {
            self.ask_core(id, 1, ctx);
        }
    }

    /// Also names the sessions of which the gNB is not sure where the core sends their packets.
    fn ask_core(&mut self, id: RanUeNgapId, tries: u8, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_ran_id(id);
        let Some(amf_ue_id) = connection.and_then(|connection| connection.amf_id) else {
            return;
        };
        let Some(paths) = self.seconds.paths.get(&id) else {
            return;
        };
        let second = self.seconds.places(id);
        let second = second.map(|(gnb, places)| (gnb, places.gather::<BTreeMap<_, _>>()));
        let wanted = self.sessions.of(id).filter_map(|(session, data)| {
            let own = self.own_end(data);
            let there = second.as_ref().and_then(|(gnb, places)| {
                let gnb = Some(*gnb);
                let tunnel = places.get(&session)?.downlink;
                Some(End { gnb, tunnel })
            });
            let there = there.unwrap_or(own);
            let now = paths.elsewhere.get(&session).copied().unwrap_or(own);
            let is_wrong = there != now || paths.unsure.contains(&session);
            (is_wrong && !paths.is_refused(session)).then_some((session, there))
        });
        let wanted: BTreeMap<_, _> = wanted.gather();
        if wanted.is_empty() {
            self.let_stopped_go(id, ctx);
            return;
        }
        let sessions = wanted.iter().filter_map(|(session, end)| {
            let data = self.sessions.get(id, *session)?;
            let transfer = ModifyIndicationTransfer {
                downlink: end.tunnel,
                flows: data.flows.iter().map(|flow| flow.id).collect(),
            };
            // What the gNB says about a session is never too much for the encoder.
            let transfer = transfer.encode().ok()?;
            let session = *session;
            Some(SessionItem { session, transfer })
        });
        let request = PduSessionResourceModifyIndication {
            amf_ue_id,
            ran_ue_id: id,
            sessions: sessions.collect(),
            location: Some(self.config.location()),
        };
        self.send_n2(request, ctx);
        let timer = ctx.set_timer(CORE_TIMEOUT, Timer::Paths(id));
        let Some(paths) = self.seconds.paths.get_mut(&id) else {
            return;
        };
        paths.asked = Some(Asked {
            wanted,
            is_refused: false,
            timer,
            tries,
        });
    }

    /// The core has answered (TS 38.413 §8.2.5.2).
    pub(crate) fn core_answers(
        &mut self,
        answer: &PduSessionResourceModifyConfirm,
        ctx: &mut Ctx<'_>,
    ) {
        let connection = self.find_named(answer.amf_ue_id, answer.ran_ue_id, ctx);
        let Some(id) = connection.map(|connection| connection.ran_id) else {
            return;
        };
        // The gNB keeps the tunnel to the UPF, which never changes.
        let sessions = |items: &Option<Vec<SessionItem>>| -> BTreeSet<_> {
            let items = items.iter().flatten();
            items.map(|item| item.session).gather()
        };
        let (modified, failed) = (sessions(&answer.modified), sessions(&answer.failed));
        // The AMF reports the result for each session. If one is missing, this answers another request.
        let is_answer = |asked: &mut Asked| {
            let mut wanted = asked.wanted.keys();
            !asked.is_refused && wanted.all(|it| modified.contains(it) || failed.contains(it))
        };
        let paths = self.seconds.paths.get_mut(&id);
        let Some(asked) = paths.and_then(|paths| paths.asked.take_if(is_answer)) else {
            self.unexpected(ctx);
            return;
        };
        ctx.cancel_timer(asked.timer);
        let has_more_tries = asked.tries < CORE_TRIES;
        let mut again = BTreeMap::new();
        for (session, end) in asked.wanted {
            if end.gnb.is_none() && !modified.contains(&session) {
                self.ends_with_old(end.tunnel.teid);
            }
            if modified.contains(&session) {
                self.path_moved(id, session, end, ctx);
            } else if end.gnb.is_none() && (has_more_tries || self.has_to_ask_on(id, session)) {
                again.insert(session, end);
            } else {
                self.path_refused(id, session, end, ctx);
            }
        }
        let paths = self.seconds.paths.get_mut(&id);
        if let Some(paths) = paths.filter(|_| !again.is_empty()) {
            let pause = if has_more_tries { PAUSE } else { CORE_TIMEOUT };
            paths.asked = Some(Asked {
                wanted: again,
                is_refused: true,
                timer: ctx.set_timer(pause, Timer::Paths(id)),
                tries: asked.tries,
            });
        }
        self.go_on(id, ctx);
        self.settle_paths(id, ctx);
    }

    /// Whether the gNB cannot give up, because it does not know in which tunnel the packets of this session come.
    fn has_to_ask_on(&self, id: RanUeNgapId, session: PduSessionId) -> bool {
        let paths = self.seconds.paths.get(&id);
        paths.is_some_and(|it| it.unsure.contains(&session) && !it.given.contains_key(&session))
    }

    /// The core did not answer, because either message may be lost, or it refused. The gNB asks again.
    ///
    /// The core may have done what it was asked, so silence is no refusal. If the packets were to go to the
    /// second gNB, the session comes back after the last try. For packets that have to come back, the gNB
    /// asks until it gets an answer.
    pub(crate) fn core_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let is_moving = self.handovers.is_under_way(id);
        let Some(paths) = self.seconds.paths.get_mut(&id) else {
            return;
        };
        let Some(mut asked) = paths.asked.take() else {
            return;
        };
        if is_moving {
            // Not now, see `settle_paths`.
            asked.timer = ctx.set_timer(PAUSE, Timer::Paths(id));
            paths.asked = Some(asked);
            return;
        }
        if !asked.is_refused {
            paths.unsure.extend(asked.wanted.keys());
        }
        if asked.tries < CORE_TRIES {
            // The next second gNB can be on its way to take over. Then that asks.
            if !self.seconds.is_awaited(id) {
                self.ask_core(id, asked.tries + 1, ctx);
            }
            return;
        }
        for (session, end) in asked.wanted {
            if end.gnb.is_some() {
                self.path_refused(id, session, end, ctx);
            }
        }
        self.go_on(id, ctx);
        self.settle_paths(id, ctx);
    }

    fn path_moved(&mut self, id: RanUeNgapId, session: PduSessionId, end: End, ctx: &mut Ctx<'_>) {
        let data = self.sessions.get(id, session);
        let paths = self.seconds.paths.get_mut(&id);
        // It can have ended since.
        let Some((data, paths)) = data.zip(paths) else {
            return;
        };
        paths.unsure.remove(&session);
        let downlink = data.downlink;
        // If it left that gNB since, what goes there comes on through this tunnel.
        let is_there = end.gnb.is_some() && paths.given.get(&session) == Some(&end);
        let is_own = end.gnb.is_none() && end.tunnel.teid == downlink;
        let before = if is_own {
            paths.elsewhere.remove(&session)
        } else {
            paths.elsewhere.insert(session, end)
        };
        if let Some(gnb) = end.gnb {
            self.seconds.refusals.end(id, gnb);
        }
        // The UPF says so too, but that can get lost.
        if let Some(End { gnb: None, tunnel }) = before {
            self.end_soon(tunnel.teid, ctx);
        }
        if end.gnb.is_none() {
            self.expect_end_of(end.tunnel.teid, ctx);
        }
        if is_there {
            self.end_soon(downlink, ctx);
        }
        let phone = self.connections.of_ran_id(id).and_then(|it| it.phone);
        if let Some(phone) = phone {
            let gnb = end.gnb.unwrap_or(ctx.node());
            ctx.emit(|| Event::PathMoved {
                phone,
                session,
                gnb,
            });
        }
    }

    /// The core goes on as before, or never answered. If a session should go to the second gNB, that one has to give it
    /// back.
    fn path_refused(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        end: End,
        ctx: &mut Ctx<'_>,
    ) {
        let data = self.sessions.get(id, session);
        let paths = self.seconds.paths.get_mut(&id);
        let Some((data, paths)) = data.zip(paths) else {
            return;
        };
        let downlink = data.downlink;
        if let Some(phone) = self.connections.of_ran_id(id).and_then(|it| it.phone) {
            ctx.emit(|| Event::PathNotMoved { phone, session });
        }
        let given = paths.given.get(&session).copied();
        if let Some(gnb) = end.gnb {
            if given != Some(end) {
                // It is not there any more, so the gNB asks for something else next.
                if !paths.may_use(session, end) {
                    let way = self.forwards.way_to(gnb, end.tunnel.teid);
                    self.end_unused(way, (gnb, end.tunnel.teid), ctx);
                }
                return;
            }
            paths.refused.insert(session);
            if !paths.elsewhere.contains_key(&session) && !paths.unsure.contains(&session) {
                // Nothing goes there, so nothing has to come back.
                paths.given.remove(&session);
                self.stop_forwarding(downlink, ctx);
            }
            return;
        }
        match paths.elsewhere.get(&session).copied() {
            // It stays in the tunnel that it had here before.
            Some(End { gnb: None, tunnel }) if end.tunnel.teid == downlink && given.is_none() => {
                paths.elsewhere.remove(&session);
                self.let_through(downlink, ctx);
                self.stop_forwarding(tunnel.teid, ctx);
                self.sessions.change_downlink(id, session, tunnel.teid);
                self.forwards.replace(downlink, tunnel.teid, ctx.now());
            }
            Some(_) if given.is_none() => {
                paths.refused.insert(session);
            }
            _ => {}
        }
    }

    /// The core sends a phone nothing in the tunnels of a session any more, because that ended.
    pub(crate) fn forget_path(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(paths) = self.seconds.paths.get_mut(&id) else {
            return;
        };
        paths.given.remove(&session);
        paths.refused.remove(&session);
        if let Some(End { gnb: None, tunnel }) = paths.elsewhere.remove(&session) {
            self.stop_forwarding(tunnel.teid, ctx);
        }
    }

    /// The phone is gone. If it is at another gNB, packets may still come for it.
    pub(crate) fn forget_paths(&mut self, id: RanUeNgapId, has_moved: bool, ctx: &mut Ctx<'_>) {
        let Some(paths) = self.seconds.paths.get_mut(&id) else {
            return;
        };
        if let Some(asked) = paths.asked.take() {
            ctx.cancel_timer(asked.timer);
        }
        for end in core::mem::take(&mut paths.elsewhere).into_values() {
            if end.gnb.is_none() && has_moved {
                self.end_soon(end.tunnel.teid, ctx);
            } else if end.gnb.is_none() {
                self.stop_forwarding(end.tunnel.teid, ctx);
            }
        }
        self.let_stopped_go(id, ctx);
        self.seconds.paths.remove(&id);
    }

    /// A gNB is not the second one any more. It may forget the phone as soon as nothing has to come
    /// from there (TS 37.340 §10.4.2, step 9).
    pub(crate) fn let_go_later(&mut self, id: Option<RanUeNgapId>, peer: Peer, ctx: &mut Ctx<'_>) {
        let paths = id.and_then(|id| Some((id, self.seconds.paths.get_mut(&id)?)));
        if let Some((id, paths)) = paths {
            paths.stopped.push(peer);
            self.settle_paths(id, ctx);
        } else {
            let_go(peer, ctx);
        }
    }

    fn let_stopped_go(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        for (_, data) in self.sessions.of(id) {
            self.forwards.settle(data.downlink, ctx.now());
        }
        if let Some(paths) = self.seconds.paths.get_mut(&id) {
            for peer in core::mem::take(&mut paths.stopped) {
                let_go(peer, ctx);
            }
            if paths.is_over() {
                self.seconds.paths.remove(&id);
            }
        }
    }
}

fn let_go(peer: Peer, ctx: &mut Ctx<'_>) {
    let release = UeContextRelease {
        source_id: peer.second_id,
        target_id: peer.first_id,
    };
    send_xn(peer.gnb, release, ctx);
}
