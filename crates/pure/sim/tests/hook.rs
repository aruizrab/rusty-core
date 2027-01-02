//! What a hook does to messages and nodes, and what observers learn of it.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{collections::VecDeque, time::Duration};

use rusty_core_node::{
    Ctx, EventId, EventKind, FaultEffect, HideKeys, Input, Node, NodeId, Observer, RunEvent, Time,
};
use rusty_core_sim::{
    Action, Hook, Incident, Interference, Nodes, RandomStream, Report, Sending, Sim, Tampering,
};
use serde::{Deserialize, Serialize};

const A: NodeId = NodeId::new(1, 0);
const B: NodeId = NodeId::new(2, 0);
const MILLI: Duration = Duration::from_millis(1);

fn milli(number: u32) -> Time {
    Time::ZERO.after(MILLI * number)
}

/// A number, and a secret that only `with_keys` shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Number(u32, u32);

impl HideKeys for Number {
    fn without_keys(&self) -> Self {
        Self(self.0, 0)
    }
}

/// Remembers what it gets, and sets a timer when it starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Memory {
    starts: u32,
    got: Vec<(Time, u32)>,
    expired: u32,
}

impl Node for Memory {
    type Message = Number;
    type Timer = ();
    type Event = ();

    fn handle(&mut self, input: Input<Number, ()>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {
                self.starts += 1;
                ctx.set_timer(MILLI * 10, ());
            }
            Input::Message { message, .. } => self.got.push((ctx.now(), message.0)),
            Input::Timer(()) => self.expired += 1,
        }
    }
}

/// Does to each message what the list says for its number, and acts at certain times.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Script {
    tampering: Vec<(u32, Trick)>,
    restarts: VecDeque<Time>,
    fails: VecDeque<Time>,
    starts: VecDeque<Time>,
    cuts: VecDeque<Time>,
    /// Whether only B learns of a cut.
    hides_cuts: bool,
    /// Whether it does not fail, but is switched off.
    is_planned: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Trick {
    Drop,
    Delay(Duration),
    Replace(u32),
    Duplicate(Duration),
}

impl Hook<Memory> for Script {
    fn sending(&mut self, sending: &Sending<'_, Number>) -> Vec<Interference<Number>> {
        let tricks = self.tampering.iter().zip(0..);
        let concerned = tricks.filter(|((number, _), _)| *number == sending.message.0);
        let interferences = concerned.map(|((_, trick), fault)| Interference {
            fault,
            tampering: match *trick {
                Trick::Drop => Tampering::Drop,
                Trick::Delay(by) => Tampering::Delay(by),
                Trick::Replace(number) => Tampering::Replace(Number(number, 99)),
                Trick::Duplicate(after) => Tampering::Duplicate(after),
            },
        });
        interferences.collect()
    }

    fn next_time(&self) -> Option<Time> {
        let changes = self.restarts.iter().chain(&self.fails).chain(&self.starts);
        changes.chain(&self.cuts).min().copied()
    }

    fn act(&mut self, now: Time, _: &dyn Nodes<Memory>) -> Option<Action<Memory>> {
        let is_due = |time: &mut Time| *time <= now;
        let (event, fault) = if self.restarts.pop_front_if(is_due).is_some() {
            (Incident::Restart(Memory::default()), 100)
        } else if self.fails.pop_front_if(is_due).is_some() {
            let event = if self.is_planned {
                Incident::SwitchOff
            } else {
                Incident::Fail
            };
            (event, 300)
        } else if self.starts.pop_front_if(is_due).is_some() {
            (Incident::Start(Memory::default()), 400)
        } else {
            self.cuts.pop_front_if(is_due)?;
            let notice = Number(7, 0);
            let event = Incident::Disconnect {
                from: A,
                tells_other: !self.hides_cuts,
                notice,
            };
            (event, 200)
        };
        let node = B;
        Some(Action::Strike {
            fault,
            cause: None,
            node,
            event,
        })
    }
}

/// Every event as text, with its number and that of its cause.
#[derive(Default)]
struct Log(Vec<(EventId, Option<EventId>, NodeId, String)>);

impl Observer<Memory> for Log {
    fn event(&mut self, event: &RunEvent<'_, Number, (), ()>) {
        let text = match &event.kind {
            EventKind::Fault { fault, effect } => match effect {
                FaultEffect::Dropped => format!("{fault} dropped"),
                FaultEffect::Delayed { by } => format!("{fault} delayed by {by:?}"),
                FaultEffect::Changed(message) => format!("{fault} changed to {message:?}"),
                FaultEffect::Duplicated { after } => format!("{fault} duplicated after {after:?}"),
                FaultEffect::Restarted => format!("{fault} restarted"),
                FaultEffect::Failed => format!("{fault} failed"),
                FaultEffect::SwitchedOff => format!("{fault} switched off"),
                FaultEffect::Started => format!("{fault} is on again"),
                FaultEffect::Weakened { by, over } => {
                    format!("{fault} weaker by {by} after {over:?}")
                }
                FaultEffect::Disconnected { from } => format!("{fault} disconnected from {from}"),
                FaultEffect::LostUnderWay {
                    to,
                    message,
                    request,
                } => {
                    let request = self.0.iter().find(|event| event.0 == *request).unwrap();
                    let message = message.with_keys().0;
                    format!("{fault} lost {message} to {to} after {}", request.3)
                }
            },
            EventKind::Input(Input::Message { message, .. }) => {
                format!("got {}", message.with_keys().0)
            }
            EventKind::Sent { message, .. } => format!("sent {}", message.with_keys().0),
            EventKind::Input(Input::Start) => "started".to_owned(),
            EventKind::Lost(_) => "lost".to_owned(),
            _ => return,
        };
        self.0.push((event.id, event.cause, event.node, text));
    }
}

impl Log {
    /// What led to the last event with this text, from the first cause on.
    fn chain(&self, text: &str) -> Vec<&str> {
        let mut found = self.0.iter().rfind(|(.., other)| other == text);
        let mut chain = Vec::new();
        while let Some((_, cause, _, text)) = found {
            chain.insert(0, text.as_str());
            found = cause.and_then(|cause| self.0.iter().find(|(id, ..)| *id == cause));
        }
        chain
    }
}

/// Two nodes, of which A sends the messages 1 to 3 to B after one millisecond.
fn run(script: Script) -> (Sim<Memory, Script>, Log) {
    let mut sim = Sim::with_hook(1, script);
    sim.insert(A, Memory::default(), Time::ZERO).unwrap();
    sim.insert(B, Memory::default(), Time::ZERO).unwrap();
    let mut log = Log::default();
    sim.run_until(milli(1), &mut log);
    for number in 1..=3 {
        sim.send(A, B, Number(number, 42), &mut log);
    }
    (sim, log)
}

fn with(tampering: &[(u32, Trick)]) -> (Vec<(Time, u32)>, Log) {
    let (mut sim, mut log) = run(Script {
        tampering: tampering.to_vec(),
        ..Script::default()
    });
    sim.run_until(milli(100), &mut log);
    (sim.node(B).unwrap().got.clone(), log)
}

fn all_at(time: u32, numbers: &[u32]) -> Vec<(Time, u32)> {
    let numbers = numbers.iter();
    numbers.map(|number| (milli(time), *number)).collect()
}

#[test]
fn a_dropped_message_never_arrives() {
    let (got, log) = with(&[(2, Trick::Drop), (2, Trick::Delay(MILLI))]);
    assert_eq!(got, all_at(1, &[1, 3]));
    assert_eq!(log.chain("0 dropped"), ["sent 2", "0 dropped"]);
    // Nothing else can happen to it.
    assert_eq!(log.chain("1 delayed by 1ms"), [""; 0]);
}

#[test]
fn a_delayed_message_is_overtaken() {
    let (got, log) = with(&[(1, Trick::Delay(MILLI)), (1, Trick::Delay(MILLI * 2))]);
    let mut expected = all_at(1, &[2, 3]);
    expected.push((milli(4), 1));
    assert_eq!(got, expected);
    let chain = ["sent 1", "0 delayed by 1ms", "1 delayed by 2ms", "got 1"];
    assert_eq!(log.chain("got 1"), chain);
}

#[test]
fn a_changed_message_takes_the_place_of_the_original_and_hides_its_keys() {
    let (got, log) = with(&[(2, Trick::Replace(20))]);
    assert_eq!(got, all_at(1, &[1, 20, 3]));
    let chain = ["sent 2", "0 changed to Number(20, 0)", "got 20"];
    assert_eq!(log.chain("got 20"), chain);
}

#[test]
fn a_copy_has_the_fault_as_its_cause_and_the_original_does_not() {
    let (got, log) = with(&[
        (2, Trick::Duplicate(MILLI * 5)),
        // This strikes only the original.
        (2, Trick::Replace(20)),
    ]);
    let mut expected = all_at(1, &[1, 20, 3]);
    expected.push((milli(6), 2));
    assert_eq!(got, expected);
    let chain = ["sent 2", "0 duplicated after 5ms", "got 2"];
    assert_eq!(log.chain("got 2"), chain);
    let chain = ["sent 2", "1 changed to Number(20, 0)", "got 20"];
    assert_eq!(log.chain("got 20"), chain);
}

#[test]
fn a_copy_never_overtakes_the_original() {
    let copy = (2, Trick::Duplicate(Duration::ZERO));
    let (got, _) = with(&[copy, (2, Trick::Replace(20))]);
    assert_eq!(got, all_at(1, &[1, 20, 2, 3]));
    let (got, log) = with(&[copy, copy, (2, Trick::Drop)]);
    assert_eq!(got, all_at(1, &[1, 2, 2, 3]));
    assert_eq!(log.chain("2 dropped"), ["sent 2", "2 dropped"]);
}

#[test]
fn messages_on_a_lost_connection_are_lost() {
    let (mut sim, mut log) = run(Script {
        tampering: vec![(2, Trick::Delay(MILLI * 9)), (3, Trick::Delay(MILLI * 2))],
        cuts: [milli(5)].into(),
        ..Script::default()
    });
    sim.run_until(milli(100), &mut log);
    let got = &sim.node(B).unwrap().got;
    assert_eq!(*got, [(milli(1), 1), (milli(3), 3), (milli(5), 7)]);
    let lost = format!("200 lost 2 to {B} after 0 delayed by 9ms");
    let cut = format!("200 disconnected from {A}");
    assert_eq!(log.chain(&lost), [&cut, &lost]);
}

#[test]
fn a_restarted_node_loses_its_state_and_timers_and_keeps_its_messages() {
    let (mut sim, mut log) = run(Script {
        tampering: vec![(3, Trick::Delay(MILLI * 5))],
        restarts: [milli(5)].into(),
        ..Script::default()
    });
    sim.run_until(milli(100), &mut log);
    let expected = Memory {
        starts: 1,
        got: all_at(6, &[3]),
        // Not that of its first life.
        expired: 1,
    };
    assert_eq!(sim.node(B), Some(&expected));
    assert_eq!(sim.node(A).unwrap().expired, 1);
    assert_eq!(log.chain("started"), ["100 restarted", "started"]);
}

#[test]
fn both_ends_learn_that_their_connection_is_lost() {
    let (mut sim, mut log) = run(Script {
        cuts: [milli(5)].into(),
        ..Script::default()
    });
    sim.run_until(milli(100), &mut log);
    assert_eq!(sim.node(A).unwrap().got, all_at(5, &[7]));
    assert_eq!(sim.node(B).unwrap().got.last(), Some(&(milli(5), 7)));
    let chain = ["200 disconnected from 1.0", "sent 7", "got 7"];
    assert_eq!(log.chain("got 7"), chain);
}

#[test]
fn only_one_end_learns_of_it_if_the_hook_says_so() {
    let (mut sim, mut log) = run(Script {
        cuts: [milli(5)].into(),
        hides_cuts: true,
        ..Script::default()
    });
    sim.run_until(milli(100), &mut log);
    assert_eq!(sim.node(A).unwrap().got, []);
    assert_eq!(sim.node(B).unwrap().got.last(), Some(&(milli(5), 7)));
    let notices = log.0.iter().filter(|(.., text)| text == "sent 7");
    assert_eq!(notices.count(), 1);
}

/// It acts before what is due at the same time, and never in the past.
#[test]
fn a_hook_acts_in_time() {
    let (mut sim, mut log) = run(Script {
        restarts: [Time::ZERO, milli(1), milli(50)].into(),
        ..Script::default()
    });
    assert_eq!(sim.next_time(), Some(milli(1)));
    let mut times = Vec::new();
    while let Some(time) = sim.next_time() {
        assert!(sim.step(&mut log));
        assert_eq!(sim.now(), time);
        times.push(time);
    }
    assert!(times.is_sorted());
    assert_eq!(times.last(), Some(&milli(60)));
    assert!(!sim.step(&mut log));
}

#[test]
fn a_saved_run_keeps_its_hook() {
    let (mut sim, _) = run(Script {
        tampering: vec![(9, Trick::Drop), (3, Trick::Delay(MILLI * 5))],
        restarts: [milli(5)].into(),
        cuts: [milli(7)].into(),
        ..Script::default()
    });
    let saved = serde_json::to_string(&sim).unwrap();
    let mut restored: Sim<Memory, Script> = serde_json::from_str(&saved).unwrap();
    let mut logs = [Log::default(), Log::default()];
    for (sim, log) in [&mut sim, &mut restored].into_iter().zip(&mut logs) {
        sim.run_until(milli(8), log);
        sim.send(A, B, Number(9, 0), log);
        sim.run_until(milli(100), log);
    }
    assert_eq!(logs[0].0, logs[1].0);
    assert_eq!(logs[0].chain("0 dropped"), ["sent 9", "0 dropped"]);
}

/// Watching must not change the numbers.
#[test]
fn faults_take_their_numbers_also_when_nobody_watches() {
    let script = Script {
        tampering: vec![(1, Trick::Drop), (2, Trick::Duplicate(MILLI))],
        restarts: [milli(5)].into(),
        cuts: [milli(7)].into(),
        ..Script::default()
    };
    let (mut watched, mut log) = run(script);
    let mut alone = watched.clone();
    watched.run_until(milli(100), &mut log);
    alone.run_until(milli(100), &mut ());
    let save = |sim: &Sim<_, _>| serde_json::to_string(sim).unwrap();
    assert_eq!(save(&watched), save(&alone));
}

#[test]
fn a_stream_gives_every_number_below_a_bound() {
    let mut random = RandomStream::new(1, A);
    let mut seen = [false; 5];
    for _ in 0..200 {
        seen[usize::try_from(random.below(5)).unwrap()] = true;
    }
    assert_eq!(seen, [true; 5]);
    assert_eq!(random.below(0), 0);
}

/// Says something and sends a message because of that, at certain times.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Director {
    /// The next one last.
    moments: Vec<(Time, u32)>,
    said: Option<EventId>,
}

const DIRECTOR: NodeId = NodeId::new(0, 0);

impl Hook<Memory> for Director {
    fn sending(&mut self, _: &Sending<'_, Number>) -> Vec<Interference<Number>> {
        Vec::new()
    }

    fn next_time(&self) -> Option<Time> {
        self.moments.last().map(|(at, _)| *at)
    }

    fn act(&mut self, _: Time, _: &dyn Nodes<Memory>) -> Option<Action<Memory>> {
        if let Some(cause) = self.said.take() {
            let (_, number) = self.moments.pop()?;
            return Some(Action::Send {
                cause: Some(cause),
                from: DIRECTOR,
                to: B,
                message: Number(number, 42),
            });
        }
        Some(Action::Report(Report {
            node: DIRECTOR,
            cause: None,
            event: (),
        }))
    }

    fn observes(&self) -> bool {
        true
    }

    fn observe(&mut self, event: &RunEvent<'_, Number, (), ()>) -> bool {
        let is_report = matches!(event.kind, EventKind::Reported(()));
        if is_report {
            self.said = Some(event.id);
        }
        is_report
    }
}

/// No node has the number of the director.
#[test]
fn a_hook_can_tell_nodes_what_to_do_and_say_why() {
    #[derive(Default)]
    struct Seen(Vec<(Time, NodeId, EventId, Option<EventId>, String)>);
    impl Observer<Memory> for Seen {
        fn event(&mut self, event: &RunEvent<'_, Number, (), ()>) {
            let text = match &event.kind {
                EventKind::Reported(()) => "said".to_owned(),
                EventKind::Sent { to, message } => {
                    format!("sent {:?} to {to}", message.with_keys())
                }
                EventKind::Input(Input::Message { from, message }) => {
                    format!("got {} from {from}", message.with_keys().0)
                }
                _ => return,
            };
            let (time, node) = (event.time, event.node);
            // That is what the hook answered when it saw the event.
            assert_eq!(event.is_excused, text == "said");
            self.0.push((time, node, event.id, event.cause, text));
        }
    }

    let moments = vec![(milli(4), 6), (milli(2), 5)];
    let director = Director {
        moments,
        said: None,
    };
    let mut sim = Sim::with_hook(1, director);
    sim.insert(B, Memory::default(), Time::ZERO).unwrap();
    let mut seen = Seen::default();
    sim.run_until(milli(100), &mut seen);

    let all = &seen.0;
    assert_eq!(all.len(), 6);
    for (events, (at, number)) in all.chunks(3).zip([(2, 5), (4, 6)]) {
        let [said, sent, got] = events else {
            panic!("{events:?}")
        };
        let expected = |node, cause, text: String| (milli(at), node, cause, text);
        let short = |(at, node, _, cause, text): &(Time, NodeId, EventId, _, String)| {
            (*at, *node, *cause, text.clone())
        };
        assert_eq!(short(said), expected(DIRECTOR, None, "said".to_owned()));
        let text = format!("sent Number({number}, 42) to {B}");
        assert_eq!(short(sent), expected(DIRECTOR, Some(said.2), text));
        let text = format!("got {number} from {DIRECTOR}");
        assert_eq!(short(got), expected(B, Some(sent.2), text));
    }
    let got = &sim.node(B).unwrap().got;
    assert_eq!(*got, [(milli(2), 5), (milli(4), 6)]);
}

/// Only the first action gives way here. The second comes before what is still to come.
#[test]
fn a_hook_can_let_everything_else_go_first() {
    #[derive(Clone, Serialize, Deserialize)]
    struct Late {
        left: u32,
        gives_way: bool,
    }
    impl Hook<Memory> for Late {
        fn sending(&mut self, _: &Sending<'_, Number>) -> Vec<Interference<Number>> {
            Vec::new()
        }

        fn next_time(&self) -> Option<Time> {
            (self.left > 0).then_some(Time::ZERO)
        }

        fn gives_way(&self) -> bool {
            self.gives_way && self.left == 2
        }

        fn act(&mut self, _: Time, _: &dyn Nodes<Memory>) -> Option<Action<Memory>> {
            self.left -= 1;
            Some(Action::Send {
                cause: None,
                from: DIRECTOR,
                to: B,
                message: Number(self.left, 0),
            })
        }
    }
    #[derive(Default)]
    struct Seen(Vec<&'static str>);
    impl Observer<Memory> for Seen {
        fn event(&mut self, event: &RunEvent<'_, Number, (), ()>) {
            match &event.kind {
                EventKind::Sent { .. } => self.0.push("sent"),
                EventKind::Input(Input::Start) => self.0.push("started"),
                EventKind::Input(Input::Message { .. }) => self.0.push("got"),
                _ => {}
            }
        }
    }

    for (gives_way, expected) in [
        (true, ["started", "sent", "sent", "got", "got"]),
        (false, ["sent", "sent", "started", "got", "got"]),
    ] {
        let mut sim = Sim::with_hook(1, Late { left: 2, gives_way });
        sim.insert(B, Memory::default(), Time::ZERO).unwrap();
        let mut seen = Seen::default();
        sim.run_until(milli(1), &mut seen);
        assert_eq!(seen.0, expected);
    }
}

#[test]
fn nothing_reaches_a_node_that_is_off_and_it_does_nothing() {
    let (mut sim, mut log) = run(Script {
        tampering: vec![(2, Trick::Delay(MILLI * 5)), (3, Trick::Delay(MILLI * 30))],
        fails: [milli(5), milli(7)].into(),
        starts: [milli(20), milli(21)].into(),
        ..Script::default()
    });
    sim.run_until(milli(6), &mut log);
    assert!(sim.is_off(B) && !sim.is_off(A));
    // It goes on with what it knew.
    let saved = serde_json::to_string(&sim).unwrap();
    let mut sim: Sim<Memory, Script> = serde_json::from_str(&saved).unwrap();
    sim.run_until(milli(100), &mut log);
    assert!(!sim.is_off(B));
    let expected = Memory {
        starts: 1,
        got: all_at(31, &[3]),
        // Not that of its first life.
        expired: 1,
    };
    assert_eq!(sim.node(B), Some(&expected));
    let lost = format!("300 lost 2 to {B} after 0 delayed by 5ms");
    assert_eq!(log.chain(&lost), ["300 failed", &lost]);
    assert_eq!(log.chain("started"), ["400 is on again", "started"]);
    // It cannot fail twice, nor start twice.
    let times = |text: &str| log.0.iter().filter(|(.., other)| other == text).count();
    assert_eq!([times("300 failed"), times("400 is on again")], [1, 1]);
}

/// Only the name differs.
#[test]
fn a_node_can_be_switched_off() {
    let [failed, switched_off] = [false, true].map(|is_planned| {
        let (mut sim, mut log) = run(Script {
            fails: [milli(5)].into(),
            is_planned,
            ..Script::default()
        });
        sim.run_until(milli(100), &mut log);
        assert!(sim.is_off(B));
        log
    });
    assert_eq!(switched_off.chain("300 switched off").len(), 1);
    let events = switched_off.0.iter();
    let events = events.map(|(.., text)| text.replace("switched off", "failed"));
    assert!(events.eq(failed.0.iter().map(|(.., text)| text.clone())));
}

#[test]
fn a_node_can_be_off_from_the_start() {
    let script = Script {
        starts: [milli(20)].into(),
        ..Script::default()
    };
    let mut sim = Sim::with_hook(1, script);
    let mut log = Log::default();
    sim.insert(A, Memory::default(), Time::ZERO).unwrap();
    sim.insert_off(B, Memory::default()).unwrap();
    assert!(sim.insert_off(B, Memory::default()).is_err());
    sim.send(A, B, Number(1, 42), &mut log);
    sim.run_until(milli(19), &mut log);
    assert_eq!(sim.node(B), Some(&Memory::default()));
    assert_eq!(log.chain("lost"), ["sent 1", "lost"]);
    sim.run_until(milli(100), &mut log);
    let node = sim.node(B).unwrap();
    assert_eq!((node.starts, node.expired), (1, 1));
}

/// The other end can find out later that the node is off.
#[test]
fn only_the_other_end_of_a_connection_learns_that_it_is_lost_if_the_node_is_off() {
    let (mut sim, mut log) = run(Script {
        fails: [milli(3)].into(),
        cuts: [milli(5)].into(),
        ..Script::default()
    });
    sim.run_until(milli(100), &mut log);
    assert_eq!(sim.node(A).unwrap().got, all_at(5, &[7]));
    assert_eq!(sim.node(B).unwrap().got, all_at(1, &[1, 2, 3]));
}
