//! Whether a dataset is valid: it is complete, and what the scenario asked for happened.
//!
//! [`Seen`] watches the run while it is recorded. At the end, [`Seen::judge`] makes the report
//! that `validation.json` holds. `docs/datasets.md` says what each check means.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_node::{EventKind, FaultEffect, NodeId, RunEvent, Time};
use rusty_core_setup::{Event, Message, Simulation, TIMELINE, Timer};
use rusty_core_ue as ue;
use serde::Serialize;

use crate::manifest::Moment;
use crate::node_name;

/// Version of the report.
const FORMAT: u32 = 1;

/// How many of the things that one check found are named. There can be one for each phone.
const NAMED: usize = 100;

/// How many messages a capture file has.
pub(crate) struct Captured {
    pub file: &'static str,
    pub interface: &'static str,
    pub messages: u64,
}

/// What a phone said that it could not do.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Undone {
    Ping,
    OpenSession,
    CloseSession,
    Leave,
    Replay,
    Burst,
}

impl Undone {
    const fn text(self) -> &'static str {
        match self {
            Self::Ping => "could not send a ping",
            Self::OpenSession => "could not open a data session",
            Self::CloseSession => "could not close a data session",
            Self::Leave => "was told to leave, but was not registered",
            Self::Replay => "had nothing to replay",
            Self::Burst => "could not send a burst of its traffic",
        }
    }

    const fn of(event: &ue::Event) -> Option<Self> {
        Some(match event {
            ue::Event::PingNotSent { .. } => Self::Ping,
            ue::Event::SessionNotOpened { .. } => Self::OpenSession,
            ue::Event::SessionNotClosed { .. } => Self::CloseSession,
            ue::Event::NothingToLeave => Self::Leave,
            ue::Event::NothingToReplay => Self::Replay,
            ue::Event::BurstNotSent { .. } => Self::Burst,
            _ => return None,
        })
    }
}

/// What has to be remembered of a run.
#[derive(Default)]
pub(crate) struct Seen {
    /// When the last step was given, and how many were given then. The timeline gives its steps in
    /// the order of their times, so this says which were given without keeping each of them.
    given: Option<(Time, u64)>,
    /// The numbers of the faults that struck something.
    struck: BTreeSet<u32>,
    /// The ends of an N2 association that has carried something since it was last cut.
    associated: BTreeSet<NodeId>,
    /// What phones could not do: when first, and how often.
    undone: BTreeMap<(NodeId, Undone), (Time, u64)>,
    /// How many messages were sent on each interface.
    sent: BTreeMap<&'static str, u64>,
}

impl Seen {
    pub(crate) fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Sent { .. } if event.node == TIMELINE => match &mut self.given {
                Some((time, count)) if *time == event.time => *count += 1,
                _ => self.given = Some((event.time, 1)),
            },
            EventKind::Sent { to, message } if matches!(message.with_keys(), Message::N2(_)) => {
                self.associated.extend([event.node, *to]);
            }
            EventKind::Fault { fault, effect } => {
                // To cut what nothing has set up since the last cut does nothing.
                let is_idle = matches!(effect, FaultEffect::Disconnected { .. })
                    && !self.associated.remove(&event.node);
                if !is_idle {
                    self.struck.insert(*fault);
                }
            }
            EventKind::Reported(Event::Phone(report)) => {
                if let Some(undone) = Undone::of(report) {
                    let entry = self.undone.entry((event.node, undone));
                    entry.or_insert((event.time, 0)).1 += 1;
                }
            }
            _ => {}
        }
    }

    /// A message was added to the event table as one on this interface.
    pub(crate) fn sent(&mut self, interface: Option<&'static str>) {
        if let Some(interface) = interface {
            *self.sent.entry(interface).or_default() += 1;
        }
    }

    /// `stopped` is where the run ended, if that was before its scenario did. `end` is the
    /// simulation as it is now, and absent for a core for radios outside.
    pub(crate) fn judge(
        &self,
        captured: &[Captured],
        stopped: Option<Moment>,
        end: Option<&Simulation>,
        names: &BTreeMap<NodeId, String>,
    ) -> Report {
        let recording = self.recording(captured, stopped);
        let (steps, faults, outcome) = match end {
            Some(end) => (
                self.steps(end, names),
                self.faults(end),
                outcome(end, stopped),
            ),
            None => Default::default(),
        };
        let checks = Checks {
            recording,
            steps,
            faults,
            outcome,
        };
        let valid = checks
            .all()
            .iter()
            .all(|(_, check)| check.result != Verdict::Failed);
        Report {
            format: FORMAT,
            valid,
            checks,
        }
    }

    fn recording(&self, captured: &[Captured], stopped: Option<Moment>) -> Check {
        let mut problems = Found::default();
        if let Some(moment) = stopped {
            problems.add(|| {
                let at = moment.time;
                format!("the run was stopped at {at} s, before its scenario ended")
            });
        }
        for capture in captured {
            let Captured {
                file,
                interface,
                messages,
            } = capture;
            let rows = self.sent.get(interface).copied().unwrap_or(0);
            if *messages != rows {
                problems.add(|| {
                    format!(
                        "{file} has {messages} messages, and the event table has {rows} on \
                         {interface}"
                    )
                });
            }
        }
        Check::new(problems, Found::default())
    }

    /// Every step has to be given. What a phone then could not do counts against the dataset
    /// only if no fault can be why.
    fn steps(&self, end: &Simulation, names: &BTreeMap<NodeId, String>) -> Check {
        let mut problems = Found::default();
        let mut notes = Found::default();
        // Steps of the same time are given in the order in which the simulation has them.
        let (last, mut left) = self
            .given
            .map_or((None, 0), |(time, count)| (Some(time), count));
        for (at, node, command) in end.steps() {
            let ran = match last {
                Some(last) if at == last && left > 0 => {
                    left -= 1;
                    true
                }
                Some(last) => at < last,
                None => false,
            };
            if !ran {
                problems.add(|| {
                    let node = node_name(names, node);
                    let step = command.step_name();
                    format!("the step `{step}` for {node} at {at} s never ran")
                });
            }
        }
        let has_faults = !end.faults.is_empty();
        for (&(node, undone), &(first, times)) in &self.undone {
            // The core is not to serve these, so they cannot do most of what they are told.
            if end.refused.contains(&node) {
                continue;
            }
            // Nobody can say what a phone can do once it has misbehaved. That it has nothing to
            // replay is about the step itself.
            let is_open =
                has_faults || (end.unpredictable.contains(&node) && undone != Undone::Replay);
            let found = if is_open { &mut notes } else { &mut problems };
            found.add(|| {
                let (node, text) = (node_name(names, node), undone.text());
                let often = if times == 1 {
                    String::new()
                } else {
                    format!(", {times} times in all")
                };
                format!("{node} {text} at {first} s{often}")
            });
        }
        Check::new(problems, notes)
    }

    fn faults(&self, end: &Simulation) -> Check {
        let mut problems = Found::default();
        for (name, number) in end.faults.iter().zip(0..) {
            if !self.struck.contains(&number) {
                problems.add(|| format!("fault `{name}` struck nothing"));
            }
        }
        Check::new(problems, Found::default())
    }
}

/// Whether the run ended as its scenario says. A run that was stopped did not get there.
fn outcome(end: &Simulation, stopped: Option<Moment>) -> Check {
    if stopped.is_some() {
        return Check::default();
    }
    let mut found = Found::default();
    for wrong in end.outcome().1 {
        found.add(|| wrong);
    }
    // With faults, nobody can say what should happen.
    if end.faults.is_empty() {
        Check::new(found, Found::default())
    } else {
        Check::new(Found::default(), found)
    }
}

/// What a check found: the first of them, and how many there are.
#[derive(Default)]
struct Found {
    named: Vec<String>,
    count: u64,
}

impl Found {
    fn add(&mut self, text: impl FnOnce() -> String) {
        if self.named.len() < NAMED {
            self.named.push(text());
        }
        self.count += 1;
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Passed,
    Failed,
    #[default]
    NotChecked,
}

#[derive(Default, Serialize)]
struct Check {
    result: Verdict,
    /// Why the dataset is not valid.
    problems: Vec<String>,
    problem_count: u64,
    /// What differs from the scenario without making the dataset invalid.
    notes: Vec<String>,
    note_count: u64,
}

impl Check {
    fn new(problems: Found, notes: Found) -> Self {
        Self {
            result: if problems.count == 0 {
                Verdict::Passed
            } else {
                Verdict::Failed
            },
            problems: problems.named,
            problem_count: problems.count,
            notes: notes.named,
            note_count: notes.count,
        }
    }
}

#[derive(Serialize)]
struct Checks {
    recording: Check,
    steps: Check,
    faults: Check,
    outcome: Check,
}

impl Checks {
    const fn all(&self) -> [(&'static str, &Check); 4] {
        [
            ("recording", &self.recording),
            ("steps", &self.steps),
            ("faults", &self.faults),
            ("outcome", &self.outcome),
        ]
    }
}

/// The content of `validation.json`.
#[derive(Serialize)]
pub(crate) struct Report {
    format: u32,
    valid: bool,
    checks: Checks,
}

impl Report {
    /// A line for each check that failed, with its first problem.
    pub(crate) fn problems(&self) -> Vec<String> {
        let checks = self.checks.all().into_iter();
        let failed = checks.filter(|(_, check)| check.result == Verdict::Failed);
        let lines = failed.map(|(name, check)| {
            let first = check.problems.first().map_or("", String::as_str);
            match check.problem_count {
                0 | 1 => format!("{name}: {first}"),
                count => format!("{name}: {first}, and {} more", count - 1),
            }
        });
        lines.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No scenario leads to this, because the same code writes both.
    #[test]
    fn a_capture_that_differs_from_the_table_makes_a_dataset_invalid() {
        let mut seen = Seen::default();
        seen.sent(Some("n2"));
        seen.sent(Some("n2"));
        let capture = |messages| Captured {
            file: "n2.pcapng",
            interface: "n2",
            messages,
        };
        let names = BTreeMap::new();

        assert!(seen.judge(&[capture(2)], None, None, &names).valid);
        let report = seen.judge(&[capture(1)], None, None, &names);

        assert!(!report.valid);
        assert_eq!(
            report.problems(),
            ["recording: n2.pcapng has 1 messages, and the event table has 2 on n2"]
        );
    }

    #[test]
    fn only_the_first_findings_are_named() {
        let mut found = Found::default();
        for number in 0..1000 {
            found.add(|| number.to_string());
        }
        assert_eq!((found.named.len(), found.count), (NAMED, 1000));
    }
}
