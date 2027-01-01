//! A hook that keeps messages: a link that carries one after the other, and a node that needs
//! time for each.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{collections::VecDeque, time::Duration};

use rusty_core_node::{
    Ctx, EventId, EventKind, FaultEffect, HideKeys, Input, Node, NodeId, Observer, RunEvent, Time,
};
use rusty_core_sim::{
    Action, Carried, Hook, Incident, Interference, Nodes, Released, Report, Reports, Sending, Sim,
    Tampering,
};
use serde::{Deserialize, Serialize};

const A: NodeId = NodeId::new(1, 0);
const B: NodeId = NodeId::new(2, 0);
const MILLI: Duration = Duration::from_millis(1);
/// The message that a fault delays by 5 ms.
const DELAYED: u32 = 50;
/// The message that has no room.
const TOO_LARGE: u32 = 99;

fn milli(number: u32) -> Time {
    Time::ZERO.after(MILLI * number)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Number(u32);

impl HideKeys for Number {
    fn without_keys(&self) -> Self {
        *self
    }
}

/// Remembers what it gets and when.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Memory(Vec<(Time, u32)>);

impl Node for Memory {
    type Message = Number;
    type Timer = ();
    type Event = &'static str;

    fn handle(&mut self, input: Input<Number, ()>, ctx: &mut Ctx<'_, Self>) {
        if let Input::Message { message, .. } = input {
            self.0.push((ctx.now(), message.0));
        }
    }
}

/// Everything leaves A one after the other, each in `link`. B needs `work` for each.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Slow {
    link: Duration,
    work: Duration,
    leaving: VecDeque<(Time, Carried<Number>)>,
    arrived: VecDeque<(Time, Carried<Number>)>,
    cut: Option<Time>,
}

fn queue(waiting: &mut VecDeque<(Time, Carried<Number>)>, now: Time, takes: Duration) -> Time {
    waiting
        .back()
        .map_or(now, |(end, _)| *end)
        .max(now)
        .after(takes)
}

impl Hook<Memory> for Slow {
    fn sending(&mut self, sending: &Sending<'_, Number>) -> Vec<Interference<Number>> {
        let is_delayed = sending.message.0 == DELAYED;
        let tampering = Tampering::Delay(MILLI * 5);
        let delay = is_delayed.then_some(Interference {
            fault: 0,
            tampering,
        });
        delay.into_iter().collect()
    }

    fn next_time(&self) -> Option<Time> {
        self.cut
    }

    fn act(&mut self, _: Time, _: &dyn Nodes<Memory>) -> Option<Action<Memory>> {
        self.cut = None;
        let event = Incident::Disconnect {
            from: A,
            tells_other: false,
            notice: Number(0),
        };
        let (fault, node) = (1, B);
        Some(Action::Strike {
            fault,
            cause: None,
            node,
            event,
        })
    }

    fn leave(
        &mut self,
        _: Time,
        at: Time,
        mut carried: Carried<Number>,
        _: &dyn Nodes<Memory>,
        reports: &mut Reports<'_, &'static str>,
    ) -> Option<(Time, Carried<Number>)> {
        if self.link.is_zero() {
            return Some((at, carried));
        }
        let mut report = |event| {
            reports.add(Report {
                node: carried.from,
                cause: Some(carried.cause),
                event,
            })
        };
        if carried.message.0 == TOO_LARGE {
            report("dropped");
            return None;
        }
        if !self.leaving.is_empty() {
            carried.cause = report("waits");
        }
        let end = queue(&mut self.leaving, at, self.link);
        self.leaving.push_back((end, carried));
        None
    }

    fn arrive(
        &mut self,
        now: Time,
        carried: Carried<Number>,
        reports: &mut Reports<'_, &'static str>,
    ) -> Option<Carried<Number>> {
        if self.work.is_zero() {
            return Some(carried);
        }
        if !self.arrived.is_empty() {
            reports.add(Report {
                node: carried.to,
                cause: Some(carried.cause),
                event: "finds others",
            });
        }
        let end = queue(&mut self.arrived, now, self.work);
        self.arrived.push_back((end, carried));
        None
    }

    fn next_release(&self) -> Option<Time> {
        let firsts = [self.leaving.front(), self.arrived.front()];
        firsts.into_iter().flatten().map(|(time, _)| *time).min()
    }

    fn release(
        &mut self,
        now: Time,
        _: &dyn Nodes<Memory>,
        _: &mut Reports<'_, &'static str>,
    ) -> Option<Released<Number>> {
        let is_due = |(time, _): &mut (Time, _)| *time <= now;
        if let Some((_, carried)) = self.leaving.pop_front_if(is_due) {
            return Some(Released::Left(now.after(MILLI), carried));
        }
        let (_, carried) = self.arrived.pop_front_if(is_due)?;
        Some(Released::Arrived(carried))
    }

    fn give_up(
        &mut self,
        _: Time,
        _: [NodeId; 2],
        _: &mut Reports<'_, &'static str>,
    ) -> Vec<Carried<Number>> {
        self.leaving.drain(..).map(|(_, carried)| carried).collect()
    }

    fn keeps(&self) -> usize {
        self.leaving.len() + self.arrived.len()
    }
}

/// Every event but the starts, with its number and that of its cause.
#[derive(Default)]
struct Log(Vec<(EventId, Option<EventId>, String)>);

impl Observer<Memory> for Log {
    fn event(&mut self, event: &RunEvent<'_, Number, (), &'static str>) {
        let text = match &event.kind {
            EventKind::Sent { message, .. } => format!("sent {}", message.with_keys().0),
            EventKind::Reported(report) => (**report).to_owned(),
            EventKind::Input(Input::Message { message, .. }) => {
                format!("got {}", message.with_keys().0)
            }
            EventKind::Fault { effect, .. } => match effect {
                FaultEffect::Delayed { .. } => "delayed".to_owned(),
                FaultEffect::LostUnderWay { message, .. } => {
                    format!("lost {}", message.with_keys().0)
                }
                _ => "cut".to_owned(),
            },
            _ => return,
        };
        self.0.push((event.id, event.cause, text));
    }
}

impl Log {
    /// The last event with this text and what led to it, from the first cause on.
    fn chain(&self, text: &str) -> Vec<&str> {
        let mut found = self.0.iter().rfind(|(.., other)| other == text);
        let mut chain = Vec::new();
        while let Some((_, cause, text)) = found {
            chain.insert(0, text.as_str());
            found = cause.and_then(|cause| self.0.iter().find(|(id, ..)| *id == cause));
        }
        chain
    }
}

/// A sends these to B, all at once.
fn send(hook: Slow, numbers: &[u32]) -> (Sim<Memory, Slow>, Log) {
    let mut sim = Sim::with_hook(1, hook);
    for id in [A, B] {
        sim.insert(id, Memory::default(), Time::ZERO).unwrap();
    }
    let mut log = Log::default();
    for number in numbers {
        sim.send(A, B, Number(*number), &mut log);
    }
    (sim, log)
}

fn got(sim: &Sim<Memory, Slow>) -> &[(Time, u32)] {
    &sim.node(B).unwrap().0
}

#[test]
fn what_leaves_can_wait() {
    let link = MILLI * 2;
    let hook = Slow {
        link,
        ..Slow::default()
    };
    let (mut sim, mut log) = send(hook, &[1, 2, TOO_LARGE, 3]);
    // Both nodes still have to start.
    assert_eq!(sim.waiting(), 2 + 3);
    sim.run_until(milli(20), &mut log);
    assert_eq!(got(&sim), [(milli(3), 1), (milli(5), 2), (milli(7), 3)]);
    assert_eq!(sim.waiting(), 0);
    assert_eq!(sim.next_time(), None);

    assert_eq!(log.chain("got 1"), ["sent 1", "got 1"]);
    assert_eq!(log.chain("got 3"), ["sent 3", "waits", "got 3"]);
    assert_eq!(log.chain("dropped"), ["sent 99", "dropped"]);
    assert!(log.0.is_sorted_by_key(|(id, ..)| *id));
}

/// Nothing else happens in between.
#[test]
fn what_goes_on_does_so_before_a_later_action() {
    let hook = Slow {
        link: MILLI * 2,
        cut: Some(milli(5)),
        ..Slow::default()
    };
    let (mut sim, mut log) = send(hook, &[1]);
    sim.run_until(milli(20), &mut log);
    assert_eq!(got(&sim)[0], (milli(3), 1));
}

#[test]
fn what_arrives_can_wait() {
    let work = MILLI * 2;
    let hook = Slow {
        work,
        ..Slow::default()
    };
    let (mut sim, mut log) = send(hook, &[1, 2]);
    sim.run_until(milli(20), &mut log);
    assert_eq!(got(&sim), [(milli(2), 1), (milli(4), 2)]);
    assert_eq!(log.chain("got 2"), ["sent 2", "got 2"]);
}

#[test]
fn what_goes_on_makes_room_for_what_arrives_at_the_same_time() {
    let work = MILLI * 5;
    let hook = Slow {
        work,
        ..Slow::default()
    };
    let (mut sim, mut log) = send(hook, &[1, DELAYED]);
    sim.run_until(milli(20), &mut log);
    assert_eq!(got(&sim), [(milli(5), 1), (milli(10), DELAYED)]);
    assert_eq!(log.chain("finds others"), [""; 0]);
}

/// Names times that are over.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Late(Option<Carried<Number>>);

impl Hook<Memory> for Late {
    fn sending(&mut self, _: &Sending<'_, Number>) -> Vec<Interference<Number>> {
        Vec::new()
    }

    fn next_time(&self) -> Option<Time> {
        None
    }

    fn act(&mut self, _: Time, _: &dyn Nodes<Memory>) -> Option<Action<Memory>> {
        None
    }

    fn leave(
        &mut self,
        _: Time,
        _: Time,
        carried: Carried<Number>,
        _: &dyn Nodes<Memory>,
        _: &mut Reports<'_, &'static str>,
    ) -> Option<(Time, Carried<Number>)> {
        if carried.message.0 == 1 {
            return Some((Time::ZERO, carried));
        }
        self.0 = Some(carried);
        None
    }

    fn next_release(&self) -> Option<Time> {
        self.0.is_some().then_some(Time::ZERO)
    }

    fn release(
        &mut self,
        _: Time,
        _: &dyn Nodes<Memory>,
        _: &mut Reports<'_, &'static str>,
    ) -> Option<Released<Number>> {
        self.0.take().map(Released::Arrived)
    }
}

#[test]
fn nothing_happens_in_the_past() {
    let mut sim = Sim::with_hook(1, Late::default());
    sim.insert(B, Memory::default(), Time::ZERO).unwrap();
    sim.run_until(milli(7), &mut ());
    for number in [1, 2] {
        sim.send(A, B, Number(number), &mut ());
        assert_eq!(sim.next_time(), Some(milli(7)));
        assert!(sim.step(&mut ()));
    }
    assert_eq!(sim.node(B).unwrap().0, [(milli(7), 1), (milli(7), 2)]);
}

#[test]
fn a_delay_of_a_fault_comes_first() {
    let link = MILLI * 2;
    let hook = Slow {
        link,
        ..Slow::default()
    };
    let (mut sim, mut log) = send(hook, &[DELAYED]);
    sim.run_until(milli(20), &mut log);
    assert_eq!(got(&sim), [(milli(5 + 2 + 1), DELAYED)]);
    assert_eq!(log.chain("got 50"), ["sent 50", "delayed", "got 50"]);
}

#[test]
fn a_lost_connection_takes_what_waits() {
    let hook = Slow {
        link: MILLI * 2,
        cut: Some(milli(3)),
        ..Slow::default()
    };
    // At the cut, the first one is about to arrive, and the others wait.
    let (mut sim, mut log) = send(hook, &[1, 2, 3]);
    sim.run_until(milli(20), &mut log);
    assert_eq!(got(&sim), [(milli(3), 0)]);
    let lost: Vec<_> = (log.0.iter().map(|(.., text)| text.as_str()))
        .filter(|text| text.starts_with("lost"))
        .collect();
    assert_eq!(lost, ["lost 1", "lost 2", "lost 3"]);
    assert_eq!(log.chain("lost 3"), ["cut", "lost 3"]);
    assert_eq!(sim.waiting(), 0);
}

#[test]
fn a_copy_of_the_run_goes_on_the_same() {
    let hook = Slow {
        link: MILLI * 2,
        work: MILLI * 3,
        ..Slow::default()
    };
    let (mut sim, _) = send(hook, &[1, 2, 3, 4]);
    // Some still leave, and some have arrived.
    sim.run_until(milli(5), &mut ());
    let saved = serde_json::to_string(&sim).unwrap();
    let mut restored: Sim<Memory, Slow> = serde_json::from_str(&saved).unwrap();
    for sim in [&mut sim, &mut restored] {
        sim.run_until(milli(50), &mut ());
        assert_eq!(got(sim).len(), 4);
    }
    assert_eq!(got(&sim), got(&restored));
    assert_eq!(sim.next_event(), restored.next_event());
}
