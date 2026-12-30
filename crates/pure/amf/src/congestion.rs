//! What the AMF does while it gets more messages than it can handle (TS 24.501 §5.3.9, TS 23.501 §5.19.7.2).
//!
//! It turns phones away that want a new connection, and tells them for how long (T3346). Those that are connected go
//! on, so that what has begun comes to an end.

use core::{num::NonZeroU16, time::Duration};

use rusty_core_codec::{
    nas::{GmmCause, RegistrationKind, RegistrationReject, ServiceReject, ServiceType},
    ngap::{AmfUeNgapId, Cause, CauseNas, EncodeError, RrcEstablishmentCause},
};
use rusty_core_node::Ctx;
use rusty_core_types::Supi;

use crate::{Amf, Event, Failure};

/// The most that phones stay away, unless the configuration names another value. That is our choice: 15 to 30 minutes
/// is also what a phone takes by itself if nobody protects what it is told (TS 24.008 table 11.3a).
pub const BACK_OFF: Duration = Duration::from_mins(30);

/// What a phone asks for on a new connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wish {
    Registration(RegistrationKind),
    Service(ServiceType),
}

impl Wish {
    /// Whether it should not be refused because of congestion (§5.3.9 a, b, c, e and f).
    pub(crate) const fn is_urgent(self, cause: Option<RrcEstablishmentCause>) -> bool {
        matches!(
            cause,
            Some(
                RrcEstablishmentCause::Emergency
                    | RrcEstablishmentCause::HighPriorityAccess
                    | RrcEstablishmentCause::MpsPriorityAccess
                    | RrcEstablishmentCause::McsPriorityAccess
                    | RrcEstablishmentCause::MtAccess
            )
        ) || matches!(
            self,
            Self::Registration(RegistrationKind::Emergency)
                | Self::Service(
                    ServiceType::MobileTerminated
                        | ServiceType::Emergency
                        | ServiceType::EmergencyFallback
                        | ServiceType::HighPriority
                )
        )
    }
}

/// Phones can be told only some values.
pub(crate) fn check(back_off: Option<Duration>) -> Result<(), EncodeError> {
    let is_possible = back_off.is_none_or(|most| waits(most).next().is_some());
    is_possible
        .then_some(())
        .ok_or(EncodeError::Invalid("back_off"))
}

/// The times that a phone can be told, from half of this on, in order (TS 24.008 table 10.5.163).
fn waits(most: Duration) -> impl Iterator<Item = NonZeroU16> {
    let short = (1..=31).map(|count| count * 2);
    let minutes = (2..=31).map(|count| count * 60);
    let long = (6..=31).map(|count| count * 360);
    let all = short.chain(minutes).chain(long);
    all.filter(move |&seconds| {
        let time = Duration::from_secs(u64::from(seconds));
        time <= most && time * 2 >= most
    })
    .filter_map(NonZeroU16::new)
}

impl Amf {
    /// Turns a phone away if the AMF has too much to do and does not call it. The answer is whether it did.
    pub(crate) fn turns_away(
        &mut self,
        id: AmfUeNgapId,
        wish: Wish,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Some(most) = self.config.back_off.filter(|_| self.is_overloaded) else {
            return false;
        };
        let supi = self.phones.supi(id);
        // A phone that is called right now can also come for something else.
        if supi.is_some_and(|supi| self.pages.calls(supi)) {
            return false;
        }
        // Phones that are told the same would all come back together.
        let count = u64::try_from(waits(most).count()).unwrap_or(u64::MAX);
        let chosen = usize::try_from(ctx.random_below(count.max(1))).unwrap_or_default();
        let wait = waits(most).nth(chosen);
        let refusal = GmmCause::Congestion;
        match wish {
            Wish::Registration(_) => {
                let reject = RegistrationReject {
                    wait,
                    ..RegistrationReject::new(refusal)
                };
                self.send(id, reject, ctx);
                let reason = Failure::Rejected(refusal);
                ctx.emit(|| Event::NotRegistered { phone: id, reason });
            }
            Wish::Service(_) => {
                let reject = ServiceReject {
                    cause: refusal,
                    sessions: None,
                    wait,
                };
                self.send(id, reject, ctx);
                let cause = refusal;
                ctx.emit(|| Event::ServiceRefused { phone: id, cause });
            }
        }
        if let (Some(supi), Some(wait)) = (supi, wait) {
            self.silent_until(supi, wait, ctx);
        }
        // The AMF keeps what it knows of a phone that is registered.
        self.release(id, Cause::Nas(CauseNas::NormalRelease), ctx);
        true
    }

    /// A phone was told to wait. If that is longer than T3512, the AMF waits longer for it too (§5.3.7).
    fn silent_until(&mut self, supi: Supi, wait: NonZeroU16, ctx: &Ctx<'_, Self>) {
        let wait = Duration::from_secs(wait.get().into());
        if wait > self.config.periodic_update {
            self.told_to_wait.insert(supi, ctx.now().after(wait));
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn phones_are_told_from_half_to_all_of_it() {
        let told = |most: u64| -> Vec<u16> {
            let waits = waits(Duration::from_secs(most));
            waits.map(NonZeroU16::get).collect()
        };
        assert_eq!(told(2), [2]);
        assert_eq!(told(10), [6, 8, 10]);
        assert_eq!(told(120), [60, 62, 120]);
        let usual = told(BACK_OFF.as_secs());
        assert_eq!((usual[0], usual.len()), (15 * 60, 16));
        assert_eq!(told(186 * 60).last(), Some(&(186 * 60)));
        for most in 2..=186 * 60 {
            assert!(!told(most).is_empty(), "{most}");
        }
        assert_eq!(told(1), [] as [u16; 0]);
    }
}
