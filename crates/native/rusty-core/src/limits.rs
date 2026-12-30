//! What a run on the command line may use, as options say it.

use std::ffi::OsString;
use std::fmt;
use std::time::{Duration, Instant};

use rusty_core_control as control;
use rusty_core_dataset::{Moment, ReachedLimit};
use rusty_core_node::{Observer, Time};
use rusty_core_playback::{Budget, Meter, advance_within};
use rusty_core_scenario::{Growth, Size, duration};
use rusty_core_setup::{AnyNode, Network, describe_size, memory_besides, memory_of, named_phones};

use crate::record::Recording;

/// Steps between two looks at the clock and the size of the recording.
const SLICE: u32 = 1_000;

/// The limits of one run. Without one, it may use anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RunLimits {
    phones: Option<u64>,
    events: Option<u64>,
    time: Option<Duration>,
    memory_mib: Option<u64>,
    recording_mib: Option<u64>,
    /// What the run needs besides its phones and what is on its way, if that counts.
    besides: u64,
}

impl RunLimits {
    /// Takes these options out of the arguments of a command, wherever they are. The error says what is
    /// wrong with them.
    pub(crate) fn take(args: &[OsString]) -> Result<(Self, Vec<OsString>), String> {
        let mut limits = Self::default();
        let mut others = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let name = arg.to_str().unwrap_or_default();
            // `--max-events=5` is the same as `--max-events 5`.
            let (name, same_word) = name.split_once('=').map_or((name, None), |(name, value)| {
                (name, Some(OsString::from(value)))
            });
            let mut next = || same_word.as_ref().or_else(|| args.next());
            let count = match name {
                "--max-phones" => &mut limits.phones,
                "--max-events" => &mut limits.events,
                "--max-memory-mib" => &mut limits.memory_mib,
                "--max-recording-mib" => &mut limits.recording_mib,
                "--max-time" => {
                    let time = duration(value(name, next())?)
                        .map_err(|error| format!("{name}: {error}"))?;
                    if time.is_zero() {
                        return Err(format!("{name} has to be more than nothing"));
                    }
                    if limits.time.replace(time).is_some() {
                        return Err(twice(name));
                    }
                    continue;
                }
                _ => {
                    others.push(arg.clone());
                    continue;
                }
            };
            let text = value(name, next())?;
            let number = text.parse().ok().filter(|number| *number > 0);
            let number = number.ok_or_else(|| {
                format!("{name} {text}: expected a whole number from 1 on, such as 1000")
            })?;
            if count.replace(number).is_some() {
                return Err(twice(name));
            }
        }
        Ok((limits, others))
    }

    /// Refuses a scenario that is too large, if possible before it takes any memory, or else returns the limits
    /// of a run of it. What else is wrong with it is for others to say.
    pub(crate) fn check(&self, yaml: &str) -> Result<Self, String> {
        if self.phones.is_none() && self.memory_mib.is_none() {
            return Ok(*self);
        }
        // Reading it takes most of what the text needs.
        self.check_memory(&Size::default(), yaml.len())?;
        let size = Growth::start(yaml).map_or_else(|_| Size::default(), |growth| growth.size());
        let phones = size.phones;
        if let Some(most) = self.phones.filter(|most| phones > *most) {
            return Err(format!(
                "the scenario has {}, and the limit is {most}",
                named_phones(phones)
            ));
        }
        self.check_memory(&size, yaml.len())?;
        Ok(Self {
            besides: memory_besides(&size, yaml.len()),
            ..*self
        })
    }

    fn check_memory(&self, size: &Size, text: usize) -> Result<(), String> {
        let needs = memory_of(size, text);
        match self.memory_mib.filter(|most| needs > octets(*most)) {
            Some(most) => Err(format!(
                "the scenario has {}, which need about {} MiB of memory, and the limit is {most}",
                describe_size(size, text),
                needs.div_ceil(1 << 20)
            )),
            None => Ok(()),
        }
    }

    /// Runs a simulation up to `end`, or until it reaches a limit. Then the recording says so, and
    /// this returns why the run did not go on.
    pub(crate) fn run(
        &self,
        simulation: &mut Network,
        end: Time,
        recording: Option<&mut Recording>,
        mut observer: impl Observer<AnyNode>,
    ) -> Result<(), Stopped> {
        let mut recording = recording;
        if *self == Self::default() {
            match recording {
                Some(recording) => {
                    let mut observers = (observer, recording.observer());
                    simulation.run_until(end, &mut observers);
                }
                None => simulation.run_until(end, &mut observer),
            }
            return Ok(());
        }
        let started = Instant::now();
        let mut meter = Meter::new(self.budget());
        meter.count_besides(self.besides);
        let limit = loop {
            let slice = match &mut recording {
                Some(recording) => {
                    let mut observers = (&mut observer, recording.observer());
                    advance_within(simulation, end, SLICE, &mut meter, &mut observers)
                }
                None => advance_within(simulation, end, SLICE, &mut meter, &mut observer),
            };
            match slice {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(limit) => break limit,
            }
            let too_large = recording.as_mut().and_then(|it| self.too_large(it));
            if let Some(limit) = meter.after(started.elapsed()).or(too_large) {
                break limit;
            }
        };
        if let Some(recorder) = recording.and_then(Recording::recorder) {
            recorder.stopped_at(Moment {
                time: simulation.now(),
                next_event: simulation.next_event(),
            });
            recorder.reached(limit);
        }
        Err(Stopped(limit))
    }

    /// The limit of the size of a recording, or of the memory for what it still has to write, if this one
    /// has reached it.
    pub(crate) fn too_large(&self, recording: &mut Recording) -> Option<ReachedLimit> {
        if self.recording_mib.is_none() && self.memory_mib.is_none() {
            return None;
        }
        recording.flush();
        let size = recording.size();
        let most = self.recording_mib.map(octets);
        if let Some(most) = most.filter(|most| size.octets() >= *most) {
            return Some(ReachedLimit::RecordingOctets(most));
        }
        let most = self.memory_mib.map(octets)?;
        (size.memory() > most).then_some(ReachedLimit::MemoryOctets(most))
    }

    fn budget(&self) -> Budget {
        Budget {
            events: self.events,
            time: self.time,
            memory: self.memory_mib.map(octets),
            waiting: None,
        }
    }

    /// The same for a core of the control API that somebody has for themselves.
    pub(crate) fn of_core(&self) -> control::Limits {
        let none = control::Limits::NONE;
        let phones = self
            .phones
            .map(|most| u32::try_from(most).unwrap_or(u32::MAX));
        control::Limits {
            phones: phones.unwrap_or(none.phones),
            events: self.events.unwrap_or(none.events),
            time: self.time.unwrap_or(none.time),
            memory_octets: self.memory_mib.map_or(none.memory_octets, octets),
            ..none
        }
    }
}

/// The options again, in one order, so that two runs with the same limits have the same text.
impl fmt::Display for RunLimits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            phones,
            events,
            time,
            memory_mib,
            recording_mib,
            besides: _,
        } = *self;
        let time = time.map(shortest);
        let count = |count: Option<u64>| count.map(|count| count.to_string());
        let options = [
            ("--max-phones", count(phones)),
            ("--max-events", count(events)),
            ("--max-time", time),
            ("--max-memory-mib", count(memory_mib)),
            ("--max-recording-mib", count(recording_mib)),
        ];
        let options = options.into_iter();
        let options = options.filter_map(|(name, value)| Some(format!("{name} {}", value?)));
        f.write_str(&options.collect::<Vec<_>>().join(" "))
    }
}

/// Why a run did not go on to its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stopped(pub(crate) ReachedLimit);

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the run has reached the limit of {}", self.0)
    }
}

/// The time in the largest unit in which it is a whole number.
fn shortest(time: Duration) -> String {
    let nanoseconds = time.as_nanos();
    let units = [
        ("h", 3_600_000_000_000),
        ("min", 60_000_000_000),
        ("s", 1_000_000_000),
        ("ms", 1_000_000),
        ("us", 1_000),
    ];
    let whole = units
        .into_iter()
        .find(|(_, unit)| nanoseconds.is_multiple_of(*unit));
    let (name, unit) = whole.unwrap_or(("ns", 1));
    format!("{}{name}", nanoseconds / unit)
}

const fn octets(mebibytes: u64) -> u64 {
    mebibytes.saturating_mul(1 << 20)
}

fn value<'a>(name: &str, value: Option<&'a OsString>) -> Result<&'a str, String> {
    let value = value.and_then(|value| value.to_str());
    let value = value.filter(|value| !value.is_empty() && !value.starts_with("--"));
    value.ok_or_else(|| format!("{name} needs a value"))
}

fn twice(name: &str) -> String {
    format!("{name} is there twice")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(words: &str) -> Result<(RunLimits, Vec<String>), String> {
        let args: Vec<OsString> = words.split_whitespace().map(Into::into).collect();
        let (limits, others) = RunLimits::take(&args)?;
        let others = others.into_iter().map(|it| it.into_string().unwrap());
        Ok((limits, others.collect()))
    }

    #[test]
    fn options_can_be_anywhere() {
        let all = "--max-phones 1 a.yaml --max-events 2 --max-time 3min b --max-memory-mib 4 \
                   --max-recording-mib 5";
        let (limits, others) = take(all).unwrap();
        let expected = RunLimits {
            phones: Some(1),
            events: Some(2),
            time: Some(Duration::from_mins(3)),
            memory_mib: Some(4),
            recording_mib: Some(5),
            besides: 0,
        };
        assert_eq!(limits, expected);
        assert_eq!(others, ["a.yaml", "b"]);
        let (again, others) = take(&limits.to_string()).unwrap();
        assert_eq!((again, others), (limits, Vec::new()));
        let with_signs = all.replace("--max-events 2", "--max-events=2");
        let with_signs = with_signs.replace("--max-time 3min", "--max-time=3min");
        assert_eq!(take(&with_signs).unwrap(), take(all).unwrap());
        let (none, others) = take("a.yaml --other").unwrap();
        assert_eq!(none, RunLimits::default());
        assert_eq!(others, ["a.yaml", "--other"]);
    }

    #[test]
    fn as_many_phones_as_the_limits_say_are_fine() {
        let example = include_str!("../../../../scenarios/two-groups.yaml");
        // With the 30 of the other group they are 1024, and each needs 11 KiB.
        let yaml = example.replace("count: 20", "count: 994");
        let check = |words: &str| take(words).unwrap().0.check(&yaml);
        assert!(check("--max-phones 1024 --max-memory-mib 12").is_ok());
        let refused = check("--max-phones 1023").unwrap_err();
        assert_eq!(
            refused,
            "the scenario has 1024 phones, and the limit is 1023"
        );
        let refused = check("--max-memory-mib 11").unwrap_err();
        assert!(refused.contains("need about 12 MiB"), "{refused}");
    }

    #[test]
    fn wrong_options_say_what_is_wrong() {
        for (words, expected) in [
            ("--max-events", "--max-events needs a value"),
            ("--max-events --max-time 1s", "--max-events needs a value"),
            ("--max-events=", "--max-events needs a value"),
            (
                "--max-events=1 --max-events 1",
                "--max-events is there twice",
            ),
            ("--max-events 0", "--max-events 0: expected a whole number"),
            (
                "--max-phones -1",
                "--max-phones -1: expected a whole number",
            ),
            (
                "--max-events 1 --max-events 1",
                "--max-events is there twice",
            ),
            ("--max-time 1s --max-time 1s", "--max-time is there twice"),
            ("--max-time 0s", "--max-time has to be more than nothing"),
            ("--max-time 5", "--max-time: invalid time \"5\""),
        ] {
            let problem = take(words).unwrap_err();
            assert!(problem.starts_with(expected), "{problem}");
        }
    }
}
