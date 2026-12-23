//! The guarantees of the scheduler, shown with a small request and answer
//! protocol.

use std::time::Duration;

use rusty_core_node::{Ctx, Input, InputId, Node, NodeId, Time, TimerId};
use rusty_core_sim::{Delivery, DuplicateNode, Observer, Sim};
use serde::{Deserialize, Serialize};

const SERVER: NodeId = NodeId::new(1, 0);
const TIMEOUT: Duration = Duration::from_secs(15);
const ATTEMPTS: u32 = 5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Message {
    Request(u64),
    Answer(u64),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Timer {
    Retry,
    Reply(NodeId, u64),
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
    Sent(u64),
    Answered,
    GaveUp,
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
            _ => {}
        }
    }
}

/// Records everything as text or values.
#[derive(Clone, Debug, Default, PartialEq)]
struct Log {
    inputs: Vec<(Delivery, Input<Message, Timer>)>,
    lost: Vec<Delivery>,
    events: Vec<(Time, NodeId, Event)>,
}

impl Observer<TestNode> for Log {
    fn input(&mut self, delivery: &Delivery, input: &Input<Message, Timer>) {
        self.inputs.push((*delivery, input.clone()));
    }

    fn undeliverable(&mut self, delivery: &Delivery, _: &Input<Message, Timer>) {
        self.lost.push(*delivery);
    }

    fn event(&mut self, delivery: &Delivery, event: Event) {
        self.events.push((delivery.time, delivery.node, event));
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
            .any(|(delivery, _)| delivery.id == target.input())
    );
}

#[test]
fn cancelling_a_timer_cannot_remove_a_message() {
    let meddler = NodeId::new(3, 0);
    let mut sim = Sim::new(1);
    let target: TimerId = serde_json::from_str(r#"{"at":0,"input":1}"#).unwrap();
    sim.insert(meddler, TestNode::Meddler { target }, Time::ZERO)
        .unwrap();
    let message = sim.send(SERVER, meddler, Message::Answer(0));
    assert_eq!(message, target.input());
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

    let order: Vec<_> = log
        .inputs
        .iter()
        .map(|(delivery, _)| (delivery.time, delivery.id))
        .collect();
    assert!(order.is_sorted(), "{order:?}");
    let started = log
        .inputs
        .iter()
        .filter(|(_, input)| *input == Input::Start);
    let started: Vec<_> = started.map(|(delivery, _)| delivery.node.index()).collect();
    assert_eq!(started, [0, 0, 3, 1, 2]);
    let answered = log
        .events
        .iter()
        .filter(|(.., event)| *event == Event::Answered);
    let answered: Vec<_> = answered.map(|(_, node, _)| node.index()).collect();
    assert_eq!(answered, [0, 3, 1, 2]);
}

#[test]
fn every_input_names_its_cause() {
    let mut sim = Sim::new(1);
    sim.insert(SERVER, TestNode::Server { max_delay: 1 }, Time::ZERO)
        .unwrap();
    sim.insert(NodeId::new(2, 0), TestNode::client(), Time::ZERO)
        .unwrap();
    let outside = sim.send(NodeId::new(9, 9), SERVER, Message::Answer(0));
    let log = finish(&mut sim);

    let chain: Vec<_> = log
        .inputs
        .iter()
        .map(|(delivery, _)| (delivery.id.as_u64(), delivery.cause.map(InputId::as_u64)))
        .collect();
    // Two starts and the message from outside. Then the request, the server's
    // timer and the answer. Number 4 was the timeout, which never happened.
    assert_eq!(outside.as_u64(), 2);
    assert_eq!(
        chain,
        [
            (0, None),
            (1, None),
            (2, None),
            (3, Some(1)),
            (5, Some(3)),
            (6, Some(5))
        ]
    );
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
