//! What each limit did.

use rusty_core_node::EventId;

use super::{Add, Measurement, Part, count::rounded};
use crate::{
    Limit,
    limits::{Place, Usage},
};

/// Says what a limit did in an interval of so many nanoseconds.
pub(super) fn close(at: Place, usage: &Usage, interval: u64, add: Add<'_>) {
    let of_limit = || Part::Limit(at.limit, at.peer);
    // What is 0 has no cause.
    let mut add = |what, part, value: u64, cause: Option<EventId>| {
        add(what, part, (value, cause.filter(|_| value > 0)));
    };
    let length = u128::from(interval);
    let percent = rounded(usage.busy_for(interval) * 100, length);
    match at.limit {
        Limit::Downlink => add(Measurement::DownlinkUse, Part::Whole, percent, usage.last),
        Limit::Uplink => add(Measurement::UplinkUse, Part::Whole, percent, usage.last),
        _ => add(Measurement::LimitUse, of_limit(), percent, usage.last),
    }
    let mean = rounded(usage.there_for, length);
    add(Measurement::QueueMean, of_limit(), mean, usage.last);
    add(Measurement::QueueMax, of_limit(), usage.most, usage.most_by);
    if usage.through > 0 {
        let packets = u128::from(usage.through);
        if at.limit == Limit::Downlink {
            let mean = rounded(usage.took, packets * TENTH_OF_MILLISECOND);
            add(
                Measurement::DownlinkDelay,
                Part::Whole,
                mean,
                usage.through_by,
            );
        }
        let mean = rounded(usage.waited, packets * MICROSECOND);
        add(Measurement::WaitMean, of_limit(), mean, usage.through_by);
        let longest = rounded(usage.longest.into(), MICROSECOND);
        add(Measurement::WaitMax, of_limit(), longest, usage.longest_by);
    }
    add(
        Measurement::LimitDrops,
        of_limit(),
        usage.dropped,
        usage.dropped_by,
    );
}

const MICROSECOND: u128 = 1_000;
const TENTH_OF_MILLISECOND: u128 = 100_000;
