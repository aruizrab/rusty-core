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
    AMF, GNB, OTHER_GNB, THIRD_GNB, UPF, amf_id, config, connect, decode, flow, item, release,
    session, set_up, setup_response, wanted,
    xn::{CAPABILITIES, FIRST_KEY, from_phone, other},
};
use rusty_core_codec::{
    gtpu::{self, Packet},
    ngap::{
        self, InitialContextSetupRequest, KGnb, ModifyRequestTransfer,
        PduSessionResourceModifyRequest, SessionToModify, SessionToSetUp,
    },
    traffic::TunnelDatagram,
};
use rusty_core_crypto::key;
use rusty_core_gnb::{Command, Config, DataSession, Downlink, Event, Gnb, Message, Timer, Uplink};
use rusty_core_node::{Ctx, EventKind, Input, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::{Action, Hook, Interference, Nodes, RandomStream, Sending, Sim, Tampering};
use rusty_core_types::{GnbId, PduSessionId, Teid};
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
                // It never gets to the gNB that it is handed over to.
                Message::Downlink(
                    Downlink::LeaveSecond | Downlink::Release | Downlink::HandOver { .. },
                ) => *second = None,
                _ => {}
            },
            _ => {}
        }
    }
}

/// The one of a session when the phone connects.
const FIRST_TUNNEL: u32 = 9;

/// The tunnel in the UPF of a session of the phone with this number. No other session has the same.
fn uplink(number: u64, session: u8, tunnel: u32) -> Teid {
    let number = u32::try_from(number).unwrap();
    Teid(1000 + 100 * number + 10 * u32::from(session) + tunnel)
}

/// Sets a session up with this tunnel in the UPF, from 0 to 9.
fn with_tunnel(number: u64, session: u8, tunnel: u32) -> SessionToSetUp {
    let mut transfer = wanted();
    transfer.uplink.teid = uplink(number, session, tunnel);
    item(session, transfer.encode().unwrap())
}

/// The phone gets a key and three sessions.
fn serve(number: u64, ran_ue_id: ngap::RanUeNgapId) -> Vec<ngap::Message> {
    let context = InitialContextSetupRequest {
        assistance: None,
        reports: None,
        amf_ue_id: amf_id(number),
        ran_ue_id,
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: config().slices,
        security_capabilities: CAPABILITIES,
        key: KGnb::from_bytes(FIRST_KEY),
        nas: None,
        slice_rates: None,
    };
    let sessions = ngap::PduSessionResourceSetupRequest {
        amf_ue_id: amf_id(number),
        ran_ue_id,
        ..set_up(
            SESSIONS
                .map(|session| with_tunnel(number, session, FIRST_TUNNEL))
                .into(),
        )
    };
    vec![context.into(), sessions.into()]
}

/// What can happen to a message, with times in milliseconds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Fault {
    Lost,
    Twice(u64),
    Late(u64),
}

/// What happens to messages on their way.
#[derive(Clone, Serialize, Deserialize)]
struct Way {
    random: RandomStream,
    /// Of 100 messages between gNBs, how many are lost, and how many come twice.
    faults: u64,
    /// What happens to one message between gNBs, after this many others.
    one: Option<(usize, Fault)>,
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
        if matches!(sending.message, Message::Xn(_)) {
            match self.one.take() {
                Some((0, Fault::Lost)) => add(Tampering::Drop),
                Some((0, Fault::Twice(after))) => {
                    add(Tampering::Duplicate(Duration::from_millis(after)));
                }
                Some((0, Fault::Late(by))) => add(Tampering::Delay(Duration::from_millis(by))),
                Some((others, fault)) => self.one = Some((others - 1, fault)),
                None => {}
            }
        }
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

    fn act(&mut self, _: Time, _: &dyn Nodes<Any>) -> Option<Action<Any>> {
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
        one: None,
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
    match random.below(32) {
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
        23..25 => {
            let better = Message::Uplink(Uplink::HearsBetter(other));
            sim.send(phone, own, better, events);
        }
        25..31 => send_packets(sim, phone, own, events),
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

/// What the core does with a session.
#[derive(Clone, Copy, Debug)]
enum InCore {
    End,
    /// Sets it up with this end of its tunnel in the UPF.
    SetUp(u32),
    /// Treats its flow in this way.
    Change(u8),
    /// The UPF does not know its tunnel any more, and says so when a packet comes from the first gNB.
    Lose,
    /// The same with a packet from the second one.
    LoseAtSecond,
}

fn change_in_core(sim: &mut World, random: &mut RandomStream, events: &mut Seen) {
    let index = random.below(known(sim).len() as u64);
    let number = SESSIONS[usize::try_from(random.below(3)).unwrap()];
    let any = u8::try_from(random.below(5)).unwrap();
    let steps: &[_] = match random.below(6) {
        0 => &[InCore::End],
        1 => &[InCore::SetUp(any.into())],
        2 => &[InCore::End, InCore::SetUp(any.into())],
        3 => &[InCore::Lose],
        4 => &[InCore::LoseAtSecond],
        _ => &[InCore::Change(5 + any)],
    };
    for step in steps {
        in_core(sim, index, number, *step, events);
    }
}

fn known(sim: &World) -> &[(NodeId, ngap::RanUeNgapId)] {
    match sim.node(AMF) {
        Some(Any::Amf(known)) => known,
        _ => panic!("no AMF"),
    }
}

fn in_core(sim: &mut World, index: u64, number: u8, step: InCore, events: &mut Seen) {
    let (node, ran_ue_id) = known(sim)[usize::try_from(index).unwrap()];
    let amf_ue_id = amf_id(index);
    let message: ngap::Message = match step {
        InCore::Lose | InCore::LoseAtSecond => {
            let gnbs = GNBS.into_iter();
            let is_there = |it: &NodeId| (*it == node) == matches!(step, InCore::Lose);
            let gnbs: Vec<_> = gnbs.filter(is_there).collect();
            // Only one of them can exist.
            for tunnel in 0..=FIRST_TUNNEL {
                let unknown = Packet {
                    teid: Teid(0),
                    sequence: Some(0),
                    container: None,
                    message: gtpu::Message::ErrorIndication {
                        teid: uplink(index, number, tunnel),
                        address: [192, 0, 2, 100].into(),
                    },
                };
                let datagram = TunnelDatagram::new(unknown.encode().unwrap());
                for gnb in &gnbs {
                    sim.send(UPF, *gnb, Message::N3(datagram.clone()), events);
                }
            }
            return;
        }
        InCore::End => ngap::PduSessionResourceReleaseCommand {
            amf_ue_id,
            ran_ue_id,
            ..release(&[number])
        }
        .into(),
        InCore::SetUp(tunnel) => ngap::PduSessionResourceSetupRequest {
            amf_ue_id,
            ran_ue_id,
            ..set_up(vec![with_tunnel(index, number, tunnel)])
        }
        .into(),
        InCore::Change(five_qi) => {
            let transfer = ModifyRequestTransfer {
                ambr: None,
                flows: vec![flow(1, five_qi)],
                released: vec![],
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
        }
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
            let guest: Vec<_> = there.guest_sessions(phone).collect();
            assert_eq!(guest.iter().map(|it| it.0).collect::<Vec<_>>(), sessions);
            // Only the tunnels to the two gNBs differ.
            for (id, data) in guest {
                let mut own = gnb(sim, node).data_sessions(phone);
                let own = own.find(|(own, _)| *own == id).map(|(_, own)| DataSession {
                    downlink: data.downlink,
                    ..own.clone()
                });
                assert_eq!(own.as_ref(), Some(data), "{phone}, {id}");
            }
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
    assert!(pairs > 20, "{pairs}");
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
    assert!(pairs > 20, "{pairs}");
}

/// One phone, whose sessions move in quick succession, while something happens to one of the messages.
/// Returns whether the phone still has two gNBs at the end, or `None` if they do not agree.
fn move_quickly(seed: u64, fault: Option<(usize, Fault)>) -> Option<bool> {
    let mut sim = world(seed);
    let mut events = Seen::default();
    wait(&mut sim, 3000, &mut events);
    let (own, other, phone) = (GNBS[0], GNBS[1], phone(0));
    sim.send(phone, own, Message::Uplink(connect()), &mut events);
    wait(&mut sim, 100, &mut events);
    let sessions = SESSIONS.map(session).to_vec();
    let add = Command::AddSecond {
        phone,
        gnb: other,
        sessions,
    };
    sim.send(own, own, Message::Command(add), &mut events);
    wait(&mut sim, 200, &mut events);
    sim.hook_mut().one = fault;
    let mut random = RandomStream::new(seed, GNB);
    for _ in 0..8 {
        let one = session(SESSIONS[usize::try_from(random.below(3)).unwrap()]);
        let there = gnb(&sim, own).second_of(phone);
        let is_there = there.is_some_and(|(_, mut there)| there.any(|it| it == one));
        let (at, to_second, to_first) = if !is_there {
            (own, vec![one], vec![])
        } else if random.below(2) == 0 {
            (own, vec![], vec![one])
        } else {
            (other, vec![], vec![one])
        };
        let command = Command::MoveSessions {
            phone,
            to_second,
            to_first,
        };
        sim.send(at, at, Message::Command(command), &mut events);
        wait(&mut sim, 40 + random.below(60), &mut events);
    }
    sim.hook_mut().faults = 0;
    wait(&mut sim, 120_000, &mut events);
    let first = gnb(&sim, own)
        .second_of(phone)
        .map(|(_, it)| it.collect::<Vec<_>>());
    let guest = gnb(&sim, other).guests().any(|it| it == (phone, own));
    let second = guest.then(|| {
        let sessions = gnb(&sim, other).guest_sessions(phone);
        sessions.map(|(session, _)| session).collect::<Vec<_>>()
    });
    (first == second).then_some(first.is_some())
}

/// One message that is lost, repeated or late is never enough for them to disagree. Two can be, because
/// no message says which request it answers.
#[test]
fn gnbs_agree_after_quick_changes() {
    let faults = [
        Fault::Lost,
        Fault::Twice(1),
        Fault::Twice(150),
        Fault::Twice(3000),
        Fault::Late(30),
        Fault::Late(120),
        Fault::Late(3000),
    ];
    let mut kept = 0;
    for seed in 0..40 {
        kept += usize::from(move_quickly(seed, None) == Some(true));
        for (number, fault) in (0..30).flat_map(|number| faults.map(|fault| (number, fault))) {
            let agreed = move_quickly(seed, Some((number, fault)));
            assert!(agreed.is_some(), "seed {seed}, message {number}: {fault:?}");
        }
    }
    assert!(kept > 10, "{kept}");
}

/// A phone with a second gNB for some of its sessions, or none.
fn with_second(seed: u64, sessions: &[u8], events: &mut Seen) -> World {
    let mut sim = world(seed);
    wait(&mut sim, 3000, events);
    sim.send(phone(0), GNB, Message::Uplink(connect()), events);
    wait(&mut sim, 100, events);
    if !sessions.is_empty() {
        let add = Command::AddSecond {
            phone: phone(0),
            gnb: OTHER_GNB,
            sessions: sessions.iter().copied().map(session).collect(),
        };
        sim.send(GNB, GNB, Message::Command(add), events);
        wait(&mut sim, 200, events);
    }
    sim
}

/// Whatever the core does with a session, at each moment of each procedure, whichever message of that
/// is lost.
#[test]
fn gnbs_agree_on_what_the_core_changes_meanwhile() {
    let phone = phone(0);
    let some = |numbers: &[u8]| numbers.iter().copied().map(session).collect::<Vec<_>>();
    let add = |gnb, sessions: &[u8]| {
        Message::Command(Command::AddSecond {
            phone,
            gnb,
            sessions: some(sessions),
        })
    };
    let move_sessions = |to_second: &[u8], to_first: &[u8]| {
        Message::Command(Command::MoveSessions {
            phone,
            to_second: some(to_second),
            to_first: some(to_first),
        })
    };
    let replace = Message::Command(Command::ReplaceSecond {
        phone,
        gnb: THIRD_GNB,
    });
    // The sessions at the second gNB before, who gets what, and whether the phone hears a better gNB
    // while the first one still asks another one.
    let procedures: [(&[u8], NodeId, Message, bool); 9] = [
        (&[], GNB, add(OTHER_GNB, &[5, 6]), false),
        (&[], GNB, add(OTHER_GNB, &[5]), false),
        (&[5, 6], GNB, add(THIRD_GNB, &[]), false),
        (&[5, 6], OTHER_GNB, replace, false),
        (&[6], GNB, move_sessions(&[5], &[]), false),
        (&[5, 6], GNB, move_sessions(&[], &[5]), false),
        (&[5, 6], OTHER_GNB, move_sessions(&[], &[5]), false),
        (&[], GNB, add(OTHER_GNB, &[5, 6]), true),
        (&[5, 6], GNB, add(THIRD_GNB, &[]), true),
    ];
    let changes: [&[InCore]; 9] = [
        &[InCore::End],
        &[InCore::Lose],
        &[InCore::Lose, InCore::SetUp(1)],
        &[InCore::LoseAtSecond],
        &[InCore::LoseAtSecond, InCore::Lose, InCore::SetUp(1)],
        &[InCore::Change(8)],
        &[InCore::End, InCore::SetUp(1)],
        &[InCore::End, InCore::SetUp(1), InCore::Change(8)],
        &[InCore::Change(8), InCore::End, InCore::SetUp(1)],
    ];
    let mut events = Seen::default();
    let mut kept = 0;
    for (before, to, message, hears_better) in &procedures {
        for change in changes {
            for lost in (0..8).map(Some).chain([None]) {
                for moment in (0..=60).step_by(5) {
                    let mut sim = with_second(0, before, &mut events);
                    sim.hook_mut().one = lost.map(|number| (number, Fault::Lost));
                    sim.send(*to, *to, message.clone(), &mut events);
                    let hears = if *hears_better { 15 } else { moment };
                    wait(&mut sim, moment.min(hears), &mut events);
                    let better = Message::Uplink(Uplink::HearsBetter(THIRD_GNB));
                    if moment > hears {
                        sim.send(phone, GNB, better.clone(), &mut events);
                        wait(&mut sim, moment - hears, &mut events);
                    }
                    for step in change {
                        in_core(&mut sim, 0, 5, *step, &mut events);
                    }
                    if *hears_better && moment <= hears {
                        wait(&mut sim, hears - moment, &mut events);
                        sim.send(phone, GNB, better, &mut events);
                    }
                    wait(&mut sim, 60_000, &mut events);
                    kept += check(&sim);
                }
            }
        }
    }
    assert!(kept > 1000, "{kept}");
}
