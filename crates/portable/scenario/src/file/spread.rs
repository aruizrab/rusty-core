//! How a step spreads over those who do it, as written.

use std::time::Duration;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Spanned;

use super::place;
use super::timeline::{For, StepFile, time};
use super::who::{check_count, check_share};
use super::{File, Percent, Problems, Time, present, without_default};
use crate::{Part, Repeat, Spread, Stage};

/// The most rounds of two steps that are compared with each other. Nobody has more of them.
const MOST_ROUNDS: u32 = 1_000_000;

/// One of the parts in which a step happens. It has either `share` or `count`.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Stage")]
pub(super) struct StageFile {
    /// The share of all who have done the step after this stage, such as "10%". More than after
    /// the one before.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Percent", transform = without_default)]
    share: Option<Spanned<Percent>>,
    /// How many have done the step after this stage. More than after the one before.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    count: Option<Spanned<u32>>,
    /// How long after the stage before it begins. The first one has none.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    wait: Option<Spanned<Time>>,
    /// Those of this stage do it one after the other, with this time in between.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    gap: Option<Spanned<Time>>,
    /// Each one does it at a random time of its own before this much has passed.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    over: Option<Spanned<Time>>,
}

fn spread(gap: Option<&Spanned<Time>>, over: Option<&Spanned<Time>>) -> Spread {
    let gap = time(gap).map(Spread::Gap);
    let over = time(over).map(Spread::Over);
    gap.or(over).unwrap_or_default()
}

/// Reports a queue that is also at random times.
fn check_exclusive(
    gap: Option<&Spanned<Time>>,
    over: Option<&Spanned<Time>>,
    problems: &mut Problems,
) {
    if let (Some(gap), Some(_)) = (gap, over) {
        let message = "`gap` and `over` exclude each other".to_owned();
        problems.add(gap.referenced, message);
    }
}

pub(super) fn check_more_than_zero(
    key: &str,
    found: Option<&Spanned<Time>>,
    problems: &mut Problems,
) {
    if let Some(found) = found.filter(|found| found.value.0.is_zero()) {
        let message = format!("`{key}` has to be more than zero");
        problems.add(found.referenced, message);
    }
}

impl StageFile {
    fn spread(&self) -> Spread {
        spread(self.gap.as_ref(), self.over.as_ref())
    }

    fn wait(&self) -> Duration {
        time(self.wait.as_ref()).unwrap_or_default()
    }

    fn until(&self) -> Option<Part> {
        let share = self.share.as_ref().map(|share| Part::Share(share.value.0));
        let count = self.count.as_ref().map(|count| Part::Count(count.value));
        share.or(count)
    }

    /// `None` if something is missing, which has been reported then.
    fn into_stage(self) -> Option<Stage> {
        Some(Stage {
            until: self.until()?,
            wait: self.wait(),
            spread: self.spread(),
        })
    }
}

/// The longest that so many take to begin. `None` if only the run knows how many they are, and
/// that matters.
fn longest(spread: Spread, most: Option<u32>) -> Option<Duration> {
    match spread {
        Spread::Gap(_) => most.map(|most| spread.longest(most)),
        Spread::Together | Spread::Over(_) => Some(spread.longest(1)),
    }
}

impl StepFile {
    pub(super) fn spread(&self) -> Spread {
        spread(self.gap.as_ref(), self.over.as_ref())
    }

    /// The time from the beginning of a round until the last one of so many has begun. See
    /// [`longest`].
    pub(super) fn length(&self, most: Option<u32>) -> Option<Duration> {
        let Some(stages) = &self.stages else {
            return longest(self.spread(), most);
        };
        let waits = stages.value.iter().map(StageFile::wait);
        let waits = waits.fold(Duration::ZERO, Duration::saturating_add);
        let last = stages.value.last().map(StageFile::spread);
        let numbers = stages.value.iter().rev().map(|stage| match stage.until() {
            Some(Part::Count(count)) => Some(count),
            _ => None,
        });
        let numbers: Vec<_> = numbers.take(2).flatten().collect();
        let most = match numbers[..] {
            [last] => Some(last),
            [last, before] => Some(last.saturating_sub(before)),
            // Even those of a small share can be many by chance.
            _ => most,
        };
        let last = longest(last.unwrap_or_default(), most)?;
        Some(waits.saturating_add(last))
    }

    /// Whether everybody who is chosen does it.
    pub(super) fn reaches_all(&self, of: u32) -> bool {
        let last = self.stages.as_ref().map(|stages| stages.value.last());
        match last.map(|stage| stage.and_then(StageFile::until)) {
            None => true,
            Some(Some(Part::Share(share))) => share == 100,
            Some(Some(Part::Count(count))) => count >= of,
            Some(None) => false,
        }
    }

    /// The time from one round to the next, if the step repeats. A phone that misbehaves does so
    /// by itself.
    pub(super) fn repeat(&self) -> Option<Repeat> {
        let every = time(self.every.as_ref()).filter(|every| !every.is_zero())?;
        self.word().misbehavior().is_none().then(|| Repeat {
            every,
            times: self.times.as_ref().map(|times| times.value),
        })
    }

    /// How many rounds begin before the run stops. At least one.
    pub(super) fn all_rounds(&self, stop: Duration) -> u64 {
        let Some(Repeat { every, times }) = self.repeat() else {
            return 1;
        };
        let left = stop.saturating_sub(self.at.value.0).as_nanos();
        let rounds = u64::try_from(left.div_ceil(every.as_nanos())).unwrap_or(u64::MAX);
        rounds.min(times.map_or(u64::MAX, u64::from)).max(1)
    }

    /// The same, but no more than have a number.
    pub(super) fn rounds(&self, stop: Duration) -> u32 {
        u32::try_from(self.all_rounds(stop)).unwrap_or(u32::MAX)
    }

    /// When the round with this number, from 0, begins.
    pub(super) fn round(&self, number: u32) -> Duration {
        let every = self.repeat().map_or_default(|repeat| repeat.every);
        self.at.value.0.saturating_add(every.saturating_mul(number))
    }

    /// Whether both are there at the same moment at some time.
    pub(super) fn overlaps(&self, other: &Self, stop: Duration) -> bool {
        let rounds = [self, other].map(|step| step.rounds(stop));
        let span = |step: &Self, round| {
            let begins = step.round(round);
            let lasts = time(step.lasts.as_ref()).unwrap_or(Duration::MAX);
            (begins, begins.saturating_add(lasts))
        };
        let (mut one, mut two) = (0, 0);
        for _ in 0..MOST_ROUNDS {
            if one >= rounds[0] || two >= rounds[1] {
                break;
            }
            let (first, second) = (span(self, one), span(other, two));
            if first.0 < second.1 && second.0 < first.1 {
                return true;
            }
            if first.1 <= second.1 {
                one += 1;
            } else {
                two += 1;
            }
        }
        false
    }

    pub(super) fn into_stages(stages: Option<Spanned<Vec<StageFile>>>) -> Option<Vec<Stage>> {
        let stages = stages.map_or_default(|stages| stages.value);
        stages.into_iter().map(StageFile::into_stage).collect()
    }

    fn check_stages(&self, most: Option<u32>, problems: &mut Problems) {
        let Some(stages) = &self.stages else { return };
        if stages.value.is_empty() {
            let message = "`stages` needs at least one stage".to_owned();
            problems.add(stages.referenced, message);
        }
        let mut before: Option<&StageFile> = None;
        // How many are in that one.
        let mut size = None;
        for stage in &stages.value {
            check_exclusive(stage.gap.as_ref(), stage.over.as_ref(), problems);
            for (key, found) in [
                ("gap", &stage.gap),
                ("over", &stage.over),
                ("wait", &stage.wait),
            ] {
                check_more_than_zero(key, found.as_ref(), problems);
            }
            check_share(stage.share.as_ref(), most, problems);
            check_count(stage.count.as_ref(), most, problems);
            let at = place(stage.share.as_ref()).or_else(|| place(stage.count.as_ref()));
            let own_place = at
                .or_else(|| place(stage.wait.as_ref()))
                .or_else(|| place(stage.gap.as_ref()))
                .or_else(|| place(stage.over.as_ref()))
                .unwrap_or(stages.referenced);
            let message = match (&stage.share, &stage.count) {
                (Some(_), Some(_)) => Some("`share` and `count` exclude each other"),
                (None, None) => Some("this stage needs the key `share` or `count`"),
                _ => before.and_then(|before| does_not_rise(before, stage)),
            };
            if let Some(message) = message {
                problems.add(own_place, message.to_owned());
            }
            match (before, &stage.wait) {
                (None, Some(wait)) => {
                    let message = "the first stage begins with the step, so it has no `wait`";
                    problems.add(wait.referenced, message.to_owned());
                }
                (Some(_), None) => {
                    let message = "this stage needs the key `wait`, the time since the one before";
                    problems.add(own_place, message.to_owned());
                }
                (Some(before), Some(wait)) => {
                    let is_over = longest(before.spread(), size);
                    if is_over.is_some_and(|is_over| is_over >= wait.value.0)
                        && !wait.value.0.is_zero()
                    {
                        let message = "the stage before is not over by then";
                        problems.add(wait.referenced, message.to_owned());
                    }
                }
                (None, None) => {}
            }
            size = number_in(stage, before, most);
            before = Some(stage);
        }
    }

    /// Reports keys that need another one, or exclude it.
    pub(super) fn check_spreading_keys(&self, problems: &mut Problems) {
        check_exclusive(self.gap.as_ref(), self.over.as_ref(), problems);
        if let (Some(times), None) = (&self.times, &self.every) {
            let message = "`times` needs the key `every`, the time from one to the next";
            problems.add(times.referenced, message.to_owned());
        }
        let ends = matches!(
            self.word().is_for(),
            For::Links | For::Function(_) | For::Limits
        );
        if let (Some(every), None) = (&self.every, &self.lasts)
            && ends
        {
            let message =
                "`every` needs the key `for` here, or the first round would never be over";
            problems.add(every.referenced, message.to_owned());
        }
        if self.stages.is_some() {
            for (key, found, instead) in [
                ("gap", place(self.gap.as_ref()), true),
                ("over", place(self.over.as_ref()), true),
                ("every", place(self.every.as_ref()), false),
                ("times", place(self.times.as_ref()), false),
            ] {
                let Some(at) = found else { continue };
                let mut message = format!("`stages` and `{key}` exclude each other");
                if instead {
                    message.push_str(", but each stage can have its own");
                }
                problems.add(at, message);
            }
        }
    }
}

impl File {
    /// Reports times with which not all do it during the run, or not in turns.
    pub(super) fn check_spread(&self, step: &StepFile, problems: &mut Problems) {
        let end = self.stop.at.0;
        let most = self.most(step);
        step.check_stages(most, problems);
        let begins = step.at.value.0;
        let repeats = step.times.as_ref().is_none_or(|times| times.value > 1);
        if let Some(every) = step
            .every
            .as_ref()
            .filter(|every| repeats && !every.value.0.is_zero())
        {
            let whole = match step.spread() {
                Spread::Together => time(step.lasts.as_ref()).map(|lasts| ("`for`", lasts)),
                Spread::Gap(_) => {
                    let queue = longest(step.spread(), most);
                    queue.map(|queue| ("the whole queue of `gap`", queue))
                }
                Spread::Over(time) => Some(("`over`", time)),
            };
            if let Some((key, whole)) = whole
                && whole > every.value.0
            {
                let message =
                    format!("{key} cannot take longer than `every`, or rounds would overlap");
                problems.add(every.referenced, message);
            }
        }
        if begins >= end {
            // This has been reported already.
            return;
        }
        let last_round = match step.repeat() {
            Some(Repeat {
                times: Some(times), ..
            }) => step.round(times.saturating_sub(1)),
            _ => begins,
        };
        let length = step.length(most).unwrap_or_default();
        if last_round >= end {
            let message = "the run stops before the last round of this step. Without `times`, it \
                           repeats until then";
            let at = step.times.as_ref().map(|times| times.referenced);
            problems.add(at.unwrap_or(step.at.referenced), message.to_owned());
        } else if last_round.saturating_add(length) >= end {
            let of = if step.word().is_for() == For::Phones {
                "phones"
            } else {
                "nodes"
            };
            let message = format!("the run stops before all of these {of} have done this");
            problems.add(step.at.referenced, message);
        }
    }
}

/// About how many are in this stage, if the file says it.
fn number_in(stage: &StageFile, before: Option<&StageFile>, most: Option<u32>) -> Option<u32> {
    let before = before.and_then(StageFile::until);
    match (before, stage.until()?) {
        (Some(Part::Count(before)), Part::Count(own)) => Some(own.saturating_sub(before)),
        (_, Part::Count(own)) => Some(own),
        (before, Part::Share(own)) => {
            let before = match before {
                Some(Part::Share(before)) => before,
                _ => 0,
            };
            let share = u64::from(own.saturating_sub(before));
            let number = u64::from(most?).saturating_mul(share).div_ceil(100);
            u32::try_from(number).ok()
        }
    }
}

/// What is wrong with a stage that does not have more than the one before it.
fn does_not_rise(before: &StageFile, stage: &StageFile) -> Option<&'static str> {
    match (before.until()?, stage.until()?) {
        (Part::Share(before), Part::Share(own)) if own > before => None,
        (Part::Count(before), Part::Count(own)) if own > before => None,
        (Part::Share(_), Part::Share(_)) | (Part::Count(_), Part::Count(_)) => Some(
            "a stage says how many have done the step by then, so it needs more than the one \
             before it",
        ),
        _ => Some("all stages have to use `share`, or all `count`"),
    }
}
