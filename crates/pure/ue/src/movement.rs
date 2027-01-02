//! A phone that moves, and chooses its gNB by what it hears.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    nas::{ConfigurationUpdateCommand, GmmCause, RegistrationAccept, SecurityContext},
    ngap::{CellIdentity, ChainingCount},
    rrc::{HandoverCommand, InactiveRnti, arrival_code, resume_code},
};
use rusty_core_crypto::{TargetCell, key::KAmf};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_radio::{
    A3Event, A3Monitor, Level, Mobility, Position, RadioMap, Route, SecondCellEvents,
    SecondCellMonitor,
};
use rusty_core_types::{PduSessionId, Tai};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Downlink, Event, MeasuredSecond, Message, Phone, Reach, Registered, State, Timer, Uplink,
    radio_keys::RadioKeys,
    refusals::forbids_area,
    second_gnb::{Former, Second},
};

/// T304: how long a new gNB may take to answer. Our gNB names this value in its command (`t304`).
const T304: Duration = Duration::from_secs(1);

/// The cells around a phone. Many phones can share them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cells {
    /// How well each cell is heard at each place.
    pub map: RadioMap,
    /// The gNB of each cell, in the order of the map. A cell that the phone may not use has
    /// none, but still disturbs the others.
    pub gnbs: Vec<Option<NodeId>>,
    /// The gNB of each cell, also of those that the phone may not use, in the same order. Without it, the
    /// phone hears the others also while they are off.
    #[serde(default)]
    pub senders: Vec<NodeId>,
    /// The level above which a phone can use a cell (`Qrxlevmin`, TS 38.304 §5.2.3.2). Any other one
    /// still disturbs the others.
    pub lowest: Level,
    /// The tracking area that each cell broadcasts, in the same order.
    pub areas: Vec<Tai>,
    /// The physical cell identity of each, at most 1007 (TS 38.331 §6.3.2), in the same order.
    pub identities: Vec<u16>,
    /// The identity in the network that each cell broadcasts, in the same order.
    pub cell_identities: Vec<CellIdentity>,
}

impl Cells {
    /// How strong each cell is at a place, with its number. Those that are off are left out.
    fn heard_at(&self, position: Position, ctx: &Ctx<'_>) -> Vec<(usize, Level)> {
        let heard = self.map.all_rsrp(position).enumerate();
        let heard = heard.filter_map(|(number, level)| {
            let sender = self.senders.get(number).copied();
            let Some(sender) = sender.or_else(|| self.gnb(number)) else {
                return Some((number, level));
            };
            let level = level.lowered(ctx.weaker_by(sender));
            (!ctx.is_silent(sender)).then_some((number, level))
        });
        heard.collect()
    }

    /// Whether a phone that hears this can use the cells of a gNB. One that is off is not among them, and
    /// is no matter of its level.
    fn is_too_weak(&self, gnb: NodeId, heard: &[(usize, Level)]) -> bool {
        let own = (heard.iter()).find(|(number, _)| self.gnb(*number) == Some(gnb));
        own.is_some_and(|(_, level)| *level <= self.lowest)
    }

    fn gnb(&self, number: usize) -> Option<NodeId> {
        self.gnbs.get(number).copied().flatten()
    }

    fn number(&self, gnb: NodeId) -> Option<usize> {
        self.gnbs.iter().position(|it| *it == Some(gnb))
    }

    fn area(&self, gnb: NodeId) -> Option<Tai> {
        self.areas.get(self.number(gnb)?).copied()
    }

    /// What the key for a gNB depends on.
    fn target(&self, gnb: NodeId) -> Option<TargetCell> {
        let number = self.number(gnb)?;
        let cell = self.map.cells().get(number)?;
        TargetCell::new(*self.identities.get(number)?, cell.arfcn).ok()
    }

    /// The strongest gNB that the phone may use, the first of them if there are several. `refused`
    /// says which areas do not count.
    fn best(&self, heard: &[(usize, Level)], refused: &[RefusedArea]) -> Option<NodeId> {
        let usable = heard.iter().rev();
        let usable = usable
            .filter(|(number, level)| *level > self.lowest && self.is_allowed(*number, refused));
        let usable = usable.filter_map(|(number, level)| Some((level, self.gnb(*number)?)));
        let best = usable.max_by_key(|(level, _)| **level);
        best.map(|(_, gnb)| gnb)
    }

    /// How the phone hears its second gNB.
    fn measured_second(&self, gnb: NodeId, heard: &[(usize, Level)]) -> Option<MeasuredSecond> {
        let second = self.number(gnb)?;
        let (_, rsrp) = heard.iter().find(|(number, _)| *number == second)?;
        Some(MeasuredSecond {
            gnb,
            rsrp: *rsrp,
            sinr: self.map.sinr(second, heard)?,
        })
    }

    /// The cells that the phone may use besides the first one. The second one is always there, because
    /// a step can have the phone use one where it may not register.
    fn others(
        &self,
        (first, second): (usize, Option<usize>),
        heard: &[(usize, Level)],
        refused: &[RefusedArea],
    ) -> Vec<(u32, Level)> {
        let usable = heard.iter();
        let usable = usable.filter(|(number, level)| {
            let may_come = || *level > self.lowest && self.is_allowed(*number, refused);
            *number != first && (Some(*number) == second || may_come())
        });
        let usable = usable.filter(|(number, _)| self.gnb(*number).is_some());
        let usable =
            usable.filter_map(|(number, level)| Some((u32::try_from(*number).ok()?, *level)));
        usable.collect()
    }

    /// Whether a cell is in none of these areas.
    fn is_allowed(&self, number: usize, refused: &[RefusedArea]) -> bool {
        let area = self.areas.get(number);
        area.is_none_or(|area| refused.iter().all(|it| it.area != *area))
    }
}

/// Where a phone goes, and what it hears there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    /// Where it goes. It leaves only when it registers for the first time or is told to move.
    pub route: Route,
    /// What it can hear.
    pub cells: Arc<Cells>,
    /// The time from one measurement to the next. More than zero.
    pub measure_every: Duration,
    /// When another cell is so much better that the phone tells its gNB, while it has a
    /// connection.
    pub handover: A3Event,
    /// Whether it can use a second gNB.
    #[serde(default)]
    pub can_use_two: bool,
    /// When it tells its gNB how it hears others that could be the second one. `None` if it never does.
    #[serde(default)]
    pub second: Option<SecondCellEvents>,
}

/// How long a phone keeps away from the areas where it was refused. TS 24.501 §5.3.13 allows 12 to
/// 24 hours.
const AREAS_REFUSED_FOR: Duration = Duration::from_hours(12);

/// A tracking area in which the network does not serve the phone (TS 24.501 §5.3.13).
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct RefusedArea {
    area: Tai,
    /// Whether anyone could have said so. Then it counts only until T3247 expires.
    is_doubted: bool,
}

/// The movement of a phone, and its next measurement once it has registered for the first
/// time.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Moving {
    movement: Movement,
    /// Whether it has left the place where its route starts, which it does when it registers for
    /// the first time or is told to move.
    has_left: bool,
    timer: Option<TimerId>,
    /// The cells that are better than that of its gNB, while it has a connection.
    better: A3Monitor,
    /// Runs until the gNB to which the phone was handed over says something.
    arrival: Option<TimerId>,
    /// The tracking areas in which the network registered the phone. Empty if it did not name any.
    registered_in: Vec<Tai>,
    /// Where the network refused to serve the phone. There are only as many as cells.
    refused_in: Vec<RefusedArea>,
    /// When the phone forgets them.
    refused_until: Time,
    /// Where the phone last tried to connect or to update its registration.
    tried_in: Option<Tai>,
    /// The gNB that the phone uses, or was about to, if its signal was too weak for that when it last looked.
    #[serde(default)]
    too_weak: Option<NodeId>,
    /// The second gNB that it uses.
    #[serde(default)]
    pub(crate) second: Option<Box<Second>>,
    #[serde(default)]
    pub(crate) former_seconds: Vec<Former>,
    /// The gNB that has to know that the phone rests there, and with which identity, because another one let it
    /// rest.
    #[serde(default)]
    pub(crate) listening_for_call: Option<(NodeId, InactiveRnti)>,
    /// How it hears gNBs that could be the second one.
    #[serde(default)]
    around_second: Option<Box<SecondCellMonitor>>,
    /// What the keys for its gNBs come from, once it has keys for the core.
    pub(crate) keys: Option<RadioKeys>,
}

impl Moving {
    /// Where the phone is.
    fn position(&mut self, now: Time) -> Position {
        let now = if self.has_left { now } else { Time::ZERO };
        self.movement.route.position(now)
    }

    pub(crate) const fn can_use_two(&self) -> bool {
        self.movement.can_use_two
    }

    pub(crate) fn new(movement: Movement) -> Self {
        Self {
            movement,
            has_left: false,
            timer: None,
            better: A3Monitor::default(),
            arrival: None,
            registered_in: Vec::new(),
            refused_in: Vec::new(),
            refused_until: Time::ZERO,
            tried_in: None,
            too_weak: None,
            second: None,
            former_seconds: Vec::new(),
            listening_for_call: None,
            around_second: None,
            keys: None,
        }
    }

    /// The network serves the phone in these areas (TS 24.501 §5.3.13).
    fn is_registered_in(&mut self, areas: Vec<Tai>) {
        self.refused_in.retain(|it| !areas.contains(&it.area));
        self.registered_in = areas;
    }

    /// The tracking area of a gNB, if the phone may use it.
    fn usable_area(&self, gnb: NodeId) -> Option<Tai> {
        let area = self.movement.cells.area(gnb)?;
        let is_refused = self.refused_in.iter().any(|it| it.area == area);
        (!is_refused).then_some(area)
    }

    /// A phone does not keep away from an area for ever, and then tries there again.
    fn forget_old_refusals(&mut self, now: Time) {
        if !self.refused_in.is_empty() && now >= self.refused_until {
            self.refused_in.clear();
            self.tried_in = None;
        }
    }

    /// The gNB that the phone hears best where it may register. If it may nowhere, it stays where
    /// it is.
    fn best(&self, heard: &[(usize, Level)]) -> Option<NodeId> {
        self.movement.cells.best(heard, &self.refused_in)
    }

    /// Remembers whether the phone can use its gNB.
    fn judge(&mut self, gnb: NodeId, heard: &[(usize, Level)]) {
        let is_too_weak = self.movement.cells.is_too_weak(gnb, heard);
        self.too_weak = is_too_weak.then_some(gnb);
    }

    /// Tells the gNB of the phone about cells that could be its second one, or that the present one
    /// is weak. Each event counts by itself (TS 38.331 §5.5.4.1), also while the phone hears another
    /// gNB better, because that one may refuse it.
    fn look_for_second(
        &mut self,
        radio: Radio,
        gnb: NodeId,
        (number, heard): (usize, &[(usize, Level)]),
        ctx: &mut Ctx<'_>,
    ) {
        let movement = &self.movement;
        let Some(events) = movement.second.filter(|_| movement.can_use_two) else {
            return;
        };
        if radio != Radio::InService {
            self.around_second = None;
            return;
        }
        let cells = &movement.cells;
        let second = self.second.as_ref();
        let second = second.and_then(|second| cells.number(second.gnb));
        let usable = cells.others((number, second), heard, &self.refused_in);
        let second = second.and_then(|number| u32::try_from(number).ok());
        let monitor = self.around_second.get_or_insert_default();
        let report = monitor.measured(&events, ctx.now(), second, &usable);
        let others = report.others.iter();
        let others: Vec<_> = others.filter_map(|it| cells.gnb(*it as usize)).collect();
        let is_weak = report.is_weak;
        if is_weak || !others.is_empty() {
            let report = Uplink::HearsSecond { others, is_weak };
            ctx.send(gnb, Message::Uplink(report));
        }
    }
}

/// What a phone does with the radio.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Radio {
    /// It has no connection, or rests.
    Free,
    /// It has one and is registered, so that its gNB can hand it over.
    InService,
    /// It connects, registers or leaves.
    Busy,
}

impl Registered {
    /// Whether the phone waits because it was refused where it is, or its attempts failed there.
    fn is_put_off(&self) -> bool {
        self.is_barred_here() || self.is_pausing()
    }
}

impl Phone {
    /// Whether the phone moves, may use this gNB, and hears it well enough where it is now. That does not
    /// tell whether the gNB is on. `weaker_by` is as for [`Ctx::weaker_by`].
    #[must_use]
    pub fn can_hear(&self, gnb: NodeId, now: Time, weaker_by: u16) -> bool {
        self.moving.as_ref().is_some_and(|moving| {
            let position = moving.clone().position(now);
            let cells = &moving.movement.cells;
            let mut levels = cells.map.all_rsrp(position).enumerate();
            let level = levels.find(|(number, _)| cells.gnb(*number) == Some(gnb));
            level.is_some_and(|(_, level)| level.lowered(weaker_by) > cells.lowest)
        })
    }

    /// Whether the phone can use its gNB: it is on, and strong enough when the phone last looked.
    pub(crate) fn hears_gnb(&self, ctx: &Ctx<'_>) -> bool {
        !ctx.is_silent(self.gnb) && !self.has_weak_gnb()
    }

    /// Whether the signal of its gNB was too weak when the phone last looked.
    pub(crate) fn has_weak_gnb(&self) -> bool {
        let moving = self.moving.as_ref();
        moving.is_some_and(|moving| moving.too_weak == Some(self.gnb))
    }

    /// Measures at once and from now on, if the phone moves. It has no connection.
    pub(crate) fn start_measuring(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(moving) = &mut self.moving {
            if let Some(timer) = moving.timer.take() {
                ctx.cancel_timer(timer);
            }
            if !moving.has_left {
                moving.has_left = true;
                moving.movement.route.start(ctx.now());
            }
            self.measure(Radio::Free, ctx);
        }
    }

    /// Whoever has the phone goes somewhere else. Its next measurement finds out what that means for
    /// its gNB.
    pub(crate) fn move_on(&mut self, mobility: Mobility, key: u64, ctx: &mut Ctx<'_>) {
        let now = ctx.now();
        let Some(moving) = &mut self.moving else {
            ctx.emit(|| Event::NotMoved);
            return;
        };
        let from = moving.position(now);
        let route = &mut moving.movement.route;
        if !moving.has_left {
            moving.has_left = true;
            route.start(now);
        }
        let to = route.change(mobility, key, now);
        ctx.emit(|| Event::Moves { from, to });
    }

    /// A phone that is switched off measures nothing.
    pub(crate) fn stop_measuring(&mut self, ctx: &mut Ctx<'_>) {
        let timer = self.moving.as_mut().and_then(|moving| moving.timer.take());
        if let Some(timer) = timer {
            ctx.cancel_timer(timer);
        }
        self.stop_arriving(ctx);
    }

    /// Whether the phone waits for the gNB to which it was handed over.
    pub(crate) fn is_arriving(&self) -> bool {
        let moving = self.moving.as_ref();
        moving.is_some_and(|moving| moving.arrival.is_some())
    }

    /// The gNB of the phone answered, or the phone does not wait for that any more.
    pub(crate) fn stop_arriving(&mut self, ctx: &mut Ctx<'_>) {
        let timer = self
            .moving
            .as_mut()
            .and_then(|moving| moving.arrival.take());
        if let Some(timer) = timer {
            ctx.cancel_timer(timer);
        }
    }

    /// The gNB to which the phone was handed over did not answer. A real phone would try to
    /// connect again for the same purpose (TS 38.331 §5.3.5.8.3). This one asks for a service once
    /// it needs one.
    pub(crate) fn not_arrived(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(moving) = &mut self.moving {
            moving.arrival = None;
        }
        let at = self.gnb;
        ctx.emit(|| Event::NotArrived { at });
        if self.waits_for_release() {
            return self.not_released(ctx);
        }
        self.drop_connection(ctx);
        self.handle_downlink(Downlink::NoConnection, ctx);
    }

    /// It is time for the next measurement.
    pub(crate) fn measure_again(&mut self, ctx: &mut Ctx<'_>) {
        let rests = self.rests_quietly();
        let radio = match &self.state {
            State::Registered(registered) if registered.connected && !self.is_resting() => {
                Radio::InService
            }
            _ if self.has_radio() && !rests => Radio::Busy,
            _ => Radio::Free,
        };
        let before = self.gnb;
        self.measure(radio, ctx);
        if self.gnb != before && matches!(self.reach, Reach::Full(_)) {
            // Only its old gNB had no room (TS 38.331 §5.3.3.6).
            self.try_again(ctx);
        }
        self.follow_signal(ctx);
        self.find_cell(ctx);
        if radio == Radio::Free {
            self.check_area(ctx);
            self.may_have_left(ctx);
        }
    }

    /// The network accepted a registration, or an update of it.
    pub(crate) fn area_accepted(&mut self, accept: &RegistrationAccept) {
        if let Some(moving) = &mut self.moving {
            moving.is_registered_in(accept.tracking_areas.clone().unwrap_or_default());
        }
    }

    /// The network named other areas without an update (TS 24.501 §5.4.4.3).
    pub(crate) fn area_changed(&mut self, command: &ConfigurationUpdateCommand) {
        if let (Some(moving), Some(areas)) = (&mut self.moving, &command.tracking_areas) {
            moving.is_registered_in(areas.clone());
        }
    }

    /// Whether the cell of the phone is outside of the areas in which it is registered.
    fn has_left_area(&self) -> bool {
        self.moving.as_ref().is_some_and(|moving| {
            let area = moving.usable_area(self.gnb);
            !moving.registered_in.is_empty()
                && area.is_some_and(|area| !moving.registered_in.contains(&area))
        })
    }

    /// The phone asks its gNB for a connection, or updates its registration there.
    pub(crate) fn tries_here(&mut self) {
        if let Some(moving) = &mut self.moving {
            moving.tried_in = moving.movement.cells.area(self.gnb);
        }
    }

    /// The network refused the phone at its gNB, which can mean the whole tracking area
    /// (TS 24.501 §5.3.13).
    pub(crate) fn refused_here(&mut self, cause: GmmCause, is_doubted: bool, now: Time) {
        let Some(moving) = self.moving.as_mut().filter(|_| forbids_area(cause)) else {
            return;
        };
        if let Some(area) = moving.movement.cells.area(self.gnb) {
            if moving.refused_in.is_empty() {
                moving.refused_until = now.after(AREAS_REFUSED_FOR);
            }
            // The phone can be told to try there again, and then believe the network.
            moving.refused_in.retain(|it| it.area != area);
            moving.refused_in.push(RefusedArea { area, is_doubted });
        }
    }

    /// T3247 expired, so refusals that anyone could have sent do not count any more
    /// (TS 24.501 §5.3.20.2).
    pub(crate) fn trust_doubted_areas(&mut self) {
        if let Some(moving) = &mut self.moving {
            moving.refused_in.retain(|it| !it.is_doubted);
        }
    }

    pub(crate) fn forget_refused_areas(&mut self) {
        if let Some(moving) = &mut self.moving {
            moving.refused_in.clear();
        }
    }

    /// Whether the phone has come to another area since the last attempt, and may try there.
    pub(crate) fn is_elsewhere(&self) -> bool {
        self.moving.as_ref().is_some_and(|moving| {
            let area = moving.usable_area(self.gnb);
            area.is_some() && area != moving.tried_in
        })
    }

    /// Whether the phone goes to a cell in another area as soon as it has no connection, because it
    /// was refused where it is.
    pub(crate) fn will_go_elsewhere(&self) -> bool {
        self.moving.as_ref().is_some_and(|moving| {
            let mut gnbs = moving.movement.cells.gnbs.iter().flatten();
            moving.usable_area(self.gnb).is_none()
                && gnbs.any(|gnb| moving.usable_area(*gnb).is_some())
        })
    }

    /// Tells the network if the phone has come to a cell in another area (TS 24.501 §5.5.1.3.2 a).
    /// If it was refused where it was, or its attempts failed there, it tries again at once
    /// (§5.2.2.3.2, §5.2.2.3.3 d and §5.2.3.2.3 d).
    pub(crate) fn check_area(&mut self, ctx: &mut Ctx<'_>) {
        let is_news = match &self.state {
            State::Registered(registered) => {
                self.has_left_area() || registered.is_put_off() && self.is_elsewhere()
            }
            State::Deregistered(deregistered) => {
                deregistered.tries_elsewhere() && !self.waits_for_release() && self.is_elsewhere()
            }
            State::Registering(_) | State::Leaving(_) => false,
        };
        if !is_news {
            return;
        }
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registered(mut registered) => {
                phone.enters_area(&mut registered, ctx);
                phone.stay(registered, ctx)
            }
            State::Deregistered(mut deregistered) => {
                deregistered.stop_waiting(ctx);
                phone.reset_attempts(ctx);
                phone.slices.left();
                phone.register(deregistered.known, ctx)
            }
            other => other,
        });
    }

    /// A registered phone notes that it has to update its registration if it is in another area.
    fn enters_area(&mut self, registered: &mut Registered, ctx: &mut Ctx<'_>) {
        let is_elsewhere = registered.is_put_off() && self.is_elsewhere();
        if is_elsewhere {
            registered.has_left_bar();
            registered.end_pause(ctx);
            self.reset_attempts(ctx);
            self.slices.left();
        }
        if is_elsewhere || self.has_left_area() {
            registered.is_outdated = true;
            registered.needs_update();
        }
    }

    /// The same for a phone that is about to connect. Its last measurement can be long ago.
    /// Returns whether it has to update its registration before it asks for anything else, also if
    /// it has to wait for the next attempt (TS 24.501 §5.2.3.2.3 a). If the network calls it, it
    /// does not wait, and the update is the answer (TS 24.501 §5.2.3.2.3 g).
    pub(crate) fn updates_first(&mut self, registered: &mut Registered, ctx: &mut Ctx<'_>) -> bool {
        if registered.has_radio() {
            return false;
        }
        self.choose_gnb(ctx);
        self.enters_area(registered, ctx);
        if registered.is_outdated && registered.answers_call() {
            registered.end_pause(ctx);
        }
        registered.is_outdated
    }

    /// Whether the phone has a connection, or is about to.
    pub(crate) fn has_radio(&self) -> bool {
        match &self.state {
            State::Registered(registered) => registered.has_radio(),
            State::Deregistered(_) => self.waits_for_release(),
            State::Registering(_) | State::Leaving(_) => true,
        }
    }

    /// Goes to another gNB, because its own one says so. Its data sessions stay, and what it says
    /// to the core goes on.
    pub(crate) fn hand_over(
        &mut self,
        to: NodeId,
        command: HandoverCommand,
        without: &[PduSessionId],
        ctx: &mut Ctx<'_>,
    ) {
        let has_radio = self.has_radio();
        self.forget_second(ctx);
        // One that does not move never asked for it.
        let moving = self.moving.as_mut().filter(|_| has_radio);
        let moving = moving.and_then(|moving| {
            let cell = moving.movement.cells.target(to)?;
            let keys = moving.keys.as_mut()?;
            let key = keys.move_to(cell, command.chaining_count, command.has_new_key);
            Some((*arrival_code(key).as_bytes(), moving))
        });
        let Some((code, moving)) = moving else {
            let from = self.gnb;
            ctx.emit(|| Event::Unexpected { from });
            return;
        };
        self.gnb = to;
        moving.better = A3Monitor::default();
        moving.arrival = Some(ctx.set_timer(T304, Timer::Arrival));
        if let State::Registered(registered) = &mut self.state {
            registered.sessions.deactivate(without);
            registered.handed_over();
        }
        let arrive = Uplink::Arrive {
            identity: command.identity,
            code,
            stays: false,
        };
        self.move_remainder(to);
        ctx.send(to, Message::Uplink(arrive));
        ctx.emit(|| Event::HandedOver { to });
    }

    /// The phone left a gNB before this was sent, so the new one gets it, if there is one.
    pub(crate) fn send_there(&self, left: NodeId, uplink: Uplink, ctx: &mut Ctx<'_>) {
        let to = match &uplink {
            Uplink::Nas(_) => self.gnb,
            Uplink::Data { session, .. } if self.way_out(*session).is_ok() => {
                self.gnb_for(*session)
            }
            // Only the old one has a use for the others.
            _ => return,
        };
        if to != left && self.has_radio() {
            ctx.send(to, Message::Uplink(uplink));
        }
    }

    /// Shows the gNB of the phone that it is the one that `last` let rest with this identity (TS 38.331
    /// §5.3.13.3). `None` if that is the same gNB.
    pub(crate) fn proof_of_rest(&self, last: NodeId, identity: InactiveRnti) -> Option<[u8; 2]> {
        let moving = self.moving.as_ref().filter(|_| self.gnb != last)?;
        let cells = &moving.movement.cells;
        let source = *cells.identities.get(cells.number(last)?)?;
        let target = *cells.cell_identities.get(cells.number(self.gnb)?)?;
        let key = moving.keys.as_ref()?.present();
        Some(*resume_code(&key, source, target, identity).as_bytes())
    }

    /// The phone, which rested, has come back. If `last` let it rest and it is at another gNB, it has a new key
    /// there (TS 33.501 §6.8.2.1.3).
    pub(crate) fn take_key_after_rest(&mut self, last: NodeId, count: ChainingCount) {
        let gnb = self.gnb;
        if gnb != last
            && let Some(moving) = &mut self.moving
            && let Some(cell) = moving.movement.cells.target(gnb)
            && let Some(keys) = &mut moving.keys
        {
            keys.move_to(cell, count, false);
        }
    }

    /// The gNB of the phone uses a key from its latest one for the core from now on.
    pub(crate) fn take_new_key(&mut self, count: ChainingCount, ctx: &mut Ctx<'_>) {
        let from = self.gnb;
        let has_radio = self.has_radio();
        let moving = self.moving.as_mut().filter(|_| has_radio);
        let taken = moving.and_then(|moving| {
            let cell = moving.movement.cells.target(from)?;
            Some(moving.keys.as_mut()?.move_to(cell, count, true))
        });
        if taken.is_none() {
            ctx.emit(|| Event::Unexpected { from });
        }
    }

    /// The phone connects with a message that these keys protect.
    pub(crate) fn connects_with(&mut self, keys: &SecurityContext) {
        let known = self.moving.as_mut().and_then(|moving| moving.keys.as_mut());
        if let (Some(known), Some(count)) = (known, keys.last_sent()) {
            known.connect(count);
        }
    }

    /// The phone answered a Security Mode Command, after which these keys protect what it says. If
    /// they are new, they come from `k_amf`.
    ///
    /// If that answer got lost, the network has the count of the next one. If only the network
    /// thinks so, a handover fails, and the phone connects again.
    pub(crate) fn secured_with(
        &mut self,
        k_amf: Option<KAmf>,
        keys: &SecurityContext,
        is_served: bool,
    ) {
        if let (Some(moving), Some(count)) = (&mut self.moving, keys.last_sent()) {
            RadioKeys::change(&mut moving.keys, k_amf, count, is_served);
        }
    }

    /// Measures all cells. A phone that is free takes the one that it hears best. One in service
    /// tells its gNB if another one is better, at each measurement for as long as that is so
    /// (TS 38.331 §5.5.4.4).
    fn measure(&mut self, radio: Radio, ctx: &mut Ctx<'_>) {
        let Some(moving) = &mut self.moving else {
            return;
        };
        moving.forget_old_refusals(ctx.now());
        moving.timer = Some(ctx.set_timer(moving.movement.measure_every, Timer::Measurement));

        let position = moving.position(ctx.now());
        let movement = &mut moving.movement;
        let heard = movement.cells.heard_at(position, ctx);
        if radio == Radio::Free
            && let Some(best) = movement.cells.best(&heard, &moving.refused_in)
        {
            self.gnb = best;
        }
        let gnb = self.gnb;
        moving.judge(gnb, &heard);
        let movement = &moving.movement;
        let cells = &movement.cells;
        let serving = (heard.iter()).find(|(number, _)| cells.gnb(*number) == Some(gnb));
        let Some(&(number, rsrp)) = serving else {
            return;
        };
        if radio == Radio::InService {
            let others = heard
                .iter()
                .filter(|(other, _)| *other != number && cells.gnb(*other).is_some());
            let others =
                others.filter_map(|(other, level)| Some((u32::try_from(*other).ok()?, *level)));
            let event = &movement.handover;
            moving.better.measured(event, ctx.now(), rsrp, others);
        } else {
            moving.better = A3Monitor::default();
        }
        let triggered = moving.better.triggered().filter_map(|other| {
            let other = usize::try_from(other).ok()?;
            // Those that are off are missing.
            heard.iter().find(|(number, _)| *number == other).copied()
        });
        let triggered: Vec<_> = triggered.collect();
        // Nor does it want to go where it was refused. In a real network, the gNB knows that from the
        // AMF (TS 23.501 §5.3.4.1.1).
        if let Some(better) = cells.best(&triggered, &moving.refused_in) {
            ctx.send(gnb, Message::Uplink(Uplink::HearsBetter(better)));
        }
        let second = moving.second.as_ref().map(|second| second.gnb);
        let loses_second = second.is_some_and(|second| cells.is_too_weak(second, &heard));
        if !loses_second {
            moving.look_for_second(radio, gnb, (number, &heard), ctx);
        }
        let cells = &moving.movement.cells;
        // Only if somebody listens, because this takes long with many cells.
        ctx.emit(|| {
            let sinr = cells.map.sinr(number, &heard);
            Event::Measured {
                position,
                gnb,
                rsrp,
                // It is there, because the phone hears its own cell.
                sinr: sinr.unwrap_or_default(),
                second: second.and_then(|gnb| cells.measured_second(gnb, &heard)),
            }
        });
        if loses_second {
            self.lose_second(ctx);
        }
    }

    /// Finds out whether the phone can use its gNB now.
    pub(crate) fn look_again(&mut self, ctx: &Ctx<'_>) {
        let now = ctx.now();
        if let Some(moving) = &mut self.moving {
            let position = moving.position(now);
            let heard = moving.movement.cells.heard_at(position, ctx);
            moving.judge(self.gnb, &heard);
        }
    }

    /// A phone that moves takes the gNB that it hears best now, because it is about to connect.
    /// Its last measurement can be long ago.
    pub(crate) fn choose_gnb(&mut self, ctx: &Ctx<'_>) {
        let now = ctx.now();
        if let Some(moving) = &mut self.moving {
            moving.forget_old_refusals(now);
            let position = moving.position(now);
            let heard = moving.movement.cells.heard_at(position, ctx);
            if let Some(best) = moving.best(&heard) {
                self.gnb = best;
            }
            moving.judge(self.gnb, &heard);
        }
    }
}
