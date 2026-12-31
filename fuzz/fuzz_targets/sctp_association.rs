//! A peer that opens an association and then sends anything, in packets that are right.
//!
//! The first octet of a step says what happens. Everything else in it is the content.
#![no_main]

use std::net::IpAddr;
use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_node::Time;
use rusty_core_sctp::packet::{Builder, Chunk, Data, Init, Packet, Parameter, ParameterKind, Sack};
use rusty_core_sctp::{Action, AssociationId, Config, Ctx, Datagram, Endpoint, Event, Message};
use rusty_core_types::collections::{BTreeMap, BTreeSet};

mod packet_of;

const OWN: [IpAddr; 2] = [
    IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 2)),
    IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 2)),
];
const PEER: [IpAddr; 2] = [
    IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1)),
    IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
];
const OWN_PORT: u16 = 38412;
const PEER_PORT: u16 = 9487;
const PEER_TAG: u32 = 7;
const PEER_FIRST: u32 = u32::MAX - 3;
const MAX_MESSAGE: usize = 5000;
/// How many packets one packet can cause at most: some answers, and a burst for each of the
/// 8 addresses that a peer can have.
const MAX_SENT: usize = 8 + 8 * 4;
/// How often a packet with several chunks has them. More than [`MAX_SENT`], so that a limit is
/// needed for every chunk that gets an answer.
const REPEATS: usize = 50;

struct Run {
    endpoint: Endpoint,
    rng: ChaCha8Rng,
    now: Time,
    association: Option<AssociationId>,
    /// The tag and the first number of the endpoint.
    own: Option<(u32, u32)>,
    cookie: Vec<u8>,
    /// Which addresses the peer listed, in any of its associations.
    listed: BTreeSet<IpAddr>,
    /// Where each HEARTBEAT went, by the number in it.
    tests: BTreeMap<Vec<u8>, IpAddr>,
    /// Which addresses surely belong to the peer, because they answered in any association.
    confirmed: BTreeSet<IpAddr>,
}

fuzz_target!(|octets: &[u8]| {
    let mut run = Run::new();
    let mut rest = octets;
    if rest.split_off_first().is_some_and(|octet| octet & 1 != 0) {
        // The endpoint calls. Its tag is in the INIT.
        run.call(|endpoint, ctx| {
            endpoint
                .connect(&PEER, PEER_PORT, ctx)
                .expect("a good peer");
        });
        run.receive(&Chunk::InitAck(init()), 0);
    } else {
        run.own = Some((0, 0));
        run.receive(&Chunk::Init(init()), 0);
        let cookie = std::mem::take(&mut run.cookie);
        run.receive(&Chunk::CookieEcho(&cookie), 0);
        run.cookie = cookie;
    }
    while let Some((&[kind, length], after)) = rest.split_first_chunk() {
        let content = &after[..after.len().min(length.into())];
        rest = &after[content.len()..];
        run.step(kind, content);
    }
    // Whatever happened, a peer that says nothing more is given up at some point.
    for _ in 0..500 {
        let Some(next) = run.endpoint.next_timeout() else {
            return;
        };
        run.now = run.now.max(next);
        run.call(Endpoint::expire);
    }
    panic!("the association never ends");
});

impl Run {
    fn new() -> Self {
        let config = Config {
            max_associations: 2,
            max_message: MAX_MESSAGE,
            send_buffer: 20_000,
            receive_window: 10_000,
            ..Config::default()
        };
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        Self {
            endpoint: Endpoint::new(OWN.into(), OWN_PORT, config, &mut rng).expect("valid"),
            rng,
            now: Time::from_nanos(1),
            association: None,
            own: None,
            cookie: Vec::new(),
            listed: BTreeSet::new(),
            tests: BTreeMap::new(),
            confirmed: PEER.into(),
        }
    }

    fn step(&mut self, kind: u8, content: &[u8]) {
        let two = |at: usize| {
            let octet = |at| content.get(at).copied().unwrap_or_default();
            u16::from_be_bytes([octet(at), octet(at + 1)])
        };
        let from = usize::from(kind >> 7);
        let own_first = self.own.map_or(0, |(_, first)| first);
        match kind & 0x0F {
            // Chunks that are nearly right, because random numbers are not.
            0..=3 => {
                let data = Data {
                    immediate: false,
                    unordered: kind & 0x10 != 0,
                    begins: kind & 0x20 != 0,
                    ends: kind & 0x40 != 0,
                    number: PEER_FIRST.wrapping_add(two(0).into()),
                    stream: two(2) & 3,
                    sequence: two(4) & 15,
                    protocol: 60,
                    payload: &vec![1; usize::from(two(6)) % (MAX_MESSAGE + 2)],
                };
                self.receive(&Chunk::Data(data), from);
            }
            4 | 5 => {
                let pairs = content.get(4..).unwrap_or_default().as_chunks::<2>().0;
                let sack = Sack {
                    cumulative: own_first.wrapping_add(two(0).into()).wrapping_sub(1),
                    window: two(2).into(),
                    runs: pairs.iter().map(|&[a, b]| (a.into(), b.into())).collect(),
                    duplicates: Vec::new(),
                };
                self.receive(&Chunk::Sack(sack), from);
            }
            6 => self.receive(&Chunk::ShutdownAck, from),
            7 => {
                let cumulative = own_first.wrapping_add(two(0).into()).wrapping_sub(1);
                self.receive(&Chunk::Shutdown { cumulative }, from);
            }
            8 => {
                let cookie = self.cookie.clone();
                self.receive(&Chunk::CookieEcho(&cookie), from);
            }
            9 => {
                let mut init = init();
                init.tag = two(0).into();
                init.parameters = content;
                self.receive(&Chunk::Init(init), from);
            }
            10 | 11 => {
                self.now = self.now.after(Duration::from_millis(two(0).into()));
                self.call(Endpoint::expire);
            }
            12 | 13 => {
                let message = Message {
                    stream: two(0) & 3,
                    protocol: 60,
                    unordered: kind & 0x10 != 0,
                    payload: vec![2; usize::from(two(2)) % (MAX_MESSAGE + 2)],
                };
                if let Some(id) = self.association {
                    self.call(|endpoint, ctx| {
                        let _ = endpoint.send(id, message, ctx);
                    });
                }
            }
            14 => {
                if let Some(id) = self.association {
                    self.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
                }
            }
            // Any chunks at all.
            _ => {
                let packet = packet_of::packet_of(content);
                let packet = Packet::decode(&packet).expect("the checksum is right");
                let mut chunks: Vec<_> = packet.chunks().collect();
                if kind & 0x10 != 0 {
                    // Numbers count from the first one of the endpoint, or none would fit.
                    for chunk in &mut chunks {
                        if let Chunk::Sack(Sack { cumulative, .. })
                        | Chunk::Shutdown { cumulative } = chunk
                        {
                            *cumulative = cumulative.wrapping_add(own_first);
                        }
                    }
                    // A step is short, so only repeated chunks can be more than the limit.
                    let count = if kind & 0x20 != 0 { REPEATS } else { 1 };
                    self.receive_together(&vec![chunks; count].concat(), from);
                } else {
                    for chunk in &chunks {
                        self.receive(chunk, from);
                    }
                }
            }
        }
    }

    /// Passes the endpoint a packet with one chunk.
    fn receive(&mut self, chunk: &Chunk<'_>, from: usize) {
        self.receive_together(std::slice::from_ref(chunk), from);
    }

    /// Passes the endpoint a packet with some chunks.
    fn receive_together(&mut self, chunks: &[Chunk<'_>], from: usize) {
        let tag = match (chunks.first(), self.own) {
            (Some(Chunk::Init(_)), _) => 0,
            (Some(_), Some((tag, _))) => tag,
            _ => return,
        };
        let mut packet = Builder::new(PEER_PORT, OWN_PORT, tag);
        for chunk in chunks {
            self.note(chunk);
            packet.push(chunk);
        }
        let packet = packet.finish();
        let sent = self.call(|endpoint, ctx| endpoint.receive(PEER[from], OWN[from], &packet, ctx));
        assert!(sent <= MAX_SENT, "{sent} packets for one");
    }

    /// Remembers what a chunk says about the addresses of the peer.
    fn note(&mut self, chunk: &Chunk<'_>) {
        match chunk {
            Chunk::Init(init) | Chunk::InitAck(init) => {
                let parameters = Parameter::list(init.parameters);
                self.listed
                    .extend(parameters.filter_map(|parameter| match parameter.kind {
                        ParameterKind::Address(address) => Some(address),
                        _ => None,
                    }));
            }
            Chunk::HeartbeatAck(content) => {
                self.confirmed.extend(self.tests.get(number_of(content)));
            }
            _ => {}
        }
    }

    /// Returns how many packets the endpoint sent.
    fn call(&mut self, call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>)) -> usize {
        let mut actions = Vec::new();
        let mut ctx = Ctx {
            now: self.now,
            rng: &mut self.rng,
            actions: &mut actions,
        };
        call(&mut self.endpoint, &mut ctx);
        let mut sent = 0;
        for action in actions {
            match action {
                Action::Send(datagram) => {
                    sent += 1;
                    self.look_at(&datagram);
                }
                Action::Report(Event::Opened { association, .. }) => {
                    self.association = Some(association);
                }
                Action::Report(Event::Received { message, .. }) => {
                    assert!((1..=MAX_MESSAGE).contains(&message.payload.len()));
                }
                Action::Report(_) => {}
            }
        }
        sent
    }

    /// Everything that goes out has to be valid.
    fn look_at(&mut self, datagram: &Datagram) {
        let to = datagram.destination;
        // An address that the peer listed only gets tests until it answers one (RFC 9260 §5.4).
        let is_confirmed = self.confirmed.contains(&to);
        assert!(is_confirmed || self.listed.contains(&to), "{to}");
        let packet = Packet::decode(&datagram.octets).expect("a valid packet");
        let mut count = 0;
        for chunk in packet.chunks() {
            count += 1;
            match chunk {
                Chunk::Heartbeat(content) => {
                    self.tests.insert(number_of(content).to_vec(), to);
                }
                _ => assert!(is_confirmed, "{chunk:?} to {to}"),
            }
            match chunk {
                Chunk::Init(init) => self.own = Some((init.tag, init.first_number)),
                Chunk::InitAck(init) => {
                    let mut parameters = Parameter::list(init.parameters);
                    let cookie = parameters.find_map(|parameter| match parameter.kind {
                        ParameterKind::Cookie(cookie) => Some(cookie.to_vec()),
                        _ => None,
                    });
                    self.cookie = cookie.expect("INIT ACK has a cookie");
                    if self.association.is_none() {
                        self.own = Some((init.tag, init.first_number));
                    }
                }
                Chunk::Unknown { .. } => panic!("we know what we send"),
                _ => {}
            }
        }
        assert!(count > 0);
    }
}

/// The number in a HEARTBEAT or its answer. The type and length of the parameter are before it.
fn number_of(content: &[u8]) -> &[u8] {
    content.get(4..).unwrap_or_default()
}

fn init() -> Init<'static> {
    Init {
        tag: PEER_TAG,
        window: 20_000,
        outbound_streams: 4,
        inbound_streams: 4,
        first_number: PEER_FIRST,
        // The cookie of an INIT ACK: four octets.
        parameters: &[0, 7, 0, 8, 1, 2, 3, 4],
    }
}
