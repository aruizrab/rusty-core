//! What a cell did in the last ten milliseconds, for bursts whose packets came during them.

use alloc::collections::VecDeque;
use core::{num::NonZeroU64, time::Duration};

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::PART;

/// How exactly it remembers, in nanoseconds.
pub(crate) const SLOT: u64 = 1_000_000;

/// The last slots of a level of a cell, if all sent at once. All amounts are parts of the capacity of the cell.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Memory(VecDeque<Slot>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Slot {
    number: u64,
    /// The progress of the level when it began.
    progress: u128,
    /// What nobody would have used.
    unused: u128,
    /// What is left of it, because something that came later used the rest.
    left: u128,
}

/// What something would have got before it came as a whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Early {
    /// How much, which is also how much less progress it needs.
    pub got: u128,
    /// How much less progress the others made, each of them.
    pub others_lose: u128,
}

impl Memory {
    /// Cuts this time where slots end. If nothing happened in it, only the last ones count.
    pub(crate) fn slots(from: Time, to: Time, is_busy: bool) -> impl Iterator<Item = (Time, Time)> {
        let [mut from, to] = [from, to].map(Time::as_nanos);
        if !is_busy {
            from = from.max(forgotten(to) / SLOT * SLOT);
        }
        core::iter::from_fn(move || {
            let begin = from;
            from = end_of(begin / SLOT).min(to);
            (begin < to).then_some((Time::from_nanos(begin), Time::from_nanos(from)))
        })
    }

    /// Something is counted from this time on.
    pub(crate) fn begin(&mut self, time: Time, progress: u128) {
        let now = time.as_nanos();
        let number = now / SLOT;
        if self.0.back().is_none_or(|slot| slot.number < number) {
            let old = |slot: &mut Slot| end_of(slot.number) <= forgotten(now);
            while self.0.pop_front_if(old).is_some() {}
            self.0.push_back(Slot {
                number,
                progress,
                unused: 0,
                left: 0,
            });
        }
    }

    pub(crate) fn add_unused(&mut self, unused: u128) {
        if let Some(slot) = self.0.back_mut() {
            slot.unused += unused;
            slot.left += unused;
        }
    }

    /// What `work` would have got whose packets came evenly over this time until now: what was free then, and an equal
    /// share of the rest. Its phone had something until its level was at `last`, and could not send this before.
    pub(crate) fn take(
        &mut self,
        now: Time,
        over: Duration,
        (work, last): (u128, Option<u128>),
        (progress, rate): (u128, NonZeroU64),
    ) -> Early {
        let now = now.as_nanos();
        let over = u64::try_from(over.as_nanos()).unwrap_or(u64::MAX);
        let since = now.saturating_sub(over);
        let over = u128::from(now - since);
        let carries = |nanos: u64| u128::from(nanos) * u128::from(rate.get());
        let mut early = Early::default();
        // What the others would have less, together, and how much progress is how much of the cell.
        let mut owed = 0;
        let mut one_of = (0, 1);
        for index in 0..self.0.len() {
            let stop = self.0.get(index + 1).map_or(progress, |next| next.progress);
            let slot = &mut self.0[index];
            let first = slot.number * SLOT;
            let end = end_of(slot.number).min(now);
            let from = first.max(since);
            if end <= from {
                continue;
            }
            let came = share_of(work, u128::from(end - since), over);
            let mut here = came.saturating_sub(early.got);
            let whole = stop.saturating_sub(slot.progress);
            let own = whole.min(last.map_or(whole, |last| stop.saturating_sub(last)));
            let own = share_of(own, u128::from(end - from), u128::from(end - first));
            if own > 0 {
                let used = carries(end - first).saturating_sub(slot.unused);
                let used = share_of(used, own, whole).max(own);
                one_of = (own, used);
                // With one more, each has less.
                let got = here.min(share_of(used, own, used + own));
                early.got += got;
                owed += got;
                here -= got;
            }
            let free = slot.left.min(carries(end - from));
            // The others would have used it for what they lost.
            let back = owed.min(free);
            let got = here.min(free - back);
            owed -= back;
            early.got += got;
            slot.left -= back + got;
        }
        early.others_lose = share_of(owed, one_of.0, one_of.1);
        let progress = progress - early.others_lose;
        for slot in &mut self.0 {
            let later = u128::from((slot.number * SLOT).saturating_sub(since));
            let less = share_of(early.others_lose, later.min(over), over);
            slot.progress = (slot.progress - less).min(progress);
        }
        early
    }
}

/// `amount * part / whole`, also if the product is too large. `part` is not more than `whole`.
fn share_of(amount: u128, part: u128, whole: u128) -> u128 {
    let shift = (amount.bit_width() + part.bit_width()).saturating_sub(u128::BITS);
    amount * (part >> shift) / (whole >> shift).max(1)
}

/// In nanoseconds.
pub(crate) const fn end_of(slot: u64) -> u64 {
    (slot + 1).saturating_mul(SLOT)
}

const _: () = assert!(PART.as_nanos() == 10 * SLOT as u128);

/// Until when nothing counts any more, in nanoseconds.
pub(crate) const fn forgotten(now: u64) -> u64 {
    now.saturating_sub(10 * SLOT)
}
