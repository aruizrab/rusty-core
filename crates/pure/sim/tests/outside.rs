//! Messages that enter and leave, and random numbers from elsewhere.

use core::convert::Infallible;
use std::time::Duration;

use rand_core::{Rng, TryRng};
use rusty_core_node::{
    Ctx, EventId, EventKind, HideKeys, Input, Node, NodeId, Observer, RunEvent, Time,
};
use rusty_core_sim::{Outbound, Randomness, Sim};
use serde::{Deserialize, Serialize};

const INSIDE: NodeId = NodeId::new(1, 0);
const OUTSIDE: NodeId = NodeId::new(7, 3);
/// Of a group that nobody opened.
const NOWHERE: NodeId = NodeId::new(8, 3);

/// A question names who should get the answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Message {
    Question(NodeId),
    Answer(u64),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        self.clone()
    }
}

/// Answers with a random number.
#[derive(Clone, Serialize, Deserialize)]
struct Oracle;

impl Node for Oracle {
    type Message = Message;
    type Timer = ();
    type Event = ();

    fn handle(&mut self, input: Input<Message, ()>, ctx: &mut Ctx<'_, Self>) {
        if let Input::Message {
            message: Message::Question(to),
            ..
        } = input
        {
            let number = ctx.random_u64();
            ctx.send(to, Message::Answer(number));
        }
    }
}

/// What happened, with its number and cause.
#[derive(Default)]
struct Log(Vec<(&'static str, NodeId, EventId, Option<EventId>)>);

impl Observer<Oracle> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, (), ()>) {
        let kind = match event.kind {
            EventKind::Sent { .. } => "sent",
            EventKind::Input(Input::Message { .. }) => "received",
            EventKind::Lost(_) => "lost",
            _ => return,
        };
        self.0.push((kind, event.node, event.id, event.cause));
    }
}

fn simulation() -> Sim<Oracle> {
    let mut sim = Sim::new(1);
    sim.open_group(OUTSIDE.group());
    sim.insert(INSIDE, Oracle, Time::ZERO)
        .expect("the identifier is free");
    sim
}

#[test]
fn a_question_from_outside_gets_its_answer_outside() {
    let mut sim = simulation();
    let mut log = Log::default();
    let now = Time::ZERO.after(Duration::from_secs(3));
    sim.run_until(now, &mut log);

    let question = sim.send(OUTSIDE, INSIDE, Message::Question(OUTSIDE), &mut log);
    assert_eq!(
        sim.take_outbound(),
        [],
        "nothing happens before the next step"
    );
    sim.run_until(now, &mut log);

    let outbound = sim.take_outbound();
    let [
        Outbound {
            from: INSIDE,
            to: OUTSIDE,
            message: Message::Answer(_),
        },
    ] = outbound[..]
    else {
        panic!("{outbound:?}");
    };
    assert_eq!(sim.take_outbound(), [], "each message leaves once");

    // Each event names the one before it as its cause.
    let kinds: Vec<_> = log
        .0
        .iter()
        .map(|(kind, node, ..)| (*kind, *node))
        .collect();
    let expected = [
        ("sent", OUTSIDE),
        ("received", INSIDE),
        ("sent", INSIDE),
        ("received", OUTSIDE),
    ];
    assert_eq!(kinds, expected);
    assert_eq!((log.0[0].2, log.0[0].3), (question, None));
    for pair in log.0.windows(2) {
        assert_eq!(pair[1].3, Some(pair[0].2));
    }
}

#[test]
fn a_message_to_a_group_that_is_not_open_is_lost() {
    let mut sim = simulation();
    let mut log = Log::default();
    sim.send(OUTSIDE, INSIDE, Message::Question(NOWHERE), &mut log);
    sim.run_until(Time::ZERO, &mut log);
    assert_eq!(sim.take_outbound(), []);
    assert_eq!(
        log.0.last().map(|(kind, node, ..)| (*kind, *node)),
        Some(("lost", NOWHERE))
    );
}

#[test]
fn a_node_that_was_inserted_is_not_outside() {
    let mut sim = simulation();
    sim.insert(OUTSIDE, Oracle, Time::ZERO).unwrap();
    sim.send(INSIDE, OUTSIDE, Message::Answer(1), &mut ());
    sim.run_until(Time::ZERO, &mut ());
    assert_eq!(sim.take_outbound(), []);
}

#[test]
fn messages_that_wait_to_leave_are_saved() {
    let mut sim = simulation();
    sim.send(OUTSIDE, INSIDE, Message::Question(OUTSIDE), &mut ());
    sim.run_until(Time::ZERO, &mut ());
    let saved = serde_json::to_string(&sim).unwrap();
    let mut restored: Sim<Oracle> = serde_json::from_str(&saved).unwrap();
    let waiting = restored.take_outbound();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting, sim.take_outbound());

    // It still knows which nodes are outside.
    restored.send(OUTSIDE, INSIDE, Message::Question(OUTSIDE), &mut ());
    restored.run_until(Time::ZERO, &mut ());
    assert_eq!(restored.take_outbound().len(), 1);
}

/// Every number is the same, which a seed would never give.
#[derive(Clone, Serialize, Deserialize)]
struct Always(u64);

impl TryRng for Always {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        Ok(0)
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        Ok(self.0)
    }

    fn try_fill_bytes(&mut self, octets: &mut [u8]) -> Result<(), Infallible> {
        octets.fill(0);
        Ok(())
    }
}

impl Randomness for Always {
    type Stream = Self;

    fn stream(&self, _: NodeId) -> Self {
        self.clone()
    }

    fn draw(stream: &mut Self) -> &mut dyn Rng {
        stream
    }
}

#[test]
fn nodes_draw_from_the_source_that_the_program_chose() {
    let mut sim = Sim::<Oracle, (), _>::with_randomness(Always(42), ());
    sim.open_group(OUTSIDE.group());
    sim.insert(INSIDE, Oracle, Time::ZERO).unwrap();
    for _ in 0..2 {
        sim.send(OUTSIDE, INSIDE, Message::Question(OUTSIDE), &mut ());
    }
    sim.run_until(Time::ZERO, &mut ());
    let answers = sim.take_outbound().into_iter().map(|it| it.message);
    assert!(answers.eq([Message::Answer(42), Message::Answer(42)]));
}
