//! What a phone makes of a refusal that anyone could have sent, because nothing protects it
//! (TS 24.501 §5.3.20.2). It obeys, but only for a while and not for ever.

use core::time::Duration;

use rusty_core_codec::nas::GmmCause;
use rusty_core_node::TimerId;
use serde::{Deserialize, Serialize};

use crate::{Ctx, Failure, Timer};

/// T3247 runs for at least this time.
const SHORTEST: Duration = Duration::from_mins(30);
/// T3247 runs for up to this time longer.
const SPREAD: Duration = Duration::from_mins(30);
/// After so many refusals of one kind, the phone believes the next one. That is the highest
/// number that TS 24.501 §5.3.20.2 allows.
const MAX_DOUBTED: u8 = 10;

/// The refusals that a phone got.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Refusals {
    /// T3247, while it runs.
    pause: Option<TimerId>,
    /// The counter for "SIM/USIM considered invalid for GPRS services" events.
    of_sim: u8,
    /// The N1 mode attempt counter for the network, which is the only one.
    of_n1_mode: u8,
}

/// What a refusal is about, if the phone has a doubt when it is not protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The SIM, which counts as invalid if the phone believes it.
    Sim,
    /// The use of a 5G core in this network.
    N1Mode,
    /// The area of the cell, or something that this phone does not have. Such refusals are
    /// not counted.
    Other,
}

const fn kind(failure: Failure) -> Option<Kind> {
    Some(match failure {
        // §5.4.1.3.5 treats the first like the second.
        Failure::AuthenticationRejected
        | Failure::Rejected(
            GmmCause::IllegalUe | GmmCause::IllegalMe | GmmCause::ServicesNotAllowed,
        ) => Kind::Sim,
        Failure::Rejected(GmmCause::N1ModeNotAllowed) => Kind::N1Mode,
        // The network is the home of the phone, so 11 and 73 are about the area (item 3).
        Failure::Rejected(
            GmmCause::PlmnNotAllowed
            | GmmCause::ServingNetworkNotAuthorized
            | GmmCause::TrackingAreaNotAllowed
            | GmmCause::RoamingNotAllowed
            | GmmCause::NoSuitableCells
            | GmmCause::RedirectionToEpcRequired
            | GmmCause::NoNetworkSlicesAvailable
            | GmmCause::Non3gppAccessNotAllowed,
        ) => Kind::Other,
        _ => return None,
    })
}

/// Whether the network refuses the phone only in this tracking area, so that the phone keeps away
/// from it (§5.3.13).
pub(crate) const fn forbids_area(cause: GmmCause) -> bool {
    matches!(
        cause,
        GmmCause::TrackingAreaNotAllowed | GmmCause::RoamingNotAllowed | GmmCause::NoSuitableCells
    )
}

/// Whether the phone may register again as soon as it comes to another tracking area. Without a
/// slice, that is because it is still attempting to (§5.2.2.3.3 d).
pub(crate) const fn is_about_area(cause: GmmCause) -> bool {
    forbids_area(cause) || matches!(cause, GmmCause::NoNetworkSlicesAvailable)
}

impl Refusals {
    /// The network refused the phone in a protected message. That counts until the phone is
    /// registered again (§5.5.1.2.5 and §5.4.1.3.5). To remove a phone that is registered does
    /// not count (§5.5.2.3.2).
    pub(crate) const fn believe(&mut self, failure: Failure) {
        match kind(failure) {
            Some(Kind::Sim) => self.of_sim = MAX_DOUBTED,
            Some(Kind::N1Mode) => self.of_n1_mode = MAX_DOUBTED,
            Some(Kind::Other) | None => {}
        }
    }

    /// Somebody refused the phone in a message without protection. Returns when the phone may
    /// try again nevertheless, or `None` if this refusal gives no reason for that.
    pub(crate) fn doubt(&mut self, failure: Failure, ctx: &mut Ctx<'_>) -> Option<Duration> {
        let kind = kind(failure)?;
        // If T3247 runs already, it goes on.
        let pause = *self.pause.get_or_insert_with(|| {
            let spread = u64::try_from(SPREAD.as_nanos()).expect("half an hour fits");
            let more = Duration::from_nanos(ctx.random_below(spread + 1));
            ctx.set_timer(SHORTEST + more, Timer::Refusal)
        });
        let may_try_again = match kind {
            // Item 1. A refusal that is counted only forbids the area, which T3247 always lifts.
            // The one after the last that is counted makes the SIM invalid (a, iii).
            Kind::Sim => {
                let is_doubted = self.of_sim < MAX_DOUBTED;
                self.of_sim += u8::from(is_doubted);
                is_doubted
            }
            // Item 5. Each one disables N1 mode here, which T3247 lifts only below the limit. So
            // the last that is counted is the one that the phone believes.
            Kind::N1Mode => {
                self.of_n1_mode = MAX_DOUBTED.min(self.of_n1_mode + 1);
                self.of_n1_mode < MAX_DOUBTED
            }
            Kind::Other => true,
        };
        may_try_again.then(|| pause.at().since(ctx.now()))
    }

    /// T3247 expired.
    pub(crate) fn expired(&mut self) {
        self.pause = None;
    }

    /// The network accepted the phone (§5.5.1.2.4).
    pub(crate) const fn accepted(&mut self) {
        self.of_sim = 0;
        self.of_n1_mode = 0;
    }

    /// The phone is switched off, which stops T3247 (TS 24.008 §11.2) but does not change
    /// the counters.
    pub(crate) fn switched_off(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(timer) = self.pause.take() {
            ctx.cancel_timer(timer);
        }
    }
}
