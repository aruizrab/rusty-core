//! A phone that moves, and chooses its gNB by what it hears.

use alloc::{sync::Arc, vec::Vec};
use core::time::Duration;

use rusty_core_node::{NodeId, TimerId};
use rusty_core_radio::{Level, RadioMap, Route};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Event, Phone, State, Timer};

/// The cells around a phone. Many phones can share them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cells {
    /// How well each cell is heard at each place.
    pub map: RadioMap,
    /// The gNB of each cell, in the order of the map. A cell that the phone may not use has
    /// none, but still disturbs the others.
    pub gnbs: Vec<Option<NodeId>>,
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
}

/// The movement of a phone, and its next measurement once it has registered for the first
/// time.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Moving {
    movement: Movement,
    timer: Option<TimerId>,
}

impl Moving {
    pub(crate) const fn new(movement: Movement) -> Self {
        Self {
            movement,
            timer: None,
        }
    }
}

impl Phone {
    /// Measures at once and from now on, if the phone moves. It has no connection.
    pub(crate) fn start_measuring(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(moving) = &mut self.moving {
            if let Some(timer) = moving.timer.take() {
                ctx.cancel_timer(timer);
            }
            self.measure(true, ctx);
        }
    }

    /// A phone that is switched off measures nothing.
    pub(crate) fn stop_measuring(&mut self, ctx: &mut Ctx<'_>) {
        let timer = self.moving.as_mut().and_then(|moving| moving.timer.take());
        if let Some(timer) = timer {
            ctx.cancel_timer(timer);
        }
    }

    /// It is time for the next measurement.
    pub(crate) fn measure_again(&mut self, ctx: &mut Ctx<'_>) {
        let is_free = match &self.state {
            State::Registered(registered) => !registered.has_radio(),
            State::Deregistered(deregistered) => !deregistered.waits_for_release(),
            State::Registering(_) | State::Leaving(_) => false,
        };
        self.measure(is_free, ctx);
    }

    /// Measures all cells. A phone that is free takes the one that it hears best, the first of
    /// them if there are several.
    fn measure(&mut self, is_free: bool, ctx: &mut Ctx<'_>) {
        let Some(moving) = &mut self.moving else {
            return;
        };
        let Movement {
            route,
            cells,
            measure_every,
        } = &mut moving.movement;
        moving.timer = Some(ctx.set_timer(*measure_every, Timer::Measurement));

        let position = route.position(ctx.now());
        let numbers = 0..cells.gnbs.len();
        let heard: Vec<(usize, Level)> = numbers
            .filter_map(|number| Some((number, cells.map.rsrp(number, position)?)))
            .collect();
        let gnb_of = |number: usize| cells.gnbs.get(number).copied().flatten();
        if is_free {
            let usable = heard.iter().rev();
            let usable = usable.filter_map(|(number, level)| Some((level, gnb_of(*number)?)));
            if let Some((_, best)) = usable.max_by_key(|(level, _)| **level) {
                self.gnb = best;
            }
        }
        let gnb = self.gnb;
        let serving = heard
            .iter()
            .find(|(number, _)| gnb_of(*number) == Some(gnb));
        let Some(&(number, rsrp)) = serving else {
            return;
        };
        if let Some(sinr) = cells.map.sinr(number, &heard) {
            ctx.emit(|| Event::Measured {
                position,
                gnb,
                rsrp,
                sinr,
            });
        }
    }
}
