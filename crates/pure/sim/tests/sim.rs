//! The guarantees of the scheduler, shown with a small request and answer
//! protocol.

use std::{cell::Cell, time::Duration};

use rusty_core_node::{
    Ctx, EventId, EventKind, HideKeys, Input, Node, NodeId, Observer, RunEvent, Time, TimerId,
};
use rusty_core_sim::{DuplicateNode, Sim};
use serde::{Deserialize, Serialize};

const SERVER: NodeId = NodeId::new(1, 0);
const TIMEOUT: Duration = Duration::from_secs(15);
const ATTEMPTS: u32 = 5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Message {
    Request(u64),
    Answer(u64),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        self.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Timer {
    Retry,
    Reply(NodeId, u64),
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
    Sent(u64),
    Answered,
    GaveUp,
    Handled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum TestNode {
    /// Sends a random number, and a new one after each timeout.
    Client {
        attempts: u32,
        number: u64,
        retry: Option<TimerId>,
    },
    /// Answers after a random time below `max_delay` nanoseconds.
    Server { max_delay: u64 },
    /// Cancels its second timer when the first one expires.
    Canceller { second: Option<TimerId> },
    /// Cancels a timer that belongs to another node.
    Meddler { target: TimerId },
    /// Reports every input, and counts how often it built the report. Building
    /// one must normally change nothing.
    Reporter { built: Cell<u32> },
}

impl TestNode {
    fn client() -> Self {
        Self::Client {
            attempts: 0,
            number: 0,
            retry: None,
        }
    }
}

impl Node for TestNode {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match (self, input) {
            (
                Self::Client {
                    attempts,
                    number,
                    retry,
                },
                Input::Start | Input::Timer(Timer::Retry),
            ) => {
                *retry = None;
                if *attempts == ATTEMPTS {
                    ctx.emit(|| Event::GaveUp);
                    return;
                }
                *attempts += 1;
                *number = ctx.random_u64();
                ctx.send(SERVER, Message::Request(*number));
                *retry = Some(ctx.set_timer(TIMEOUT, Timer::Retry));
                ctx.emit(|| Event::Sent(*number));
            }
            (
                Self::Client { number, retry, .. },
                Input::Message {
                    message: Message::Answer(answer),
                    ..
                },
            ) if answer == *number => {
                if let Some(timer) = retry.take() {
                    ctx.cancel_timer(timer);
                    ctx.emit(|| Event::Answered);
                }
            }
            (
                Self::Server { max_delay },
                Input::Message {
                    from,
                    message: Message::Request(number),
                },
            ) => {
                let delay = Duration::from_nanos(ctx.random_below(*max_delay));
                ctx.set_timer(delay, Timer::Reply(from, number));
            }
            (Self::Server { .. }, Input::Timer(Timer::Reply(to, number))) => {
                ctx.send(to, Message::Answer(number));
            }
            (Self::Canceller { second }, Input::Start) => {
                ctx.set_timer(TIMEOUT, Timer::Retry);
                *second = Some(ctx.set_timer(TIMEOUT, Timer::Retry));
            }
            (Self::Canceller { second }, Input::Timer(_)) => {
                ctx.cancel_timer(second.take().expect("the second timer was cancelled"));
            }
            (Self::Meddler { target }, Input::Start) => ctx.cancel_timer(*target),
            (Self::Reporter { built }, _) => ctx.emit(|| {
                built.set(built.get() + 1);
                Event::Handled
            }),
            _ => {}
        }
    }
}

/// Where and when something happened, and why.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Origin {
    id: EventId,
    cause: Option<EventId>,
    time: Time,
    node: NodeId,
}

/// Keeps a copy of everything.
#[derive(Clone, Debug, Default, PartialEq)]
struct Log {
    inputs: Vec<(Origin, Input<Message, Timer>)>,
    lost: Vec<Origin>,
    events: Vec<(Time, NodeId, Event)>,
    /// All events, as text without their content.
    all: Vec<(Origin, String)>,
}

impl Observer<TestNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let &RunEvent {
            id,
            cause,
            time,
            node,
            ref kind,
            is_excused: _,
        } = event;
        let origin = Origin {
            id,
            cause,
            time,
            node,
        };
        let text = match *kind {
            EventKind::Input(input) => {
                let (input, text) = match input {
                    Input::Start => (Input::Start, "start".into()),
                    Input::Message { from, message } => {
                        let message = message.with_keys().clone();
                        let text = format!("received from {from}");
                        (Input::Message { from, message }, text)
                    }
                    Input::Timer(timer) => (Input::Timer(*timer), "timer expired".into()),
                };
                self.inputs.push((origin, input));
                text
            }
            EventKind::Lost(_) => {
                self.lost.push(origin);
                "lost".into()
            }
            EventKind::Sent { to, .. } => format!("sent to {to}"),
            EventKind::TimerSet { at, .. } => format!("timer set for {at}"),
            EventKind::TimerCancelled { set } => format!("timer {} cancelled", set.as_u64()),
            EventKind::Reported(report) => {
                self.events.push((time, node, report.clone()));
                format!("reported {report:?}")
            }
            EventKind::Fault { .. } => panic!("a run without a hook has no faults"),
        };
        self.all.push((origin, text));
    }
}

impl Log {
    /// What one node did.
    fn events_of(&self, node: NodeId) -> Vec<(Time, Event)> {
        let events = self.events.iter().filter(|(_, of, _)| *of == node);
        events
            .map(|(time, _, event)| (*time, event.clone()))
            .collect()
    }
}

fn seconds(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

/// A slow server, and clients that start one millisecond apart.
fn busy(seed: u64, clients: impl IntoIterator<Item = u32>) -> Sim<TestNode> {
    let mut sim = Sim::new(seed);
    sim.insert(
        SERVER,
        TestNode::Server {
            max_delay: 40_000_000_000,
        },
        Time::ZERO,
    )
    .expect("the identifier is free");
    for index in clients {
        let start = Time::ZERO.after(Duration::from_millis(index.into()));
        sim.insert(NodeId::new(2, index), TestNode::client(), start)
            .expect("the identifier is free");
    }
    sim
}

fn finish(sim: &mut Sim<TestNode>) -> Log {
    let mut log = Log::default();
    while sim.step(&mut log) {}
    log
}

#[test]
fn a_timeout_needs_no_real_waiting() {
    let client = NodeId::new(2, 0);
    let mut sim = Sim::new(1);
    // There is no server, so every request is lost.
    sim.insert(client, TestNode::client(), Time::ZERO).unwrap();
    let log = finish(&mut sim);

    assert_eq!(sim.now(), seconds(75));
    assert_eq!(log.lost.len(), 5);
    let times: Vec<_> = log.events.iter().map(|(time, ..)| *time).collect();
    assert_eq!(times, [0, 15, 30, 45, 60, 75].map(seconds));
    assert_eq!(
        log.events.last(),
        Some(&(seconds(75), client, Event::GaveUp))
    );
}

#[test]
fn an_answer_cancels_the_timeout() {
    let mut sim = Sim::new(1);
    let client = NodeId::new(2, 0);
    sim.insert(SERVER, TestNode::Server { max_delay: 1 }, Time::ZERO)
        .unwrap();
    sim.insert(client, TestNode::client(), seconds(3)).unwrap();
    let log = finish(&mut sim);

    assert_eq!(
        sim.now(),
        seconds(3),
        "a cancelled timer must not hold the run open"
    );
    assert!(matches!(
        log.events_of(client)[..],
        [(_, Event::Sent(_)), (_, Event::Answered)]
    ));
}

#[test]
fn a_timer_due_now_can_still_be_cancelled() {
    let mut sim = Sim::new(1);
    sim.insert(SERVER, TestNode::Canceller { second: None }, Time::ZERO)
        .unwrap();
    // The start and the first timer. The second timer would panic.
    assert_eq!(finish(&mut sim).inputs.len(), 2);
}

#[test]
fn a_node_cannot_cancel_the_timer_of_another() {
    let (client, meddler) = (NodeId::new(2, 0), NodeId::new(3, 0));
    let mut sim = Sim::new(1);
    sim.insert(client, TestNode::client(), Time::ZERO).unwrap();
    sim.step(&mut ());
    let Some(TestNode::Client {
        retry: Some(target),
        ..
    }) = sim.node(client)
    else {
        panic!("the client has no timer");
    };
    let target = *target;
    sim.insert(meddler, TestNode::Meddler { target }, Time::ZERO)
        .unwrap();
    let log = finish(&mut sim);

    assert!(
        log.inputs
            .iter()
            .any(|(origin, _)| origin.cause == Some(target.event()))
    );
}

#[test]
fn cancelling_a_timer_cannot_remove_a_message() {
    let meddler = NodeId::new(3, 0);
    let mut sim = Sim::new(1);
    let target: TimerId = serde_json::from_str(r#"{"at":0,"event":1}"#).unwrap();
    sim.insert(meddler, TestNode::Meddler { target }, Time::ZERO)
        .unwrap();
    let message = sim.send(SERVER, meddler, Message::Answer(0), &mut ());
    assert_eq!(message, target.event());
    // The start, which tries to cancel, and the message.
    assert_eq!(finish(&mut sim).inputs.len(), 2);
}

#[test]
fn inputs_at_the_same_instant_keep_the_order_of_their_requests() {
    let mut sim = Sim::new(1);
    // The identifiers of the nodes run against the order of insertion.
    for index in [3, 1, 2] {
        sim.insert(NodeId::new(2, index), TestNode::client(), seconds(1))
            .unwrap();
    }
    sim.insert(SERVER, TestNode::Server { max_delay: 1 }, Time::ZERO)
        .unwrap();
    sim.insert(NodeId::new(2, 0), TestNode::client(), Time::ZERO)
        .unwrap();
    let log = finish(&mut sim);

    // A start has no cause, and its position is checked below.
    let order: Vec<_> = log
        .inputs
        .iter()
        .filter(|(origin, _)| origin.cause.is_some())
        .map(|(origin, _)| (origin.time, origin.cause))
        .collect();
    assert!(order.is_sorted(), "{order:?}");
    let started = log
        .inputs
        .iter()
        .filter(|(_, input)| *input == Input::Start);
    let started: Vec<_> = started.map(|(origin, _)| origin.node.index()).collect();
    assert_eq!(started, [0, 0, 3, 1, 2]);
    let answered = log
        .events
        .iter()
        .filter(|(.., event)| *event == Event::Answered);
    let answered: Vec<_> = answered.map(|(_, node, _)| node.index()).collect();
    assert_eq!(answered, [0, 3, 1, 2]);
}

#[test]
fn every_event_names_its_cause() {
    let client = NodeId::new(2, 0);
    let (nobody, outside) = (NodeId::new(9, 0), NodeId::new(9, 9));
    let mut log = Log::default();
    let mut sim = Sim::new(1);
    sim.insert(client, TestNode::client(), Time::ZERO).unwrap();
    // The reply takes no time, because the only number below 1 is 0.
    sim.insert(SERVER, TestNode::Server { max_delay: 1 }, Time::ZERO)
        .unwrap();
    sim.send(outside, nobody, Message::Answer(0), &mut log);
    while sim.step(&mut log) {}

    let Some((_, _, Event::Sent(number))) = log.events.first() else {
        panic!("the client sent nothing");
    };
    let sent = format!("reported Sent({number})");
    let all: Vec<_> = log
        .all
        .iter()
        .map(|(origin, text)| {
            let cause = origin.cause.map(EventId::as_u64);
            (origin.id.as_u64(), cause, origin.node, text.as_str())
        })
        .collect();
    // Numbers 0 and 1 went to the insertions, which are not events.
    assert_eq!(
        all,
        [
            (2, None, outside, "sent to 9.0"),
            (3, None, client, "start"),
            (4, Some(3), client, "sent to 1.0"),
            (5, Some(3), client, "timer set for 15.000000000"),
            (6, Some(3), client, sent.as_str()),
            (7, None, SERVER, "start"),
            (8, Some(2), nobody, "lost"),
            (9, Some(4), SERVER, "received from 2.0"),
            (10, Some(9), SERVER, "timer set for 0.000000000"),
            (11, Some(10), SERVER, "timer expired"),
            (12, Some(11), SERVER, "sent to 2.0"),
            (13, Some(12), client, "received from 1.0"),
            (14, Some(13), client, "timer 5 cancelled"),
            (15, Some(13), client, "reported Answered"),
        ]
    );
}

#[test]
fn numbers_rise_and_causes_come_first() {
    let log = finish(&mut busy(7, 0..50));
    let mut seen = rusty_core_types::collections::BTreeSet::new();
    for (origin, text) in &log.all {
        assert!(seen.last() < Some(&origin.id), "{origin:?} {text}");
        assert_eq!(origin.cause.is_none(), text == "start", "{origin:?} {text}");
        if let Some(cause) = origin.cause {
            assert!(seen.contains(&cause), "{origin:?} {text}");
        }
        seen.insert(origin.id);
    }
}

#[test]
fn cancelling_a_timer_that_is_gone_is_not_an_event() {
    let target = serde_json::from_str(r#"{"at":0,"event":99}"#).unwrap();
    let mut sim = Sim::new(1);
    sim.insert(SERVER, TestNode::Meddler { target }, Time::ZERO)
        .unwrap();
    let log = finish(&mut sim);
    assert_eq!(log.all.len(), 1, "only the start: {:?}", log.all);
}

#[test]
fn a_late_observer_sees_the_same_events() {
    let whole = finish(&mut busy(7, 0..50));
    let mut sim = busy(7, 0..50);
    sim.run_until(seconds(20), &mut ());
    let rest = finish(&mut sim);

    assert!(!rest.all.is_empty() && rest.all.len() < whole.all.len());
    assert!(whole.all.ends_with(&rest.all));
}

#[test]
fn an_observer_that_wants_nothing_gets_nothing() {
    struct Asleep;
    impl Observer<TestNode> for Asleep {
        fn wants_events(&self) -> bool {
            false
        }

        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            panic!("nobody wanted {event:?}");
        }
    }
    let mut sim = busy(7, 0..3);
    sim.send(SERVER, SERVER, Message::Answer(0), &mut Asleep);
    while sim.step(&mut Asleep) {}
}

#[test]
fn reports_are_built_only_while_somebody_listens() {
    struct Listener {
        awake: bool,
    }
    impl Observer<TestNode> for Listener {
        fn wants_events(&self) -> bool {
            self.awake
        }

        fn event(&mut self, _: &RunEvent<'_, Message, Timer, Event>) {}
    }
    let reporter = NodeId::new(3, 0);
    let built = Cell::new(0);
    let mut sim = Sim::new(1);
    sim.insert(reporter, TestNode::Reporter { built }, Time::ZERO)
        .unwrap();
    // With the start, one input for each step below.
    for _ in 0..2 {
        sim.send(SERVER, reporter, Message::Answer(0), &mut ());
    }

    // The answer of an observer may change during a run.
    for (awake, expected) in [(false, 0), (true, 1), (false, 1)] {
        assert!(sim.step(&mut Listener { awake }));
        let Some(TestNode::Reporter { built }) = sim.node(reporter) else {
            panic!("the reporter is missing");
        };
        assert_eq!(built.get(), expected, "awake: {awake}");
    }
}

/// The first wants only three events.
#[test]
fn two_observers_each_get_what_they_want() {
    struct First(Vec<EventId>);
    impl Observer<TestNode> for First {
        fn wants_events(&self) -> bool {
            self.0.len() < 3
        }

        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            self.0.push(event.id);
        }
    }
    let alone = finish(&mut busy(7, 0..3));
    let mut first = First(Vec::new());
    let mut both = (&mut first, Log::default());

    let mut sim = busy(7, 0..3);
    while sim.step(&mut both) {}

    assert_eq!(both.1, alone);
    assert_eq!(first.0.len(), 3);
}

#[test]
fn the_seed_decides_the_run() {
    let run = |seed| finish(&mut busy(seed, 0..50));
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8));
}

#[test]
fn a_new_node_does_not_change_the_random_numbers_of_others() {
    let numbers = |log: &Log, index| -> Vec<_> {
        let events = log.events_of(NodeId::new(2, index)).into_iter();
        events
            .filter(|(_, event)| matches!(event, Event::Sent(_)))
            .collect()
    };
    // Without a server, all clients send five times.
    let run = |clients: &[u32]| {
        let mut sim = Sim::new(7);
        for &index in clients {
            sim.insert(NodeId::new(2, index), TestNode::client(), Time::ZERO)
                .unwrap();
        }
        finish(&mut sim)
    };
    let (few, many) = (run(&[1, 3]), run(&[0, 1, 2, 3]));

    for index in [1, 3] {
        assert_eq!(numbers(&few, index).len(), 5);
        assert_eq!(numbers(&few, index), numbers(&many, index));
    }
    assert_ne!(numbers(&many, 1), numbers(&many, 3));
}

/// These values must never change on any platform, or old runs can no longer be
/// reproduced.
#[test]
fn random_streams_are_stable() {
    let mut sim = Sim::new(42);
    sim.insert(NodeId::new(2, 7), TestNode::client(), Time::ZERO)
        .unwrap();
    sim.step(&mut ());
    let Some(TestNode::Client { number, .. }) = sim.node(NodeId::new(2, 7)) else {
        panic!("the client is missing");
    };
    // Checked against a separate implementation of ChaCha.
    assert_eq!(*number, 6_611_860_136_467_150_373);
}

#[test]
fn a_saved_run_continues_like_the_original() {
    let mut original = busy(7, 0..50);
    original.run_until(seconds(20), &mut ());
    assert!(original.next_time().is_some(), "timers must be pending");

    let saved = serde_json::to_string(&original).unwrap();
    let mut restored: Sim<TestNode> = serde_json::from_str(&saved).unwrap();
    let mut fork = original.clone();
    assert_eq!(serde_json::to_string(&restored).unwrap(), saved);

    let log = finish(&mut original);
    assert!(
        log.events
            .iter()
            .any(|(.., event)| matches!(event, Event::Sent(_)))
    );
    assert_eq!(finish(&mut restored), log);
    assert_eq!(finish(&mut fork), log);
    let end = serde_json::to_string(&original).unwrap();
    assert_eq!(serde_json::to_string(&restored).unwrap(), end);
    assert_eq!(serde_json::to_string(&fork).unwrap(), end);
}

#[test]
fn watching_does_not_change_the_run() {
    let mut watched = busy(7, 0..50);
    let mut unwatched = watched.clone();
    finish(&mut watched);
    while unwatched.step(&mut ()) {}
    assert_eq!(
        serde_json::to_string(&watched).unwrap(),
        serde_json::to_string(&unwatched).unwrap()
    );
}

#[test]
fn time_advances_to_the_requested_moment() {
    let mut sim = busy(7, []);
    sim.run_until(seconds(5), &mut ());
    assert_eq!(sim.now(), seconds(5));
    sim.run_until(seconds(4), &mut ());
    assert_eq!(sim.now(), seconds(5), "time never goes back");

    // A start in the past happens now.
    sim.insert(NodeId::new(2, 0), TestNode::client(), seconds(1))
        .unwrap();
    assert_eq!(sim.next_time(), Some(seconds(5)));
}

#[test]
fn running_to_a_moment_includes_what_is_due_then() {
    let mut sim = Sim::new(1);
    sim.insert(NodeId::new(2, 0), TestNode::client(), seconds(5))
        .unwrap();
    let mut log = Log::default();
    sim.run_until(Time::from_nanos(4_999_999_999), &mut log);
    assert_eq!(log.inputs.len(), 0);
    // Also through a trait object.
    let observer: &mut dyn Observer<TestNode> = &mut log;
    sim.run_until(seconds(5), observer);
    assert_eq!(log.inputs.len(), 1);
}

/// serde reads the content of a tagged enum through a buffer, which supports
/// fewer types than reading it directly.
#[test]
fn a_saved_run_can_be_part_of_a_tagged_document() {
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind")]
    enum Document {
        Snapshot(Sim<TestNode>),
    }
    let mut sim = busy(7, 0..3);
    sim.run_until(seconds(20), &mut ());
    let saved = serde_json::to_string(&Document::Snapshot(sim)).unwrap();
    let restored: Document = serde_json::from_str(&saved).unwrap();
    assert_eq!(serde_json::to_string(&restored).unwrap(), saved);
}

#[test]
fn an_identifier_can_be_used_once() {
    let mut sim = busy(7, []);
    let before = serde_json::to_string(&sim).unwrap();
    assert_eq!(
        sim.insert(SERVER, TestNode::client(), Time::ZERO),
        Err(DuplicateNode(SERVER))
    );
    assert_eq!(serde_json::to_string(&sim).unwrap(), before);
    assert_eq!(sim.nodes().count(), 1);
}
