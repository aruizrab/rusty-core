//! The slices that a phone asks for and what the network said about them
//! (TS 24.501 §4.6.2.2).

use alloc::{boxed::Box, vec::Vec};

use rusty_core_codec::nas::{
    ConfigurationUpdateCommand, RefusedSlice, RegistrationAccept, SliceRefusal,
};
use rusty_core_types::{Snssai, Tai};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Event};

/// As many slices as a phone can ask for (TS 24.501 §9.11.3.37).
const MAX_REQUESTED: usize = 8;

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
    refused: Vec<RefusedSlice>,
    /// Where it registered last.
    area: Vec<Tai>,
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
            if let Some(allowed) = &accept.allowed_slices {
                known.allow(allowed);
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
            }
            known.enter(command.tracking_areas.as_ref());
            if command.allowed_slices.is_some() {
                known.allow(allowed);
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
            // Only what the phone could ask for matters, so there are never more than it wants.
            let wanted = refused.iter().filter(|it| known.wanted.contains(&it.slice));
            known.refused.extend(wanted);
            known.allowed.retain(|slice| is_new(*slice));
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

    /// The phone is not registered any more.
    pub(crate) fn left(&mut self) {
        if let Some(known) = &mut self.0 {
            known.forget(SliceRefusal::NotInArea);
        }
    }

    /// The phone is switched off (§5.5.1.2.4).
    pub(crate) fn switched_off(&mut self) {
        if let Some(known) = &mut self.0 {
            known.refused.clear();
        }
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

    fn allow(&mut self, allowed: &[Snssai]) {
        self.allowed = allowed.to_vec();
        (self.refused).retain(|refused| !allowed.contains(&refused.slice));
    }

    fn forget(&mut self, reason: SliceRefusal) {
        self.refused.retain(|refused| refused.reason != reason);
    }
}
