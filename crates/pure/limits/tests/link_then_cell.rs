//! Bursts that come to a cell through a link, against their real packets (ADR 22).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{num::NonZeroU64, time::Duration};

use rusty_core_limits::{Arrival, Cell, Direction, Link, Signal, Size};
use rusty_core_node::Time;

const EACH: u64 = 1358;
const BEST: Signal = Signal::best(Direction::Down);
const DATA: u8 = 1;
const MBIT: u64 = 1_000_000;

struct Network {
    link: u64,
    cell: u64,
    /// The queue of each phone, in octets.
    queue: u64,
    /// When, to which phone, and how many packets.
    bursts: Vec<(u64, u32, u64)>,
}

/// How many packets find no room in the cell, and when the last one is through.
fn run(network: &Network, as_packets: bool) -> (u64, Time) {
    let bits = |rate| NonZeroU64::new(rate).unwrap();
    let mut link = Link::new(bits(network.link));
    let mut cell = Cell::that_remembers(bits(network.cell), DATA);
    let mut bursts = network.bursts.iter().peekable();
    let (mut lost, mut end) = (0, Time::ZERO);
    loop {
        let start = bursts.peek().map(|burst| Time::from_nanos(burst.0));
        let times = [cell.next_time(), link.next_time(), start];
        let Some(now) = times.into_iter().flatten().min() else {
            return (lost, end);
        };
        if times[0] == Some(now) {
            cell.pop(now, |_| BEST).unwrap();
            end = now;
        } else if times[1] == Some(now) {
            let sent = link.pop(now).unwrap();
            let arrival = Arrival {
                size: Size::burst(sent.octets, EACH),
                over: sent.over,
            };
            let queue = Some(network.queue);
            cell.push_if_fits(now, (sent.item, DATA), arrival, BEST, queue, |room| {
                let kept = room.min(sent.octets) / EACH * EACH;
                lost += (sent.octets - kept) / EACH;
                (kept > 0).then_some((kept, ()))
            });
        } else if let Some(&(_, phone, packets)) = bursts.next() {
            let (count, octets) = if as_packets {
                (packets, EACH)
            } else {
                (1, packets * EACH)
            };
            for _ in 0..count {
                let size = Size::burst(octets, EACH);
                let over = Duration::ZERO;
                link.push(now, Arrival { size, over }, octets, phone);
            }
        }
    }
}

/// A phone that is alone in an empty network loses what its real packets lose, whatever is faster.
#[test]
fn a_burst_alone_loses_the_same_as_its_packets() {
    let mut compared = 0;
    for (cell, link) in [
        (100, 200),
        (100, 1000),
        (800, 1000),
        (800, 1600),
        (100, 80),
        (20, 10_000),
    ] {
        for queue in [50_000, 200_000, 2_000_000] {
            for packets in [20, 150, 250, 300, 1200, 3000] {
                let network = Network {
                    link: link * MBIT,
                    cell: cell * MBIT,
                    queue,
                    bursts: vec![(0, 1, packets)],
                };
                let [(real, real_end), (parts, end)] = [true, false].map(|it| run(&network, it));
                assert!(
                    real.abs_diff(parts) <= 2 && (real > 0 || parts == 0),
                    "{real} and {parts} of {packets}, cell {cell}, link {link}, queue {queue}"
                );
                let late = end.as_nanos().abs_diff(real_end.as_nanos());
                assert!(late < 11_000_000, "{late} ns");
                compared += u32::from(real > 0);
            }
        }
    }
    assert!(compared > 20, "{compared}");
}

#[test]
fn phones_that_share_a_cell_lose_about_the_same_as_their_packets() {
    let mut state = 7_u64;
    let mut random = move |below: u64| {
        // xorshift64
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % below
    };
    let mut compared = 0;
    let mut worst = 0;
    for _ in 0..150 {
        let phones = 1 + random(12);
        let within = 1 + random(300_000_000);
        let count = phones * (1 + random(3));
        let mut bursts: Vec<_> = (0..count)
            .map(|index| {
                let phone = u32::try_from(index % phones).unwrap();
                (random(within), phone, 5 + random(300))
            })
            .collect();
        bursts.sort_unstable();
        let sent: u64 = bursts.iter().map(|burst| burst.2).sum();
        let cell = (20 + random(200)) * MBIT;
        let network = Network {
            link: cell * (50 + random(500)) / 100,
            cell,
            queue: 20_000 + random(400_000),
            bursts,
        };
        let [(real, _), (parts, _)] = [true, false].map(|it| run(&network, it));
        let difference = real.abs_diff(parts) * 1000 / sent;
        worst = worst.max(difference);
        assert!(difference <= 30, "{real} and {parts} of {sent}");
        compared += u32::from(real > 0);
    }
    assert!(compared > 40, "{compared}, {worst}");
}
