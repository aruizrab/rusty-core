//! A hook that sees what happens and reports about it.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_node::{
    Ctx, EventId, EventKind, HideKeys, Input, Node, NodeId, Observer, RunEvent, Time,
};
use rusty_core_sim::{Action, Hook, Interference, Nodes, Report, Sending, Sim};
use serde::{Deserialize, Serialize};

const NODE: NodeId = NodeId::new(1, 0);

const fn at(nanos: u64) -> Time {
    Time::from_nanos(nanos)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Number(u32);

impl HideKeys for Number {
    fn without_keys(&self) -> Self {
        self.clone()
    }
}

/// Reports each message.
#[derive(Clone, Serialize, Deserialize)]
struct Echo;

#[derive(Debug, PartialEq, Eq)]
enum Said {
    Got(u32),
    Counted(u32),
}

impl Node for Echo {
    type Message = Number;
    type Timer = ();
    type Event = Said;

    fn handle(&mut self, input: Input<Number, ()>, ctx: &mut Ctx<'_, Self>) {
        if let Input::Message { message, .. } = input {
            ctx.emit(|| Said::Got(message.0));
        }
    }
}

/// Counts what the node reports, for every ten nanoseconds.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Counter {
    ended: u64,
    count: u32,
    last: Option<EventId>,
}

impl Hook<Echo> for Counter {
    fn sending(&mut self, _: &Sending<'_, Number>) -> Vec<Interference<Number>> {
        Vec::new()
    }

    fn next_time(&self) -> Option<Time> {
        None
    }

    fn act(&mut self, _: Time, _: &dyn Nodes<Echo>) -> Option<Action<Echo>> {
        None
    }

    fn observes(&self) -> bool {
        true
    }

    fn observe(&mut self, event: &RunEvent<'_, Number, (), Said>) -> bool {
        if let EventKind::Reported(Said::Got(_)) = event.kind {
            self.count += 1;
            self.last = Some(event.id);
        }
        false
    }

    fn next_report(&self) -> Option<Time> {
        Some(at(self.ended + 10))
    }

    fn report(&mut self) -> Vec<Report<Said>> {
        self.ended += 10;
        vec![Report {
            node: NODE,
            cause: self.last.take(),
            event: Said::Counted(std::mem::take(&mut self.count)),
        }]
    }
}

/// What was reported, with its time, and the report that caused it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Log {
    reports: Vec<(u64, String, Option<String>)>,
    ids: Vec<(EventId, String)>,
}

impl Observer<Echo> for Log {
    fn event(&mut self, event: &RunEvent<'_, Number, (), Said>) {
        let EventKind::Reported(report) = event.kind else {
            return;
        };
        let text = format!("{report:?}");
        let cause = self.ids.iter().find(|(id, _)| Some(*id) == event.cause);
        let cause = cause.map(|(_, text)| text.clone());
        assert!(self.ids.last().is_none_or(|(before, _)| *before < event.id));
        self.ids.push((event.id, text.clone()));
        self.reports.push((event.time.as_nanos(), text, cause));
    }
}

/// The node gets messages at 3, 10 and 25.
fn run(observer: &mut (impl Observer<Echo> + ?Sized)) -> Sim<Echo, Counter> {
    let mut sim = Sim::with_hook(1, Counter::default());
    sim.insert(NODE, Echo, Time::ZERO).unwrap();
    for (message, time) in [(1, 3), (2, 10), (3, 25)] {
        sim.run_until(at(time), observer);
        sim.send(NODE, NODE, Number(message), observer);
        // Delivers it, and leaves the interval open.
        sim.step(observer);
    }
    sim
}

#[test]
fn reports_come_after_all_that_happened_until_then() {
    let mut log = Log::default();
    let mut sim = run(&mut log);
    sim.run_until(at(30), &mut log);
    let got = |number| Some(format!("Got({number})"));
    let expected = [
        (3, "Got(1)", None),
        (10, "Counted(1)", got(1)),
        (10, "Got(2)", None),
        (20, "Counted(1)", got(2)),
        (25, "Got(3)", None),
        (30, "Counted(1)", got(3)),
    ];
    let expected = expected.map(|(time, text, cause)| (time, text.to_owned(), cause));
    assert_eq!(log.reports, expected);
    assert_eq!(sim.now(), at(30));
}

#[test]
fn a_restored_run_goes_on_measuring() {
    let mut sim = run(&mut ());
    let saved = serde_json::to_string(&sim).unwrap();
    let mut restored: Sim<Echo, Counter> = serde_json::from_str(&saved).unwrap();
    let mut logs = [Log::default(), Log::default()];
    for (sim, log) in [&mut sim, &mut restored].into_iter().zip(&mut logs) {
        sim.run_until(at(50), log);
    }
    assert_eq!(logs[0].reports.len(), 3);
    assert_eq!(logs[0], logs[1]);
}

/// The hook sees everything also then, and the numbers stay the same.
#[test]
fn it_measures_when_nobody_watches() {
    let mut watched = run(&mut Log::default());
    let mut alone = run(&mut ());
    watched.run_until(at(50), &mut Log::default());
    alone.run_until(at(50), &mut ());
    let save = |sim: &Sim<_, _>| serde_json::to_string(sim).unwrap();
    assert_eq!(save(&watched), save(&alone));
}
