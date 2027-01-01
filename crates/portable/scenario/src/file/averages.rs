//! Groups with an average number of phones or gNBs that are there, as written.

use std::time::Duration;

use rusty_core_types::collections::BTreeMap;
use schemars::JsonSchema;
use serde_json::Value;
use serde_saphyr::Location;

use super::timeline::{ActionWord, StepFile, time};
use super::user_plane::Gnbs;
use super::{File, Percent, Problems, place};
use crate::{
    Average, Name, Part, Who,
    events::Kind,
    yaml::{Node, WrongAt, Yaml},
};

/// How many are there on average: a share such as "30%", a number, or a range from which the seed
/// draws one for everybody in each round.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the forms in the schema")]
#[schemars(untagged, rename = "Average")]
pub(super) enum AverageFile {
    Fixed(HowMany),
    Range(HowManyRange),
}

#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the forms in the schema")]
#[schemars(untagged)]
pub(super) enum HowMany {
    Share(Percent),
    Number(u32),
}

/// Any from the first to the last one.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the forms in the schema")]
#[schemars(deny_unknown_fields)]
pub(super) struct HowManyRange {
    from: HowMany,
    to: HowMany,
}

fn how_many(written: &Node) -> Result<Part, WrongAt> {
    let expected = "expected a share such as 30%, a whole number such as 200, or a range such as \
                    {from: 20%, to: 40%}";
    match &written.value {
        Yaml::Plain(Value::String(text)) => Percent::try_from(text.clone())
            .map(|share| Part::Share(share.0))
            .or_else(|message| written.wrong(message)),
        Yaml::Plain(number) => {
            let number = number.as_u64().and_then(|number| number.try_into().ok());
            number.map_or_else(|| written.wrong(expected), |number| Ok(Part::Count(number)))
        }
        Yaml::Map(_) | Yaml::List(_) => written.wrong(expected),
    }
}

/// The lowest and the highest average.
fn range(written: &Node) -> Result<[Part; 2], WrongAt> {
    if !matches!(written.value, Yaml::Map(_)) {
        return how_many(written).map(|one| [one, one]);
    }
    let [Some(from), Some(to)] = written.keys(["from", "to"])? else {
        return written.wrong("a range needs both `from` and `to`");
    };
    let range = [how_many(from)?, how_many(to)?];
    match range {
        [Part::Share(from), Part::Share(to)] if from < to => Ok(range),
        [Part::Count(from), Part::Count(to)] if from < to => Ok(range),
        [Part::Share(_), Part::Share(_)] | [Part::Count(_), Part::Count(_)] => {
            written.wrong("`from` has to be less than `to`")
        }
        _ => written.wrong("`from` and `to` have to be both shares, or both numbers"),
    }
}

impl StepFile {
    pub(super) fn keeps_average(&self) -> bool {
        self.word().keeps_average()
    }

    /// How long the average takes to change.
    pub(super) fn ramp(&self) -> Duration {
        time(self.ramp.as_ref()).unwrap_or_default()
    }

    /// Reports the keys of an average in a step that keeps none.
    pub(super) fn check_average_keys(&self, problems: &mut Problems) {
        if self.keeps_average() {
            return;
        }
        for (key, found) in [
            ("average", self.average.as_ref().map(|it| it.referenced)),
            ("stay", place(self.stay.as_ref())),
            ("abrupt", place(self.abrupt.as_ref())),
            ("ramp", place(self.ramp.as_ref())),
        ] {
            if let Some(at) = found {
                problems.add(at, format!("`{key}` only belongs to `keep_online`"));
            }
        }
    }

    /// Whether some leave without a word.
    pub(super) fn is_abrupt(&self) -> bool {
        self.abrupt
            .as_ref()
            .is_some_and(|abrupt| abrupt.value.0 > 0)
    }

    /// `None` if something is missing or wrong, which has been reported then.
    pub(super) fn average(&self) -> Option<Average> {
        let [from, to] = range(self.average.as_ref()?).ok()?;
        let names = self.whom()?.into_iter().cloned();
        Some(Average {
            who: Who::all_of(names.collect()),
            from,
            to,
            are_gnbs: self.word() == ActionWord::KeepGnbsOnline,
            stay: time(self.stay.as_ref())?,
            abrupt: self.abrupt.as_ref().map_or(0, |abrupt| abrupt.value.0),
            ramp: self.ramp(),
        })
    }

    /// How often one of so many comes from this moment on, on average.
    pub(super) fn comings(&self, of: u64, left: Duration) -> u64 {
        let Some(stay) = time(self.stay.as_ref()).filter(|_| self.keeps_average()) else {
            return 0;
        };
        let most = self
            .average
            .as_ref()
            .and_then(|average| range(average).ok());
        let most = match most {
            // Nobody leaves then, and nobody comes.
            Some([_, Part::Share(0 | 100)]) | None => 0,
            Some([_, Part::Share(share)]) => u64::from(share).saturating_mul(of).div_ceil(100),
            Some([_, Part::Count(count)]) => u64::from(count),
        };
        let times = left.as_nanos().div_ceil(stay.as_nanos().max(1));
        let times = u64::try_from(times).unwrap_or(u64::MAX);
        times.saturating_mul(most)
    }

    /// Where it says for whom it is.
    fn who_place(&self) -> Location {
        place(self.who.as_ref()).unwrap_or(self.action.referenced)
    }

    /// Whether those who do it are there or away because of it, until something else changes that.
    fn decides_who_is_there(&self) -> bool {
        self.lasts.is_none()
            && matches!(
                self.word(),
                ActionWord::Register
                    | ActionWord::Deregister
                    | ActionWord::SwitchOff
                    | ActionWord::Vanish
                    | ActionWord::NetworkDeregister
                    | ActionWord::SwitchOn
                    | ActionWord::SwitchGnbOff
                    | ActionWord::Fail
            )
    }
}

impl File {
    /// Reports what is wrong with the average that a step keeps.
    pub(super) fn check_average(&self, step: &StepFile, problems: &mut Problems) {
        if !step.keeps_average() {
            return;
        }
        let at = step.action.referenced;
        for (key, is_there) in [
            ("average", step.average.is_some()),
            ("stay", step.stay.is_some()),
        ] {
            if !is_there {
                problems.add(at, format!("this step needs the key `{key}`"));
            }
        }
        let average = step.average.as_ref();
        match average.map(|average| (average, range(average))) {
            Some((_, Err((at, message)))) => problems.add(at, message),
            Some((average, Ok([_, Part::Count(count)]))) => {
                let of = step.members.of.total;
                if count > of && of > 0 {
                    let message = format!("there are only {of} of them");
                    problems.add(average.referenced, message);
                }
            }
            _ => {}
        }
        let message = "an average is for whole groups, of phones or of gNBs, so write their names \
                       here";
        let who = step.who.as_ref();
        let at = who.map_or(at, |who| who.referenced);
        if let Some(before) = &step.each_after {
            let message = "an average begins for everybody at once, so use `after` or `with` here";
            problems.add(before.referenced, message.to_owned());
        }
        // Others who cannot do it are reported elsewhere, and names that nobody has.
        let is_single = |name| matches!(self.kind_of(name), Some(Kind::Phone | Kind::Gnb));
        let names = step.whom().unwrap_or_default();
        if step.chooses() || names.into_iter().any(is_single) {
            problems.add(at, message.to_owned());
        }
    }

    /// Reports steps that go against the average of somebody: other averages, and those that make
    /// them come or go for good.
    pub(super) fn check_averages(&self, problems: &mut Problems) {
        // For each group with an average, the first step that has one, and for whom that is.
        let mut kept: BTreeMap<&Name, (&Name, Vec<&Name>)> = BTreeMap::new();
        let steps = self.timeline.iter();
        let mut steps: Vec<_> = steps.filter(|(_, step)| step.keeps_average()).collect();
        // Those that a run has already come first, because only the others can still change.
        steps.sort_by_key(|(_, step)| !problems.is_known(step.action.referenced));
        for (name, step) in steps {
            let mut groups = step.whom().unwrap_or_default();
            groups.sort();
            let other = groups.iter().find_map(|group| {
                let (other, theirs) = kept.get(group)?;
                (*theirs != groups).then_some(*other)
            });
            if let Some(other) = other {
                let message = format!(
                    "{other} keeps an average for some of these. A new average has to be for the \
                     same groups"
                );
                problems.add(step.who_place(), message);
                continue;
            }
            for &group in &groups {
                kept.entry(group).or_insert_with(|| (name, groups.clone()));
            }
        }
        if kept.is_empty() {
            return;
        }
        let mut in_the_way: BTreeMap<&Name, (&Name, &Name)> = BTreeMap::new();
        let deciding = self.timeline.iter();
        for (name, step) in deciding.filter(|(_, step)| step.decides_who_is_there()) {
            let found = if step.members.is_named {
                step.members.of.names.iter().find_map(|name| {
                    let group = self.group_of(name).or_else(|| self.gnb_group_of(name));
                    let own = kept.get_key_value(group.as_ref().unwrap_or(name))?;
                    Some((*own.0, own.1.0))
                })
            } else {
                self.kept_among_any(step, &kept)
            };
            if let Some((group, average)) = found {
                if problems.is_known(step.action.referenced) {
                    // Only the average is new then, so nobody can change the other step any more.
                    in_the_way.entry(average).or_insert((group, name));
                    continue;
                }
                let mut message = format!(
                    "{average} keeps an average of {group}, which would soon undo this. Change the \
                     average instead"
                );
                if step.word().can_end() {
                    message.push_str(", or say with `for` how long this lasts");
                }
                problems.add(step.action.referenced, message);
            }
        }
        for (average, (group, step)) in in_the_way {
            let message = format!(
                "the step {step} of the run makes some of {group} come or go, so these cannot get \
                 an average any more"
            );
            if let Some(average) = self.timeline.get(average) {
                problems.add(average.who_place(), message);
            }
        }
    }

    /// A group with an average whose phones can do this step, which can be for any phone, or for
    /// those at some gNB.
    fn kept_among_any<'a>(
        &self,
        step: &StepFile,
        kept: &BTreeMap<&'a Name, (&'a Name, Vec<&'a Name>)>,
    ) -> Option<(&'a Name, &'a Name)> {
        let mut gnbs = step.chosen_gnbs();
        if gnbs.is_empty() {
            let source = step.source().and_then(|source| self.timeline.get(source));
            gnbs = source.map_or_default(StepFile::chosen_gnbs);
        }
        let gnbs = self.with_gnbs_of_groups(&gnbs);
        let mut groups = kept.iter();
        let found = groups.find(|(name, _)| {
            let Some(group) = self.groups.get(**name) else {
                return false;
            };
            let (Gnbs::Each(own) | Gnbs::Any(own)) = group.used_gnbs(None);
            let own = self.with_gnbs_of_groups(&own);
            gnbs.is_empty() || own.iter().any(|gnb| gnbs.contains(gnb))
        });
        found.map(|(group, (average, _))| (*group, *average))
    }
}
