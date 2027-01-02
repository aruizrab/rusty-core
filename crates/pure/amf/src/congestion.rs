//! What the AMF does while it gets more messages than it can handle (TS 24.501 §5.3.9, TS 23.501 §5.19.7.2).
//!
//! It turns phones away that want a new connection, and tells them for how long (T3346). Those that are connected go
//! on, so that what has begun comes to an end.
//!
//! It does the same with a share of the phones that register if a function that it has to ask for that has too much to
//! do and says so, and with a share of the new data sessions if the SMF does (TS 29.500 §6.4.3.5.2). Then it fails them
//! as if the other function had refused them.

use core::{num::NonZeroU16, time::Duration};

use rusty_core_codec::{
    nas::{
        GmmCause, RegistrationKind, RegistrationReject, ServiceReject, ServiceType,
        Timer as BackOff,
    },
    ngap::{
        self, AmfUeNgapId, Cause, CauseNas, EncodeError, LoadReduction, OverloadAction,
        OverloadResponse, OverloadStart, OverloadStop, RrcEstablishmentCause,
    },
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::Supi;
use serde::{Deserialize, Serialize};

use crate::{Amf, Config, Event, Failure, Timer, n2::send_ngap};

/// The most that phones stay away, unless the configuration names another value. That is our choice: 15 to 30 minutes
/// is also what a phone takes by itself if nobody protects what it is told (TS 24.008 table 11.3a).
pub const BACK_OFF: Duration = Duration::from_mins(30);

/// How long the AMF waits before it asks the gNBs for more or fewer phones, unless the configuration names another
/// value. Our choice: TS 38.413 §8.7.7 says nothing about it.
pub const ASK_GNBS: Duration = Duration::from_secs(1);

/// How many percent of the phones the gNBs turn away, one after the other while the AMF has too much to do. Each time,
/// half as many can come as before, as far as whole numbers allow it.
const REDUCTIONS: [u8; 6] = [50, 75, 88, 94, 97, 99];

/// What a phone asks for on a new connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wish {
    Registration(RegistrationKind),
    Service(ServiceType),
}

/// How much what a phone came for matters while there is too much to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Urgency {
    /// It can be refused.
    #[default]
    None,
    /// The network calls the phone.
    Called,
    /// An emergency, or a phone that goes before others.
    Priority,
}

impl Wish {
    /// What should not be refused because of congestion is not [`Urgency::None`] (§5.3.9 a, b, c, e and f).
    pub(crate) const fn urgency(self, cause: Option<RrcEstablishmentCause>) -> Urgency {
        use RrcEstablishmentCause as Why;
        match (cause, self) {
            (
                Some(
                    Why::Emergency
                    | Why::HighPriorityAccess
                    | Why::MpsPriorityAccess
                    | Why::McsPriorityAccess,
                ),
                _,
            )
            | (
                _,
                Self::Registration(RegistrationKind::Emergency)
                | Self::Service(
                    ServiceType::Emergency
                    | ServiceType::EmergencyFallback
                    | ServiceType::HighPriority,
                ),
            ) => Urgency::Priority,
            (Some(Why::MtAccess), _) | (_, Self::Service(ServiceType::MobileTerminated)) => {
                Urgency::Called
            }
            _ => Urgency::None,
        }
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
    /// The AMF gets more messages than it can handle, or not any more.
    pub(crate) fn overloaded(&mut self, is_overloaded: bool, ctx: &mut Ctx<'_, Self>) {
        self.is_overloaded = is_overloaded;
        // Otherwise a timer runs, and decides what comes next.
        if is_overloaded && self.asked_of_gnbs == 0 {
            self.ask_gnbs(ctx);
        }
    }

    /// Asks the gNBs to turn away more phones, or fewer if the AMF can do more again.
    pub(crate) fn ask_gnbs(&mut self, ctx: &mut Ctx<'_, Self>) {
        let Some(time) = self.config.ask_gnbs else {
            return;
        };
        let before = self.asked_of_gnbs;
        self.asked_of_gnbs = if self.is_overloaded {
            (before + 1).min(REDUCTIONS.len())
        } else {
            before.saturating_sub(1)
        };
        if self.asked_of_gnbs != before {
            let message = self.asks();
            let message = message.unwrap_or_else(|| OverloadStop {}.into());
            for gnb in self.gnbs.keys() {
                send_ngap(*gnb, &message, ctx);
            }
        }
        if self.asked_of_gnbs > 0 {
            ctx.set_timer(time, Timer::Overload);
        }
    }

    /// Tells a gNB that is new what the others know already.
    pub(crate) fn ask_new_gnb(&self, gnb: NodeId, ctx: &mut Ctx<'_, Self>) {
        if let Some(message) = self.asks() {
            send_ngap(gnb, &message, ctx);
        }
    }

    /// What the gNBs have to do now. They may turn away those that the AMF would refuse too, and phones that want to leave,
    /// because a phone does not tell its gNB more than that it has something to say to the AMF.
    fn asks(&self) -> Option<ngap::Message> {
        let percent = REDUCTIONS.get(self.asked_of_gnbs.checked_sub(1)?)?;
        let start = OverloadStart {
            response: Some(OverloadResponse(OverloadAction::RejectSignalling)),
            reduction: LoadReduction::new(*percent),
        };
        Some(start.into())
    }

    /// Turns a phone away if the AMF has too much to do and does not call it. The answer is whether it did.
    pub(crate) fn turns_away(
        &mut self,
        id: AmfUeNgapId,
        wish: Wish,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Some(most) = self.config.back_off else {
            return false;
        };
        if self.phones.urgency(id) != Urgency::None {
            return false;
        }
        // Only this needs the others from the start.
        let registers = matches!(wish, Wish::Registration(RegistrationKind::Initial));
        let is_too_much =
            self.is_overloaded || (registers && self.holds_back(self.asked_to_register(), ctx));
        if !is_too_much {
            return false;
        }
        let supi = self.phones.supi(id);
        // A phone that is called right now can also come for something else.
        if supi.is_some_and(|supi| self.pages.calls(supi)) {
            return false;
        }
        self.send_away(id, wish, most, ctx);
        true
    }

    /// Turns a phone away that registers and wants into slices that can be full, if the NSACF has too much to do. The AMF
    /// only knows that once the phone has shown who it is.
    pub(crate) fn turns_away_from_slices(
        &mut self,
        id: AmfUeNgapId,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let nsacf = self.config.nsacf.as_ref().map(|choice| choice.nsacf);
        let Some(most) = self.config.back_off else {
            return false;
        };
        let may_wait = self.phones.urgency(id) == Urgency::None;
        let is_too_much = may_wait && self.holds_back(nsacf, ctx);
        if is_too_much {
            let wish = Wish::Registration(RegistrationKind::Initial);
            self.send_away(id, wish, most, ctx);
        }
        is_too_much
    }

    /// Refuses what a phone wants, and tells it how long to stay away, at `most` so long.
    fn send_away(&mut self, id: AmfUeNgapId, wish: Wish, most: Duration, ctx: &mut Ctx<'_, Self>) {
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
        if let (Some(supi), Some(wait)) = (self.phones.supi(id), wait) {
            self.silent_until(supi, wait, ctx);
        }
        // The AMF keeps what it knows of a phone that is registered.
        self.release(id, Cause::Nas(CauseNas::NormalRelease), ctx);
    }

    /// How many seconds a phone has to wait before it asks for a data session again, if this SMF should not be asked now.
    /// Phones with priority do not wait (TS 23.501 §5.19.7.1).
    pub(crate) fn holds_session_back(
        &self,
        id: AmfUeNgapId,
        smf: NodeId,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<u64> {
        let most = self.config.back_off?;
        if self.phones.has_priority(id) || !self.holds_back([smf], ctx) {
            return None;
        }
        let count = u64::try_from(BackOff::waits(most).count()).unwrap_or(u64::MAX);
        let chosen = usize::try_from(ctx.random_below(count.max(1))).unwrap_or_default();
        BackOff::waits(most).nth(chosen)
    }

    /// Whom the AMF asks when a phone registers.
    fn asked_to_register(&self) -> impl Iterator<Item = NodeId> + use<> {
        let Config {
            ausf,
            udm,
            nssf,
            eir,
            pcf,
            ..
        } = self.config;
        [Some(ausf), Some(udm), nssf, eir, pcf]
            .into_iter()
            .flatten()
    }

    /// Whether not to ask these for something new now.
    fn holds_back(&self, asked: impl IntoIterator<Item = NodeId>, ctx: &mut Ctx<'_, Self>) -> bool {
        let reduction = self.peers.highest(asked, ctx.now());
        reduction > 0 && ctx.random_below(100) < u64::from(reduction)
    }

    /// A phone was told to wait. If that is longer than T3512, the AMF waits longer for it too (§5.3.7).
    fn silent_until(&mut self, supi: Supi, wait: NonZeroU16, ctx: &Ctx<'_, Self>) {
        let wait = Duration::from_secs(wait.get().into());
        self.told_to_wait.insert(supi, ctx.now().after(wait));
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
