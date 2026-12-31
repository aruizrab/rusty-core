//! Three gNBs and phones that use two of them, while messages take time, come twice, overtake each
//! other or get lost. Whatever happens, in the end the gNBs and the phone agree. Meanwhile, the core
//! sends the phones packets, and moves the tunnels where the gNBs want them.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::time::Duration;

use common::{
    AMF, GNB, OTHER_GNB, THIRD_GNB, amf_id, config, connect, decode, flow, item, release, session,
    set_up, setup_response, wanted,
    xn::{CAPABILITIES, FIRST_KEY, confirm_all, from_phone, other, packet},
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{
        self, InitialContextSetupRequest, KGnb, ModifyIndicationTransfer, ModifyRequestTransfer,
        PathNotSwitchedTransfer, PduSessionResourceModifyRequest, SessionToModify, SessionToSetUp,
        SetupResponseTransfer, Tunnel, TunnelAddress,
    },
    traffic::{IpPacket, TunnelDatagram},
};
use rusty_core_crypto::key;
use rusty_core_gnb::{Command, Config, DataSession, Downlink, Event, Gnb, Message, Timer, Uplink};
use rusty_core_node::{Ctx, EventKind, Input, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::{Action, Hook, Interference, Nodes, RandomStream, Sending, Sim, Tampering};
use rusty_core_types::{
    GnbId, PduSessionId, Teid,
    collections::{BTreeMap, BTreeSet},
};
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
    Core(Box<Core>),
    Phone(Box<Phone>),
}

/// The AMF, and a UPF behind it that knows at once what the AMF hears.
#[derive(Clone, Serialize, Deserialize)]
struct Core {
    /// The place is the number of the AMF.
    connections: Vec<Connection>,
    random: RandomStream,
    /// Of 100 sessions that should move, how many do not.
    refusals: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Connection {
    gnb: NodeId,
    ran_ue_id: ngap::RanUeNgapId,
    sessions: BTreeMap<u8, Path>,
    /// How many sessions there were.
    count: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Path {
    /// No other session of the connection has the same.
    index: u32,
    tunnel: Tunnel,
    /// How often in a row the core has refused to move it.
    refusals: u8,
    sent: u32,
    from_phone: Log,
}

/// The packets of a session in one direction. Each has a number.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Log {
    /// The number after the last one.
    next: u32,
    count: u32,
    /// How many came after a later one.
    late: u32,
}

impl Log {
    fn note(&mut self, number: u32) {
        self.count += 1;
        self.late += u32::from(number < self.next);
        self.next = self.next.max(number + 1);
    }
}

/// The connection and the session with its index.
type Which = (u8, u8, u32);

/// What a packet says: its session and its number there.
fn write((connection, session, index): Which, number: u32) -> Vec<u8> {
    let numbers = [index.to_be_bytes(), number.to_be_bytes()].concat();
    [&[connection, session], &numbers[..]].concat()
}

/// `None` for a packet of the test itself.
fn read(octets: &[u8]) -> Option<(Which, u32)> {
    let [connection, session, numbers @ ..] = octets else {
        return None;
    };
    let (index, number) = numbers.split_first_chunk()?;
    let [index, number] = [*index, number.try_into().ok()?].map(u32::from_be_bytes);
    (octets != packet().octets).then_some(((*connection, *session, index), number))
}

fn gnb_with(tunnel: Tunnel) -> NodeId {
    let TunnelAddress::V4(address) = tunnel.address else {
        panic!("{tunnel:?}");
    };
    GNBS[usize::from(address.octets()[3]) - 1]
}

fn to_gnb(tunnel: Tunnel, message: gtpu::Message<'_>) -> Message {
    let container = gtpu::Downlink::new(flow(1, 9).id);
    let is_data = matches!(message, gtpu::Message::Data(_));
    let packet = Packet {
        teid: tunnel.teid,
        sequence: None,
        container: is_data.then_some(PduSessionContainer::Downlink(container)),
        message,
    };
    Message::N3(TunnelDatagram::new(packet.encode().unwrap()))
}

impl Core {
    /// The gNB says something about a phone. Returns what the core says.
    fn hear(
        &mut self,
        from: NodeId,
        message: ngap::Message,
        ctx: &mut Ctx<'_, Any>,
    ) -> Vec<ngap::Message> {
        match message {
            ngap::Message::NgSetupRequest(_) => return vec![setup_response().into()],
            ngap::Message::InitialUeMessage(message) => {
                let number = self.connections.len() as u64;
                self.connections.push(Connection {
                    gnb: from,
                    ran_ue_id: message.ran_ue_id,
                    sessions: BTreeMap::new(),
                    count: 0,
                });
                return serve(number, message.ran_ue_id);
            }
            ngap::Message::PduSessionResourceSetupResponse(answer) => {
                let connection = self.connection(answer.amf_ue_id);
                for item in answer.set_up.iter().flatten() {
                    let transfer = SetupResponseTransfer::decode(&item.transfer.0).unwrap();
                    connection.count += 1;
                    let path = Path {
                        index: connection.count,
                        tunnel: transfer.downlink,
                        refusals: 0,
                        sent: 0,
                        from_phone: Log::default(),
                    };
                    connection.sessions.insert(item.session.get(), path);
                }
            }
            ngap::Message::PduSessionResourceReleaseResponse(answer) => {
                let sessions = &mut self.connection(answer.amf_ue_id).sessions;
                for item in answer.released.iter().flatten() {
                    sessions.remove(&item.session.get());
                }
            }
            ngap::Message::PduSessionResourceNotify(notify) => {
                let sessions = &mut self.connection(notify.amf_ue_id).sessions;
                for item in notify.released.iter().flatten() {
                    sessions.remove(&item.session.get());
                }
            }
            ngap::Message::UeContextReleaseRequest(request) => {
                // Those of quiet phones have no answer.
                let quiet = ngap::CauseRadioNetwork::UserInactivity;
                if request.cause != Some(ngap::Cause::RadioNetwork(quiet)) {
                    self.connection(request.amf_ue_id).sessions.clear();
                }
            }
            ngap::Message::PduSessionResourceModifyIndication(request) => {
                return vec![self.move_tunnels(request, ctx).into()];
            }
            _ => {}
        }
        vec![]
    }

    fn connection(&mut self, number: ngap::AmfUeNgapId) -> &mut Connection {
        let number = usize::try_from(u64::from(number)).unwrap();
        &mut self.connections[number]
    }

    fn move_tunnels(
        &mut self,
        mut request: ngap::PduSessionResourceModifyIndication,
        ctx: &mut Ctx<'_, Any>,
    ) -> ngap::PduSessionResourceModifyConfirm {
        let number = usize::try_from(u64::from(request.amf_ue_id)).unwrap();
        let (random, refusals) = (&mut self.random, self.refusals);
        let sessions = &mut self.connections[number].sessions;
        let refused = request.sessions.extract_if(.., |item| {
            let is_unlucky = refusals > 0 && random.below(100) < refusals;
            // After the third time, the gNB gives up, and packets go where nobody waits for them.
            let path = sessions.get_mut(&item.session.get());
            path.filter(|path| is_unlucky && path.refusals < 2)
                .is_some_and(|path| {
                    path.refusals += 1;
                    true
                })
        });
        let cause = ngap::Cause::RadioNetwork(ngap::CauseRadioNetwork::Unspecified);
        let transfer = PathNotSwitchedTransfer { cause }.encode().unwrap();
        let failed = refused.map(|item| ngap::SessionItem {
            transfer: transfer.clone(),
            ..item
        });
        let failed: Vec<_> = failed.collect();
        for item in &request.sessions {
            let there = ModifyIndicationTransfer::decode(&item.transfer.0).unwrap();
            let sessions = &mut self.connection(request.amf_ue_id).sessions;
            let Some(path) = sessions.get_mut(&item.session.get()) else {
                continue;
            };
            path.refusals = 0;
            let before = core::mem::replace(&mut path.tunnel, there.downlink);
            // TS 23.501 §5.8.2.9.
            if before != there.downlink {
                ctx.send(gnb_with(before), to_gnb(before, gtpu::Message::EndMarker));
            }
        }
        ngap::PduSessionResourceModifyConfirm {
            failed: (!failed.is_empty()).then_some(failed),
            ..confirm_all(&request)
        }
    }

    /// Sends each phone a packet in each of its sessions.
    fn send_packets(&mut self, ctx: &mut Ctx<'_, Any>) {
        for (number, connection) in (0..).zip(&mut self.connections) {
            for (session, path) in &mut connection.sessions {
                let octets = write((number, *session, path.index), path.sent);
                path.sent += 1;
                let message = to_gnb(path.tunnel, gtpu::Message::Data(&octets));
                ctx.send(gnb_with(path.tunnel), message);
            }
        }
    }

    fn receive(&mut self, octets: &[u8]) {
        let packet = Packet::decode(octets).unwrap();
        if let gtpu::Message::Data(inner) = packet.message
            && let Some(((connection, session, index), number)) = read(inner)
            && let Some(connection) = self.connections.get_mut(usize::from(connection))
            && let Some(path) = connection.sessions.get_mut(&session)
            && path.index == index
        {
            path.from_phone.note(number);
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Phone {
    first: Option<NodeId>,
    second: Option<Second>,
    received: Vec<(Which, Log)>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Second {
    gnb: NodeId,
    sessions: Vec<PduSessionId>,
    has_answered: bool,
}

impl Phone {
    fn hear(&mut self, from: NodeId, downlink: Downlink, ctx: &mut Ctx<'_, Any>) {
        match downlink {
            // One that it has left can still say this.
            Downlink::UseSecond {
                gnb,
                command,
                counter,
                sessions,
            } if self.first == Some(from) => {
                let identity = command.identity;
                let key = key::KGnb::from_bytes(FIRST_KEY).for_second_gnb(counter);
                ctx.send(from, Message::Uplink(Uplink::UsesSecond { identity }));
                ctx.send(gnb, Message::Uplink(common::arrive_with(identity, &key)));
                self.second = Some(Second {
                    gnb,
                    sessions,
                    has_answered: false,
                });
            }
            Downlink::Arrived => {
                if let Some(second) = &mut self.second {
                    second.has_answered |= second.gnb == from;
                }
            }
            Downlink::SecondServes(sessions) => {
                if let Some(second) = &mut self.second {
                    second.sessions = sessions;
                }
            }
            // It never gets to the gNB that it is handed over to.
            Downlink::LeaveSecond | Downlink::HandOver { .. } => self.second = None,
            Downlink::Release if self.first == Some(from) => {
                self.first = None;
                self.second = None;
            }
            Downlink::Data {
                session, packet, ..
            } => self.receive(session, packet, ctx),
            _ => {}
        }
    }

    /// Notes a packet, and answers it.
    fn receive(&mut self, session: PduSessionId, packet: IpPacket, ctx: &mut Ctx<'_, Any>) {
        let Some((key, count)) = read(&packet.octets) else {
            return;
        };
        assert_eq!(key.1, session.get());
        if self.received.iter().all(|(it, _)| *it != key) {
            self.received.push((key, Log::default()));
        }
        let log = self.received.iter_mut().find(|(it, _)| *it == key);
        log.unwrap().1.note(count);
        if let Some(gnb) = self.gnb_for(session) {
            let answer = Uplink::Data {
                session,
                flow: flow(1, 9).id,
                packet,
            };
            ctx.send(gnb, Message::Uplink(answer));
        }
    }

    fn gnb_for(&self, session: PduSessionId) -> Option<NodeId> {
        let second = self.second.as_ref();
        let second = second.filter(|it| it.has_answered && it.sessions.contains(&session));
        second.map(|second| second.gnb).or(self.first)
    }
}

impl Node for Any {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match (self, input) {
            (Self::Gnb(gnb), input) => ctx.delegate(|ctx| gnb.handle(input, ctx)),
            (Self::Core(core), Input::Message { from, message }) => match message {
                Message::N2(octets) => {
                    for answer in core.hear(from, decode(&octets), ctx) {
                        ctx.send(from, Message::N2(answer.encode().unwrap()));
                    }
                }
                Message::N3(datagram) => core.receive(&datagram.octets),
                // The test uses it for that.
                Message::N2Lost => core.send_packets(ctx),
                _ => {}
            },
            (Self::Phone(phone), Input::Message { from, message }) => match message {
                Message::Downlink(downlink) => phone.hear(from, downlink, ctx),
                // The test has the phone say this to the gNB.
                Message::Uplink(uplink) => {
                    phone.second = None;
                    // It has one connection at a time, and this core does not end the old one.
                    if let Some(before) = phone.first.filter(|it| *it != from) {
                        ctx.send(before, Message::Uplink(Uplink::Release));
                    }
                    phone.first = matches!(uplink, Uplink::Connect { .. }).then_some(from);
                    ctx.send(from, Message::Uplink(uplink));
                }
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
    /// How long messages take on N2, on N3 of each gNB, and between gNBs.
    times: [u64; 5],
}

impl Way {
    fn time(&self, from: NodeId, to: NodeId, message: &Message) -> Duration {
        let at = GNBS.into_iter().position(|gnb| gnb == from || gnb == to);
        let time = match message {
            Message::N2(_) => self.times[0],
            Message::N3(_) => self.times[1 + at.unwrap()],
            Message::Xn(_) | Message::XnU(_) => self.times[4],
            _ => 2,
        };
        Duration::from_millis(time)
    }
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
        let mut delay = self.time(sending.from, sending.to, sending.message);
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
        if let EventKind::Sent { message, .. } = event.kind
            && matches!(message.with_keys(), Message::XnU(_))
            && !self.0.contains("Forwarded")
        {
            self.0.insert("Forwarded".to_owned());
        }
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

fn world(seed: u64, refusals: u64) -> World {
    let mut random = RandomStream::new(seed, AMF);
    let way = Way {
        times: core::array::from_fn(|_| 1 + random.below(30)),
        random,
        faults: 0,
        one: None,
    };
    let mut sim = Sim::with_hook(seed, way);
    let core = Core {
        connections: vec![],
        random: RandomStream::new(seed, OTHER_GNB),
        refusals,
    };
    let core = Any::Core(Box::new(core));
    sim.insert(AMF, core, Time::ZERO).unwrap();
    for (index, node) in (1..).zip(GNBS) {
        let neighbors = (1..).zip(GNBS).filter(|(other, _)| *other != index);
        let config = Config {
            id: GnbId::new(index.into(), 24).unwrap(),
            tracking_area: "000002".parse().unwrap(),
            neighbors: neighbors
                .map(|(index, node)| (node, other(index)))
                .collect(),
            n3_address: [192, 0, 2, u8::try_from(index).unwrap()].into(),
            upfs: [([192, 0, 2, 100].into(), AMF)].into(),
            inactivity_timer: Some(Duration::from_secs(1)),
            ..config()
        };
        let gnb = Any::Gnb(Box::new(Gnb::new(config).unwrap()));
        sim.insert(node, gnb, Time::ZERO).unwrap();
    }
    for index in 0..PHONES {
        let new = Any::Phone(Box::default());
        sim.insert(phone(index), new, Time::ZERO).unwrap();
    }
    sim
}

fn gnb(sim: &World, node: NodeId) -> &Gnb {
    match sim.node(node) {
        Some(Any::Gnb(gnb)) => gnb,
        _ => panic!("not a gNB"),
    }
}

fn as_core(sim: &World) -> &Core {
    match sim.node(AMF) {
        Some(Any::Core(core)) => core,
        _ => panic!("no core"),
    }
}

fn as_phone(sim: &World, node: NodeId) -> &Phone {
    match sim.node(node) {
        Some(Any::Phone(phone)) => phone,
        _ => panic!("no phone"),
    }
}

/// Time passes while the core sends packets, first many.
fn let_packets_flow(sim: &mut World, millis: u64, events: &mut Seen) {
    let end = sim.now().after(Duration::from_millis(millis));
    for index in 0.. {
        let step = if index < 30 { 5 } else { 200 };
        let left = end.since(sim.now());
        let step = Duration::from_millis(step).min(left);
        if step.is_zero() {
            return;
        }
        sim.send(AMF, AMF, Message::N2Lost, events);
        sim.run_until(sim.now().after(step), events);
    }
}

/// What went wrong with packets in one direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Loss {
    lost: u32,
    late: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Losses {
    to_phones: Loss,
    from_phones: Loss,
}

/// The same for all sessions that are still there.
fn losses(sim: &World) -> Losses {
    let mut losses = Losses::default();
    for (number, connection) in (0..).zip(&as_core(sim).connections) {
        for (session, path) in &connection.sessions {
            let phones = (0..PHONES).map(|index| as_phone(sim, phone(index)));
            let mut logs = phones.flat_map(|phone| &phone.received);
            let log = logs.find(|(key, _)| *key == (number, *session, path.index));
            let log = log.map_or_default(|(_, log)| *log);
            losses.to_phones.lost += path.sent - log.count;
            losses.to_phones.late += log.late;
            losses.from_phones.lost += log.count - path.from_phone.count;
            losses.from_phones.late += path.from_phone.late;
        }
    }
    losses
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
    let own = as_phone(sim, phone).first.unwrap_or(at);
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
                hears: true,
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
            sim.send(own, phone, Message::Uplink(Uplink::Release), events);
        }
        18 => {
            sim.send(own, phone, Message::Uplink(Uplink::Release), events);
            sim.send(at, phone, Message::Uplink(connect()), events);
        }
        19..23 => change_in_core(sim, random, events),
        23..25 => {
            let better = Message::Uplink(Uplink::HearsBetter(other));
            sim.send(phone, own, better, events);
        }
        25..31 => send_packets(sim, phone, own, events),
        _ => {
            sim.send(own, phone, Message::Uplink(connect()), events);
        }
    }
}

/// The phone sends a packet in each of its sessions, each to the gNB that has it.
fn send_packets(sim: &mut World, phone: NodeId, first: NodeId, events: &mut Seen) {
    let here = gnb(sim, first).data_sessions(phone).map(|(id, _)| id);
    let here: Vec<_> = here.collect();
    let second = as_phone(sim, phone).second.clone();
    for number in SESSIONS {
        let id = session(number);
        let there = second.as_ref().filter(|there| there.sessions.contains(&id));
        if there.is_some() || here.contains(&id) {
            let to = there.map_or(first, |there| there.gnb);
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
    let index = random.below(as_core(sim).connections.len() as u64);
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

fn in_core(sim: &mut World, index: u64, number: u8, step: InCore, events: &mut Seen) {
    let connection = &as_core(sim).connections[usize::try_from(index).unwrap()];
    let (node, ran_ue_id) = (connection.gnb, connection.ran_ue_id);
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
                    sim.send(AMF, *gnb, Message::N3(datagram.clone()), events);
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
                    more: data.more.clone(),
                    ..own.clone()
                });
                assert_eq!(own.as_ref(), Some(data), "{phone}, {id}");
            }
            assert_ne!(sessions, [], "{phone}");
            let own = as_phone(sim, phone).second.as_ref();
            let own = own.expect("the phone knows its second gNB");
            assert_eq!((own.gnb, &own.sessions), (second, &sessions));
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
/// the end, and what became of the packets.
fn run(seed: u64, faults: u64, refusals: u64, total: &mut Seen) -> (usize, Losses) {
    let mut sim = world(seed, refusals);
    let mut events = Seen::default();
    wait(&mut sim, 3000, &mut events);
    for index in 0..PHONES {
        let node = GNBS[index as usize % 3];
        sim.send(node, phone(index), Message::Uplink(connect()), &mut events);
    }
    wait(&mut sim, 100, &mut events);
    sim.hook_mut().faults = faults;
    let mut random = RandomStream::new(seed, GNB);
    for _ in 0..150 {
        act(&mut sim, &mut random, &mut events);
        let longest = [60, 1500][usize::try_from(random.below(2)).unwrap()];
        let_packets_flow(&mut sim, random.below(longest), &mut events);
    }
    sim.hook_mut().faults = 0;
    wait(&mut sim, 120_000, &mut events);
    total.0.extend(events.0.iter().cloned());
    if events.0.contains("SecondGnbNotAnswered") {
        // All tries were lost, so nobody can expect that they agree.
        return (0, losses(&sim));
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
    let_packets_flow(&mut sim, 10, &mut later);
    wait(&mut sim, 100, &mut later);
    let losses = losses(&sim);
    // Nothing takes a detour.
    assert_eq!(later.0, BTreeSet::new());
    (pairs, losses)
}

/// The packets for the phones come in the order in which the core sent them, and none gets lost.
#[test]
fn gnbs_agree_whatever_overlaps() {
    let mut events = Seen::default();
    let mut all = 0;
    for seed in 0..60 {
        let (pairs, losses) = run(seed, 0, 0, &mut events);
        all += pairs;
        // Those from the phones come over two gNBs, so some overtake others.
        let from_phones = losses.from_phones;
        assert_eq!(
            losses,
            Losses {
                from_phones,
                ..Losses::default()
            }
        );
        assert_eq!(from_phones.lost, 0);
    }
    assert!(all > 20, "{all}");
    for name in [
        "SecondGnbAdded",
        "SecondGnbNotAdded",
        "SecondGnbChanged",
        "SecondGnbReleased",
        "GuestNotChanged",
        "SessionModified",
        "SessionReleased",
        "PacketDropped",
        "PathMoved",
        "Forwarded",
    ] {
        assert!(events.0.contains(name), "{name}");
    }
    assert!(!events.0.contains("SecondGnbNotAnswered"));
}

/// If the gNBs lose what they say, a few packets can get lost too, but none comes too late.
#[test]
fn gnbs_agree_after_faults() {
    let mut events = Seen::default();
    let mut all = 0;
    for seed in 100..160 {
        let (pairs, losses) = run(seed, 6, 0, &mut events);
        all += pairs;
        assert_eq!(losses.to_phones.late, 0);
    }
    assert!(all > 20, "{all}");
}

/// One phone, whose sessions move in quick succession, while something happens to one of the messages.
/// Returns whether the phone still has two gNBs at the end, or `None` if they do not agree.
fn move_quickly(seed: u64, fault: Option<(usize, Fault)>) -> Option<bool> {
    let mut sim = world(seed, 0);
    sim.hook_mut().times = [10; 5];
    let mut events = Seen::default();
    wait(&mut sim, 3000, &mut events);
    let (own, other, phone) = (GNBS[0], GNBS[1], phone(0));
    sim.send(own, phone, Message::Uplink(connect()), &mut events);
    wait(&mut sim, 100, &mut events);
    let sessions = SESSIONS.map(session).to_vec();
    let add = Command::AddSecond {
        phone,
        gnb: other,
        sessions,
        hears: true,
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
    let mut sim = world(seed, 0);
    sim.hook_mut().times = [10; 5];
    wait(&mut sim, 3000, events);
    sim.send(GNB, phone(0), Message::Uplink(connect()), events);
    wait(&mut sim, 100, events);
    if !sessions.is_empty() {
        let add = Command::AddSecond {
            phone: phone(0),
            gnb: OTHER_GNB,
            sessions: sessions.iter().copied().map(session).collect(),
            hears: true,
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
            hears: true,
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

/// Then a session goes back, and the packets that are on their way to the other gNB can come late.
#[test]
fn gnbs_agree_if_the_core_refuses_to_move_tunnels() {
    let mut events = Seen::default();
    let mut all = 0;
    for seed in 200..230 {
        let (pairs, losses) = run(seed, 0, 10, &mut events);
        all += pairs;
        assert_eq!((losses.to_phones.lost, losses.from_phones.lost), (0, 0));
    }
    assert!(all > 20, "{all}");
    assert!(events.0.contains("PathNotMoved"));
}
