//! Bursts in parts against their real packets, in small networks of cells and links (ADR 22).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{num::NonZeroU64, thread, time::Duration};

use rusty_core_limits::{Arrival, Cell, Direction, Link, PART, Signal, Size};
use rusty_core_node::Time;

const MBIT: u64 = 1_000_000;
const GBIT: u64 = 1000 * MBIT;
const MILLI: u64 = 1_000_000;
/// More than anybody sends.
const ENDLESS: u64 = 1_000_000_000;
/// The octets of a large packet and of a small one, and the headers around each on N3.
const LARGE: u64 = 1358;
const SMALL: u64 = 100;
const HEADER: u64 = 36;
const DATA: u8 = 1;
const BEST: Signal = Signal::best(Direction::Down);

/// So many packets of a phone, which is in this cell.
#[derive(Clone, Copy, Debug)]
struct Packets {
    /// Which phones are compared.
    group: usize,
    cell: usize,
    phone: u32,
    count: u64,
    each: u64,
    sent: Time,
}

enum Limit {
    Cell(Cell<u32, Packets>),
    Link(Link<Packets>),
}

/// A limit, and where that leads what is through.
struct Hop {
    limit: Limit,
    header: u64,
    queue: u64,
    next: Next,
}

#[derive(Clone, Copy)]
enum Next {
    Nothing,
    Hop(usize),
    /// The hop with the number of the cell behind this one.
    CellFrom(usize),
}

fn bits(rate: u64) -> NonZeroU64 {
    NonZeroU64::new(rate).unwrap()
}

fn cell(rate: u64, queue: u64, next: Next) -> Hop {
    Hop {
        limit: Limit::Cell(Cell::that_remembers(bits(rate), DATA)),
        header: 0,
        queue,
        next,
    }
}

fn link(rate: u64, header: u64, queue: u64, next: Next) -> Hop {
    Hop {
        limit: Limit::Link(Link::new(bits(rate))),
        header,
        queue,
        next,
    }
}

impl Hop {
    fn next_time(&self) -> Option<Time> {
        match &self.limit {
            Limit::Cell(cell) => cell.next_time(),
            Limit::Link(link) => link.next_time(),
        }
    }

    /// The answer is how many packets find no room.
    fn push(&mut self, now: Time, packets: Packets, over: Duration) -> u64 {
        let each = packets.each + self.header;
        let all = packets.count * each;
        let size = Size::burst(all, each);
        let arrival = Arrival { size, over };
        let mut kept = 0;
        let mut fit = |room: u64| {
            kept = room.min(all) / each;
            (kept > 0).then_some(kept * each)
        };
        match &mut self.limit {
            Limit::Cell(cell) => {
                let to = (packets.phone, DATA);
                cell.push_if_fits(now, to, arrival, BEST, Some(self.queue), |room| {
                    Some((fit(room)?, packets))
                });
            }
            Limit::Link(link) => {
                if let Some(octets) = fit(link.room(now, arrival, self.queue)) {
                    link.push(now, arrival, octets, packets);
                }
            }
        }
        packets.count - kept
    }

    /// What is through now, and over what time.
    fn pop(&mut self, now: Time) -> (Packets, Duration) {
        let (octets, over, packets) = match &mut self.limit {
            Limit::Cell(cell) => {
                let passed = cell.pop(now, |_| BEST).unwrap();
                (passed.octets, passed.over, passed.item)
            }
            Limit::Link(link) => {
                let sent = link.pop(now).unwrap();
                (sent.octets, sent.over, sent.item)
            }
        };
        let count = octets / (packets.each + self.header);
        (Packets { count, ..packets }, over)
    }
}

/// What happened to the packets of a group.
#[derive(Clone, Copy, Debug, Default)]
struct Outcome {
    sent: u64,
    lost: u64,
    /// The longest time that one was under way.
    longest: Duration,
}

impl Outcome {
    fn lost_percent(self) -> f64 {
        percent(self.lost, self.sent)
    }
}

#[expect(clippy::cast_precision_loss, reason = "the numbers are small")]
fn percent(part: u64, all: u64) -> f64 {
    part as f64 * 100.0 / all.max(1) as f64
}

/// Sends all of this through the network. `starts` says at which hop each begins.
fn run<const N: usize>(
    mut hops: Vec<Hop>,
    mut starts: Vec<(usize, Packets)>,
    as_packets: bool,
) -> [Outcome; N] {
    starts.sort_by_key(|(_, packets)| packets.sent);
    let mut starts = starts.into_iter().peekable();
    let mut outcomes = [Outcome::default(); N];
    let mut times: Vec<_> = hops.iter().map(Hop::next_time).collect();
    loop {
        let first = times.iter().enumerate();
        let first = first.filter_map(|(at, time)| Some(((*time)?, at))).min();
        let start = starts.peek().map(|(_, packets)| packets.sent);
        let arrived = match (first, start) {
            (Some((now, at)), start) if start.is_none_or(|start| now <= start) => {
                let (packets, over) = hops[at].pop(now);
                times[at] = hops[at].next_time();
                let to = match hops[at].next {
                    Next::Nothing => {
                        let longest = &mut outcomes[packets.group].longest;
                        *longest = (*longest).max(now.since(packets.sent));
                        continue;
                    }
                    Next::Hop(to) => to,
                    Next::CellFrom(first) => first + packets.cell,
                };
                vec![(now, to, packets, over)]
            }
            (_, Some(now)) => {
                let (to, packets) = starts.next().unwrap();
                outcomes[packets.group].sent += packets.count;
                let (messages, count) = if as_packets {
                    (packets.count, 1)
                } else {
                    (1, packets.count)
                };
                let one = (now, to, Packets { count, ..packets }, Duration::ZERO);
                vec![one; usize::try_from(messages).unwrap()]
            }
            (_, None) => return outcomes,
        };
        for (now, to, packets, over) in arrived {
            outcomes[packets.group].lost += hops[to].push(now, packets, over);
            times[to] = hops[to].next_time();
        }
    }
}

/// xorshift64
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end.max(1)
    }
}

/// One of the networks that the model of ADR 22 compared.
#[derive(Clone, Copy, Debug)]
struct Case {
    is_up: bool,
    /// How much faster the limit before is than the next one, in percent.
    ratio: u64,
    /// The queue of the next one, in percent of a burst.
    queue: u64,
    cells: u32,
    phones: u32,
    /// Within how many nanoseconds the bursts start.
    within: u64,
}

const CELL: u64 = 80 * MBIT;
const BURSTS: usize = 0;
const IN_CELLS: usize = 1;
const ELSEWHERE: usize = 2;

impl Case {
    fn all() -> Vec<Self> {
        let mut all = Vec::new();
        for is_up in [true, false] {
            for ratio in [50, 90, 100, 125, 200, 1000] {
                for queue in [10, 50, 100, 300] {
                    for (cells, phones) in [(1, 1), (1, 5), (1, 40), (20, 1), (20, 5)] {
                        for within in [0, MILLI, 50 * MILLI] {
                            all.push(Self {
                                is_up,
                                ratio,
                                queue,
                                cells,
                                phones,
                                within,
                            });
                        }
                    }
                }
            }
        }
        all
    }

    /// How many packets are in each burst.
    fn burst(self) -> u64 {
        match self.cells * self.phones {
            1 => 300,
            2..100 => 100,
            _ => 60,
        }
    }

    /// Up, everything goes from the cells through an N3 of each to the UPF. Down, it goes the other way.
    fn hops(self) -> Vec<Hop> {
        let count = usize::try_from(self.cells).unwrap();
        let cells = u64::from(self.cells);
        let queue = (self.queue * self.burst() * (LARGE + HEADER) / 100).max(5000);
        let (fast, wide) = (100 * GBIT, ENDLESS);
        let mut hops = Vec::new();
        if self.is_up {
            let slow = CELL * 100 / self.ratio;
            let (n3, upf) = if self.cells == 1 {
                ((slow, queue), (fast, wide))
            } else {
                let shared = if self.queue >= 50 {
                    queue * cells
                } else {
                    queue
                };
                ((fast, wide), (cells * slow, shared))
            };
            hops.extend((0..count).map(|it| cell(CELL, wide, Next::Hop(count + it))));
            hops.extend((0..count).map(|_| link(n3.0, HEADER, n3.1, Next::Hop(2 * count))));
            hops.push(link(upf.0, 0, upf.1, Next::Nothing));
        } else {
            hops.push(link(fast, 0, wide, Next::CellFrom(1)));
            let n3 = CELL * self.ratio / 100;
            hops.extend((0..count).map(|it| link(n3, HEADER, wide, Next::Hop(1 + count + it))));
            hops.extend((0..count).map(|_| cell(CELL, queue, Next::Nothing)));
        }
        hops
    }

    /// A burst of each phone, and 100 small packets per second for each cell.
    fn starts(self, random: &mut Random) -> Vec<(usize, Packets)> {
        const UNTIL: u64 = 500 * MILLI;
        let mut starts = Vec::new();
        for cell in 0..self.cells {
            let place = usize::try_from(cell).unwrap();
            let first = if self.is_up { place } else { 0 };
            for phone in 0..self.phones {
                let packets = Packets {
                    group: BURSTS,
                    cell: place,
                    phone,
                    count: self.burst(),
                    each: LARGE,
                    sent: Time::from_nanos(random.below(self.within)),
                };
                starts.push((first, packets));
            }
            for number in 0..50 {
                let others = 1000 + number % 5;
                let small = Packets {
                    group: IN_CELLS,
                    cell: place,
                    // Down, half of them are for the phones with bursts.
                    phone: if self.is_up || number % 2 == 0 {
                        others
                    } else {
                        0
                    },
                    count: 1,
                    each: SMALL,
                    sent: Time::from_nanos(random.below(UNTIL)),
                };
                starts.push((first, small));
                if self.is_up {
                    let small = Packets {
                        group: ELSEWHERE,
                        sent: Time::from_nanos(random.below(UNTIL)),
                        ..small
                    };
                    starts.push((2 * usize::try_from(self.cells).unwrap(), small));
                }
            }
        }
        starts
    }

    /// With real packets, and in parts.
    fn compare(self, seed: u64) -> [[Outcome; 3]; 2] {
        let starts = self.starts(&mut Random(seed));
        [true, false].map(|as_packets| run(self.hops(), starts.clone(), as_packets))
    }
}

#[test]
fn bursts_do_what_their_packets_do_in_every_combination() {
    let cases: Vec<_> = Case::all().into_iter().zip(1_u64..).collect();
    assert_eq!(cases.len(), 720);
    let workers = thread::available_parallelism().map_or(1, usize::from);
    let results: Vec<_> = thread::scope(|scope| {
        let parts = (0..workers).map(|worker| {
            let own = cases.iter().skip(worker).step_by(workers);
            scope.spawn(move || {
                let own = own.map(|&(case, seed)| (case, case.compare(seed)));
                own.collect::<Vec<_>>()
            })
        });
        let parts: Vec<_> = parts.collect();
        parts
            .into_iter()
            .flat_map(|part| part.join().unwrap())
            .collect()
    });
    let mut differ = 0;
    for (case, [real, parts]) in results {
        let [lost, also_lost] = [real, parts].map(|it| it[BURSTS].lost_percent());
        assert!(lost > 0.0 || also_lost == 0.0, "{case:?}: {also_lost}%");
        let difference = (lost - also_lost).abs();
        // Real packets of many cells come at exactly the same moment, into a queue for a few of them.
        let is_in_lockstep = case.is_up && case.cells > 1 && case.queue == 10 && case.within == 0;
        let most = if is_in_lockstep { 40.0 } else { 4.0 };
        assert!(difference < most, "{case:?}: {lost}% and {also_lost}%");
        differ += u32::from(difference > 1.0);
        // It waits for a part at most in the cell, and for one on the link behind it.
        let longest = real[IN_CELLS].longest + 2 * PART;
        assert!(parts[IN_CELLS].longest <= longest, "{case:?}: {parts:?}");
        // Nothing before the UPF had a limit for these.
        let longest = real[ELSEWHERE].longest + PART;
        assert!(parts[ELSEWHERE].longest <= longest, "{case:?}: {parts:?}");
    }
    assert!(differ < 25, "{differ}");
}

/// Two groups of 30 phones share a cell and then a full N3. Each sends a burst per second. How many percent of each
/// group get lost there, with real packets and in parts: the mean of eight runs.
fn lost_of_each([one, other]: [(u64, u64); 2], queue_millis: u64) -> [[f64; 2]; 2] {
    const PHONES: u32 = 30;
    const RUNS: u32 = 8;
    let of_all = |(count, each)| u64::from(PHONES) * count * (each + HEADER) * 8;
    // It gets 120% of what it carries.
    let rate = (of_all(one) + of_all(other)) * 100 / 120;
    let queue = rate / 8000 * queue_millis;
    let mut sums = [[0.0; 2]; 2];
    for seed in 1..=RUNS {
        let mut random = Random(u64::from(seed));
        let mut starts = Vec::new();
        for second in 0..5 {
            for phone in 0..2 * PHONES {
                let group = usize::from(phone >= PHONES);
                let (count, each) = [one, other][group];
                let sent = Time::from_nanos((second * 1000 + random.below(1000)) * MILLI);
                let cell = 0;
                starts.push((
                    0,
                    Packets {
                        group,
                        cell,
                        phone,
                        count,
                        each,
                        sent,
                    },
                ));
            }
        }
        for (as_packets, sums) in [true, false].into_iter().zip(&mut sums) {
            let hops = vec![
                cell(CELL, 2_000_000, Next::Hop(1)),
                link(rate, HEADER, queue, Next::Nothing),
            ];
            let outcomes: [_; 2] = run(hops, starts.clone(), as_packets);
            for (sum, outcome) in sums.iter_mut().zip(outcomes) {
                *sum += outcome.lost_percent() / f64::from(RUNS);
            }
        }
    }
    sums
}

/// So a study of which phones suffer needs real packets, and this shows how wrong bursts can be there.
#[test]
fn small_packets_beside_large_ones_lose_more_in_parts() {
    for queue in [20, 100] {
        let [real, parts] = lost_of_each([(100, LARGE), (100, SMALL)], queue);
        let [large, small] = [0, 1].map(|group| parts[group] / real[group]);
        assert!((0.9..1.1).contains(&large), "{real:?} and {parts:?}");
        assert!((1.5..3.0).contains(&small), "{real:?} and {parts:?}");

        // Short bursts beside long ones, with packets of one size.
        let [real, parts] = lost_of_each([(100, LARGE), (5, LARGE)], queue);
        let [long, short] = [0, 1].map(|group| parts[group] / real[group]);
        assert!((0.9..1.1).contains(&long), "{real:?} and {parts:?}");
        assert!((1.0..1.5).contains(&short), "{real:?} and {parts:?}");
    }
}
