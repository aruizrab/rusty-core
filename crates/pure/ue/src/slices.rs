//! The slices that a phone asks for and what the network said about them
//! (TS 24.501 §4.6.2.2).

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::nas::{
    ConfigurationUpdateCommand, RefusedSlice, RegistrationAccept, SliceRefusal, Timer as BackOff,
};
use rusty_core_node::{Time, TimerId};
use rusty_core_types::{Snssai, Tai};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Deregistered, Event, Occasion, Phone, State, Timer};

/// As many slices as a phone can ask for (TS 24.501 §9.11.3.37).
const MAX_REQUESTED: usize = 8;

/// How long the phone waits before it asks for a slice again that is full, if the network does not say
/// it. Our choice (T3526, §10.2).
const OWN_BACK_OFF: Duration = Duration::from_mins(1);

/// The slices of a phone. One that does not ask for any needs no memory for them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Slices(Option<Box<Known>>);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Known {
    /// The configured NSSAI: those that the phone wants.
    wanted: Vec<Snssai>,
    /// The allowed NSSAI: those that the network let it use last.
    allowed: Vec<Snssai>,
    /// The rejected NSSAI: those that it may not ask for at the moment.
    refused: Vec<Refused>,
    /// T3526. It runs until the phone may ask for the first slice again that was full.
    #[serde(default)]
    is_full: Option<TimerId>,
    /// The phone may ask for such a slice, and the network has not accepted anything since.
    #[serde(default)]
    has_room: bool,
    /// Those that were full, and that the phone may ask for again. It has not heard since whether it gets them.
    #[serde(default)]
    sought: Vec<Snssai>,
    /// Whether the phone got one of them when the slices that it may use last changed.
    #[serde(default)]
    found_room: bool,
    /// Where it registered last.
    area: Vec<Tai>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Refused {
    slice: Snssai,
    reason: SliceRefusal,
    /// When the phone may ask for it again, if only time decides that.
    until: Option<Time>,
}

impl Refused {
    /// `None` if the phone may ask for it again at once (§5.5.1.2.5).
    fn new(refused: RefusedSlice, now: Time) -> Option<Self> {
        let RefusedSlice { slice, reason } = refused;
        let until = match reason {
            SliceRefusal::TooManyPhones { back_off } => match back_off {
                Some(BackOff::Seconds(0)) => return None,
                Some(BackOff::Seconds(seconds)) => Some(now.after(Duration::from_secs(seconds))),
                Some(BackOff::Deactivated) => None,
                None => Some(now.after(OWN_BACK_OFF)),
            },
            SliceRefusal::NotInNetwork
            | SliceRefusal::NotInArea
            | SliceRefusal::NotAuthenticated => None,
        };
        Some(Self {
            slice,
            reason,
            until,
        })
    }
}

impl Slices {
    pub(crate) fn new(wanted: Vec<Snssai>) -> Self {
        Self((!wanted.is_empty()).then(|| {
            Box::new(Known {
                wanted,
                ..Known::default()
            })
        }))
    }

    /// The slices to ask for (§5.5.1.2.2): those that the phone wants and that were not
    /// refused. If none is left, it stays with those that it has.
    pub(crate) fn requested(&self) -> Option<Vec<Snssai>> {
        let known = self.0.as_ref()?;
        let is_refused = |slice| known.refused.iter().any(|it| it.slice == slice);
        let wanted = known.wanted.iter().copied();
        let mut slices: Vec<_> = wanted.filter(|slice| !is_refused(*slice)).collect();
        if slices.is_empty() {
            slices.clone_from(&known.allowed);
        }
        slices.truncate(MAX_REQUESTED);
        (!slices.is_empty()).then_some(slices)
    }

    /// The network accepted a registration or an update of it. Returns whether the phone can ask
    /// for slices again that were refused only in the area before (§4.6.2.2 c).
    pub(crate) fn accepted(&mut self, accept: &RegistrationAccept, ctx: &mut Ctx<'_>) -> bool {
        let mut can_ask = false;
        if let Some(known) = &mut self.0 {
            can_ask = known.enter(accept.tracking_areas.as_ref());
            can_ask |= core::mem::take(&mut known.has_room);
            if let Some(allowed) = &accept.allowed_slices {
                known.allow(allowed);
                known.wait_for_room(ctx);
            }
        }
        self.refused(&accept.refused_slices, ctx);
        can_ask
    }

    /// The network changed the slices of a registered phone (§5.4.4.3).
    pub(crate) fn changed(&mut self, command: &ConfigurationUpdateCommand, ctx: &mut Ctx<'_>) {
        let allowed = command.allowed_slices.as_deref().unwrap_or_default();
        if command.register || command.allowed_slices.is_some() {
            ctx.emit(|| Event::SlicesChanged(allowed.to_vec()));
        }
        if let Some(known) = &mut self.0 {
            if command.register {
                // TS 23.501 §5.15.5.2.2.
                known.allowed.clear();
                known.refused.clear();
                known.wait_for_room(ctx);
            }
            known.enter(command.tracking_areas.as_ref());
            if command.allowed_slices.is_some() {
                known.allow(allowed);
                known.wait_for_room(ctx);
            }
        }
        self.refused(&command.refused_slices, ctx);
    }

    /// The network refused some slices, whatever else it said.
    pub(crate) fn refused(&mut self, refused: &[RefusedSlice], ctx: &mut Ctx<'_>) {
        if refused.is_empty() {
            return;
        }
        ctx.emit(|| Event::SlicesRefused(refused.to_vec()));
        if let Some(known) = &mut self.0 {
            let is_new = |slice| refused.iter().all(|it| it.slice != slice);
            known.refused.retain(|old| is_new(old.slice));
            known.sought.retain(|slice| is_new(*slice));
            // Only what the phone could ask for matters, so there are never more than it wants.
            let wanted = refused.iter().filter(|it| known.wanted.contains(&it.slice));
            let now = ctx.now();
            let wanted = wanted.filter_map(|refused| Refused::new(*refused, now));
            known.refused.extend(wanted);
            known.allowed.retain(|slice| is_new(*slice));
            known.wait_for_room(ctx);
        }
    }

    /// How long until the phone may ask for a slice again that was full.
    pub(crate) fn time_until_room(&self, now: Time) -> Option<Duration> {
        let known = self.0.as_ref()?;
        known.next_room().map(|until| until.since(now))
    }

    /// T3526 expired. The phone may ask for the slices again that had to wait until now (§4.6.2.2).
    /// Returns whether there are any.
    fn may_have_room(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let Some(known) = &mut self.0 else {
            return false;
        };
        known.is_full = None;
        let (before, now) = (known.refused.len(), ctx.now());
        let Known {
            refused, sought, ..
        } = &mut **known;
        refused.retain(|refused| {
            let waits = refused.until.is_none_or(|until| until > now);
            if !waits && !sought.contains(&refused.slice) {
                sought.push(refused.slice);
            }
            waits
        });
        known.has_room = known.refused.len() < before;
        known.wait_for_room(ctx);
        known.has_room
    }

    /// The phone asks for the slices that may have room now.
    fn asks_again(&mut self) {
        if let Some(known) = &mut self.0 {
            known.has_room = false;
        }
    }

    /// The phone could not register for a reason that is not about slices. So what the network
    /// said about its slices does not count any more.
    pub(crate) fn not_registered(&mut self) {
        if let Some(known) = &mut self.0 {
            known.forget(SliceRefusal::NotInNetwork);
            known.forget(SliceRefusal::NotAuthenticated);
        }
    }

    /// Whether a slice that the phone wants was refused only in its area.
    pub(crate) fn are_away(&self) -> bool {
        (self.0.as_ref()).is_some_and(|known| {
            let mut refused = known.refused.iter();
            refused.any(|it| it.reason == SliceRefusal::NotInArea)
        })
    }

    /// The phone is not registered any more, so there is no area in which a refusal could count
    /// (§4.6.2.2 c).
    pub(crate) fn left(&mut self) {
        if let Some(known) = &mut self.0 {
            known.forget(SliceRefusal::NotInArea);
        }
    }

    /// The phone is switched off (§5.5.1.2.4).
    pub(crate) fn switched_off(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(known) = &mut self.0 {
            known.refused.clear();
            known.sought.clear();
            known.wait_for_room(ctx);
        }
    }

    /// Whether the phone lost this slice because there was room in one that it prefers.
    pub(crate) fn is_left_for_better(&self, slice: Option<Snssai>) -> bool {
        (self.0.as_ref()).is_some_and(|known| {
            known.found_room && slice.is_some_and(|it| !known.allowed.contains(&it))
        })
    }
}

impl Phone {
    /// A slice that was full may have room now. A phone that is registered, or that is not because of
    /// that, asks for it (§5.5.1.3.2 w and §5.5.1.2.5).
    pub(crate) fn slice_may_have_room(&mut self, ctx: &mut Ctx<'_>) {
        if !self.slices.may_have_room(ctx) {
            return;
        }
        self.advance(ctx, |phone, state, ctx| match state {
            State::Deregistered(Deregistered {
                known,
                register_on: Some(Occasion::Slice),
                ..
            }) => {
                phone.slices.asks_again();
                // Another one that was away may be back.
                phone.slices.left();
                phone.register(known, ctx)
            }
            State::Registered(mut registered) => {
                phone.slices.asks_again();
                registered.end_pause(ctx);
                registered.needs_update();
                phone.stay(registered, ctx)
            }
            // The next request asks for it. The one that is under way does not.
            other => other,
        });
    }
}

impl Known {
    /// In another registration area, what the last one lacked does not count any more. Returns
    /// whether there was anything.
    fn enter(&mut self, area: Option<&Vec<Tai>>) -> bool {
        let Some(area) = area.filter(|area| **area != self.area) else {
            return false;
        };
        self.area.clone_from(area);
        let before = self.refused.len();
        self.forget(SliceRefusal::NotInArea);
        self.refused.len() < before
    }

    /// When the first slice that was full may have room.
    fn next_room(&self) -> Option<Time> {
        self.refused
            .iter()
            .filter_map(|refused| refused.until)
            .min()
    }

    /// Keeps T3526 in step with the slices that are full.
    fn wait_for_room(&mut self, ctx: &mut Ctx<'_>) {
        let next = self.next_room();
        if self.is_full.map(TimerId::at) == next {
            return;
        }
        let timer = next.map(|next| ctx.set_timer(next.since(ctx.now()), Timer::FullSlice));
        if let Some(old) = core::mem::replace(&mut self.is_full, timer) {
            ctx.cancel_timer(old);
        }
    }

    fn allow(&mut self, allowed: &[Snssai]) {
        self.allowed = allowed.to_vec();
        let before = self.sought.len();
        self.sought.retain(|slice| !allowed.contains(slice));
        self.found_room = self.sought.len() < before;
        (self.refused).retain(|refused| !allowed.contains(&refused.slice));
    }

    fn forget(&mut self, reason: SliceRefusal) {
        self.refused.retain(|refused| refused.reason != reason);
    }
}
