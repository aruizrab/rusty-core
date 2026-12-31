//! What each limit did.

use super::{Add, Measurement, Part, count::rounded};
use crate::{
    Limit,
    limits::{Place, Usage},
};

/// Says what a limit did in an interval of so many nanoseconds.
pub(super) fn close(at: Place, usage: &Usage, interval: u64, add: Add<'_>) {
    let of_limit = || Part::Limit(at.limit, at.peer);
    // What is 0 has no cause.
    let mut add = |what, part, value: u64| {
        add(what, part, (value, usage.last.filter(|_| value > 0)));
    };
    let length = u128::from(interval);
    let percent = rounded(usage.busy_for(interval) * 100, length);
    match at.limit {
        Limit::Downlink => add(Measurement::DownlinkUse, Part::Whole, percent),
        Limit::Uplink => add(Measurement::UplinkUse, Part::Whole, percent),
        _ => add(Measurement::LimitUse, of_limit(), percent),
    }
    let mean = rounded(usage.there_for, length);
    add(Measurement::QueueMean, of_limit(), mean);
    add(Measurement::QueueMax, of_limit(), usage.most);
    if usage.through > 0 {
        let packets = u128::from(usage.through);
        if at.limit == Limit::Downlink {
            let mean = rounded(usage.took, packets * TENTH_OF_MILLISECOND);
            add(Measurement::DownlinkDelay, Part::Whole, mean);
        }
        let mean = rounded(usage.waited, packets * MICROSECOND);
        add(Measurement::WaitMean, of_limit(), mean);
        let longest = rounded(usage.longest.into(), MICROSECOND);
        add(Measurement::WaitMax, of_limit(), longest);
    }
    add(Measurement::LimitDrops, of_limit(), usage.dropped);
}

const MICROSECOND: u128 = 1_000;
const TENTH_OF_MILLISECOND: u128 = 100_000;
