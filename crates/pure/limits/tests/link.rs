//! Who waits how long at a link, and what finds room.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{num::NonZeroU64, time::Duration};

use rusty_core_limits::{Arrival, Link, Size};
use rusty_core_node::Time;
use rusty_core_types::collections::BTreeMap;

const MILLI: u64 = 1_000_000;

/// At one megabit per second, an octet takes 8 microseconds.
fn link() -> Link<&'static str> {
    Link::new(rate(1_000_000))
}

fn rate(rate: u64) -> NonZeroU64 {
    NonZeroU64::new(rate).unwrap()
}

fn micros(number: u64) -> Time {
    Time::from_nanos(number * 1000)
}

/// All of it comes now.
fn now(size: impl Into<Size>) -> Arrival {
    let size = size.into();
    let over = Duration::ZERO;
    Arrival { size, over }
}

/// Its packets came over this many milliseconds.
fn over(millis: u64, size: Size) -> Arrival {
    let over = Duration::from_millis(millis);
    Arrival { size, over }
}

/// What is through when, in microseconds: how many octets, and over how many microseconds.
fn rest(link: &mut Link<&'static str>) -> Vec<(u64, u64, u128, &'static str)> {
    let mut sent = Vec::new();
    while let Some(time) = link.next_time() {
        let it = link.pop(time).unwrap();
        let time = time.as_nanos().div_ceil(1000);
        sent.push((time, it.octets, it.over.as_micros(), it.item));
    }
    assert!(link.is_empty());
    sent
}

#[test]
fn one_goes_after_the_other() {
    let mut link = link();
    link.push(micros(100), now(100), 100, "first");
    link.push(micros(100), now(50), 50, "second");
    assert_eq!(link.pop(micros(899)), None);
    let expected = [(900, 100, 0, "first"), (1300, 50, 0, "second")];
    assert_eq!(rest(&mut link), expected);
}

#[test]
fn a_large_burst_goes_through_in_parts() {
    let mut link = link();
    let burst = Size::burst(3000, 100);
    link.push(micros(0), now(burst), 3000, "burst");
    link.push(micros(0), now(100), 100, "other");
    let expected = [
        // Ten milliseconds are enough for 12 packets of 0.8 ms.
        (9600, 1200, 9600, "burst"),
        (19_200, 1200, 9600, "burst"),
        (24_000, 600, 4800, "burst"),
        (24_800, 100, 0, "other"),
    ];
    assert_eq!(rest(&mut link), expected);
}

#[test]
fn a_part_uses_what_was_free_while_its_packets_came() {
    let mut link = link();
    // It took a slower link 8 ms, and takes this one 4 ms.
    let burst = Size::burst(500, 100);
    link.push(micros(10_000), over(8, burst), 500, "burst");
    assert_eq!(rest(&mut link), [(10_000, 500, 8000, "burst")]);

    // The same moments are not there for another, but half of them are left.
    link.push(micros(10_000), over(8, burst), 500, "second");
    link.push(micros(10_000), over(8, burst), 500, "third");
    let sent = rest(&mut link);
    assert_eq!((sent[0].0, sent[0].3), (10_000, "second"));
    assert_eq!((sent[1].0, sent[1].3), (14_000, "third"));
}

#[test]
fn what_comes_now_uses_nothing_from_before() {
    let mut link = link();
    link.push(micros(10_000), now(Size::burst(500, 100)), 500, "burst");
    assert_eq!(rest(&mut link), [(14_000, 500, 4000, "burst")]);
}

#[test]
fn only_what_waits_needs_room() {
    let mut link = link();
    assert_eq!(link.room(micros(0), now(100), 300), 300);
    link.push(micros(0), now(250), 250, "first");
    assert_eq!(link.room(micros(0), now(100), 300), 50);
    // An octet is sent.
    assert_eq!(link.room(micros(8), now(100), 300), 51);
    // What is too much does not give room.
    assert_eq!(link.room(micros(8), now(100), 100), 0);

    let burst = Size::burst(500, 100);
    assert_eq!(rest(&mut link).len(), 1);
    assert_eq!(link.room(micros(20_000), over(8, burst), 0), 500);
    assert_eq!(link.room(micros(20_000), now(burst), 0), 0);
}

#[test]
fn a_new_rate_counts_for_what_waits() {
    let mut link = link();
    link.push(micros(0), now(100), 100, "first");
    link.push(micros(0), now(100), 100, "second");
    link.set_rate(micros(400), rate(2_000_000));
    let expected = [(600, 100, 0, "first"), (1000, 100, 0, "second")];
    assert_eq!(rest(&mut link), expected);
}

#[test]
fn a_lost_link_gives_back_what_is_not_through() {
    let mut link = link();
    link.push(micros(0), now(Size::burst(3000, 100)), 3000, "burst");
    link.push(micros(0), now(100), 100, "other");
    assert!(link.pop(micros(9600)).is_some());
    let left: Vec<_> = link.remove_all(micros(10_000)).collect();
    assert_eq!(left, [(1200, "burst"), (0, "other")]);
    assert!(link.is_empty());
    // It is free at once.
    link.push(micros(10_000), now(100), 100, "next");
    assert_eq!(rest(&mut link), [(10_800, 100, 0, "next")]);
}

#[test]
fn asking_late_does_not_change_the_times() {
    let mut link = link();
    link.push(micros(0), now(100), 100, "first");
    link.push(micros(0), now(100), 100, "second");
    assert_eq!(link.pop(micros(5000)).unwrap().item, "first");
    assert_eq!(link.next_time(), Some(micros(1600)));
}

#[test]
fn the_largest_values_do_not_overflow() {
    let mut link: Link<u8> = Link::new(NonZeroU64::MAX);
    let size = Size::burst(u64::MAX, u64::MAX / 3);
    let last = Time::from_nanos(u64::MAX - 1);
    assert_eq!(link.room(last, over(1000, size), u64::MAX), u64::MAX);
    link.push(last, over(1000, size), u64::MAX, 1);
    while let Some(time) = link.next_time() {
        link.pop(time).unwrap();
    }
    let mut slow: Link<u8> = Link::new(NonZeroU64::MIN);
    slow.push(micros(0), over(1000, size), u64::MAX, 1);
    assert_eq!(slow.next_time(), Some(Time::from_nanos(u64::MAX)));
}

#[test]
fn a_saved_link_goes_on_the_same() {
    let mut link = Link::new(rate(1_000_000));
    link.push(micros(500), now(100), 100, String::from("first"));
    let burst = over(8, Size::burst(5000, 100));
    link.push(micros(9000), burst, 5000, String::from("burst"));
    let saved = serde_json::to_string(&link).unwrap();
    assert_eq!(serde_json::from_str::<Link<String>>(&saved).unwrap(), link);
}

/// Bursts leave slow links of their own, and share a fast one. How many of their packets get lost there.
fn lost(sources: &[(u64, Vec<(u64, u64)>)], shared: u64, queue: u64, as_packets: bool) -> u64 {
    const EACH: u64 = 1358;
    let mut arrivals: BTreeMap<(u64, usize, u64), (Size, Duration)> = BTreeMap::new();
    for (source, (own, bursts)) in sources.iter().enumerate() {
        let mut link = Link::new(rate(*own));
        let mut take = |link: &mut Link<()>, until: Option<Time>| {
            while let Some(time) = link.next_time()
                && until.is_none_or(|until| time <= until)
            {
                let sent = link.pop(time).unwrap();
                let key = (time.as_nanos(), source, arrivals.len() as u64);
                arrivals.insert(key, (Size::burst(sent.octets, EACH), sent.over));
            }
        };
        for &(start, packets) in bursts {
            let start = Time::from_nanos(start);
            take(&mut link, Some(start));
            let (count, size) = if as_packets {
                (packets, EACH)
            } else {
                (1, packets * EACH)
            };
            for _ in 0..count {
                link.push(start, now(Size::burst(size, EACH)), size, ());
            }
        }
        take(&mut link, None);
    }
    let mut link = Link::new(rate(shared));
    let mut lost = 0;
    for ((time, ..), (size, over)) in arrivals {
        let time = Time::from_nanos(time);
        while link.next_time().is_some_and(|next| next <= time) {
            link.pop(time).unwrap();
        }
        let arrival = Arrival { size, over };
        let all = size.octets();
        let kept = (link.room(time, arrival, queue).min(all)) / EACH * EACH;
        lost += (all - kept) / EACH;
        if kept > 0 {
            link.push(time, arrival, kept, ());
        }
    }
    lost
}

/// This is what the parts are for (ADR 22).
#[test]
fn bursts_lose_about_as_many_packets_as_real_ones() {
    let mut state = 1_u64;
    let mut random = move |below: u64| {
        // xorshift64
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % below
    };
    let mut compared = 0;
    for _ in 0..60 {
        let count = 4 + random(30);
        let mut sent = 0;
        let sources: Vec<_> = (0..count)
            .map(|_| {
                let mut bursts: Vec<_> = (0..5)
                    .map(|_| (random(1000 * MILLI), 5 + random(200)))
                    .collect();
                bursts.sort_unstable();
                sent += bursts.iter().map(|(_, packets)| packets).sum::<u64>();
                (4_000_000 + random(60_000_000), bursts)
            })
            .collect();
        // Between half of what comes in a second and twice as much.
        let shared = sent * 1358 * 8 * 100 / (50 + random(150));
        let queue = shared / 8 / 1000 * (20 + random(100));
        let [real, parts] = [true, false].map(|real| lost(&sources, shared, queue, real));
        // Of all packets, in thousandths.
        let difference = real.abs_diff(parts) * 1000 / sent;
        assert!(difference <= 15, "{real} and {parts} of {sent}");
        compared += u32::from(real > 0);
    }
    assert!(compared > 20, "{compared}");
}

/// A link that does a thousand packets per second, and at most one megabit.
fn thousand() -> Link<&'static str> {
    let mut link = link();
    link.set_speed(micros(0), Some(rate(1_000_000)), Some(rate(1000)));
    link
}

#[test]
fn a_packet_takes_as_long_as_the_slower_of_two_limits_says() {
    let mut link = thousand();
    assert_eq!(link.time_alone(20), Duration::from_millis(1));
    assert_eq!(link.time_alone(250), Duration::from_millis(2));
    link.push(micros(0), now(20), 20, "small");
    link.push(micros(0), now(250), 250, "large");
    // The last packet is smaller, but takes as long as any other.
    link.push(micros(0), now(Size::burst(1210, 100)), 1210, "burst");
    let expected = [
        (1000, 20, 0, "small"),
        (3000, 250, 0, "large"),
        (13_000, 1000, 10_000, "burst"),
        (16_000, 210, 3000, "burst"),
    ];
    assert_eq!(rest(&mut link), expected);

    // Without a rate, the size does not matter.
    let mut link = Link::new(rate(1));
    link.set_speed(micros(0), None, Some(rate(1000)));
    link.push(micros(0), now(65_535), 65_535, "large");
    link.push(micros(0), now(1), 1, "small");
    assert_eq!(
        rest(&mut link),
        [(1000, 65_535, 0, "large"), (2000, 1, 0, "small")]
    );
}

#[test]
fn a_queue_counts_octets_also_if_packets_are_the_limit() {
    let mut link = thousand();
    link.push(micros(0), now(Size::burst(1000, 20)), 1000, "burst");
    assert_eq!(link.room(micros(0), now(100), 3000), 2000);
    // Ten packets are through, and half of the next one.
    assert_eq!(link.pop(micros(10_000)).unwrap().octets, 200);
    assert_eq!(link.room(micros(10_500), now(100), 3000), 2210);
    link.push(micros(10_500), now(250), 250, "large");
    assert_eq!(link.room(micros(10_500), now(100), 3000), 1960);
    let _all = rest(&mut link);
    assert_eq!(link.room(micros(60_000), now(100), 3000), 3000);
}

#[test]
fn a_new_number_of_packets_counts_for_what_waits() {
    let mut link = link();
    link.push(micros(0), now(125), 125, "one");
    link.push(micros(0), now(125), 125, "two");
    // Half of the first is through. Now each packet takes 4 ms instead of 1 ms.
    link.set_speed(micros(500), Some(rate(1_000_000)), Some(rate(250)));
    assert_eq!(link.room(micros(500), now(100), 1000), 1000 - 187);
    // Half of the time that is left goes by, and then only the size counts again.
    link.set_speed(micros(1500), Some(rate(1_000_000)), None);
    assert_eq!(
        rest(&mut link),
        [(1750, 125, 0, "one"), (2750, 125, 0, "two")]
    );
}

/// Whatever the sizes, a burst goes on as if its packets were alone, and nothing overflows.
#[test]
fn the_largest_numbers_of_packets_do_not_overflow() {
    for (rated, packets) in [(1, 1), (4_000_000_000_000, 1), (1, 1_000_000_000_000)] {
        let mut link = Link::new(rate(1));
        link.set_speed(micros(0), Some(rate(rated)), Some(rate(packets)));
        let burst = Size::burst(1_000_000_000, 1000);
        let room = link.room(micros(0), now(burst), u64::from(u32::MAX));
        assert_eq!(room, u64::from(u32::MAX));
        link.push(micros(0), now(burst), 1_000_000_000, "burst");
        let left = link.room(micros(0), now(burst), 2_000_000_000);
        assert!((999_999_999..=1_000_000_000).contains(&left), "{left}");
        link.set_speed(micros(1), None, Some(rate(7)));
        link.set_speed(micros(2), Some(rate(1_000_000_000_000_000)), None);
        let through = rest(&mut link).iter().map(|sent| sent.1).sum::<u64>();
        assert_eq!(through, 1_000_000_000);
    }
}
