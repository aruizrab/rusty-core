//! Whether a dataset is valid: it is complete, and what the scenario asked for happened.
//!
//! [`Seen`] watches the run while it is recorded. At the end, [`Seen::judge`] makes the report
//! that `validation.json` holds. `docs/datasets.md` says what each check means.

use rusty_core_node::{EventKind, FaultEffect, NodeId, RunEvent, Time};
use rusty_core_scenario::{LimitChange, NamedStep, Scenario};
use rusty_core_setup::{Event, Message, Simulation, StepEvent, Timer, phone_supi};
use rusty_core_types::{
    Snssai,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue as ue;
use serde::Serialize;

use crate::VALIDATION;
use crate::manifest::{Moment, ReachedLimit};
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

/// What of the run is not in the dataset.
#[derive(Clone, Copy, Default)]
pub(crate) struct Lost {
    /// Where the run ended, if that was before its scenario did.
    pub stopped: Option<Moment>,
    /// The limit at which it ended, if it was at one.
    pub reached_limit: Option<ReachedLimit>,
    /// Whether the recording ended while the run could go on.
    pub has_ended: bool,
    /// How many events were not recorded, because the run did not wait.
    pub missing: u64,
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

/// What could be why a phone could not do something, as it was when the phone said so.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[expect(clippy::struct_excessive_bools, reason = "each is a reason of its own")]
struct Excuses {
    /// A fault had struck, or the network had limits.
    struck: bool,
    /// The phone had misbehaved since it was last told to register.
    misbehaved: bool,
    /// The phone had heard no gNB since it was last told to register.
    unheard: bool,
    /// How many of the slices that have gone away had done so.
    gone: usize,
    /// With short delays, what it was told had met another order.
    has_met: bool,
}

/// What has to be remembered of a run.
#[derive(Clone, Default)]
pub(crate) struct Seen {
    /// The numbers of the steps that struck something.
    struck: BTreeSet<u32>,
    /// The numbers of the steps that were over when the recording started.
    over: BTreeSet<u32>,
    /// Whether the network has limits, or had some because of a step.
    limited: bool,
    /// The names of the steps that set a limit.
    limiting: BTreeSet<String>,
    /// The names of the steps that began, and had nobody to do them.
    nobody: BTreeSet<String>,
    /// The ends of an N2 association that has carried something since it was last cut.
    associated: BTreeSet<NodeId>,
    /// The phones that have misbehaved since they were last told to register.
    misbehaved: BTreeSet<NodeId>,
    /// The phones that hear no gNB.
    without_cell: BTreeSet<NodeId>,
    /// The phones that heard none at some time since they were last told to register.
    unheard: BTreeSet<NodeId>,
    /// The slices that have gone away, in the order in which they did.
    gone: Vec<Snssai>,
    /// What phones could not do: when first, and how often.
    undone: BTreeMap<(NodeId, Undone, Excuses), (Time, u64)>,
    /// How many messages were sent on each interface.
    sent: BTreeMap<&'static str, u64>,
}

impl Seen {
    /// Forgets what a dataset that starts now is not about. What was before stays the reason for
    /// what comes. `now` is the run at this moment.
    pub(crate) fn start(&mut self, now: &Simulation) {
        self.over = now.steps_over();
        self.nobody.clear();
        self.undone.clear();
        self.sent.clear();
    }

    /// Before a run of this scenario.
    pub(crate) fn new(scenario: &Scenario) -> Self {
        let mut seen = Self {
            limited: scenario.starts_with_limits(),
            ..Self::default()
        };
        seen.learn(&scenario.named_steps());
        seen
    }

    /// Learns steps before anything happens because of them.
    pub(crate) fn learn(&mut self, steps: &[NamedStep]) {
        let sets_limit =
            |step: &&NamedStep| step.limits.as_ref().is_some_and(LimitChange::sets_limit);
        let limiting = steps.iter().filter(sets_limit);
        self.limiting.extend(limiting.map(|step| step.name.clone()));
    }

    pub(crate) fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Sent { to, message } => match message.with_keys() {
                Message::N2(_) => self.associated.extend([event.node, *to]),
                Message::Command(ue::Command::Register) => {
                    self.misbehaved.remove(to);
                    if !self.without_cell.contains(to) {
                        self.unheard.remove(to);
                    }
                }
                Message::Command(ue::Command::Misbehave { .. }) => {
                    self.misbehaved.insert(*to);
                }
                other => {
                    if let Some(slice) = other.withdrawn_slice()
                        && !self.gone.contains(&slice)
                    {
                        self.gone.push(slice);
                    }
                }
            },
            EventKind::Fault { fault, effect } => {
                // To cut what nothing has set up since the last cut does nothing.
                let is_idle = matches!(effect, FaultEffect::Disconnected { .. })
                    && !self.associated.remove(&event.node);
                if !is_idle {
                    self.struck.insert(*fault);
                }
            }
            EventKind::Reported(Event::Step(said)) => match said {
                StepEvent::Began { step, members, .. } => {
                    self.limited |= self.limiting.contains(&step.step);
                    if *members == Some(0) {
                        self.nobody.insert(step.step.clone());
                    }
                }
                // A later part of the step has somebody after all.
                StepEvent::NextStage { step, members, .. } if *members > 0 => {
                    self.nobody.remove(&step.step);
                }
                _ => {}
            },
            EventKind::Reported(Event::Phone(report)) => {
                self.phone(event, report);
            }
            _ => {}
        }
    }

    fn phone(&mut self, event: &RunEvent<'_, Message, Timer, Event>, report: &ue::Event) {
        match report {
            ue::Event::NoCell => {
                self.without_cell.insert(event.node);
                self.unheard.insert(event.node);
            }
            ue::Event::CellFound { .. } => {
                self.without_cell.remove(&event.node);
            }
            _ => {}
        }
        if let Some(undone) = Undone::of(report) {
            let phone = event.node;
            let excuses = Excuses {
                struck: self.limited || !self.struck.is_empty(),
                misbehaved: self.misbehaved.contains(&phone),
                unheard: self.unheard.contains(&phone),
                gone: self.gone.len(),
                has_met: event.is_excused,
            };
            let entry = self.undone.entry((phone, undone, excuses));
            entry.or_insert((event.time, 0)).1 += 1;
        }
    }

    /// A message was added to the event table as one on this interface.
    pub(crate) fn sent(&mut self, interface: Option<&'static str>) {
        if let Some(interface) = interface {
            *self.sent.entry(interface).or_default() += 1;
        }
    }

    /// `phones` has how many phones are in each table of them. `end` is the simulation as it is now, and absent for a core for radios outside.
    pub(crate) fn judge(
        &self,
        captured: &[Captured],
        phones: &[(&'static str, u64)],
        lost: Lost,
        end: Option<&Simulation>,
    ) -> Report {
        let recording = self.recording(captured, phones, lost, end);
        let (steps, faults, outcome) = match end {
            // What comes later is none of its business.
            Some(end) if lost.has_ended => {
                (self.steps(end, false), Check::default(), Check::default())
            }
            Some(end) => (
                self.steps(end, true),
                self.faults(end),
                outcome(end, lost.stopped),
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

    fn recording(
        &self,
        captured: &[Captured],
        phones: &[(&'static str, u64)],
        lost: Lost,
        end: Option<&Simulation>,
    ) -> Check {
        let mut problems = Found::default();
        if let missing @ 1.. = lost.missing {
            problems.add(|| {
                format!(
                    "{missing} events are missing, because they came faster than they were recorded"
                )
            });
        }
        if let Some(moment) = lost.stopped {
            problems.add(|| {
                let at = moment.time;
                let why = lost
                    .reached_limit
                    .map_or_else(String::new, |limit| format!(" at the limit of {limit}"));
                format!("the run was stopped{why} at {at} s, before its scenario ended")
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
        if let Some(end) = end {
            // Those that were added are there too, and so are those that have left.
            let nodes = end.names.keys();
            let there = nodes.filter(|node| phone_supi(**node).is_some()).count() as u64;
            for (file, rows) in phones {
                if *rows != there {
                    problems.add(|| format!("{file} has {rows} phones, and the run has {there}"));
                }
            }
        }
        Check::new(problems, Found::default())
    }

    /// Every step has to happen. What a phone then could not do counts against the dataset
    /// unless something that had happened by then can be why. With `is_whole`, none may be left to
    /// do.
    fn steps(&self, end: &Simulation, is_whole: bool) -> Check {
        // It knows the names of all nodes, also of those that were added while it went on.
        let names = &end.names;
        let mut problems = Found::default();
        let mut notes = Found::default();
        let wrong_steps = end.wrong_steps_after(&self.over);
        for wrong in wrong_steps.into_iter().filter(|_| is_whole) {
            problems.add(|| wrong);
        }
        for (at, number, node) in end.steps_to_come().into_iter().filter(|_| is_whole) {
            problems.add(|| {
                let step = usize::try_from(number)
                    .ok()
                    .and_then(|number| end.steps.get(number));
                let step = step.map_or("", |step| step.name.as_str());
                let whom = node.map_or_else(String::new, |node| {
                    format!(" for {}", node_name(names, node))
                });
                let at = at.map_or_else(String::new, |at| format!(" at {at} s"));
                format!("the step `{step}`{whom}{at} never ran")
            });
        }
        for name in &self.nobody {
            // What strikes is named by the check of faults.
            let mut steps = end.steps.iter().zip(0..);
            let is_fine = steps.any(|(step, number)| {
                step.name == *name && (step.interferes || end.is_optional(number))
            });
            if !is_fine {
                problems.add(|| format!("the step `{name}` had nobody to do it"));
            }
        }
        let expected = end.expected();
        // Nobody can say what a phone can do once it has misbehaved, heard no gNB, or its slice has gone, nor whether one is there that has an average. That it has nothing to
        // replay is about the step itself. Nobody is told to send a burst, so it is no step that a phone does not
        // send one.
        let is_excused = |node, undone, excuses: Excuses| {
            let gone = self.gone.get(..excuses.gone).unwrap_or_default();
            let slice = expected.slice_that_goes_away(node);
            undone == Undone::Burst
                || excuses.struck
                || excuses.has_met
                || end.has_average(node)
                || ((excuses.misbehaved || excuses.unheard) && undone != Undone::Replay)
                || slice.is_some_and(|slice| gone.contains(&slice))
        };
        for (&(node, undone, excuses), &(first, times)) in &self.undone {
            // The core is not to serve these, so they cannot do most of what they are told.
            if expected.is_refused(node) {
                continue;
            }
            let is_open = is_excused(node, undone, excuses);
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

    /// Every step that is to strike messages or nodes has to strike something, unless it is
    /// optional, or chance decides whether these are there.
    fn faults(&self, end: &Simulation) -> Check {
        let [mut problems, mut notes] = [Found::default(), Found::default()];
        for (step, number) in end.steps.iter().zip(0..) {
            // Chance decides whether somebody fails who comes and goes by an average.
            let is_to_strike = step.interferes && !step.keeps_average;
            let is_idle =
                is_to_strike && !self.struck.contains(&number) && !self.over.contains(&number);
            if is_idle && !end.is_optional(number) {
                let name = &step.name;
                let found = if end.is_left_to_chance(number) {
                    &mut notes
                } else {
                    &mut problems
                };
                found.add(|| format!("fault `{name}` struck nothing"));
            }
        }
        Check::new(problems, notes)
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
    // With interference, nobody can say what should happen.
    let (problems, mut notes) = if end.has_interference() {
        (Found::default(), found)
    } else {
        (found, Found::default())
    };
    for away in end.out_of_reach() {
        notes.add(|| away);
    }
    Check::new(problems, notes)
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
    /// The same for somebody who may not know what the scenario does. What went wrong with its steps
    /// and faults would name them, so it is one line that does not even say which of the two it was.
    pub(crate) fn apparent_problems(&self) -> Vec<String> {
        let mut problems = self.problems();
        let before = problems.len();
        problems.retain(|problem| {
            !["steps: ", "faults: "]
                .iter()
                .any(|it| problem.starts_with(it))
        });
        if problems.len() < before {
            problems.push(format!(
                "scenario: {VALIDATION} says what did not go as it should"
            ));
        }
        problems
    }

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

    #[test]
    fn a_gap_makes_a_dataset_invalid() {
        let lost = Lost {
            missing: 3,
            ..Lost::default()
        };

        let report = Seen::default().judge(&[], &[], lost, None);

        assert!(!report.valid);
        assert_eq!(
            report.problems(),
            ["recording: 3 events are missing, because they came faster than they were recorded"]
        );
        // Nothing in it is about the scenario.
        assert_eq!(report.apparent_problems(), report.problems());
    }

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

        assert!(seen.judge(&[capture(2)], &[], Lost::default(), None).valid);
        let report = seen.judge(&[capture(1)], &[], Lost::default(), None);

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
