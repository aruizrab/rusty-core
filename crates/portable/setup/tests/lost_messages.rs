//! Messages between the gNB and the AMF get lost while a phone comes and goes. In the end,
//! neither of the two keeps anything of its connection.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{ops::Range, time::Duration};

use rusty_core_gnb::Uplink;
use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_sim::Sim;
use rusty_core_ue::Command;
use serde::{Deserialize, Serialize};

const ONE_REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const REGISTRATION: Time = second(1);
/// When the phone goes. It has had the time to repeat what was lost before.
const DEPARTURE: Time = second(1000);
/// Longer than anyone tries again.
const END: Time = second(1200);

const fn second(number: u64) -> Time {
    Time::from_nanos(number * 1_000_000_000)
}

/// Which of the messages on N2 do not arrive at a node, once the gNB is connected.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Loss {
    /// Those with these numbers, counted from zero.
    Numbers(Range<u32>),
    /// Each one with this chance, in percent.
    Percent(u64),
}

/// A node that does not get all of its messages.
#[derive(Clone, Serialize, Deserialize)]
struct Lossy {
    node: AnyNode,
    loss: Loss,
    /// How many messages on N2 were for this node since the gNB is connected.
    count: u32,
}

impl Node for Lossy {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        if let Input::Message {
            message: Message::N2(_),
            ..
        } = &input
            && ctx.now() > Time::ZERO
        {
            let is_lost = match &self.loss {
                Loss::Numbers(numbers) => numbers.contains(&self.count),
                Loss::Percent(chance) => ctx.random_below(100) < *chance,
            };
            self.count += 1;
            if is_lost {
                return;
            }
        }
        ctx.delegate(|ctx| self.node.handle(input, ctx));
    }
}

/// How the phone goes.
#[derive(Clone, Copy, Debug)]
enum Departure {
    Deregister,
    SwitchOff,
    /// Nobody but the gNB notices.
    RadioLost,
}

const DEPARTURES: [Departure; 3] = [
    Departure::Deregister,
    Departure::SwitchOff,
    Departure::RadioLost,
];

struct Run {
    sim: Sim<Lossy>,
    amf: NodeId,
    gnb: NodeId,
    phone: NodeId,
}

impl Run {
    /// The phone comes and goes while messages get lost.
    fn new(seed: u64, [to_amf, to_gnb]: &[Loss; 2], departure: Departure) -> Self {
        let scenario = Scenario::parse(ONE_REGISTRATION).unwrap();
        let simulation = Simulation::new(&scenario).unwrap();
        let named = |name| {
            let mut names = simulation.names.iter();
            *names.find(|(_, other)| *other == name).unwrap().0
        };
        let [amf, gnb, phone] = ["amf", "gnb-1", "phone-1"].map(named);
        let mut sim = Sim::new(seed);
        for (id, node) in simulation.sim.nodes() {
            let loss = match id {
                _ if id == amf => to_amf.clone(),
                _ if id == gnb => to_gnb.clone(),
                _ => Loss::Numbers(0..0),
            };
            // The test tells the phone what to do.
            if !matches!(node, AnyNode::Timeline(_)) {
                let node = Lossy {
                    node: node.clone(),
                    loss,
                    count: 0,
                };
                sim.insert(id, node, Time::ZERO).unwrap();
            }
        }
        let mut run = Self {
            sim,
            amf,
            gnb,
            phone,
        };
        run.sim.run_until(REGISTRATION, &mut ());
        run.tell_phone(Command::Register);
        run.leave(departure);
        run
    }

    fn tell_phone(&mut self, command: Command) {
        let command = Message::Command(command);
        self.sim.send(self.amf, self.phone, command, &mut ());
    }

    fn leave(&mut self, departure: Departure) {
        self.sim.run_until(DEPARTURE, &mut ());
        match departure {
            Departure::Deregister => self.tell_phone(Command::Deregister),
            Departure::SwitchOff => self.tell_phone(Command::SwitchOff),
            Departure::RadioLost => {
                let lost = Message::Uplink(Uplink::Release);
                self.sim.send(self.phone, self.gnb, lost, &mut ());
            }
        }
        self.sim.run_until(END, &mut ());
    }

    fn received(&self, node: NodeId) -> u32 {
        self.sim.node(node).unwrap().count
    }

    /// How many connections the gNB and the AMF know.
    fn connections(&self) -> [usize; 2] {
        let [gnb, amf] = [self.gnb, self.amf].map(|id| &self.sim.node(id).unwrap().node);
        let (AnyNode::Gnb(gnb), AnyNode::Amf(amf)) = (gnb, amf) else {
            panic!("other nodes");
        };
        [gnb.known_phones(), amf.connected_phones()]
    }
}

const NOTHING: Loss = Loss::Numbers(0..0);

/// One message is lost, or up to four in a row, at any point and in either direction.
#[test]
fn losses_at_any_moment_leave_nothing_behind() {
    for departure in DEPARTURES {
        let run = Run::new(1, &[NOTHING, NOTHING], departure);
        assert_eq!(run.connections(), [0, 0]);
        let received = [run.received(run.amf), run.received(run.gnb)];
        assert!(received.iter().all(|count| *count > 3), "{received:?}");
        for (direction, count) in received.into_iter().enumerate() {
            for (first, length) in (0..count).flat_map(|first| (1..5).map(move |n| (first, n))) {
                let mut losses = [NOTHING, NOTHING];
                losses[direction] = Loss::Numbers(first..first + length);
                let run = Run::new(1, &losses, departure);
                assert_eq!(run.connections(), [0, 0], "{departure:?}, {losses:?}");
            }
        }
    }
}

#[test]
fn random_losses_leave_nothing_behind() {
    for (seed, departure) in (0..100).flat_map(|seed| DEPARTURES.map(|it| (seed, it))) {
        let losses = [Loss::Percent(20), Loss::Percent(20)];
        let run = Run::new(seed, &losses, departure);
        assert_eq!(run.connections(), [0, 0], "{departure:?}, seed {seed}");
    }
}

/// More tries cannot help if none arrives. Then the AMF learns it when the phone comes back.
#[test]
fn a_phone_that_the_amf_did_not_let_go_can_come_back() {
    let radio_lost = Departure::RadioLost;
    let run = Run::new(1, &[NOTHING, NOTHING], radio_lost);
    // The last two are the request to let the phone go, and that this is done.
    let request = run.received(run.amf) - 2;
    let losses = [Loss::Numbers(request..request + 5), NOTHING];
    let mut run = Run::new(1, &losses, radio_lost);
    assert_eq!(run.received(run.amf), request + 5);
    assert_eq!(run.connections(), [0, 1]);

    run.tell_phone(Command::Register);
    run.sim
        .run_until(END.after(Duration::from_secs(100)), &mut ());
    assert_eq!(run.connections(), [1, 1]);
}
