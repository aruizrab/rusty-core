//! Steps that send phones somewhere, or to another gNB.

use std::fmt;

use rusty_core_radio::{Area, Mobility};
use rusty_core_types::collections::BTreeMap;
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, Visitor};

use super::radio::{AreaFile, Place, PositionFile, check_distance, check_points};
use super::timeline::{ActionWord, StepFile};
use super::who::{Known, WithFirst};
use super::{File, Problems, place};
use crate::{Name, spanned::Spanned};

/// Where a step sends phones.
#[derive(Clone, JsonSchema)]
#[schemars(untagged, rename = "To")]
pub(super) enum ToFile {
    /// This gNB.
    Gnb(Name),
    /// This place.
    Position(PositionFile),
    /// A random place here.
    Area(AreaFile),
}

/// An untagged enum of Serde would not say what is wrong.
impl<'de> Deserialize<'de> for ToFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;

        impl<'de> Visitor<'de> for Any {
            type Value = ToFile;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a position such as {x: 100, y: 0}, an area such as {from: {x: 0, y: 0}, to: \
                     {x: 100, y: 50}}, or the name of a gNB in text",
                )
            }

            fn visit_str<E: Error>(self, name: &str) -> Result<ToFile, E> {
                let name = Name::try_from(name.to_owned()).map_err(E::custom)?;
                Ok(ToFile::Gnb(name))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ToFile, A::Error> {
                let first = map.next_key::<String>()?;
                let is_area = matches!(first.as_deref(), Some("from" | "to"));
                let map = MapAccessDeserializer::new(WithFirst { first, map });
                if is_area {
                    AreaFile::deserialize(map).map(ToFile::Area)
                } else {
                    PositionFile::deserialize(map).map(ToFile::Position)
                }
            }
        }

        deserializer.deserialize_any(Any)
    }
}

/// Who cannot do a step because they are nowhere, may not use its gNB, or only one at once. Steps that are for the same
/// ones share them.
#[derive(Default)]
pub(super) struct Nowhere<'a>(BTreeMap<(*const Known, bool, Option<&'a Name>), Option<String>>);

impl StepFile {
    /// How phones move after this step, if it says so without a mistake.
    pub(super) fn movement(&self) -> Option<Mobility> {
        if self.word() != ActionWord::Move {
            return None;
        }
        if let Some(mobility) = &self.mobility {
            let (area, points) = (self.area.as_ref(), self.points.as_ref());
            return mobility.value.mobility(Place { area, points });
        }
        let area = match &self.to.as_ref()?.value {
            ToFile::Gnb(_) => return None,
            ToFile::Position(position) => {
                let position = position.position();
                Area {
                    from: position,
                    to: position,
                }
            }
            ToFile::Area(area) => area.area(),
        };
        let speed = self.speed.as_ref()?.value.0;
        Some(Mobility::To { area, speed })
    }

    /// How many points phones pass after this step.
    pub(super) fn points(&self) -> usize {
        self.points.as_ref().map_or(0, |points| points.value.len())
    }

    /// The gNB in `to`.
    pub(super) fn chosen_gnb(&self) -> Option<&Name> {
        match &self.to.as_ref()?.value {
            ToFile::Gnb(name) => Some(name),
            ToFile::Position(_) | ToFile::Area(_) => None,
        }
    }

    /// Reports what does not fit together in a step that sends phones somewhere.
    fn check_way(&self, problems: &mut Problems) {
        let word = self.word();
        let at = self.action.referenced;
        let to = place(self.to.as_ref());
        let speed = place(self.speed.as_ref());
        let mobility = place(self.mobility.as_ref());
        let area = place(self.area.as_ref());
        let points = place(self.points.as_ref());
        let moves = word == ActionWord::Move;
        let needs_gnb = matches!(word, ActionWord::HandOver | ActionWord::AddSecondGnb);
        let of_places = "`move`, `hand_over` and `add_second_gnb`";
        for (key, found, allowed, only) in [
            ("to", to, moves || needs_gnb, of_places),
            ("speed", speed, moves, "`move`"),
            ("mobility", mobility, moves, "`move`"),
            ("area", area, moves, "`move`"),
            ("points", points, moves, "`move`"),
        ] {
            if let Some(at) = found
                && !allowed
            {
                problems.add(at, format!("`{key}` only belongs to {only}"));
            }
        }
        if needs_gnb && self.chosen_gnb().is_none() {
            let message = "this step needs the name of a gNB in the key `to`".to_owned();
            problems.add(to.unwrap_or(at), message);
        }
        if !moves {
            return;
        }
        match (to, mobility) {
            (None, None) => {
                let message = "this step needs the key `to`, or `mobility`".to_owned();
                problems.add(at, message);
            }
            (Some(at), Some(_)) => {
                let message = "`to` and `mobility` exclude each other, because phones stay at the \
                               place in `to`";
                problems.add(at, message.to_owned());
            }
            (Some(_), None) => self.check_to(problems),
            (None, Some(_)) => self.check_mobility(problems),
        }
    }

    /// Reports mistakes in a step that sends phones to a place.
    fn check_to(&self, problems: &mut Problems) {
        let Some(to) = &self.to else { return };
        match &to.value {
            ToFile::Gnb(_) => {
                let message = "`move` goes to a position or an area, and only `hand_over` and \
                               `add_second_gnb` to a gNB";
                problems.add(to.referenced, message.to_owned());
            }
            ToFile::Position(position) => check_distance(*position, to.referenced, problems),
            ToFile::Area(area) => area.check(to.referenced, problems),
        }
        if self.speed.is_none() {
            let message = "this step needs the key `speed`".to_owned();
            problems.add(self.action.referenced, message);
        }
        for (key, found) in [
            ("area", place(self.area.as_ref())),
            ("points", place(self.points.as_ref())),
        ] {
            if let Some(at) = found {
                problems.add(
                    at,
                    format!("`{key}` belongs to `mobility`, and not to `to`"),
                );
            }
        }
    }

    /// Reports mistakes in a step that changes how phones move.
    fn check_mobility(&self, problems: &mut Problems) {
        let Some(mobility) = &self.mobility else {
            return;
        };
        if mobility.value.is_still() {
            let message = "phones cannot be at another place at once, so write `to` and `speed` \
                           instead of `mobility`";
            problems.add(mobility.referenced, message.to_owned());
            return;
        }
        mobility.value.check(
            |key| format!("`{key}` belongs next to `mobility`"),
            problems,
        );
        if let Some(speed) = &self.speed {
            let message = "write this `speed` into `mobility`".to_owned();
            problems.add(speed.referenced, message);
        }
        let (model, needs) = mobility.value.needs();
        for (key, found) in [
            ("area", place(self.area.as_ref())),
            ("points", place(self.points.as_ref())),
        ] {
            match found {
                None if key == needs => problems.add(
                    self.action.referenced,
                    format!("the model `{model}` needs the key `{key}` in this step"),
                ),
                Some(at) if key != needs => {
                    problems.add(at, format!("`{key}` means nothing for the model `{model}`"));
                }
                _ => {}
            }
        }
        if let Some(Spanned { value, referenced }) = &self.area {
            value.check(*referenced, problems);
            if value.is_a_point() {
                let message = "there is nowhere to go in this area".to_owned();
                problems.add(*referenced, message);
            }
        }
        if let Some(points) = &self.points {
            check_points(points, problems);
        }
    }
}

impl File {
    /// Reports a step that moves phones in a way that is not possible, or phones that cannot move.
    pub(super) fn check_movement<'a>(
        &self,
        step: &'a StepFile,
        nowhere: &mut Nowhere<'a>,
        problems: &mut Problems,
    ) {
        step.check_way(problems);
        let word = step.word();
        let needs_two = matches!(
            word,
            ActionWord::AddSecondGnb | ActionWord::ReleaseSecondGnb
        );
        if !needs_two && !matches!(word, ActionWord::Move | ActionWord::HandOver) {
            return;
        }
        let has_gnb = matches!(word, ActionWord::HandOver | ActionWord::AddSecondGnb);
        let gnb = step.chosen_gnb().filter(|_| has_gnb);
        if let Some(gnb) = gnb
            && !self.gnbs.contains_key(gnb)
        {
            let at = place(step.to.as_ref()).unwrap_or(step.action.referenced);
            problems.add(at, self.no_gnb(gnb));
            return;
        }
        let who = &step.members;
        let known = (nowhere.0).entry((std::ptr::from_ref(&*who.of), needs_two, gnb));
        let message = known.or_insert_with(|| {
            if who.is_named {
                let mut names = who.of.names.iter();
                return names.find_map(|name| self.why_stuck(name, needs_two, gnb));
            }
            // It can be any phone, and those who cannot say so during the run. So one group is enough.
            let groups = self.groups.iter().filter(|(_, it)| it.place().is_some());
            let mut why = Some(NOBODY.to_owned());
            for (name, _) in groups {
                why = Some(self.why_stuck(name, needs_two, gnb)?);
            }
            why
        });
        if let Some(message) = message {
            let at = step.who.as_ref().map(|who| who.referenced);
            problems.add(at.unwrap_or(step.action.referenced), message.clone());
        }
    }

    /// Why this phone or group cannot move, go to this gNB or use two of them. Names that nobody has are
    /// reported elsewhere.
    fn why_stuck(&self, name: &Name, needs_two: bool, gnb: Option<&Name>) -> Option<String> {
        if self.phones.contains_key(name) {
            return Some(format!(
                "{name} is nowhere, because it has no `position`, `area` or `points`"
            ));
        }
        let group = match self.groups.get(name) {
            Some(group) => group,
            None => self.groups.get(&self.group_of(name)?)?,
        };
        if group.is_listed && group.place().is_none() {
            return Some(format!(
                "{name} is nowhere, because it has no `position`, `area` or `points`"
            ));
        }
        if group.place().is_none() {
            return Some(format!(
                "{name} is nowhere, because its group has no `area` or `points`"
            ));
        }
        if needs_two && group.two_gnbs.as_ref().is_none_or(|it| it.value.0 == 0) {
            let reason = match (group.is_listed, &group.two_gnbs) {
                (true, _) => "it does not have `two_gnbs: true`",
                (false, Some(_)) => "`two_gnbs` of its group is 0%",
                (false, None) => "its group does not say so with `two_gnbs`",
            };
            return Some(format!("{name} cannot use two gNBs, because {reason}"));
        }
        let gnb = gnb.filter(|gnb| !group.uses(gnb))?;
        Some(format!(
            "{name} cannot use {gnb}, which is not in {} `gnbs`{}",
            if group.is_listed { "its" } else { "the" },
            if group.is_listed { "" } else { " of its group" },
        ))
    }
}

const NOBODY: &str = "no phone has a place, because no phone has `position`, and no phone or group `area` or `points`";
