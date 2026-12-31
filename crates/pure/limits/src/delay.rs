//! How long things take on their way if that varies.

use core::time::Duration;

use rusty_core_node::Time;
use rusty_core_types::{Random, mix, normal};

/// How many standard deviations of the delay pass from one point to the next. With fewer, it would often have to fall
/// faster than time passes, which no queue can do. With more, it would change more slowly than it has to.
const DEVIATIONS: u64 = 10;

/// How long something takes that goes on its way now. `seed` is that of the way.
///
/// The delay of a way moves up and down, as the queues of a real network fill and empty. If each message drew
/// a time by itself, those on a busy way would all wait for the slowest of them, because nothing overtakes there. At
/// each moment, the delay has the distribution `delay`: between points with normally distributed numbers, their weighted
/// sum has the same distribution if the squares of the weights add up to 1.
///
/// It needs no memory, because the time alone says between which points it is.
#[must_use]
pub fn delay_at(delay: Random, seed: u64, now: Time) -> Duration {
    if let Random::Fixed(nanos) = delay {
        return Duration::from_nanos(nanos);
    }
    let every = delay.deviation().saturating_mul(DEVIATIONS).max(1);
    let point = now.as_nanos() / every;
    let [before, after] =
        [point, point.wrapping_add(1)].map(|point| normal(mix(seed.wrapping_add(point))));
    let way = share(now.as_nanos() % every, every);
    let left = 1.0 - way;
    let sum = (left * before + way * after) / libm::sqrt(left * left + way * way);
    Duration::from_nanos(delay.of_normal(sum))
}

#[expect(
    clippy::cast_precision_loss,
    reason = "16 digits are enough for something random"
)]
const fn share(of: u64, all: u64) -> f64 {
    of as f64 / all as f64
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;

    const MILLI: u64 = 1_000_000;

    /// How long messages take in milliseconds that are sent so often on one way, where none overtakes another. The
    /// shortest first.
    fn taken(delay: Random, every: u64) -> Vec<f64> {
        let mut last = 0;
        let mut all: Vec<_> = (0..200_000)
            .map(|number| {
                let sent = number * every;
                let delay = delay_at(delay, mix(7), Time::from_nanos(sent));
                last = last.max(Time::from_nanos(sent).after(delay).as_nanos());
                share(last - sent, MILLI)
            })
            .collect();
        all.sort_by(f64::total_cmp);
        all
    }

    /// Also on a busy way, where the next message is sent long before the last one has arrived.
    #[test]
    fn delays_are_distributed_as_written() {
        let range = Random::Uniform {
            from: 4 * MILLI,
            to: 9 * MILLI,
        };
        let exponential = Random::Exponential {
            average: 10 * MILLI,
            at_most: None,
        };
        let tail = Random::LogNormal {
            median: 8 * MILLI,
            average: 10 * MILLI,
            at_most: Some(50 * MILLI),
        };
        // The average, and what 5%, 50%, 95% and all are below. From the inverse of each distribution.
        for (delay, expected) in [
            (range, [6.5, 4.25, 6.5, 8.75, 9.0]),
            (exponential, [10.0, 0.51, 6.93, 29.96, 200.0]),
            (tail, [10.0, 2.67, 8.0, 24.0, 50.0]),
        ] {
            for every in [MILLI / 2, 20 * MILLI] {
                let all = taken(delay, every);
                let of = |percent: usize| all[(all.len() * percent / 100).min(all.len() - 1)];
                let average = all.iter().sum::<f64>() / share(all.len() as u64, 1);
                for (found, expected) in [average, of(5), of(50), of(95)].into_iter().zip(expected)
                {
                    assert!(
                        (found / expected - 1.0).abs() < 0.08,
                        "{delay:?}: {found} {expected}"
                    );
                }
                assert!(of(100) <= expected[4], "{delay:?}: {}", of(100));
            }
        }
    }

    #[test]
    fn each_way_has_its_own_delay() {
        let delay = Random::Uniform {
            from: 0,
            to: 100 * MILLI,
        };
        let of =
            |seed, seconds: u64| delay_at(delay, seed, Time::from_nanos(seconds * 1000 * MILLI));
        assert_eq!(of(1, 5), of(1, 5));
        assert_ne!(of(1, 5), of(2, 5));
        assert_ne!(of(1, 5), of(1, 6));
    }

    /// Those that no file has, but shares of short delays.
    #[test]
    fn extremes_do_no_harm() {
        let largest = Time::from_nanos(u64::MAX);
        for most in [0, 1, u64::MAX] {
            for delay in [
                Random::Fixed(most),
                Random::Uniform { from: 0, to: most },
                Random::Exponential {
                    average: most,
                    at_most: Some(most),
                },
                Random::LogNormal {
                    median: 0,
                    average: most,
                    at_most: Some(most),
                },
            ] {
                for time in [Time::ZERO, Time::from_nanos(1), largest] {
                    let taken = delay_at(delay, 1, time);
                    assert!(taken <= Duration::from_nanos(most), "{delay:?}: {taken:?}");
                }
            }
        }
    }
}
