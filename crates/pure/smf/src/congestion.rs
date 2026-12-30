//! What the SMF does while it gets more messages than it can handle (TS 23.501 §5.19.6 and §5.19.7.3).
//!
//! It refuses new data sessions, and tells phones for how long they may not ask for one in that data network again
//! (T3396). What is open stays open and can change, so that what has begun comes to an end.

use core::time::Duration;

use rusty_core_codec::{
    nas::{
        Timer as BackOff,
        sm::{EstablishmentReject, SmCause},
    },
    sbi::nsmf,
};
use rusty_core_node::Ctx;

use crate::{Smf, policy::Refusal};

/// The most that phones wait, unless the configuration names another value. Our choice: the same as for what the AMF
/// refuses.
pub const BACK_OFF: Duration = Duration::from_mins(30);

/// The seconds that a phone can be told, from half of this on, each once (TS 24.008 table 10.5.163a).
fn waits(most: Duration) -> impl Iterator<Item = u64> {
    let two_seconds = (1..=31).map(|count| count * 2);
    let half_minutes = (3..=31).map(|count| count * 30);
    let minutes = (16..=31).map(|count| count * 60);
    let ten_minutes = (4..=31).map(|count| count * 600);
    let hours = (6..=31).map(|count| count * 3600);
    let short = two_seconds.chain(half_minutes).chain(minutes);
    let all = short.chain(ten_minutes).chain(hours);
    all.filter(move |&seconds| {
        let time = Duration::from_secs(seconds);
        time <= most && time * 2 >= most
    })
}

impl Smf {
    /// How to refuse a new session, if the SMF has too much to do.
    pub(crate) fn congestion(&self, ctx: &mut Ctx<'_, Self>) -> Option<Refusal> {
        let most = self.config.back_off.filter(|_| self.is_overloaded)?;
        // Phones that are told the same would all come back together.
        let count = u64::try_from(waits(most).count()).unwrap_or(u64::MAX);
        let chosen = usize::try_from(ctx.random_below(count.max(1))).unwrap_or_default();
        let reject = EstablishmentReject {
            back_off: waits(most).nth(chosen).map(BackOff::Seconds),
            ..EstablishmentReject::new(SmCause::InsufficientResources)
        };
        let error = nsmf::Error::DnnCongestion;
        Some(Refusal { error, reject })
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn phones_are_told_from_half_to_all_of_it() {
        let told = |most: u64| -> Vec<u64> { waits(Duration::from_secs(most)).collect() };
        assert_eq!(told(1), [0; 0]);
        assert_eq!(told(2), [2]);
        assert_eq!(told(10), [6, 8, 10]);
        assert_eq!(told(150), [90, 120, 150]);
        let usual = told(BACK_OFF.as_secs());
        assert_eq!((usual.first(), usual.last()), (Some(&900), Some(&1800)));
        for most in 2..=31 * 3600 {
            let told = told(most);
            assert!(!told.is_empty(), "{most}");
            assert!(
                told.is_sorted_by(|one, next| one < next),
                "{most}: {told:?}"
            );
        }
    }
}
