//! The section `radio` as written, places, and how groups move.

use std::time::Duration;

use rusty_core_radio::{A3Event, Area, Environment, InvalidCell, Level, Mobility, Position};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Location;

use super::{
    File, GnbFile, MIN_MEASURE_EVERY, Problems, Time, Word, groups::GroupFile, present,
    without_default, word,
};
use crate::{Radio, Site, spanned::Spanned};

/// In the band n78, which most networks use.
const DEFAULT_CHANNEL: u32 = 632_628;
/// At 0.5 GHz, below which the radio model says nothing (TR 38.901 §1).
const FIRST_CHANNEL: u32 = 100_000;
/// At 7.125 GHz, where the frequencies end that have cells as wide as ours (TS 38.104 §5.1).
const LAST_CHANNEL: u32 = 875_000;
const DEFAULT_POWER: i8 = 46;
/// This is our choice: at 50 km/h, a phone moves less than 3 m in this time.
const DEFAULT_MEASURE_EVERY: Duration = Duration::from_millis(200);
/// The usual conditions for a handover are our choice too. A phone at walking speed then changes once
/// at the border between two cells, instead of back and forth.
const DEFAULT_OFFSET: i32 = 3;
const DEFAULT_HYSTERESIS: i32 = 1;
const DEFAULT_TIME_TO_TRIGGER: Duration = Duration::from_millis(320);
/// The most of both in dB, and the longest time that a gNB can tell a phone (TS 38.331 §6.3.2).
const MAX_OFFSET: i32 = 15;
const MAX_TIME_TO_TRIGGER: Duration = Duration::from_millis(5120);
/// The furthest that something can be from the origin in each direction, in meters. This is
/// our choice.
const FURTHEST: i32 = 100_000;
/// The fastest that a phone can be in mm/s, which is 500 km/h: the highest speed that the radio model
/// covers (TR 38.901 §6.4).
const FASTEST: u64 = 138_888;

/// How well phones hear the gNBs, by the model of TR 38.901.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RadioFile {
    /// The kind of place.
    #[serde(deserialize_with = "word")]
    environment: EnvironmentWord,
    /// Number of the channel that all cells use (NR-ARFCN, TS 38.104 §5.4.2.1).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = FIRST_CHANNEL, max = LAST_CHANNEL), extend("default" = DEFAULT_CHANNEL))]
    channel: Option<Spanned<u32>>,
    /// What each cell sends, in dBm.
    #[serde(default = "default_power")]
    power: i8,
    /// How often a phone in a group with `mobility` measures the cells and reports where it is.
    /// At least `1ms`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "200ms"))]
    measure_every: Option<Spanned<Time>>,
    /// When a phone with a connection moves to another gNB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "HandoverFile")]
    handover: Option<HandoverFile>,
}

/// A phone with a connection moves to another gNB once it hears that one better than its own by
/// more than `offset` and `hysteresis` together, for the `time_to_trigger` (event A3 of
/// TS 38.331 §5.5.4.4).
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Handover")]
struct HandoverFile {
    /// How much better the other gNB has to be, in dB. With a negative number, phones also move to
    /// one that is worse.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i32", range(min = -MAX_OFFSET, max = MAX_OFFSET), extend("default" = DEFAULT_OFFSET))]
    offset: Option<Spanned<i32>>,
    /// How much further it has to go beyond that, in dB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i32", range(min = 0, max = MAX_OFFSET), extend("default" = DEFAULT_HYSTERESIS))]
    hysteresis: Option<Spanned<i32>>,
    /// How long that has to last. At most `5120ms`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "320ms"))]
    time_to_trigger: Option<Spanned<Time>>,
}

const fn default_power() -> i8 {
    DEFAULT_POWER
}

/// The kind of place, which decides how signals spread.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "Environment")]
enum EnvironmentWord {
    /// The country, with antennas above everything (`RMa`).
    RuralMacro,
    /// A city, with antennas above the roofs (`UMa`).
    UrbanMacro,
    /// A city, with antennas below the roofs (`UMi - Street Canyon`).
    UrbanMicro,
}

/// A place on the ground, in whole meters from an origin of your choice.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Position")]
pub(super) struct PositionFile {
    /// To the east.
    #[schemars(range(min = -FURTHEST, max = FURTHEST))]
    x: i32,
    /// To the north.
    #[schemars(range(min = -FURTHEST, max = FURTHEST))]
    y: i32,
}

impl PositionFile {
    /// The place in centimeters. One that is too far away is somewhere else.
    fn position(self) -> Position {
        let [x, y] = [self.x, self.y].map(|meters| meters.clamp(-FURTHEST, FURTHEST) * 100);
        Position { x, y }
    }

    const fn is_too_far(self) -> bool {
        let furthest = FURTHEST.unsigned_abs();
        self.x.unsigned_abs() > furthest || self.y.unsigned_abs() > furthest
    }
}

/// How the phones of a group move.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct MobilityFile {
    /// How they choose where to go.
    #[schemars(with = "ModelWord")]
    model: Spanned<Word<ModelWord>>,
    /// Where they are. Only for `still` and `random_waypoint`, which need it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "AreaFile", transform = without_default)]
    area: Option<Spanned<AreaFile>>,
    /// The places that they pass. Only for `path`, which needs it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<PositionFile>", length(min = 2), transform = without_default)]
    points: Option<Spanned<Vec<Spanned<PositionFile>>>>,
    /// How fast they are, such as "5km/h". Only for `path` and `random_waypoint`, which need it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Speed", transform = without_default)]
    speed: Option<Spanned<Speed>>,
    /// How long they wait at each place. Only for `random_waypoint`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "0s"))]
    pause: Option<Spanned<Time>>,
}

impl MobilityFile {
    pub(super) fn points(&self) -> usize {
        self.points.as_ref().map_or(0, |points| points.value.len())
    }
}

/// How the phones of a group move.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "MobilityModel")]
enum ModelWord {
    /// Each phone stays at a random place in `area`.
    Still,
    /// All go along the straight lines between `points`, then back, and so on.
    Path,
    /// Each phone goes to a random place in `area`, waits for the time `pause`, and goes to the
    /// next one.
    RandomWaypoint,
}

/// A rectangle on the ground.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Area")]
struct AreaFile {
    /// The corner in the south-west.
    from: PositionFile,
    /// The corner in the north-east.
    to: PositionFile,
}

/// How fast something is: a whole number and one of the units m/s and km/h. More than zero, and
/// at most 500 km/h.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
struct Speed(
    /// In mm/s.
    #[schemars(with = "String", regex(pattern = r"^0*[1-9][0-9]*(m/s|km/h)$"))]
    u32,
);

impl TryFrom<String> for Speed {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = text.split_at(digits);
        // In mm/s, as a fraction.
        let (times, by) = match unit {
            "m/s" => (1_000, 1),
            "km/h" => (1_000_000, 3_600),
            _ => (0, 1),
        };
        if number.is_empty() || times == 0 {
            return Err(format!(
                "invalid speed {text:?}, expected a whole number and a unit (m/s, km/h), such \
                 as 5km/h"
            ));
        }
        let speed = number.parse::<u64>().ok();
        let speed = speed.and_then(|number| number.checked_mul(times));
        speed
            .map(|speed| speed / by)
            .filter(|speed| (1..=FASTEST).contains(speed))
            .and_then(|speed| u32::try_from(speed).ok())
            .map(Self)
            .ok_or_else(|| format!("speed {text:?} is not above zero and up to 500km/h"))
    }
}

impl RadioFile {
    pub(super) fn radio(&self) -> Radio {
        Radio {
            environment: self.environment(),
            channel: (self.channel.as_ref()).map_or(DEFAULT_CHANNEL, |channel| channel.value),
            power: self.power,
            measure_every: (self.measure_every.as_ref())
                .map_or(DEFAULT_MEASURE_EVERY, |every| every.value.0),
            handover: (self.handover.as_ref())
                .map_or_else(|| HandoverFile::default().event(), HandoverFile::event),
        }
    }

    const fn environment(&self) -> Environment {
        match self.environment {
            EnvironmentWord::RuralMacro => Environment::RuralMacro,
            EnvironmentWord::UrbanMacro => Environment::UrbanMacro,
            EnvironmentWord::UrbanMicro => Environment::UrbanMicro,
        }
    }
}

impl HandoverFile {
    /// The conditions. A number that is not allowed counts as the nearest one that is.
    fn event(&self) -> A3Event {
        let hundredths = |value: &Option<Spanned<i32>>, usual| {
            let value = value.as_ref().map_or(usual, |value| value.value);
            value.clamp(-MAX_OFFSET, MAX_OFFSET) * 100
        };
        A3Event {
            offset: Level::from_hundredths(hundredths(&self.offset, DEFAULT_OFFSET)),
            hysteresis: u16::try_from(hundredths(&self.hysteresis, DEFAULT_HYSTERESIS))
                .unwrap_or(0),
            time_to_trigger: (self.time_to_trigger.as_ref())
                .map_or(DEFAULT_TIME_TO_TRIGGER, |time| time.value.0),
        }
    }

    fn check(&self, problems: &mut Problems) {
        for (name, value, least) in [
            ("offset", &self.offset, -MAX_OFFSET),
            ("hysteresis", &self.hysteresis, 0),
        ] {
            if let Some(value) = value
                && !(least..=MAX_OFFSET).contains(&value.value)
            {
                let message = format!("`{name}` has to be {least} to {MAX_OFFSET} dB");
                problems.add(value.referenced, message);
            }
        }
        if let Some(time) = &self.time_to_trigger
            && time.value.0 > MAX_TIME_TO_TRIGGER
        {
            let message = "`time_to_trigger` can be at most `5120ms`".to_owned();
            problems.add(time.referenced, message);
        }
    }
}

impl GnbFile {
    /// Where the antenna is, if the scenario says what the radio is like.
    pub(super) fn site(&self, radio: Option<&Radio>) -> Option<Site> {
        let usual = radio?.environment.antenna_height();
        Some(Site {
            position: self.position.as_ref()?.value.position(),
            height: self.height.as_ref().map_or(usual, |height| height.value),
        })
    }
}

impl MobilityFile {
    /// Nothing if the file says something impossible.
    pub(super) fn mobility(&self) -> Option<Mobility> {
        let area = || {
            let AreaFile { from, to } = self.area.as_ref()?.value;
            Some(Area {
                from: from.position(),
                to: to.position(),
            })
        };
        let speed = || Some(self.speed.as_ref()?.value.0);
        Some(match self.model.value.0 {
            ModelWord::Still => Mobility::Still(area()?),
            ModelWord::Path => Mobility::Path {
                places: (self.points.as_ref()?.value.iter())
                    .map(|point| point.value.position())
                    .collect(),
                speed: speed()?,
            },
            ModelWord::RandomWaypoint => Mobility::RandomWaypoint {
                area: area()?,
                speed: speed()?,
                pause: self
                    .pause
                    .as_ref()
                    .map_or(Duration::ZERO, |pause| pause.value.0),
            },
        })
    }

    /// Reports keys that are missing, or that mean nothing with this model.
    fn check_keys(&self, problems: &mut Problems) {
        let model = self.model.value.0;
        let (name, needs): (_, &[&str]) = match model {
            ModelWord::Still => ("still", &["area"]),
            ModelWord::Path => ("path", &["points", "speed"]),
            ModelWord::RandomWaypoint => ("random_waypoint", &["area", "speed"]),
        };
        for (key, at) in [
            ("area", self.area.as_ref().map(|area| area.referenced)),
            (
                "points",
                self.points.as_ref().map(|points| points.referenced),
            ),
            ("speed", self.speed.as_ref().map(|speed| speed.referenced)),
            ("pause", self.pause.as_ref().map(|pause| pause.referenced)),
        ] {
            let is_optional = key == "pause" && model == ModelWord::RandomWaypoint;
            match at {
                None if needs.contains(&key) => problems.add(
                    self.model.referenced,
                    format!("the model `{name}` needs the key `{key}`"),
                ),
                Some(at) if !needs.contains(&key) && !is_optional => {
                    problems.add(at, format!("`{key}` means nothing for the model `{name}`"));
                }
                _ => {}
            }
        }
    }

    fn check(&self, problems: &mut Problems) {
        self.check_keys(problems);
        if let Some(Spanned {
            value: AreaFile { from, to },
            referenced: at,
            ..
        }) = self.area
        {
            check_distance(from, at, problems);
            check_distance(to, at, problems);
            if from.x > to.x || from.y > to.y {
                let message = "`from` has to be in the south-west of `to`".to_owned();
                problems.add(at, message);
            } else if self.model.value.0 != ModelWord::Still && from.x == to.x && from.y == to.y {
                problems.add(at, "there is nowhere to go in this area".to_owned());
            }
        }
        if let Some(points) = &self.points {
            for point in &points.value {
                check_distance(point.value, point.referenced, problems);
            }
            if points.value.len() < 2 {
                let message = "a path needs at least two points".to_owned();
                problems.add(points.referenced, message);
            }
            for (before, after) in points.value.iter().zip(points.value.iter().skip(1)) {
                if before.value.x == after.value.x && before.value.y == after.value.y {
                    let message = "this is the same point as the one before".to_owned();
                    problems.add(after.referenced, message);
                }
            }
        }
    }
}

fn check_distance(position: PositionFile, at: Location, problems: &mut Problems) {
    if position.is_too_far() {
        let message = format!("this place is more than {FURTHEST} meters from the origin");
        problems.add(at, message);
    }
}

impl File {
    pub(super) fn check_radio(&self, problems: &mut Problems) {
        let radio = self.radio.as_ref().map(RadioFile::radio);
        if let Some(file) = &self.radio
            && let Some(every) = &file.measure_every
            && every.value.0 < MIN_MEASURE_EVERY
        {
            let message = "`measure_every` has to be at least `1ms`".to_owned();
            problems.add(every.referenced, message);
        }
        if let Some(file) = &self.radio
            && let Some(channel) = &file.channel
            && !(FIRST_CHANNEL..=LAST_CHANNEL).contains(&channel.value)
        {
            let message = format!("the channel must be {FIRST_CHANNEL} to {LAST_CHANNEL}");
            problems.add(channel.referenced, message);
        }
        if let Some(handover) = self
            .radio
            .as_ref()
            .and_then(|radio| radio.handover.as_ref())
        {
            handover.check(problems);
        }
        for gnb in self.gnbs.values() {
            let Some(radio) = &radio else {
                let position = gnb.position.as_ref().map(|position| position.referenced);
                let height = gnb.height.as_ref().map(|height| height.referenced);
                for (key, at) in [("position", position), ("height", height)] {
                    if let Some(at) = at {
                        problems.add(at, format!("`{key}` needs the section `radio`"));
                    }
                }
                continue;
            };
            let Some(position) = &gnb.position else {
                let message =
                    "with the section `radio`, every gNB needs the key `position`".to_owned();
                problems.add(gnb.id.referenced, message);
                continue;
            };
            check_distance(position.value, position.referenced, problems);
            let Some(site) = gnb.site(Some(radio)) else {
                continue;
            };
            if radio.check(gnb.id.value, site) == Err(InvalidCell::Height)
                && let Some(height) = &gnb.height
            {
                problems.add(height.referenced, InvalidCell::Height.to_string());
            }
        }
        for GroupFile { mobility, .. } in self.groups.values() {
            let Some(mobility) = mobility else { continue };
            if radio.is_none() {
                let message = "`mobility` needs the section `radio`".to_owned();
                problems.add(mobility.referenced, message);
            }
            mobility.value.check(problems);
        }
    }
}
