//! Phones that are silent for too long (TS 24.501 §5.3.7). A phone without a connection updates its
//! registration from time to time. If it does not, the AMF first stops to call it, and then ends
//! its registration.

use alloc::collections::BTreeMap;
use core::time::Duration;

use rusty_core_codec::{
    nas,
    ngap::{AmfUeNgapId, EncodeError},
};
use rusty_core_node::{Ctx, TimerId};
use rusty_core_types::Supi;
use serde::{Deserialize, Serialize};

use crate::{Amf, Departure, Timer, phones::Reach};

/// T3512, unless the configuration names another value. That is our choice. A phone that is told
/// nothing takes 54 minutes (§10.2), but the network has to tell it (§8.2.7.16), and no message can
/// say 54 minutes.
pub const PERIODIC_UPDATE: Duration = Duration::from_hours(1);
/// How much longer than T3512 the mobile reachable timer and the implicit de-registration timer
/// run each.
pub(crate) const LONGER: Duration = Duration::from_mins(4);

/// The registered phones without a connection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Silent(BTreeMap<Supi, Watch>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Watch {
    /// The mobile reachable timer runs.
    Reachable(TimerId),
    /// The implicit de-registration timer runs. Until the phone is back, nobody calls it.
    Unreachable(TimerId),
}

impl Silent {
    /// The phone is back or gone.
    pub(crate) fn forget(&mut self, supi: Supi, ctx: &mut Ctx<'_, Amf>) {
        if let Some(Watch::Reachable(timer) | Watch::Unreachable(timer)) = self.0.remove(&supi) {
            ctx.cancel_timer(timer);
        }
    }

    pub(crate) fn is_unreachable(&self, supi: Supi) -> bool {
        matches!(self.0.get(&supi), Some(Watch::Unreachable(_)))
    }
}

/// What a Registration Accept says about T3512.
pub(crate) const fn for_phones(every: Duration) -> nas::Timer {
    nas::Timer::Seconds(every.as_secs())
}

/// Phones can be told only some values.
pub(crate) fn check(every: Duration) -> Result<(), EncodeError> {
    let is_whole = every.subsec_nanos() == 0;
    if is_whole && for_phones(every).fits_periodic_updates() {
        Ok(())
    } else {
        Err(EncodeError::Invalid("periodic_update"))
    }
}

impl Amf {
    /// The connection of a phone ended. The AMF waits until it says that it is still there.
    pub(crate) fn watch(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let until = self.told_to_wait.remove(&supi);
        if self.phones.reach(supi) == Reach::Idle {
            self.silent.forget(supi, ctx);
            let timer = Timer::Reachability(supi);
            let usual = timer.duration(&self.config);
            let until = until.map_or(usual, |until| until.since(ctx.now()) + LONGER);
            let timer = ctx.set_timer(usual.max(until), timer);
            self.silent.0.insert(supi, Watch::Reachable(timer));
        }
    }

    fn reachability_timer(&self, supi: Supi, ctx: &mut Ctx<'_, Self>) -> TimerId {
        let timer = Timer::Reachability(supi);
        ctx.set_timer(timer.duration(&self.config), timer)
    }

    /// The phone proved on a new connection who it is.
    pub(crate) fn is_back(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        if let Some(supi) = self.phones.supi(id) {
            self.silent.forget(supi, ctx);
        }
    }

    /// One of the two timers expired.
    pub(crate) fn still_silent(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        match self.silent.0.get(&supi) {
            Some(Watch::Reachable(_)) => {
                let timer = self.reachability_timer(supi, ctx);
                self.silent.0.insert(supi, Watch::Unreachable(timer));
            }
            Some(Watch::Unreachable(_)) => {
                self.silent.0.remove(&supi);
                self.end_registration(supi, Departure::Silent, ctx);
            }
            None => {}
        }
    }
}
