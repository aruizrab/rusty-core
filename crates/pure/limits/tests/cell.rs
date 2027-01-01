//! Who waits how long in a cell.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{num::NonZeroU64, time::Duration};

use rusty_core_limits::{Arrival, Cell, Direction, Passed, Signal, Size};
use rusty_core_node::Time;
use rusty_core_types::collections::BTreeMap;

const BEST: Signal = Signal::best(Direction::Down);
const SIGNALING: u8 = 0;
const DATA: u8 = 90;

/// One megabit per second, so an octet takes 8 microseconds.
fn cell() -> Cell<u32, &'static str> {
    Cell::new(NonZeroU64::new(1_000_000).unwrap())
}

fn micros(number: u64) -> Time {
    Time::from_nanos(number * 1000)
}

/// Empties the cell. Who is through when, in microseconds.
fn rest(cell: &mut Cell<u32, &'static str>) -> Vec<(u64, &'static str)> {
    let mut passed = Vec::new();
    while let Some(time) = cell.next_time() {
        let Passed { item, .. } = cell.pop(time, |_| BEST).unwrap();
        passed.push((time.as_nanos().div_ceil(1000), item));
    }
    assert!(cell.is_empty());
    passed
}

#[test]
fn one_phone_sends_one_item_after_the_other() {
    let mut cell = cell();
    cell.push(micros(100), (1, DATA), 100, BEST, "first");
    cell.push(micros(100), (1, DATA), 50, BEST, "second");
    assert_eq!(cell.pop(micros(899), |_| BEST), None);
    assert_eq!(rest(&mut cell), [(900, "first"), (1300, "second")]);
}

#[test]
fn phones_take_turns() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "a");
    cell.push(micros(0), (1, DATA), 100, BEST, "b");
    cell.push(micros(0), (1, DATA), 100, BEST, "c");
    cell.push(micros(0), (2, DATA), 100, BEST, "d");
    cell.push(micros(0), (2, DATA), 100, BEST, "e");
    let expected = [
        (800, "a"),
        (1600, "d"),
        (2400, "b"),
        (3200, "e"),
        (4000, "c"),
    ];
    assert_eq!(rest(&mut cell), expected);
}

#[test]
fn who_sends_little_waits_for_one_turn_at_most() {
    let mut cell = cell();
    for phone in 0..50 {
        cell.push(micros(0), (phone, DATA), 100, BEST, "large");
        cell.push(micros(0), (phone, DATA), 100, BEST, "large");
    }
    // Two turns are over then, and the third goes on.
    while cell.pop(micros(1700), |_| BEST).is_some() {}
    cell.push(micros(1700), (50, DATA), 10, BEST, "small");
    // It does not help to send again and again. That counts together.
    let mut small = Vec::new();
    while let Some(time) = cell.next_time() {
        let Passed { item, .. } = cell.pop(time, |_| BEST).unwrap();
        if item == "small" && small.len() < 20 {
            cell.push(time, (50, DATA), 10, BEST, "small");
        }
        if item == "small" {
            small.push(time.as_nanos() / 1000);
        }
    }
    assert_eq!(small[0], 2480);
    let in_first_round = small.iter().filter(|&&time| time < 40_000).count();
    assert!((8..=11).contains(&in_first_round), "{small:?}");
}

#[test]
fn of_two_that_are_the_same_the_older_goes_first() {
    let mut cell = cell();
    cell.push(micros(0), (2, DATA), 100, BEST, "older");
    cell.push(micros(0), (1, DATA), 100, BEST, "younger");
    assert_eq!(rest(&mut cell), [(800, "older"), (1600, "younger")]);
}

#[test]
fn a_lower_level_goes_first_and_stops_the_others() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "data");
    cell.push(micros(400), (1, SIGNALING), 50, BEST, "signaling");
    // Each level has a queue of its own.
    let left = [DATA, SIGNALING].map(|level| cell.octets_of(micros(600), (1, level)));
    assert_eq!(left, [50, 25]);
    assert_eq!(rest(&mut cell), [(800, "signaling"), (1200, "data")]);
}

#[test]
fn what_needs_nothing_is_through_at_once() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "data");
    cell.push(micros(5), (2, SIGNALING), 0, BEST, "nothing");
    assert_eq!(rest(&mut cell), [(5, "nothing"), (800, "data")]);
}

#[test]
fn a_weak_signal_costs_its_own_phone_and_not_the_others() {
    let weak = Signal::new(0, Direction::Down);
    let mut cell = cell();
    let alone = [weak, BEST].map(|signal| cell.time_alone(1000, signal));
    assert_eq!(alone, [79_736, 8000].map(Duration::from_micros));
    for phone in [1, 2] {
        cell.push(micros(0), (phone, DATA), Size::burst(100_000, 10), weak, "");
    }
    let mut octets = [0, 0];
    while let Some(time) = cell.next_time().filter(|&time| time <= micros(1_000_000)) {
        let signal_of = |phone| if phone == 1 { weak } else { BEST };
        let passed = cell.pop(time, signal_of).unwrap();
        octets[usize::try_from(passed.phone).unwrap() - 1] += passed.octets;
    }
    // Both have half of the second, in which the good one could send 62,500 octets. The weak one needs 9.967 times
    // as much air.
    assert_eq!(octets, [6240, 62_500]);
}

#[test]
fn the_signal_counts_when_the_turn_begins() {
    let weak = Signal::new(0, Direction::Down);
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "first");
    cell.push(micros(0), (1, DATA), 100, BEST, "second");
    assert_eq!(cell.pop(micros(800), |_| weak).unwrap().item, "first");
    assert_eq!(rest(&mut cell), [(800 + 7974, "second")]);
}

#[test]
fn a_new_rate_counts_for_what_waits() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "first");
    cell.push(micros(0), (1, DATA), 100, BEST, "second");
    cell.set_rate(micros(400), NonZeroU64::new(500_000).unwrap());
    assert_eq!(rest(&mut cell), [(1200, "first"), (2800, "second")]);
}

#[test]
fn a_cell_that_stops_gives_everything_back() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), Size::burst(2000, 100), BEST, "burst");
    cell.push(micros(0), (2, DATA), 100, BEST, "other");
    cell.push(micros(0), (1, DATA), 100, BEST, "later");
    let now = cell.next_time().unwrap();
    assert_eq!(cell.pop(now, |_| BEST).unwrap().item, "burst");
    cell.push(now, (2, SIGNALING), 10, BEST, "signaling");
    let all = cell.remove_all(now);
    let all: Vec<_> = all.iter().map(|it| (it.item, it.before)).collect();
    assert_eq!(
        all,
        [
            ("burst", 1200),
            ("other", 0),
            ("later", 0),
            ("signaling", 0)
        ]
    );
    assert!(cell.is_empty());
    // It goes on as an empty one.
    cell.push(now, (1, DATA), 100, BEST, "new");
    assert_eq!(cell.octets_of(now, (1, DATA)), 100);
    assert_eq!(
        cell.next_time(),
        Some(now.after(Duration::from_micros(800)))
    );
}

#[test]
fn who_leaves_takes_everything_along() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "a");
    cell.push(micros(0), (2, DATA), 100, BEST, "other");
    cell.push(micros(0), (1, SIGNALING), 10, BEST, "b");
    cell.push(micros(0), (1, DATA), 100, BEST, "c");
    assert!(cell.has(1));
    // 80 for the signaling, and then half of 100 octets.
    assert_eq!(cell.pop(micros(80), |_| BEST).unwrap().item, "b");
    cell.push(micros(480), (1, SIGNALING), 10, BEST, "d");
    let left = cell.remove(micros(480), 1, |_| BEST);
    let left: Vec<_> = left.iter().map(|it| (it.before, it.item)).collect();
    // Half of the first is through, but only all of it counts.
    assert_eq!(left, [(0, "a"), (0, "c"), (0, "d")]);
    assert!(!cell.has(1));
    assert_eq!(cell.octets_of(micros(480), (1, DATA)), 0);
    assert_eq!(rest(&mut cell), [(1280, "other")]);
}

/// What comes out of a cell: when, how many octets after how many others, and what.
fn parts(cell: &mut Cell<u32, &'static str>) -> Vec<(u64, u64, u64, &'static str)> {
    let mut parts = Vec::new();
    while let Some(time) = cell.next_time() {
        let passed = cell.pop(time, |_| BEST).unwrap();
        let micros = time.as_nanos() / 1000;
        parts.push((micros, passed.octets, passed.before, passed.item));
    }
    parts
}

#[test]
fn a_large_burst_goes_through_in_parts() {
    let mut cell = cell();
    // At 8 us for an octet, 1250 of them take 10 ms. That is room for four packets.
    cell.push(micros(0), (1, DATA), Size::burst(2500, 300), BEST, "burst");
    let expected = [
        (9600, 1200, 0, "burst"),
        (19_200, 1200, 1200, "burst"),
        (20_000, 100, 2400, "burst"),
    ];
    assert_eq!(parts(&mut cell), expected);
    // One that takes no longer stays whole, and so does a single packet.
    cell.push(
        micros(20_000),
        (1, DATA),
        Size::burst(1250, 10),
        BEST,
        "small",
    );
    cell.push(micros(20_000), (1, DATA), 5000, BEST, "one");
    let expected = [(30_000, 1250, 0, "small"), (70_000, 5000, 0, "one")];
    assert_eq!(parts(&mut cell), expected);
}

#[test]
fn many_phones_have_shorter_turns() {
    let mut cell = cell();
    for phone in 0..40 {
        cell.push(micros(0), (phone, DATA), Size::burst(5000, 10), BEST, "");
    }
    // The first one was alone when its turn began. Then a turn is 2.5 ms, which is room for 31 packets.
    let parts = parts(&mut cell);
    let begin: Vec<_> = parts
        .iter()
        .map(|&(time, octets, ..)| (time, octets))
        .collect();
    assert_eq!(begin[..3], [(10_000, 1250), (12_480, 310), (14_960, 310)]);
    // Everybody had a turn after about 100 ms.
    let first = parts.iter().filter(|part| part.2 == 0);
    assert_eq!(first.map(|part| part.0).max(), Some(10_000 + 39 * 2480));
    assert_eq!(parts.last().map(|part| part.0), Some(40 * 40_000));
}

#[test]
fn the_parts_of_a_burst_go_before_what_came_later() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), Size::burst(2000, 1000), BEST, "burst");
    cell.push(micros(0), (1, DATA), 100, BEST, "later");
    cell.push(micros(0), (2, DATA), 100, BEST, "other");
    let expected = [
        (8000, 1000, 0, "burst"),
        (8800, 100, 0, "other"),
        (16_800, 1000, 1000, "burst"),
        (17_600, 100, 0, "later"),
    ];
    assert_eq!(parts(&mut cell), expected);
}

#[test]
fn each_part_has_the_signal_of_its_time() {
    let mut cell = cell();
    let weak = Signal::new(-1, Direction::Down);
    cell.push(micros(0), (1, DATA), Size::burst(2000, 100), BEST, "burst");
    assert_eq!(cell.octets_of(micros(4800), (1, DATA)), 1400);
    let first = cell.pop(micros(9600), |_| weak).unwrap();
    assert_eq!((first.octets, first.after), (1200, 800));
    // 1250 octets with the best signal are 105 now, so each packet goes alone.
    let time = cell.next_time().unwrap();
    assert_eq!(cell.octets_of(time, (1, DATA)), 700);
    let second = cell.pop(time, |_| BEST).unwrap();
    assert_eq!((second.octets, second.before), (100, 1200));
    let left = cell.remove(time.after(Duration::from_millis(1)), 1, |_| BEST);
    assert_eq!(left[0].before, 1300);
    assert!(cell.is_empty());
}

#[test]
fn octets_leave_as_if_all_sent_at_once() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "a");
    cell.push(micros(0), (2, DATA), 100, BEST, "b");
    // The second one has not had its turn yet, but would be half through.
    let left = [1, 2].map(|phone| cell.octets_of(micros(800), (phone, DATA)));
    assert_eq!(left, [50, 50]);
    assert_eq!(cell.pop(micros(800), |_| BEST).unwrap().item, "a");
    cell.push(micros(800), (2, DATA), 100, BEST, "c");
    // Now "a" has 25 left, and "c" waits for "b".
    let left = [1, 2].map(|phone| cell.octets_of(micros(1200), (phone, DATA)));
    assert_eq!(left, [25, 125]);
    assert_eq!(rest(&mut cell), [(1600, "b"), (2400, "c")]);
}

#[test]
fn octets_leave_little_by_little() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "first");
    cell.push(micros(0), (1, DATA), 30, BEST, "second");
    let left = [0, 1, 8, 400, 800].map(|at| cell.octets_of(micros(at), (1, DATA)));
    assert_eq!(left, [130, 130, 129, 80, 30]);
}

#[test]
fn octets_count_whole_and_only_once() {
    let mut cell = cell();
    let worst = Signal::new(-10, Direction::Down);
    cell.push(micros(0), (1, DATA), 1, worst, "first");
    // What it needs is rounded up, but it is still one octet.
    assert_eq!(cell.octets_of(micros(0), (1, DATA)), 1);
    cell.push(micros(0), (1, DATA), 20, BEST, "second");
    cell.push(micros(0), (1, DATA), 300, BEST, "third");
    let time = cell.next_time().unwrap();
    assert_eq!(cell.pop(time, |_| BEST).unwrap().item, "first");
    assert_eq!(cell.octets_of(time, (1, DATA)), 320);
}

#[test]
fn asking_late_does_not_change_the_times() {
    let mut cell = cell();
    cell.push(micros(0), (1, DATA), 100, BEST, "short");
    cell.push(micros(0), (2, DATA), 200, BEST, "long");
    // The long one has the cell for itself from 1600 on.
    assert_eq!(cell.pop(micros(2300), |_| BEST).unwrap().item, "short");
    assert_eq!(rest(&mut cell), [(2400, "long")]);
}

#[test]
fn it_says_since_when_something_waited() {
    let mut cell = cell();
    cell.push(micros(7), (1, DATA), 1, BEST, "first");
    let passed = cell.pop(micros(15), |_| BEST).unwrap();
    assert_eq!((passed.phone, passed.since), (1, micros(7)));
}

#[test]
fn the_largest_values_do_not_overflow() {
    let mut cell = Cell::new(NonZeroU64::MIN);
    let worst = Signal::new(i8::MIN, Direction::Down);
    for phone in 0..3 {
        cell.push(Time::ZERO, (phone, DATA), u64::MAX, worst, ());
        cell.push(Time::ZERO, (phone, DATA), u64::MAX, worst, ());
    }
    assert_eq!(cell.octets_of(Time::ZERO, (0, DATA)), u64::MAX);
    assert_eq!(cell.next_time(), Some(Time::MAX));
    cell.set_rate(Time::MAX, NonZeroU64::MAX);
    assert_eq!(cell.octets_of(Time::MAX, (0, DATA)), u64::MAX);
}

/// An ideal cell, in which all phones of a level send at once, each with the same time on air. It goes
/// through all phones for each item. Every phone always sends items of the same size.
#[derive(Default)]
struct Ideal {
    now: f64,
    /// For each level and phone, its items with what they still need.
    waiting: BTreeMap<u8, BTreeMap<u32, Vec<(f64, usize)>>>,
}

impl Ideal {
    /// Goes on until `end` and writes down when items are through.
    fn run(&mut self, end: f64, passed: &mut BTreeMap<usize, f64>) {
        while let Some(mut level) = self.waiting.first_entry() {
            let phones = level.get_mut();
            let sharing = f64::from(u32::try_from(phones.len()).unwrap());
            let firsts = phones.iter().map(|(&phone, items)| (items[0].0, phone));
            let (left, phone) = firsts
                .min_by(|one, other| one.0.total_cmp(&other.0))
                .unwrap();
            let until = (self.now + left * sharing).min(end);
            let carried = (until - self.now) / sharing;
            for items in phones.values_mut() {
                items[0].0 -= carried;
            }
            if self.now + left * sharing > end {
                break;
            }
            self.now = until;
            let items = phones.get_mut(&phone).unwrap();
            passed.insert(items.remove(0).1, until);
            if items.is_empty() {
                phones.remove(&phone);
            }
            if phones.is_empty() {
                level.remove();
            }
        }
        self.now = end;
    }
}

#[test]
fn it_is_close_to_an_ideal_cell() {
    for seed in 1..=100_u64 {
        let levels = if seed % 2 == 0 { 1 } else { 3 };
        let mut state = seed;
        let mut random = |below: u64| {
            // Numbers from a linear congruential generator are good enough here.
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) % below
        };
        // An octet takes 8 ns.
        let mut cell = Cell::new(NonZeroU64::new(1_000_000_000).unwrap());
        let mut ideal = Ideal::default();
        let [mut ours, mut best] = [BTreeMap::new(), BTreeMap::new()];
        let mut now = 0;
        let mut run = |cell: &mut Cell<u32, usize>, until: Time| {
            while let Some(time) = cell.next_time().filter(|&time| time <= until) {
                let nanos = u32::try_from(time.as_nanos()).unwrap();
                ours.insert(cell.pop(time, |_| BEST).unwrap().item, f64::from(nanos));
            }
        };
        for number in 0..400 {
            now += random(20_000);
            run(&mut cell, Time::from_nanos(now));
            ideal.run(f64::from(u32::try_from(now).unwrap()), &mut best);
            let phone = u32::try_from(random(8)).unwrap();
            let level = u8::try_from(random(levels)).unwrap();
            let octets = 40 + random(1960);
            cell.push(Time::from_nanos(now), (phone, level), octets, BEST, number);
            let phones = ideal.waiting.entry(level).or_default();
            let needs = f64::from(u32::try_from(octets * 8).unwrap());
            phones.entry(phone).or_default().push((needs, number));
        }
        run(&mut cell, Time::MAX);
        ideal.run(f64::MAX, &mut best);
        assert_eq!(ours.len(), 400);
        let late = ours.iter().map(|(item, time)| time - best[item]);
        let most = late.fold(f64::MIN, f64::max);
        // Nothing is late by more than the longest turn, which is 16 us. Others may still go first after that.
        assert!(levels > 1 || most < 16_000.0, "seed {seed}: {most}");
        let [ours, best] = [ours, best].map(|times| times.into_values().fold(0.0, f64::max));
        assert!((ours - best).abs() < 1.0, "{ours} and {best}");
    }
}

#[test]
fn a_saved_cell_goes_on_the_same() {
    let mut cell = Cell::new(NonZeroU64::new(1_000_000).unwrap());
    cell.push(micros(0), (1, DATA), 100, BEST, 1);
    cell.push(micros(3), (2, DATA), 100, BEST, 2);
    cell.push(micros(5), (2, SIGNALING), 7, BEST, 3);
    let saved = serde_json::to_string(&cell).unwrap();
    let restored: Cell<u32, i32> = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored, cell);
}

/// A gNB that restarts forgets what waited, but its cell was free before all the same.
#[test]
fn an_emptied_cell_remembers_what_was_free() {
    // Forty packets of 100 octets in ten milliseconds are a third of this cell.
    let rate = NonZeroU64::new(10_000_000).unwrap();
    let arrival = Arrival {
        size: Size::burst(4000, 100),
        over: Duration::from_millis(10),
    };
    // Also right after that, when all the free time was before.
    let kept = [(false, 2), (true, 2), (true, 500)].map(|(is_emptied, later)| {
        let mut cell = Cell::that_remembers(rate, DATA);
        cell.push(micros(0), (1, DATA), 100, BEST, "before");
        rest(&mut cell);
        if is_emptied {
            cell.push(micros(500_000), (1, DATA), 1000, BEST, "waits");
            assert_eq!(cell.remove_all(micros(500_000)).len(), 1);
        }
        let mut kept = 0;
        let to = (1, DATA);
        let now = micros(500_000 + later * 1000);
        cell.push_if_fits(now, to, arrival, BEST, Some(500), |room| {
            kept = room.min(4000);
            Some((kept, "burst"))
        });
        kept
    });
    assert_eq!(kept, [4000; 3]);
}
