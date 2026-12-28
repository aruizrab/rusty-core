//! Whether a dataset is valid: it is complete, and what the scenario asked for happened.
//!
//! [`Seen`] watches the run while it is recorded. At the end, [`Seen::judge`] makes the report
//! that `validation.json` holds. `docs/datasets.md` says what each check means.

use std::collections::{BTreeMap, BTreeSet};

use rusty_core_node::{EventKind, FaultEffect, NodeId, RunEvent, Time};
use rusty_core_setup::{Event, Message, Simulation, StepEvent, TIMELINE, Timer};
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

/// What of the run is not in the dataset.
#[derive(Clone, Copy, Default)]
pub(crate) struct Lost {
    /// Where the run ended, if that was before its scenario did.
    pub stopped: Option<Moment>,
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

/// What could be why a phone could not do something, as it was when the phone said so: a set of
/// the constants here.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Excuses(u8);

impl Excuses {
    /// A fault had struck.
    const STRUCK: u8 = 1;
    /// The phone had misbehaved since it was last told to register.
    const MISBEHAVED: u8 = 2;
    /// A slice had gone away.
    const OUTAGE: u8 = 4;
    /// The phone had lost its registration or a data session, and had not opened one since.
    const LOST: u8 = 8;

    fn add(&mut self, excuse: u8, applies: bool) {
        if applies {
            self.0 |= excuse;
        }
    }

    const fn has(self, excuse: u8) -> bool {
        self.0 & excuse != 0
    }
}

/// What has to be remembered of a run.
#[derive(Default)]
pub(crate) struct Seen {
    /// The numbers of the steps that struck something.
    struck: BTreeSet<u32>,
    /// The names of the steps that began, and had nobody to do them.
    nobody: BTreeSet<String>,
    /// The ends of an N2 association that has carried something since it was last cut.
    associated: BTreeSet<NodeId>,
    /// The phones that have misbehaved since they were last told to register.
    misbehaved: BTreeSet<NodeId>,
    /// Whether a slice has gone away.
    outage: bool,
    /// The phones that have lost their registration or a data session, and not opened one since.
    lost: BTreeSet<NodeId>,
    /// What phones could not do: when first, and how often.
    undone: BTreeMap<(NodeId, Undone, Excuses), (Time, u64)>,
    /// How many messages were sent on each interface.
    sent: BTreeMap<&'static str, u64>,
}

impl Seen {
    pub(crate) fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Sent { to, message } => match message.with_keys() {
                Message::N2(_) => self.associated.extend([event.node, *to]),
                Message::Command(ue::Command::Register) if event.node == TIMELINE => {
                    self.misbehaved.remove(to);
                }
                Message::Command(ue::Command::Misbehave { .. }) => {
                    self.misbehaved.insert(*to);
                }
                // The first one takes a slice away, and only later ones bring it back.
                Message::NssfCommand(_) => self.outage = true,
                _ => {}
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
                StepEvent::Began {
                    step,
                    members: Some(0),
                } => {
                    self.nobody.insert(step.step.clone());
                }
                // A later part of the step has somebody after all.
                StepEvent::NextStage { step, members, .. } if *members > 0 => {
                    self.nobody.remove(&step.step);
                }
                _ => {}
            },
            EventKind::Reported(Event::Phone(report)) => self.phone(event.node, event.time, report),
            _ => {}
        }
    }

    fn phone(&mut self, phone: NodeId, time: Time, report: &ue::Event) {
        match report {
            ue::Event::SessionClosed { .. } | ue::Event::Deregistered(_) => {
                self.lost.insert(phone);
            }
            ue::Event::SessionOpened { .. } => {
                self.lost.remove(&phone);
            }
            _ => {}
        }
        if let Some(undone) = Undone::of(report) {
            let mut excuses = Excuses::default();
            excuses.add(Excuses::STRUCK, !self.struck.is_empty());
            excuses.add(Excuses::MISBEHAVED, self.misbehaved.contains(&phone));
            excuses.add(Excuses::OUTAGE, self.outage);
            excuses.add(Excuses::LOST, self.lost.contains(&phone));
            let entry = self.undone.entry((phone, undone, excuses));
            entry.or_insert((time, 0)).1 += 1;
        }
    }

    /// A message was added to the event table as one on this interface.
    pub(crate) fn sent(&mut self, interface: Option<&'static str>) {
        if let Some(interface) = interface {
            *self.sent.entry(interface).or_default() += 1;
        }
    }

    /// `end` is the simulation as it is now, and absent for a core for radios outside.
    pub(crate) fn judge(
        &self,
        captured: &[Captured],
        lost: Lost,
        end: Option<&Simulation>,
    ) -> Report {
        let recording = self.recording(captured, lost);
        let (steps, faults, outcome) = match end {
            Some(end) => (
                self.steps(end),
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

    fn recording(&self, captured: &[Captured], lost: Lost) -> Check {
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

    /// Every step has to happen. What a phone then could not do counts against the dataset
    /// unless something that had happened by then can be why.
    fn steps(&self, end: &Simulation) -> Check {
        // It knows the names of all nodes, also of those that were added while it went on.
        let names = &end.names;
        let mut problems = Found::default();
        let mut notes = Found::default();
        for (at, number, node) in end.steps_to_come() {
            problems.add(|| {
                let step = usize::try_from(number)
                    .ok()
                    .and_then(|number| end.steps.get(number));
                let step = step.map_or("", |step| step.name.as_str());
                let whom = node.map_or_else(String::new, |node| {
                    format!(" for {}", node_name(names, node))
                });
                format!("the step `{step}`{whom} at {at} s never ran")
            });
        }
        for name in &self.nobody {
            // What strikes is named by the check of faults.
            let strikes = end
                .steps
                .iter()
                .any(|step| step.interferes && step.name == *name);
            if !strikes {
                problems.add(|| format!("the step `{name}` had nobody to do it"));
            }
        }
        let expected = end.expected();
        for (&(node, undone, excuses), &(first, times)) in &self.undone {
            // The core is not to serve these, so they cannot do most of what they are told.
            if expected.is_refused(node) {
                continue;
            }
            // Nobody can say what a phone can do once it has misbehaved. That it has nothing to
            // replay is about the step itself. Nobody is told to send a burst, so it is no
            // step that a phone without its session does not send one.
            let is_open = excuses.has(Excuses::STRUCK)
                || (excuses.has(Excuses::MISBEHAVED) && undone != Undone::Replay)
                || (excuses.has(Excuses::OUTAGE) && expected.loses_slices(node))
                || (excuses.has(Excuses::LOST) && undone == Undone::Burst);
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

    /// Every step that is to strike messages or nodes has to strike something.
    fn faults(&self, end: &Simulation) -> Check {
        let mut problems = Found::default();
        for (step, number) in end.steps.iter().zip(0..) {
            if step.interferes && !self.struck.contains(&number) {
                let name = &step.name;
                problems.add(|| format!("fault `{name}` struck nothing"));
            }
        }
        Check::new(problems, Found::default())
    }
}

/// Whether a step gets in the way of nodes that do what they should.
fn is_interfered(end: &Simulation) -> bool {
    end.steps.iter().any(|step| step.interferes)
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
    if is_interfered(end) {
        Check::new(Found::default(), found)
    } else {
        Check::new(found, Found::default())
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
    use rusty_core_codec::session::SessionType;
    use rusty_core_types::PduSessionId;

    use super::*;

    #[test]
    fn a_gap_makes_a_dataset_invalid() {
        let lost = Lost {
            stopped: None,
            missing: 3,
        };

        let report = Seen::default().judge(&[], lost, None);

        assert!(!report.valid);
        assert_eq!(
            report.problems(),
            ["recording: 3 events are missing, because they came faster than they were recorded"]
        );
    }

    #[test]
    fn a_phone_that_opened_a_session_again_has_to_send_its_bursts() {
        let session = PduSessionId::new(1).unwrap();
        let closed = ue::Event::SessionNotClosed {
            session,
            reason: ue::SessionFailure::NotOpen,
        };
        let gone = ue::Event::Deregistered(ue::Departure::Wanted);
        let opened = ue::Event::SessionOpened {
            session,
            session_type: SessionType::Ipv4,
            address: None,
            dnn: None,
        };
        let burst = ue::Event::BurstNotSent {
            session,
            reason: ue::SendFailure::NotOpen,
        };
        let phone = NodeId::new(1, 1);
        let excused = |seen: &Seen| {
            let bursts = seen.undone.keys().filter(|key| key.1 == Undone::Burst);
            bursts
                .map(|key| key.2.has(Excuses::LOST))
                .collect::<Vec<_>>()
        };
        let mut seen = Seen::default();
        for report in [&closed, &gone, &opened, &burst] {
            seen.phone(phone, Time::ZERO, report);
        }

        assert_eq!(excused(&seen), [false]);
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

        assert!(seen.judge(&[capture(2)], Lost::default(), None).valid);
        let report = seen.judge(&[capture(1)], Lost::default(), None);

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
