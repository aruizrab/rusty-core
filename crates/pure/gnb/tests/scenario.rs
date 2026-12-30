//! A gNB, a scripted AMF and scripted phones in one simulation. The AMF and the
//! phones here know nothing but the codec, so that they can catch mistakes of
//! the gNB.

mod common;

use std::fmt::Write;

use common::{AMF, GNB, amf_id, config, decode, nas, setup_response};
use rusty_core_codec::ngap::{self, NasPdu};
use rusty_core_gnb::{Downlink, Event, Gnb, Message, Timer, Uplink};
use rusty_core_node::{Ctx, Input, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use serde::{Deserialize, Serialize};

const PHONES: u32 = 20;

/// Every kind of node of this simulation.
#[derive(Clone, Serialize, Deserialize)]
enum Any {
    Gnb(Box<Gnb>),
    Amf {
        phones: u64,
    },
    /// Counts what it hears.
    Phone {
        heard: Vec<NasPdu>,
        released: bool,
    },
}

impl Node for Any {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match (self, input) {
            (Self::Gnb(gnb), input) => ctx.delegate(|ctx| gnb.handle(input, ctx)),
            (Self::Amf { phones }, Input::Message { from, message }) => {
                let Message::N2(octets) = message else {
                    panic!("the AMF got {message:?}")
                };
                if let Some(answer) = answer(phones, decode(&octets)) {
                    let octets = answer.encode().expect("a valid message");
                    ctx.send(from, Message::N2(octets));
                }
            }
            (Self::Phone { .. }, Input::Start) => {
                ctx.send(GNB, Message::Uplink(common::connect()));
            }
            (Self::Phone { heard, released }, Input::Message { message, .. }) => match message {
                Message::Downlink(Downlink::Nas(nas)) => {
                    heard.push(nas);
                    // Real answers differ, and so do these.
                    let mut octet = [0];
                    ctx.fill_random(&mut octet);
                    ctx.send(GNB, Message::Uplink(Uplink::Nas(common::nas(octet[0]))));
                }
                Message::Downlink(Downlink::Release) => *released = true,
                message => panic!("a phone got {message:?}"),
            },
            _ => {}
        }
    }
}

/// Two NAS messages for each phone, then its release.
fn answer(phones: &mut u64, message: ngap::Message) -> Option<ngap::Message> {
    use ngap::Message as M;
    Some(match message {
        M::NgSetupRequest(_) => setup_response().into(),
        M::InitialUeMessage(message) => {
            *phones += 1;
            ngap::DownlinkNasTransport {
                restrictions: None,
                amf_ue_id: amf_id(*phones),
                ran_ue_id: message.ran_ue_id,
                nas: nas(1),
                allowed_slices: None,
            }
            .into()
        }
        M::UplinkNasTransport(message) if message.nas.0[2] % 2 == 0 => ngap::DownlinkNasTransport {
            restrictions: None,
            amf_ue_id: message.amf_ue_id,
            ran_ue_id: message.ran_ue_id,
            nas: nas(2),
            allowed_slices: None,
        }
        .into(),
        M::UplinkNasTransport(message) => ngap::UeContextReleaseCommand {
            ue_ids: ngap::UeNgapIds::Pair {
                amf: message.amf_ue_id,
                ran: message.ran_ue_id,
            },
            cause: Some(ngap::Cause::Nas(ngap::CauseNas::NormalRelease)),
        }
        .into(),
        M::UeContextReleaseComplete(_) => return None,
        message => panic!("the AMF got {message:?}"),
    })
}

/// Writes down everything that happens.
#[derive(Default)]
struct Log(String);

impl Observer<Any> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        writeln!(self.0, "{event:?}").expect("a string takes everything");
    }
}

fn simulation(seed: u64) -> Sim<Any> {
    let mut sim = Sim::new(seed);
    let gnb = Any::Gnb(Box::new(Gnb::new(config()).expect("valid")));
    let mut insert = |id, node, millis| {
        let start = Time::from_nanos(millis * 1_000_000);
        sim.insert(id, node, start).expect("a new node");
    };
    insert(AMF, Any::Amf { phones: 0 }, 0);
    insert(GNB, gnb, 0);
    for index in 0..PHONES {
        let phone = Any::Phone {
            heard: vec![],
            released: false,
        };
        insert(NodeId::new(2, index), phone, 1 + u64::from(index) / 4);
    }
    sim
}

fn run(sim: &mut Sim<Any>, log: &mut Log) -> String {
    while sim.step(log) {}
    serde_json::to_string(sim).expect("the state can be saved")
}

#[test]
fn every_phone_is_served_and_released() {
    let mut sim = simulation(1);
    run(&mut sim, &mut Log::default());
    let mut lengths = vec![];
    for (_, node) in sim.nodes() {
        if let Any::Phone { heard, released } = node {
            assert!(released);
            assert_eq!(heard[0], nas(1));
            lengths.push(heard.len());
        }
    }
    assert_eq!(lengths.len(), PHONES as usize);
    // Otherwise the random answers would prove nothing below.
    assert!(lengths.iter().any(|length| *length != lengths[0]));
}

#[test]
fn the_same_seed_gives_the_same_run() {
    let run = |seed| {
        let mut log = Log::default();
        let state = run(&mut simulation(seed), &mut log);
        (log.0, state)
    };
    assert_eq!(run(1), run(1));
    assert_ne!(run(1), run(2));
}

#[test]
fn a_saved_run_continues_as_if_nothing_happened() {
    let mut original = simulation(1);
    loop {
        let saved = serde_json::to_string(&original).unwrap();
        let mut restored: Sim<Any> = serde_json::from_str(&saved).unwrap();
        let (mut log, mut expected) = (Log::default(), Log::default());
        assert_eq!(
            run(&mut restored, &mut log),
            run(&mut original.clone(), &mut expected)
        );
        assert_eq!(log.0, expected.0);
        if !original.step(&mut ()) {
            break;
        }
    }
}
