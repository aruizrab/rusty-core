//! Three gNBs and phones that use two of them, while messages take time, come twice, overtake each
//! other or get lost. Whatever happens, in the end the gNBs and the phone agree.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::time::Duration;
use std::collections::BTreeSet;

use common::{
    AMF, GNB, OTHER_GNB, THIRD_GNB, amf_id, config, connect, decode, flow, good, release, session,
    set_up, setup_response,
    xn::{CAPABILITIES, FIRST_KEY, from_phone, other},
};
use rusty_core_codec::ngap::{
    self, InitialContextSetupRequest, KGnb, ModifyRequestTransfer, PduSessionResourceModifyRequest,
    SessionToModify,
};
use rusty_core_crypto::key;
use rusty_core_gnb::{Command, Config, Downlink, Event, Gnb, Message, Timer, Uplink};
use rusty_core_node::{Ctx, EventKind, Input, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::{Action, Hook, Interference, RandomStream, Sending, Sim, Tampering};
use rusty_core_types::{GnbId, PduSessionId};
use serde::{Deserialize, Serialize};

const GNBS: [NodeId; 3] = [GNB, OTHER_GNB, THIRD_GNB];
const PHONES: u32 = 4;
const SESSIONS: [u8; 3] = [5, 6, 7];

fn phone(index: u32) -> NodeId {
    NodeId::new(2, index)
}

#[derive(Clone, Serialize, Deserialize)]
enum Any {
    Gnb(Box<Gnb>),
    /// The numbers that the gNBs gave to phones. The place is the number of the AMF.
    Amf(Vec<(NodeId, ngap::RanUeNgapId)>),
    /// Its second gNB, with its identity and sessions there.
    Phone(Option<(NodeId, u16, Vec<PduSessionId>)>),
}

impl Node for Any {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match (self, input) {
            (Self::Gnb(gnb), input) => ctx.delegate(|ctx| gnb.handle(input, ctx)),
            (Self::Amf(known), Input::Message { from, message }) => {
                let Message::N2(octets) = message else {
                    return;
                };
                let answers: Vec<ngap::Message> = match decode(&octets) {
                    ngap::Message::NgSetupRequest(_) => vec![setup_response().into()],
                    ngap::Message::InitialUeMessage(message) => {
                        let number = known.len() as u64;
                        known.push((from, message.ran_ue_id));
                        serve(number, message.ran_ue_id)
                    }
                    _ => vec![],
                };
                for answer in answers {
                    ctx.send(from, Message::N2(answer.encode().unwrap()));
                }
            }
            (Self::Phone(second), Input::Message { from, message }) => match message {
                Message::Downlink(Downlink::UseSecond {
                    gnb,
                    command,
                    counter,
                    sessions,
                }) => {
                    let identity = command.identity;
                    let key = key::KGnb::from_bytes(FIRST_KEY).for_second_gnb(counter);
                    ctx.send(from, Message::Uplink(Uplink::UsesSecond { identity }));
                    ctx.send(gnb, Message::Uplink(common::arrive_with(identity, &key)));
                    *second = Some((gnb, identity, sessions));
                }
                Message::Downlink(Downlink::SecondServes(sessions)) => {
                    second.as_mut().unwrap().2 = sessions;
                }
                Message::Downlink(Downlink::LeaveSecond | Downlink::Release) => *second = None,
                _ => {}
            },
            _ => {}
        }
    }
}

/// The phone gets a key and three sessions.
fn serve(number: u64, ran_ue_id: ngap::RanUeNgapId) -> Vec<ngap::Message> {
    let context = InitialContextSetupRequest {
        amf_ue_id: amf_id(number),
        ran_ue_id,
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: config().slices,
        security_capabilities: CAPABILITIES,
        key: KGnb::from_bytes(FIRST_KEY),
        nas: None,
    };
    let sessions = ngap::PduSessionResourceSetupRequest {
        amf_ue_id: amf_id(number),
        ran_ue_id,
        ..set_up(SESSIONS.map(good).into())
    };
    vec![context.into(), sessions.into()]
}

/// What happens to messages on their way.
#[derive(Clone, Serialize, Deserialize)]
struct Way {
    random: RandomStream,
    /// Of 100 messages between gNBs, how many are lost, and how many come twice.
    faults: u64,
}

impl Hook<Any> for Way {
    fn sending(&mut self, sending: &Sending<'_, Message>) -> Vec<Interference<Message>> {
        let mut done = vec![];
        let mut add = |tampering| {
            done.push(Interference {
                fault: 0,
                tampering,
            });
        };
        let mut delay = Duration::from_millis(10);
        if self.faults > 0 && matches!(sending.message, Message::Xn(_)) {
            if self.random.below(100) < self.faults {
                add(Tampering::Drop);
            }
            if self.random.below(100) < self.faults {
                add(Tampering::Duplicate(Duration::from_millis(
                    self.random.below(100),
                )));
            }
            delay += Duration::from_millis(self.random.below(30));
        }
        add(Tampering::Delay(delay));
        done
    }

    fn next_time(&self) -> Option<Time> {
        None
    }

    fn act(&mut self, _: Time) -> Option<Action<Any>> {
        None
    }
}

/// Which events there were, by their names.
#[derive(Default)]
struct Seen(BTreeSet<String>);

impl Observer<Any> for Seen {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(event) = event.kind {
            let text = format!("{event:?}");
            let name = text.split([' ', '(']).next().unwrap();
            if !self.0.contains(name) {
                self.0.insert(name.to_owned());
            }
        }
    }
}

type World = Sim<Any, Way>;

fn world(seed: u64) -> World {
    let way = Way {
        random: RandomStream::new(seed, AMF),
        faults: 0,
    };
    let mut sim = Sim::with_hook(seed, way);
    sim.insert(AMF, Any::Amf(vec![]), Time::ZERO).unwrap();
    for (index, node) in (1..).zip(GNBS) {
        let neighbors = (1..).zip(GNBS).filter(|(other, _)| *other != index);
        let config = Config {
            id: GnbId::new(index.into(), 24).unwrap(),
            tracking_area: "000002".parse().unwrap(),
            neighbors: neighbors
                .map(|(index, node)| (node, other(index)))
                .collect(),
            inactivity_timer: Some(Duration::from_secs(1)),
            ..config()
        };
        let gnb = Any::Gnb(Box::new(Gnb::new(config).unwrap()));
        sim.insert(node, gnb, Time::ZERO).unwrap();
    }
    for index in 0..PHONES {
        sim.insert(phone(index), Any::Phone(None), Time::ZERO)
            .unwrap();
    }
    sim
}

fn gnb(sim: &World, node: NodeId) -> &Gnb {
    match sim.node(node) {
        Some(Any::Gnb(gnb)) => gnb,
        _ => panic!("not a gNB"),
    }
}

fn wait(sim: &mut World, millis: u64, events: &mut Seen) {
    let end = sim.now().after(Duration::from_millis(millis));
    sim.run_until(end, events);
}

/// Something that the operator, the core or a phone does.
fn act(sim: &mut World, random: &mut RandomStream, events: &mut Seen) {
    let phone = phone(u32::try_from(random.below(PHONES.into())).unwrap());
    let mut any_gnb = || GNBS[usize::try_from(random.below(3)).unwrap()];
    let (at, other) = (any_gnb(), any_gnb());
    // Usually the gNB where the phone is.
    let own = GNBS
        .into_iter()
        .find(|it| gnb(sim, *it).data_sessions(phone).next().is_some());
    let own = own.unwrap_or(at);
    let guest = GNBS
        .into_iter()
        .find(|it| gnb(sim, *it).guests().any(|(it, _)| it == phone));
    // Now and then somewhere else.
    let there = if at == own { at } else { guest.unwrap_or(at) };
    let mut some = || {
        let some = SESSIONS.into_iter().filter(|_| random.below(2) == 0);
        some.map(session).collect::<Vec<_>>()
    };
    let (sessions, to_first) = (some(), some());
    let mut command = |node, command| {
        sim.send(node, node, Message::Command(command), events);
    };
    match random.below(30) {
        0..6 => command(
            own,
            Command::AddSecond {
                phone,
                gnb: other,
                sessions,
            },
        ),
        6..10 => {
            let to_second = sessions
                .into_iter()
                .filter(|it| !to_first.contains(it))
                .collect();
            command(
                own,
                Command::MoveSessions {
                    phone,
                    to_second,
                    to_first,
                },
            );
        }
        10..12 => command(
            there,
            Command::MoveSessions {
                phone,
                to_second: vec![],
                to_first,
            },
        ),
        12 => command(own, Command::ReleaseSecond { phone }),
        13 => command(there, Command::ReleaseSecond { phone }),
        14..17 => command(there, Command::ReplaceSecond { phone, gnb: other }),
        17 => {
            sim.send(phone, own, Message::Uplink(Uplink::Release), events);
        }
        18 => {
            sim.send(phone, own, Message::Uplink(Uplink::Release), events);
            sim.send(phone, at, Message::Uplink(connect()), events);
        }
        19..23 => change_in_core(sim, random, events),
        23..29 => send_packets(sim, phone, own, events),
        _ => {
            sim.send(phone, own, Message::Uplink(connect()), events);
        }
    }
}

/// The phone sends a packet in each of its sessions, each to the gNB that has it.
fn send_packets(sim: &mut World, phone: NodeId, first: NodeId, events: &mut Seen) {
    let here = gnb(sim, first).data_sessions(phone).map(|(id, _)| id);
    let here: Vec<_> = here.collect();
    let Some(Any::Phone(second)) = sim.node(phone) else {
        panic!("no phone");
    };
    let second = second.clone();
    for number in SESSIONS {
        let id = session(number);
        let there = second.as_ref().filter(|(.., there)| there.contains(&id));
        if there.is_some() || here.contains(&id) {
            let to = there.map_or(first, |(gnb, ..)| *gnb);
            sim.send(phone, to, Message::Uplink(from_phone(number)), events);
        }
    }
}

/// The core ends or changes a session.
fn change_in_core(sim: &mut World, random: &mut RandomStream, events: &mut Seen) {
    let Some(Any::Amf(known)) = sim.node(AMF) else {
        panic!("no AMF");
    };
    let index = random.below(known.len() as u64);
    let (node, ran_ue_id) = known[usize::try_from(index).unwrap()];
    let amf_ue_id = amf_id(index);
    let number = SESSIONS[usize::try_from(random.below(3)).unwrap()];
    let message: ngap::Message = if random.below(3) == 0 {
        ngap::PduSessionResourceReleaseCommand {
            amf_ue_id,
            ran_ue_id,
            ..release(&[number])
        }
        .into()
    } else {
        let transfer = ModifyRequestTransfer {
            ambr: None,
            flows: vec![flow(1, 8)],
        };
        PduSessionResourceModifyRequest {
            amf_ue_id,
            ran_ue_id,
            sessions: vec![SessionToModify {
                session: session(number),
                nas: None,
                transfer: transfer.encode().unwrap(),
            }],
        }
        .into()
    };
    sim.send(AMF, node, Message::N2(message.encode().unwrap()), events);
}

/// The two gNBs of a phone and the phone itself agree. Returns how many phones have two.
fn check(sim: &World) -> usize {
    let mut pairs = vec![];
    for node in GNBS {
        assert!(gnb(sim, node).is_settled(), "{node}");
        let guests: Vec<_> = gnb(sim, node).guests().collect();
        assert_eq!(gnb(sim, node).known_guests(), guests.len(), "{node}");
        for index in 0..PHONES {
            let phone = phone(index);
            let Some((second, sessions)) = gnb(sim, node).second_of(phone) else {
                continue;
            };
            let sessions: Vec<_> = sessions.collect();
            let there = gnb(sim, second);
            assert!(there.guests().any(|guest| guest == (phone, node)));
            assert_eq!(there.guest_sessions(phone).collect::<Vec<_>>(), sessions);
            assert_ne!(sessions, [], "{phone}");
            let Some(Any::Phone(Some((gnb, _, own)))) = sim.node(phone) else {
                panic!("{phone} does not know its second gNB");
            };
            assert_eq!((*gnb, own), (second, &sessions));
            pairs.push((second, phone));
        }
    }
    let guests = GNBS.into_iter().flat_map(|node| {
        let guests = gnb(sim, node).guests();
        guests.map(move |(phone, _)| (node, phone))
    });
    let mut guests: Vec<_> = guests.collect();
    guests.sort();
    pairs.sort();
    assert_eq!(guests, pairs);
    pairs.len()
}

/// Runs for a while with this many faults and then without. Returns how many phones have two gNBs at
/// the end.
fn run(seed: u64, faults: u64, total: &mut Seen) -> usize {
    let mut sim = world(seed);
    let mut events = Seen::default();
    wait(&mut sim, 3000, &mut events);
    for index in 0..PHONES {
        let node = GNBS[index as usize % 3];
        sim.send(phone(index), node, Message::Uplink(connect()), &mut events);
    }
    wait(&mut sim, 100, &mut events);
    sim.hook_mut().faults = faults;
    let mut random = RandomStream::new(seed, GNB);
    for _ in 0..150 {
        act(&mut sim, &mut random, &mut events);
        let longest = [60, 1500][usize::try_from(random.below(2)).unwrap()];
        wait(&mut sim, random.below(longest), &mut events);
    }
    sim.hook_mut().faults = 0;
    wait(&mut sim, 120_000, &mut events);
    total.0.extend(events.0.iter().cloned());
    if events.0.contains("SecondGnbNotAnswered") {
        // All tries were lost, so nobody can expect that they agree.
        return 0;
    }
    println!("seed {seed}");
    let pairs = check(&sim);
    // The phones can send everything.
    let mut later = Seen::default();
    for phone in (0..PHONES).map(phone) {
        let mut first = GNBS.into_iter();
        let first = first.find(|it| gnb(&sim, *it).second_of(phone).is_some());
        if let Some(first) = first {
            send_packets(&mut sim, phone, first, &mut later);
        }
    }
    wait(&mut sim, 100, &mut later);
    assert_eq!(later.0, BTreeSet::new());
    pairs
}

#[test]
fn gnbs_agree_whatever_overlaps() {
    let mut events = Seen::default();
    let pairs: usize = (0..60).map(|seed| run(seed, 0, &mut events)).sum();
    assert!(pairs > 40, "{pairs}");
    for name in [
        "SecondGnbAdded",
        "SecondGnbNotAdded",
        "SecondGnbChanged",
        "SecondGnbReleased",
        "GuestNotChanged",
        "SessionModified",
        "SessionReleased",
        "PacketDropped",
    ] {
        assert!(events.0.contains(name), "{name}");
    }
    assert!(!events.0.contains("SecondGnbNotAnswered"));
}

#[test]
fn gnbs_agree_after_faults() {
    let mut events = Seen::default();
    let pairs: usize = (100..160).map(|seed| run(seed, 6, &mut events)).sum();
    assert!(pairs > 40, "{pairs}");
}
