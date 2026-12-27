//! A phone that moves, and chooses its gNB by what it hears.

use alloc::{sync::Arc, vec::Vec};
use core::time::Duration;

use rusty_core_codec::nas::{ConfigurationUpdateCommand, RegistrationAccept};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_radio::{A3Event, A3Monitor, Level, Position, RadioMap, Route};
use rusty_core_types::{PduSessionId, Tai};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Downlink, Event, Message, Phone, Registered, State, Timer, Uplink};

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
    /// The tracking area that each cell broadcasts, in the same order.
    pub areas: Vec<Tai>,
}

impl Cells {
    /// How strong each cell is at a place, with its number.
    fn heard_at(&self, position: Position) -> Vec<(usize, Level)> {
        self.map.all_rsrp(position).enumerate().collect()
    }

    fn gnb(&self, number: usize) -> Option<NodeId> {
        self.gnbs.get(number).copied().flatten()
    }

    fn area(&self, gnb: NodeId) -> Option<Tai> {
        let number = self.gnbs.iter().position(|it| *it == Some(gnb))?;
        self.areas.get(number).copied()
    }

    /// The strongest gNB that the phone may use, the first of them if there are several.
    fn best(&self, heard: &[(usize, Level)]) -> Option<NodeId> {
        let usable = heard.iter().rev();
        let usable = usable.filter_map(|(number, level)| Some((level, self.gnb(*number)?)));
        let best = usable.max_by_key(|(level, _)| **level);
        best.map(|(_, gnb)| gnb)
    }
}

/// Where a phone goes, and what it hears there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    /// Where it is.
    pub route: Route,
    /// What it can hear.
    pub cells: Arc<Cells>,
    /// The time from one measurement to the next. More than zero.
    pub measure_every: Duration,
    /// When another cell is so much better that the phone tells its gNB, while it has a
    /// connection.
    pub handover: A3Event,
}

/// The movement of a phone, and its next measurement once it has registered for the first
/// time.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Moving {
    movement: Movement,
    timer: Option<TimerId>,
    /// The cells that are better than that of its gNB, while it has a connection.
    better: A3Monitor,
    /// Runs until the gNB to which the phone was handed over says something.
    arrival: Option<TimerId>,
    /// The tracking areas in which the network registered the phone. Empty if it did not name any.
    registered_in: Vec<Tai>,
}

impl Moving {
    pub(crate) fn new(movement: Movement) -> Self {
        Self {
            movement,
            timer: None,
            better: A3Monitor::default(),
            arrival: None,
            registered_in: Vec::new(),
        }
    }
}

/// What a phone does with the radio.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Radio {
    /// It has no connection.
    Free,
    /// It has one and is registered, so that its gNB can hand it over.
    InService,
    /// It connects, registers or leaves.
    Busy,
}

impl Phone {
    /// Measures at once and from now on, if the phone moves. It has no connection.
    pub(crate) fn start_measuring(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(moving) = &mut self.moving {
            if let Some(timer) = moving.timer.take() {
                ctx.cancel_timer(timer);
            }
            self.measure(Radio::Free, ctx);
        }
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
        self.drop_connection(ctx);
        self.handle_downlink(Downlink::NoConnection, ctx);
    }

    /// It is time for the next measurement.
    pub(crate) fn measure_again(&mut self, ctx: &mut Ctx<'_>) {
        let radio = match &self.state {
            State::Registered(registered) if registered.connected => Radio::InService,
            _ if self.has_radio() => Radio::Busy,
            _ => Radio::Free,
        };
        self.measure(radio, ctx);
        if radio == Radio::Free {
            self.check_area(ctx);
        }
    }

    /// The network accepted a registration, or an update of it.
    pub(crate) fn area_accepted(&mut self, accept: &RegistrationAccept) {
        if let Some(moving) = &mut self.moving {
            moving.registered_in = accept.tracking_areas.clone().unwrap_or_default();
        }
    }

    /// The network named other areas without an update (TS 24.501 §5.4.4.3).
    pub(crate) fn area_changed(&mut self, command: &ConfigurationUpdateCommand) {
        if let (Some(moving), Some(areas)) = (&mut self.moving, &command.tracking_areas) {
            moving.registered_in.clone_from(areas);
        }
    }

    /// Whether the cell of the phone is outside of the areas in which it is registered.
    fn has_left_area(&self) -> bool {
        self.moving.as_ref().is_some_and(|moving| {
            let area = moving.movement.cells.area(self.gnb);
            !moving.registered_in.is_empty()
                && area.is_some_and(|area| !moving.registered_in.contains(&area))
        })
    }

    /// Tells the network if the phone has come to a cell in another area (TS 24.501 §5.5.1.3.2 a).
    pub(crate) fn check_area(&mut self, ctx: &mut Ctx<'_>) {
        if matches!(self.state, State::Registered(_)) && self.has_left_area() {
            self.advance(ctx, |phone, state, ctx| {
                let State::Registered(mut registered) = state else {
                    return state;
                };
                registered.needs_update();
                phone.stay(registered, ctx)
            });
        }
    }

    /// The same for a phone that is about to connect. Its last measurement can be long ago.
    /// Returns whether it has to update its registration before it asks for anything else.
    pub(crate) fn updates_first(&mut self, registered: &mut Registered, now: Time) -> bool {
        if registered.has_radio() {
            return false;
        }
        self.choose_gnb(now);
        let has_left = self.has_left_area();
        if has_left {
            registered.needs_update();
        }
        has_left && registered.is_update_due()
    }

    /// Whether the phone has a connection, or is about to.
    fn has_radio(&self) -> bool {
        match &self.state {
            State::Registered(registered) => registered.has_radio(),
            State::Deregistered(deregistered) => deregistered.waits_for_release(),
            State::Registering(_) | State::Leaving(_) => true,
        }
    }

    /// Goes to another gNB, because its own one says so. Its data sessions stay, and what it says
    /// to the core goes on.
    pub(crate) fn hand_over(
        &mut self,
        to: NodeId,
        identity: u16,
        without: &[PduSessionId],
        ctx: &mut Ctx<'_>,
    ) {
        let has_radio = self.has_radio();
        // One that does not move never asked for it.
        let Some(moving) = self.moving.as_mut().filter(|_| has_radio) else {
            let from = self.gnb;
            ctx.emit(|| Event::Unexpected { from });
            return;
        };
        self.gnb = to;
        moving.better = A3Monitor::default();
        moving.arrival = Some(ctx.set_timer(T304, Timer::Arrival));
        if let State::Registered(registered) = &mut self.state {
            registered.sessions.deactivate(without);
        }
        ctx.send(to, Message::Uplink(Uplink::Arrive(identity)));
        ctx.emit(|| Event::HandedOver { to });
    }

    /// Measures all cells. A phone that is free takes the one that it hears best. One in service
    /// tells its gNB if another one is better, at each measurement for as long as that is so
    /// (TS 38.331 §5.5.4.4).
    fn measure(&mut self, radio: Radio, ctx: &mut Ctx<'_>) {
        let Some(moving) = &mut self.moving else {
            return;
        };
        let movement = &mut moving.movement;
        moving.timer = Some(ctx.set_timer(movement.measure_every, Timer::Measurement));

        let position = movement.route.position(ctx.now());
        let heard = movement.cells.heard_at(position);
        let cells = &movement.cells;
        if radio == Radio::Free
            && let Some(best) = cells.best(&heard)
        {
            self.gnb = best;
        }
        let gnb = self.gnb;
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
            heard.get(other).copied()
        });
        let triggered: Vec<_> = triggered.collect();
        if let Some(better) = cells.best(&triggered) {
            ctx.send(gnb, Message::Uplink(Uplink::HearsBetter(better)));
        }
        // Only if somebody listens, because this takes long with many cells.
        ctx.emit(|| {
            let sinr = cells.map.sinr(number, &heard);
            Event::Measured {
                position,
                gnb,
                rsrp,
                // It is there, because the phone hears its own cell.
                sinr: sinr.unwrap_or_default(),
            }
        });
    }

    /// A phone that moves takes the gNB that it hears best now, because it is about to connect.
    /// Its last measurement can be long ago.
    pub(crate) fn choose_gnb(&mut self, now: Time) {
        if let Some(moving) = &mut self.moving {
            let Movement { route, cells, .. } = &mut moving.movement;
            let heard = cells.heard_at(route.position(now));
            if let Some(best) = cells.best(&heard) {
                self.gnb = best;
            }
        }
    }
}
