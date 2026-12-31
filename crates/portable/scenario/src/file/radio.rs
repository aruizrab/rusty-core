//! The section `radio` as written, places, and how groups move.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_radio::{
    A3Event, Area, Environment, InvalidCell, Level, Mobility, Position, SecondCellEvents,
};
use rusty_core_types::Gather as _;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_saphyr::Location;

use super::{
    File, GnbFile, MIN_MEASURE_EVERY, Problems, Time, Word, groups::GroupFile, place, present,
    without_default, word,
};
use crate::{Radio, Site, radio::USUAL_SECOND_GNB, spanned::Spanned};

/// In the band n78, which most networks use.
const DEFAULT_CHANNEL: u32 = 632_628;
/// At 0.5 GHz, below which the radio model says nothing (TR 38.901 §1).
pub(super) const FIRST_CHANNEL: u32 = 100_000;
/// At 7.125 GHz, where the frequencies end that have cells as wide as ours (TS 38.104 §5.1).
pub(super) const LAST_CHANNEL: u32 = 875_000;
const DEFAULT_POWER: i8 = 46;
/// The lowest and the highest that a gNB can ask for (`Q-RxLevMin`, TS 38.331 §6.3.2), in dBm.
const LOWEST_LEVEL: i16 = -140;
const HIGHEST_LEVEL: i16 = -44;
/// This is our choice: 6 dB below the noise that a phone receives in one subcarrier of our cells, which is
/// -120 dBm with the numbers of TR 38.901 Table 7.8-1.
const DEFAULT_LEVEL: i16 = -126;
/// This is our choice: at 50 km/h, a phone moves less than 3 m in this time.
const DEFAULT_MEASURE_EVERY: Duration = Duration::from_millis(200);
/// The usual conditions for a handover are our choice too. A phone at walking speed then changes once
/// at the border between two cells, instead of back and forth.
const DEFAULT_OFFSET: i32 = 3;
const DEFAULT_HYSTERESIS: i32 = 1;
const DEFAULT_TIME_TO_TRIGGER: Duration = Duration::from_millis(320);
/// The most of both in dB, and the longest time that a gNB can tell a phone (TS 38.331 §6.3.2).
const MAX_OFFSET: i32 = 15;
/// The limits that a gNB can tell a phone, in dBm (`RSRP-Range` in TS 38.331 §6.3.2).
const WEAKEST: i32 = -156;
const STRONGEST: i32 = -30;
const MAX_TIME_TO_TRIGGER: Duration = Duration::from_millis(5120);
/// The furthest that something can be from the origin in each direction, in meters. This is
/// our choice.
pub(super) const FURTHEST: i32 = 100_000;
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
    /// Number of the channel that cells use (NR-ARFCN, TS 38.104 §5.4.2.1), unless a gNB has a `channel`
    /// of its own. Cells on the same channel disturb each other.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = FIRST_CHANNEL, max = LAST_CHANNEL), extend("default" = DEFAULT_CHANNEL))]
    channel: Option<Spanned<u32>>,
    /// What each cell sends, in dBm.
    #[serde(default = "default_power")]
    power: i8,
    /// The level above which a phone can use a cell, in dBm (`Qrxlevmin`, TS 38.304 §5.2.3.2).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i16", range(min = LOWEST_LEVEL, max = HIGHEST_LEVEL), extend("default" = DEFAULT_LEVEL))]
    lowest_level: Option<Spanned<i16>>,
    /// How often a phone that has a place, or whose group has one, measures the cells and reports where it is.
    /// At least `1ms`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "200ms"))]
    measure_every: Option<Spanned<Time>>,
    /// When a phone with a connection moves to another gNB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "HandoverFile")]
    handover: Option<HandoverFile>,
    /// When a phone that can use two gNBs, by the key `two_gnbs` of its group, does so.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SecondGnbFile")]
    second_gnb: Option<SecondGnbFile>,
}

/// A phone with a connection and a data session gets a second gNB once it hears another one than its
/// own better than `add_above`, and loses it once it hears it worse than `drop_below`. It gets another
/// one that it hears better than the second one by more than `offset`. In each case, the `hysteresis`
/// comes on top, and it has to last for the `time_to_trigger` (events A4, A2 and A3 of TS 38.331
/// §5.5.4). Only gNBs that are connected over Xn can do it.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SecondGnb")]
struct SecondGnbFile {
    /// Whether the radio decides about the second gNB. If not, only the steps `add_second_gnb` and
    /// `release_second_gnb` do, and the other keys mean nothing.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", extend("default" = true))]
    automatic: Option<Spanned<bool>>,
    /// How well a phone has to hear a gNB that becomes its second one, in dBm.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i32", range(min = WEAKEST, max = STRONGEST), extend("default" = -100))]
    add_above: Option<Spanned<i32>>,
    /// How badly it hears its second gNB when it loses that, in dBm. Not more than `add_above`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i32", range(min = WEAKEST, max = STRONGEST), extend("default" = -110))]
    drop_below: Option<Spanned<i32>>,
    /// How much better another gNB has to be than the second one to take its place, in dB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i32", range(min = 0, max = MAX_OFFSET), extend("default" = DEFAULT_OFFSET))]
    offset: Option<Spanned<i32>>,
    /// How much further it has to go in each case, in dB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i32", range(min = 0, max = MAX_OFFSET), extend("default" = DEFAULT_HYSTERESIS))]
    hysteresis: Option<Spanned<i32>>,
    /// How long that has to last. At most `5120ms`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "320ms"))]
    time_to_trigger: Option<Spanned<Time>>,
}

impl SecondGnbFile {
    /// The conditions, if the radio decides. A number that is not allowed counts as the nearest one that is.
    fn events(&self) -> Option<SecondCellEvents> {
        let usual = USUAL_SECOND_GNB;
        let level = |value: &Option<Spanned<i32>>, usual, least, most| {
            let value = value
                .as_ref()
                .map(|value| value.value.clamp(least, most) * 100);
            value.map_or(usual, Level::from_hundredths)
        };
        let hysteresis = Level::from_hundredths(usual.hysteresis.into());
        let hysteresis = level(&self.hysteresis, hysteresis, 0, MAX_OFFSET);
        let is_automatic = self.automatic.as_ref().is_none_or(|it| it.value);
        is_automatic.then(|| SecondCellEvents {
            add_above: level(&self.add_above, usual.add_above, WEAKEST, STRONGEST),
            drop_below: level(&self.drop_below, usual.drop_below, WEAKEST, STRONGEST),
            swap_offset: level(&self.offset, usual.swap_offset, 0, MAX_OFFSET),
            hysteresis: u16::try_from(hysteresis.hundredths()).unwrap_or(0),
            time_to_trigger: (self.time_to_trigger.as_ref())
                .map_or(usual.time_to_trigger, |time| time.value.0),
        })
    }

    fn check(&self, problems: &mut Problems) {
        for (name, value, least, most, unit) in [
            ("add_above", &self.add_above, WEAKEST, STRONGEST, "dBm"),
            ("drop_below", &self.drop_below, WEAKEST, STRONGEST, "dBm"),
            ("offset", &self.offset, 0, MAX_OFFSET, "dB"),
            ("hysteresis", &self.hysteresis, 0, MAX_OFFSET, "dB"),
        ] {
            if let Some(value) = value
                && !(least..=most).contains(&value.value)
            {
                let message = format!("`{name}` has to be {least} to {most} {unit}");
                problems.add(value.referenced, message);
            }
        }
        check_time_to_trigger(self.time_to_trigger.as_ref(), problems);
        let limit = self.drop_below.as_ref().or(self.add_above.as_ref());
        if let Some(events) = self.events()
            && let Some(limit) = limit
            && events.drop_below > events.add_above
        {
            let message = "`drop_below` must not be more than `add_above`, or else phones would lose \
                           their second gNB at once";
            problems.add(limit.referenced, message.to_owned());
        }
        if self.automatic.as_ref().is_some_and(|it| !it.value) {
            for (name, at) in [
                ("add_above", place(self.add_above.as_ref())),
                ("drop_below", place(self.drop_below.as_ref())),
                ("offset", place(self.offset.as_ref())),
                ("hysteresis", place(self.hysteresis.as_ref())),
                ("time_to_trigger", place(self.time_to_trigger.as_ref())),
            ] {
                if let Some(at) = at {
                    let message = format!("`{name}` means nothing if the radio does not decide");
                    problems.add(at, message);
                }
            }
        }
    }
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
    pub(super) fn position(self) -> Position {
        let [x, y] = [self.x, self.y].map(|meters| meters.clamp(-FURTHEST, FURTHEST) * 100);
        Position { x, y }
    }

    /// The place so many meters to the east and north. `None` if it is too far away.
    pub(super) fn plus(self, east: i32, north: i32) -> Option<Self> {
        let place = Self {
            x: self.x.checked_add(east)?,
            y: self.y.checked_add(north)?,
        };
        (!place.is_too_far()).then_some(place)
    }

    const fn is_too_far(self) -> bool {
        let furthest = FURTHEST.unsigned_abs();
        self.x.unsigned_abs() > furthest || self.y.unsigned_abs() > furthest
    }
}

/// How phones move.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct MobilityFile {
    /// How they choose where to go.
    #[schemars(with = "ModelWord")]
    model: Spanned<Word<ModelWord>>,
    /// How fast they are, such as "5km/h". Only for `path` and `random_waypoint`, which need it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Speed", transform = without_default)]
    speed: Option<Spanned<Speed>>,
    /// How long they wait at each place. Only for `random_waypoint`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "0s"))]
    pause: Option<Spanned<Time>>,
    /// The place was here before there were profiles.
    #[serde(default, deserialize_with = "present")]
    #[schemars(skip)]
    area: Option<Spanned<IgnoredAny>>,
    #[serde(default, deserialize_with = "present")]
    #[schemars(skip)]
    points: Option<Spanned<IgnoredAny>>,
}

/// The places that phones pass, one after the other.
pub(super) type Points = Spanned<Vec<Spanned<PositionFile>>>;

/// Where the phones of a group are. There is at least one of the two.
#[derive(Clone, Copy)]
pub(super) struct Place<'a> {
    pub(super) area: Option<&'a Spanned<AreaFile>>,
    pub(super) points: Option<&'a Points>,
}

impl Place<'_> {
    fn area(&self) -> Option<Area> {
        Some(self.area?.value.area())
    }

    /// For phones that stay somewhere.
    pub(super) fn still(&self) -> Option<Mobility> {
        self.area().map(Mobility::Still)
    }
}

/// How phones move.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "MobilityModel")]
enum ModelWord {
    /// Each phone stays at a random place in the `area` of its group.
    Still,
    /// All go along the straight lines between the `points` of their group, then back, and so on.
    Path,
    /// Each phone goes to a random place in the `area` of its group, waits for the time `pause`, and goes
    /// to the next one.
    RandomWaypoint,
}

/// A rectangle on the ground.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Area")]
pub(super) struct AreaFile {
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
pub(super) struct Speed(
    /// In mm/s.
    #[schemars(with = "String", regex(pattern = r"^0*[1-9][0-9]*(m/s|km/h)$"))]
    pub(super) u32,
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
            lowest_level: (self.lowest_level.as_ref()).map_or(DEFAULT_LEVEL, |level| level.value),
            measure_every: (self.measure_every.as_ref())
                .map_or(DEFAULT_MEASURE_EVERY, |every| every.value.0),
            handover: (self.handover.as_ref())
                .map_or_else(|| HandoverFile::default().event(), HandoverFile::event),
            second_gnb: (self.second_gnb.as_ref())
                .map_or(Some(USUAL_SECOND_GNB), SecondGnbFile::events),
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
        check_time_to_trigger(self.time_to_trigger.as_ref(), problems);
    }
}

fn check_time_to_trigger(time: Option<&Spanned<Time>>, problems: &mut Problems) {
    if let Some(time) = time
        && time.value.0 > MAX_TIME_TO_TRIGGER
    {
        let message = "`time_to_trigger` can be at most `5120ms`".to_owned();
        problems.add(time.referenced, message);
    }
}

/// Reports a channel for which the radio model says nothing.
fn check_channel(channel: Option<&Spanned<u32>>, problems: &mut Problems) {
    if let Some(channel) = channel
        && !(FIRST_CHANNEL..=LAST_CHANNEL).contains(&channel.value)
    {
        let message = format!("the channel must be {FIRST_CHANNEL} to {LAST_CHANNEL}");
        problems.add(channel.referenced, message);
    }
}

impl GnbFile {
    /// Where the antenna is, if the scenario says what the radio is like.
    pub(super) fn site(&self, radio: Option<&Radio>) -> Option<Site> {
        let radio = radio?;
        let usual = radio.environment.antenna_height();
        let channel = self.channel.as_ref().map(|channel| channel.value);
        Some(Site {
            position: self.position.as_ref()?.value.position(),
            height: self.height.as_ref().map_or(usual, |height| height.value),
            channel: channel.filter(|channel| *channel != radio.channel),
        })
    }
}

/// What to do with a key about the place that is in `mobility`, as it was in format 1.
pub(super) fn belongs_into_group(key: &str) -> String {
    format!("`{key}` belongs into the group, next to `gnbs`")
}

impl MobilityFile {
    /// Nothing if the file says something impossible.
    pub(super) fn mobility(&self, place: Place<'_>) -> Option<Mobility> {
        let speed = || Some(self.speed.as_ref()?.value.0);
        Some(match self.model.value.0 {
            ModelWord::Still => return place.still(),
            ModelWord::Path => Mobility::Path {
                places: (place.points?.value.iter())
                    .map(|point| point.value.position())
                    .collect(),
                speed: speed()?,
            },
            ModelWord::RandomWaypoint => Mobility::RandomWaypoint {
                area: place.area()?,
                speed: speed()?,
                pause: self
                    .pause
                    .as_ref()
                    .map_or(Duration::ZERO, |pause| pause.value.0),
            },
        })
    }

    /// Whether the phones stay at a place.
    pub(super) fn is_still(&self) -> bool {
        self.model.value.0 == ModelWord::Still
    }

    /// The name of the model, and the key with the place that it needs.
    pub(super) fn needs(&self) -> (&'static str, &'static str) {
        let model = self.model.value.0;
        let key = match model {
            ModelWord::Path => "points",
            ModelWord::Still | ModelWord::RandomWaypoint => "area",
        };
        (model.name(), key)
    }

    /// Reports keys that are missing, or that mean nothing with this model. `belongs` says where a key
    /// about the place should be instead.
    pub(super) fn check(&self, belongs: fn(&str) -> String, problems: &mut Problems) {
        let model = self.model.value.0;
        for (key, at) in [
            ("area", self.area.as_ref().map(|area| area.referenced)),
            (
                "points",
                self.points.as_ref().map(|points| points.referenced),
            ),
        ] {
            if let Some(at) = at {
                problems.add(at, belongs(key));
            }
        }
        if model == ModelWord::Still {
            if let Some(speed) = &self.speed {
                problems.add(speed.referenced, means_nothing("speed", model));
            }
        } else if self.speed.is_none() {
            let message = format!("the model `{}` needs the key `speed`", model.name());
            problems.add(self.model.referenced, message);
        }
        if let Some(pause) = &self.pause
            && model != ModelWord::RandomWaypoint
        {
            problems.add(pause.referenced, means_nothing("pause", model));
        }
    }
}

fn means_nothing(key: &str, model: ModelWord) -> String {
    format!("`{key}` means nothing for the model `{}`", model.name())
}

impl ModelWord {
    const fn name(self) -> &'static str {
        match self {
            Self::Still => "still",
            Self::Path => "path",
            Self::RandomWaypoint => "random_waypoint",
        }
    }
}

pub(super) fn check_distance(position: PositionFile, at: Location, problems: &mut Problems) {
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
            && let Some(level) = &file.lowest_level
            && !(LOWEST_LEVEL..=HIGHEST_LEVEL).contains(&level.value)
        {
            let message = format!("`lowest_level` has to be {LOWEST_LEVEL} to {HIGHEST_LEVEL} dBm");
            problems.add(level.referenced, message);
        }
        if let Some(file) = &self.radio {
            check_channel(file.channel.as_ref(), problems);
            if let Some(second) = &file.second_gnb {
                second.check(problems);
            }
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
                let channel = gnb.channel.as_ref().map(|channel| channel.referenced);
                for (key, at) in [
                    ("position", position),
                    ("height", height),
                    ("channel", channel),
                ] {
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
            check_channel(gnb.channel.as_ref(), problems);
            let Some(site) = gnb.site(Some(radio)) else {
                continue;
            };
            if radio.check(gnb.id.value, site) == Err(InvalidCell::Height)
                && let Some(height) = &gnb.height
            {
                problems.add(height.referenced, InvalidCell::Height.to_string());
            }
        }
    }

    /// Reports phones that should use two gNBs and never can.
    pub(super) fn check_second_gnbs(&self, problems: &mut Problems) {
        // Many groups can have the same gNBs, and each of these can name many others.
        let mut connected = BTreeMap::new();
        for group in self.groups.values() {
            let Some(share) = group.two_gnbs.as_ref().filter(|it| it.value.0 > 0) else {
                continue;
            };
            let gnbs = group.gnbs.value.iter().map(|gnb| &gnb.value);
            // Those that are there twice by mistake are reported anyway.
            let message = if group.place().is_none() {
                "only phones with `position`, `area` or `points` can use two gNBs, because the others always hear \
                 only one"
            } else if group.gnbs.value.len() < 2 {
                "these phones can use only one gNB, which is in `gnbs`"
            } else if !*(connected.entry(gnbs.gather()))
                .or_insert_with_key(|gnbs| self.are_some_connected(gnbs))
            {
                "these phones can use only one gNB, because `xn` of the others does not connect any two of them"
            } else {
                continue;
            };
            problems.add(share.referenced, message.to_owned());
        }
    }

    /// Reports a place that is wrong, or that does not fit to how the phones of the group move.
    pub(super) fn check_place(&self, group: &GroupFile, problems: &mut Problems) {
        let Some(place) = group.place() else { return };
        let area_key = if group.has_position {
            "position"
        } else {
            "area"
        };
        let area = place.area.map(|area| (area_key, area.referenced));
        let points = place.points.map(|points| ("points", points.referenced));
        if self.radio.is_none() {
            for (key, at) in area.into_iter().chain(points) {
                problems.add(at, format!("`{key}` needs the section `radio`"));
            }
        }
        if let Some(area) = place.area {
            area.value.check(area.referenced, problems);
        }
        if let Some(points) = place.points {
            check_points(points, problems);
        }

        let portions = group.portions(&self.profiles);
        let models = portions.iter().map(|portion| {
            let mobility = portion.keys.mobility.as_ref();
            let model = mobility.map_or(ModelWord::Still, |it| it.value.model.value.0);
            let own = mobility.filter(|_| portion.name.is_none());
            let at = own.map_or(portion.at, |own| own.value.model.referenced);
            (model, at, portion.count > 0)
        });
        let models: Vec<_> = models.collect();
        let mut is_used = [false, false];
        for &(model, at, is_there) in &models {
            let (key, there, place) = match model {
                ModelWord::Path => ("points", points, 1),
                ModelWord::Still | ModelWord::RandomWaypoint => ("area", area, 0),
            };
            is_used[place] = true;
            if there.is_none() && is_there {
                // A listed phone has only one place, so this is the wrong one.
                let wrong = area.or(points).filter(|_| group.is_listed);
                let message = match (model, wrong) {
                    (ModelWord::Still, None) => {
                        "these phones stay at a place, so the group needs the key `area`".to_owned()
                    }
                    (_, None) => format!(
                        "these phones move with the model `{}`, so the group needs the key `{key}`",
                        model.name()
                    ),
                    (ModelWord::Still, Some((wrong, _))) => format!(
                        "this phone stays at a place, so it needs `position` or `area` instead of `{wrong}`"
                    ),
                    (_, Some((wrong, _))) => format!(
                        "this phone moves with the model `{}`, so it needs `{key}` instead of `{wrong}`",
                        model.name()
                    ),
                };
                problems.add(at, message);
            }
        }
        for ((key, at), is_used) in [area, points]
            .into_iter()
            .zip(is_used)
            .filter_map(|(there, is_used)| Some((there?, is_used)))
        {
            if !is_used && !models.is_empty() && !group.is_listed {
                let message = format!(
                    "`{key}` means nothing here, because no phone of the group moves so that it needs \
                     it"
                );
                problems.add(at, message);
            }
        }
        if let Some(area) = place.area
            && area.value.is_a_point()
            && models
                .iter()
                .any(|(model, _, is_there)| *is_there && *model == ModelWord::RandomWaypoint)
        {
            let message = if group.has_position {
                "a phone with a `position` stays there. To move at random, it needs `area` instead"
            } else {
                "there is nowhere to go in this area"
            };
            let message = message.to_owned();
            problems.add(area.referenced, message);
        }
    }
}

impl AreaFile {
    /// Only this place.
    pub(super) const fn point(at: PositionFile) -> Self {
        Self { from: at, to: at }
    }

    pub(super) fn area(&self) -> Area {
        Area {
            from: self.from.position(),
            to: self.to.position(),
        }
    }

    pub(super) fn check(&self, at: Location, problems: &mut Problems) {
        let Self { from, to } = *self;
        check_distance(from, at, problems);
        if !self.is_a_point() {
            check_distance(to, at, problems);
        }
        if from.x > to.x || from.y > to.y {
            let message = "`from` has to be in the south-west of `to`".to_owned();
            problems.add(at, message);
        }
    }

    pub(super) const fn is_a_point(&self) -> bool {
        self.from.x == self.to.x && self.from.y == self.to.y
    }
}

pub(super) fn check_points(points: &Points, problems: &mut Problems) {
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
