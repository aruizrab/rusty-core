use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::Position;
use rusty_core_types::mix;

/// The shortest time between two turns. It only matters where there is nowhere to go.
const SHORTEST_LEG: Duration = Duration::from_millis(1);

/// A rectangle on the ground, with its edges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    /// The corner in the south-west.
    pub from: Position,
    /// The corner in the north-east.
    pub to: Position,
}

/// How a phone moves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mobility {
    /// It stays at a random place.
    Still(Area),
    /// It goes from the first place to the last one along straight lines, then back, and so on.
    Path {
        /// Where it turns.
        places: Vec<Position>,
        /// How fast it is, in mm/s.
        speed: u32,
    },
    /// It goes to a random place in a straight line, waits there, and goes to the next one. This
    /// is known as the random waypoint model.
    RandomWaypoint {
        /// Where it goes.
        area: Area,
        /// How fast it is, in mm/s.
        speed: u32,
        /// How long it waits.
        pause: Duration,
    },
    /// It goes to a random place in the area in a straight line, and stays there.
    To {
        /// Where it goes.
        area: Area,
        /// How fast it is, in mm/s.
        speed: u32,
    },
}

impl Mobility {
    /// The smallest area that the phone never leaves, once it is there.
    #[must_use]
    pub fn area(&self) -> Area {
        match self {
            Self::Still(area) | Self::RandomWaypoint { area, .. } | Self::To { area, .. } => *area,
            Self::Path { places, .. } => {
                let areas = places.iter().map(|place| Area {
                    from: *place,
                    to: *place,
                });
                areas.reduce(Area::union).unwrap_or_default()
            }
        }
    }

    /// Roughly how often a phone turns in this time. For each turn that a phone made since it
    /// last looked where it is, [`Route::position`] has something to do.
    #[must_use]
    pub fn turns(&self, during: Duration) -> u64 {
        let leg = |centimeters: u64, speed: u32| {
            let nanos = (u128::from(centimeters) * 10_000_000_000).checked_div(speed.into());
            let nanos = nanos.and_then(|nanos| u64::try_from(nanos).ok());
            Duration::from_nanos(nanos.unwrap_or(u64::MAX)).max(SHORTEST_LEG)
        };
        let (time, turns) = match self {
            Self::Still(_) | Self::To { .. } => return 0,
            Self::Path { places, speed } => {
                let legs = places.windows(2).map(|ends| match ends {
                    [from, to] => leg(from.distance(*to), *speed),
                    _ => Duration::ZERO,
                });
                let time = legs.fold(Duration::ZERO, Duration::saturating_add);
                (time, places.len().saturating_sub(1).max(1) as u64)
            }
            // Two random places are about half as far from each other as the edges are long, and
            // never on average less than a third of the longest way.
            Self::RandomWaypoint { area, speed, pause } => {
                let far = leg(area.from.distance(area.to) / 3, *speed);
                (far.saturating_add(*pause), 1)
            }
        };
        let rounds = during.as_nanos() / time.max(SHORTEST_LEG).as_nanos();
        u64::try_from(rounds)
            .unwrap_or(u64::MAX)
            .saturating_mul(turns)
    }
}

/// The way of one phone. It follows from the key alone, whatever else happens.
///
/// Whole numbers are enough for this, so it is the same on every platform.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    mobility: Mobility,
    key: u64,
    /// How many places it has left behind.
    turns: u64,
    from: Position,
    to: Position,
    /// When it leaves `from`.
    departure: Time,
    /// When it is at `to`.
    arrival: Time,
}

impl Route {
    /// The phone moves from `start` on. Phones with different keys take different ways, unless
    /// they move on a [path](Mobility::Path).
    #[must_use]
    pub fn new(mobility: Mobility, key: u64, start: Time) -> Self {
        let mut route = Self {
            mobility,
            key,
            turns: 0,
            from: Position::default(),
            to: Position::default(),
            departure: start,
            arrival: start,
        };
        route.from = route.place(0);
        route.leave(start);
        route
    }

    /// The phone, which has not left the place where it is, moves from this moment on instead.
    pub fn start(&mut self, now: Time) {
        self.departure = now;
        self.arrival = now.after(self.duration());
    }

    /// The phone moves like this from now on, and begins where it is. If it does so already, it goes
    /// to its next place at once. Returns where it goes first.
    pub fn change(&mut self, mobility: Mobility, key: u64, now: Time) -> Position {
        let here = self.position(now);
        let is_same = self.key == key && self.mobility == mobility;
        let goes_on = is_same && !matches!(self.mobility, Mobility::Path { .. });
        self.turns = if goes_on { self.turns + 1 } else { 0 };
        (self.mobility, self.key) = (mobility, key);
        self.from = here;
        self.to = self.place(self.turns);
        self.start(now);
        self.to
    }

    /// Where the phone is. Ask in the order of time, because the phone forgets where it was.
    pub fn position(&mut self, now: Time) -> Position {
        if matches!(self.mobility, Mobility::Still(_)) {
            return self.from;
        }
        loop {
            let departure = self.arrival.after(self.pause());
            if now < departure || departure == Time::MAX {
                break;
            }
            self.from = self.to;
            self.leave(departure);
        }
        let whole = self.arrival.since(self.departure).as_nanos();
        let gone = now.since(self.departure).as_nanos().min(whole);
        let between = |from: i32, to: i32| {
            let way = i128::from(to) - i128::from(from);
            let gone = way * gone.cast_signed() / whole.cast_signed().max(1);
            i32::try_from(i128::from(from) + gone).unwrap_or(to)
        };
        Position {
            x: between(self.from.x, self.to.x),
            y: between(self.from.y, self.to.y),
        }
    }

    /// Leaves for the next place.
    fn leave(&mut self, departure: Time) {
        self.turns += 1;
        self.to = self.place(self.turns);
        self.departure = departure;
        self.arrival = departure.after(self.duration());
    }

    fn pause(&self) -> Duration {
        match self.mobility {
            Mobility::RandomWaypoint { pause, .. } => pause,
            Mobility::To { .. } => Duration::MAX,
            Mobility::Still(_) | Mobility::Path { .. } => Duration::ZERO,
        }
    }

    /// How long it takes from one place to the other.
    fn duration(&self) -> Duration {
        let speed = match self.mobility {
            Mobility::Still(_) => 0,
            Mobility::Path { speed, .. }
            | Mobility::RandomWaypoint { speed, .. }
            | Mobility::To { speed, .. } => speed,
        };
        let millimeters = u128::from(self.from.distance(self.to)) * 10;
        let nanos = (millimeters * 1_000_000_000).checked_div(speed.into());
        let nanos = nanos.map_or(u64::MAX, |nanos| u64::try_from(nanos).unwrap_or(u64::MAX));
        Duration::from_nanos(nanos).max(SHORTEST_LEG)
    }

    /// The place with this number on the way, from 0.
    fn place(&self, number: u64) -> Position {
        match &self.mobility {
            Mobility::Still(area) => area.random(self.key),
            Mobility::RandomWaypoint { area, .. } | Mobility::To { area, .. } => {
                area.random(mix(self.key ^ number))
            }
            Mobility::Path { places, .. } => {
                // There and back again: 0, 1, 2, 1, 0, 1 and so on.
                let last = (places.len() as u64).saturating_sub(1);
                let step = number.checked_rem(2 * last).unwrap_or(0);
                let index = if step > last { 2 * last - step } else { step };
                let place = usize::try_from(index)
                    .ok()
                    .and_then(|index| places.get(index));
                place.copied().unwrap_or_default()
            }
        }
    }
}

impl Area {
    /// The smallest area with both.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let position = |choose: fn(i32, i32) -> i32, one: Position, other: Position| Position {
            x: choose(one.x, other.x),
            y: choose(one.y, other.y),
        };
        Self {
            from: position(Ord::min, self.from, other.from),
            to: position(Ord::max, self.to, other.to),
        }
    }

    /// Any place in the area with the same chance.
    fn random(self, key: u64) -> Position {
        let between = |from: i32, to: i32, random: u64| {
            let count = (i64::from(to) - i64::from(from)).max(0) + 1;
            let offset = (u128::from(random) * u128::from(count.cast_unsigned())) >> 64;
            i32::try_from(i128::from(from) + offset.cast_signed()).unwrap_or(from)
        };
        let (x, y) = (mix(key), mix(!key));
        Position {
            x: between(self.from.x, self.to.x, x),
            y: between(self.from.y, self.to.y, y),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn an_area_holds_all_places() {
        let place = |x, y| Position { x, y };
        let places = vec![place(5, -3), place(-2, 8), place(1, 1)];
        let path = Mobility::Path { places, speed: 1 };
        let expected = Area {
            from: place(-2, -3),
            to: place(5, 8),
        };
        assert_eq!(path.area(), expected);
        assert_eq!(Mobility::Still(SQUARE).area(), SQUARE);
    }

    /// Counts the turns of phones, and compares that with the estimate.
    #[test]
    fn the_number_of_turns_is_about_right() {
        const HOUR: Duration = Duration::from_secs(3600);
        let line = |x| Area {
            from: Position::default(),
            to: Position { x, y: 0 },
        };
        let waypoint = |area, pause| Mobility::RandomWaypoint {
            area,
            speed: 10_000,
            pause: Duration::from_secs(pause),
        };
        let path = |places: &[i32]| Mobility::Path {
            places: places.iter().map(|x| Position { x: *x, y: 0 }).collect(),
            speed: 10_000,
        };
        for mobility in [
            waypoint(SQUARE, 0),
            waypoint(SQUARE, 5),
            waypoint(line(10_000), 0),
            waypoint(line(0), 1),
            path(&[0, 1000]),
            path(&[0, 1000, 1000, 5000]),
        ] {
            let mut route = Route::new(mobility.clone(), 7, START);
            route.position(START.after(HOUR));
            let (found, estimate) = (route.turns, mobility.turns(HOUR));
            assert!(
                found < 2 * estimate && estimate < 2 * found,
                "{found} and {estimate}: {mobility:?}"
            );
        }
        assert_eq!(Mobility::Still(SQUARE).turns(HOUR), 0);
        assert_eq!(waypoint(line(0), 0).turns(HOUR), 3_600_000);
        assert_eq!(path(&[0, 0]).turns(HOUR), 3_600_000);
        assert_eq!(waypoint(line(0), 0).turns(Duration::MAX), u64::MAX);
    }

    const START: Time = Time::from_nanos(5_000_000_000);
    const SQUARE: Area = Area {
        from: Position { x: -5_000, y: 0 },
        to: Position {
            x: 5_000,
            y: 10_000,
        },
    };

    /// `tenths` of a second after the start.
    fn later(tenths: u64) -> Time {
        START.after(Duration::from_millis(tenths * 100))
    }

    fn walk(key: u64) -> Route {
        let mobility = Mobility::RandomWaypoint {
            area: SQUARE,
            speed: 1_500,
            pause: Duration::from_secs(10),
        };
        Route::new(mobility, key, START)
    }

    #[test]
    fn a_path_goes_there_and_back() {
        let at = |x, y| Position { x, y };
        let mobility = Mobility::Path {
            places: vec![at(0, 0), at(3_000, 4_000), at(3_000, 5_000)],
            speed: 10_000,
        };
        let mut route = Route::new(mobility, 1, START);
        assert_eq!(route.position(Time::ZERO), at(0, 0));
        for (tenths, x, y) in [
            (0, 0, 0),
            (25, 1_500, 2_000),
            (50, 3_000, 4_000),
            (55, 3_000, 4_500),
            (60, 3_000, 5_000),
            (65, 3_000, 4_500),
            (95, 1_500, 2_000),
            (120, 0, 0),
            (145, 1_500, 2_000),
        ] {
            assert_eq!(route.position(later(tenths)), at(x, y), "{tenths}");
        }
    }

    #[test]
    fn a_walk_stays_in_its_area_and_keeps_its_speed() {
        let mut route = walk(1);
        let mut last = route.position(START);
        let (mut moved, mut waited) = (0, 0);
        for tenths in 1..100_000 {
            let now = route.position(later(tenths));
            assert!((-5_000..=5_000).contains(&now.x) && (0..=10_000).contains(&now.y));
            let distance = last.distance(now);
            // 15 cm, and a little for rounding to whole centimeters.
            assert!(distance <= 17, "{distance} cm");
            if distance == 0 {
                waited += 1;
            } else {
                moved += 1;
            }
            last = now;
        }
        // Two places in a square are 0.52 times its side apart, which takes 34.8 s here.
        let share = f64::from(moved) / f64::from(moved + waited);
        assert!((share - 0.777).abs() < 0.03, "{share}");
    }

    #[test]
    fn a_way_follows_from_the_key_alone() {
        let places = |mut route: Route, step| {
            let tenths = (0..1_000).filter(move |tenth| tenth % step == 0);
            tenths
                .map(|tenths| route.position(later(tenths)))
                .collect::<Vec<_>>()
        };
        let often: Vec<_> = places(walk(1), 1).into_iter().step_by(250).collect();
        assert_eq!(often, places(walk(1), 250));
        assert_ne!(often, places(walk(2), 250));
    }

    #[test]
    fn a_phone_that_stays_is_anywhere_in_the_area() {
        let count = 10_000;
        let (mut sum, mut lowest, mut highest) = (0, i32::MAX, i32::MIN);
        for key in 0..count {
            let mut route = Route::new(Mobility::Still(SQUARE), key, START);
            let position = route.position(START);
            assert_eq!(position, route.position(later(9_999)));
            sum += i64::from(position.y);
            lowest = lowest.min(position.x);
            highest = highest.max(position.x);
        }
        // Three standard errors are 87 cm.
        assert!((sum / count.cast_signed() - 5_000).abs() < 87);
        assert!(lowest < -4_900 && highest > 4_900);
    }

    #[test]
    fn a_phone_goes_somewhere_from_where_it_is_and_stays() {
        let at = |x, y| Position { x, y };
        let mut route = Route::new(Mobility::Still(SQUARE), 3, START);
        let here = route.position(START);
        let to = |place| Mobility::To {
            area: Area {
                from: place,
                to: place,
            },
            speed: 10_000,
        };
        let there = at(here.x + 3_000, here.y + 4_000);
        assert_eq!(route.change(to(there), 1, later(10)), there);
        for (tenths, x, y) in [(10, 0, 0), (35, 1_500, 2_000), (60, 3_000, 4_000)] {
            assert_eq!(route.position(later(tenths)), at(here.x + x, here.y + y));
        }
        assert_eq!(route.position(Time::MAX), there);

        // Halfway to the next place, it turns around.
        let mut route = Route::new(to(here), 1, START);
        route.change(to(there), 1, START);
        assert_eq!(route.change(to(here), 1, later(25)), here);
        assert_eq!(route.position(later(35)), at(here.x + 900, here.y + 1_200));
    }

    #[test]
    fn whoever_is_told_the_same_again_goes_to_another_place() {
        let mobility = Mobility::To {
            area: SQUARE,
            speed: 100_000,
        };
        let mut route = walk(1);
        let mut places: Vec<_> = (1..5)
            .map(|round| route.change(mobility.clone(), 9, later(round * 1_000)))
            .collect();
        let mut other = walk(2);
        assert_eq!(other.change(mobility, 9, later(1)), places[0]);
        places.dedup();
        assert_eq!(places.len(), 4);
    }

    #[test]
    fn a_path_begins_where_the_phone_is() {
        let at = |x| Position { x, y: 0 };
        let line = |from, to| Mobility::Path {
            places: vec![at(from), at(to)],
            speed: 10_000,
        };
        let mut route = Route::new(line(0, 9_000), 1, START);
        for _ in 0..2 {
            route.change(line(2_000, 4_000), 1, later(0));
            for (tenths, x) in [
                (10, 1_000),
                (20, 2_000),
                (30, 3_000),
                (40, 4_000),
                (50, 3_000),
            ] {
                assert_eq!(route.position(later(tenths)), at(x), "{tenths}");
            }
            route = Route::new(line(0, 9_000), 1, START);
        }
    }

    /// A scenario cannot say this, but it must not hang.
    #[test]
    fn a_phone_with_nowhere_to_go_stays() {
        let place = Position { x: 7, y: 7 };
        for mobility in [
            Mobility::Path {
                places: vec![place],
                speed: 1,
            },
            Mobility::Path {
                places: vec![place, place],
                speed: 0,
            },
            Mobility::RandomWaypoint {
                area: Area {
                    from: place,
                    to: place,
                },
                speed: 1,
                pause: Duration::ZERO,
            },
        ] {
            let mut route = Route::new(mobility, 1, START);
            assert_eq!(route.position(later(100)), place);
        }
    }
}
