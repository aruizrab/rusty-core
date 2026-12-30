//! Scripted AMFs ask the NSSF.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{collections::BTreeSet, time::Duration};

use rusty_core_codec::sbi::{
    Request, RequestId, Response, SubscribedSlices,
    nnssf::{
        self, AreaSlices, DeleteAvailability, Error, Notify, SelectSlices, SelectedSlices,
        Subscribe, UpdateAvailability,
    },
};
use rusty_core_node::{EventKind, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_nssf::{Command, Config, Event, Message, Nssf, Timer};
use rusty_core_sim::Sim;
use rusty_core_types::{AmfSet, Snssai, Tac, Tai};

const NSSF: NodeId = NodeId::new(1, 0);
const AMF: NodeId = NodeId::new(2, 0);
const OTHER_AMF: NodeId = NodeId::new(2, 1);
const OPERATOR: NodeId = NodeId::new(3, 0);
const ID: RequestId = RequestId(7);

fn slice(sst: u8) -> Snssai {
    Snssai::new(sst, None)
}

fn slices<C: FromIterator<Snssai>>(types: &[u8]) -> C {
    types.iter().copied().map(slice).collect()
}

fn tac(area: u32) -> Tac {
    Tac::new(area).unwrap()
}

fn tai(area: u32) -> Tai {
    let plmn = "999-70".parse().unwrap();
    let tac = tac(area);
    Tai { plmn, tac }
}

fn foreign_tai() -> Tai {
    let plmn = "001-01".parse().unwrap();
    let tac = tac(1);
    Tai { plmn, tac }
}

fn there(areas: &[(u32, &[u8])]) -> Vec<AreaSlices> {
    let areas = areas.iter().map(|(area, types)| AreaSlices {
        area: tai(*area),
        slices: slices(types),
    });
    areas.collect()
}

fn set() -> AmfSet {
    "999-70-01-001".parse().unwrap()
}

fn other_set() -> AmfSet {
    "999-70-01-002".parse().unwrap()
}

#[derive(Default)]
struct Log {
    sent: Vec<(NodeId, nnssf::Message)>,
    reported: Vec<Event>,
}

impl Observer<Nssf> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == NSSF => match message.with_keys() {
                Message::Nnssf(message) => self.sent.push((to, message.clone())),
                Message::Command(command) => panic!("the NSSF sent {command:?}"),
            },
            EventKind::Reported(event) => self.reported.push(event.clone()),
            _ => {}
        }
    }
}

struct Network(Sim<Nssf>);

impl Network {
    /// With the slices 1 to 3, and no AMF.
    fn new() -> Self {
        let nssf = Nssf::new(Config {
            plmn: "999-70".parse().unwrap(),
            slices: slices(&[1, 2, 3]),
        });
        let mut sim = Sim::new(1);
        sim.insert(NSSF, nssf, Time::ZERO).unwrap();
        Self(sim)
    }

    /// With an AMF that supports 1 to 3 in area 1 and 1 in area 2, and wants to hear of
    /// changes.
    fn with_amf() -> Self {
        let mut network = Self::new();
        network.update(AMF, set(), &[(1, &[1, 2, 3]), (2, &[1])]);
        network.subscribe(AMF, &[1, 2]).unwrap();
        network
    }

    fn send(&mut self, from: NodeId, message: Message) -> Log {
        let mut log = Log::default();
        self.0.send(from, NSSF, message, &mut log);
        self.0.run_until(self.0.now(), &mut log);
        log
    }

    fn ask(&mut self, from: NodeId, message: nnssf::Message) -> (nnssf::Message, Vec<Event>) {
        let mut log = self.send(from, Message::Nnssf(message));
        let (to, answer) = log.sent.pop().unwrap();
        assert_eq!(to, from);
        assert_eq!(log.sent, []);
        (answer, log.reported)
    }

    fn update(&mut self, amf: NodeId, set: AmfSet, areas: &[(u32, &[u8])]) -> Vec<AreaSlices> {
        let operation = UpdateAvailability {
            amf_set: set,
            supported: there(areas),
            originated: Duration::ZERO,
        };
        let update = nnssf::Message::UpdateAvailability(Request { id: ID, operation });
        let (answer, reported) = self.ask(amf, update);
        let nnssf::Message::UpdateAvailabilityResponse(answer) = answer else {
            panic!("unexpected {answer:?}");
        };
        assert_eq!(answer.id, ID);
        assert_eq!(reported, [Event::AvailabilityUpdated(set)]);
        answer.result.unwrap()
    }

    fn subscribe(&mut self, amf: NodeId, areas: &[u32]) -> Result<Vec<AreaSlices>, Error> {
        let areas = areas.iter().copied().map(tai).collect();
        let operation = Subscribe {
            areas,
            originated: Duration::ZERO,
        };
        let subscribe = nnssf::Message::Subscribe(Request { id: ID, operation });
        match self.ask(amf, subscribe).0 {
            nnssf::Message::SubscribeResponse(Response { id: ID, result, .. }) => result,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// For a phone that gets slice 1 by default, and may use 2 and 9 too.
    fn select(
        &mut self,
        amf: NodeId,
        area: Tai,
        requested: &[u8],
    ) -> Result<SelectedSlices, Error> {
        let operation = SelectSlices {
            requested: slices(requested),
            subscribed: SubscribedSlices::new([slice(1)], [slice(2), slice(9)]).unwrap(),
            area,
        };
        let question = nnssf::Message::SelectSlices(Request { id: ID, operation });
        let (answer, reported) = self.ask(amf, question);
        let nnssf::Message::SelectSlicesResponse(answer) = answer else {
            panic!("unexpected {answer:?}");
        };
        assert_eq!(answer.id, ID);
        let refused = answer.result.as_ref().err().copied().map(Event::Refused);
        assert_eq!(reported, Vec::from_iter(refused));
        answer.result
    }

    fn withdraw(&mut self, sst: u8, areas: Option<&[u32]>) -> Log {
        let (slice, areas) = (slice(sst), set_of(areas));
        self.send(
            OPERATOR,
            Message::Command(Command::Withdraw { slice, areas }),
        )
    }

    fn restore(&mut self, sst: u8, areas: Option<&[u32]>) -> Log {
        self.restore_except(sst, areas, &[])
    }

    fn restore_except(&mut self, sst: u8, areas: Option<&[u32]>, except: &[u32]) -> Log {
        let command = Command::Restore {
            slice: slice(sst),
            areas: set_of(areas),
            except: except.iter().copied().map(tac).collect(),
        };
        self.send(OPERATOR, Message::Command(command))
    }
}

fn set_of(areas: Option<&[u32]>) -> Option<BTreeSet<Tac>> {
    areas.map(|areas| areas.iter().copied().map(tac).collect())
}

fn selected(allowed: &[u8], not_in_network: &[u8], not_in_area: &[u8]) -> SelectedSlices {
    SelectedSlices {
        allowed: slices(allowed),
        not_in_network: slices(not_in_network),
        not_in_area: slices(not_in_area),
        amf_set: Some(set()),
    }
}

/// The only message in the log: what an AMF is told.
fn told(log: &Log) -> &[AreaSlices] {
    match &log.sent[..] {
        [(AMF, nnssf::Message::Notify(notify))] => {
            assert_eq!(notify.operation.subscription, ID);
            &notify.operation.authorized
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn an_amf_learns_what_may_be_used() {
    let mut network = Network::new();
    assert_eq!(
        network.update(AMF, set(), &[(1, &[1, 2]), (2, &[])]),
        there(&[(1, &[1, 2])]),
        "without areas that have none"
    );
    assert_eq!(network.subscribe(AMF, &[1]), Ok(there(&[(1, &[1, 2])])));
    assert_eq!(network.subscribe(AMF, &[2]), Ok(vec![]));
    network.withdraw(2, None);
    assert_eq!(
        network.update(AMF, set(), &[(1, &[1, 2]), (3, &[1])]),
        there(&[(1, &[1]), (3, &[1])])
    );
}

#[test]
fn an_amf_can_subscribe_before_it_says_what_it_supports() {
    let mut network = Network::new();
    assert_eq!(network.subscribe(AMF, &[1]), Ok(vec![]));
    let answer = network.select(AMF, tai(1), &[2]).unwrap();
    assert_eq!((answer.allowed, answer.amf_set), (slices(&[2]), None));
    network.update(AMF, set(), &[(1, &[1, 2])]);
    let log = network.withdraw(2, None);
    assert_eq!(told(&log), there(&[(1, &[1])]));
}

/// TS 29.531 §6.2.7.3.
#[test]
fn a_slice_of_another_network_is_refused() {
    let mut network = Network::with_amf();
    let operation = UpdateAvailability {
        amf_set: set(),
        supported: there(&[(1, &[1]), (2, &[1, 7])]),
        originated: Duration::ZERO,
    };
    let message = nnssf::Message::UpdateAvailability(Request { id: ID, operation });
    let (_, reported) = network.ask(AMF, message);
    assert_eq!(reported, [Event::Refused(Error::SnssaiNotSupported)]);
    // What it said before still counts.
    let log = network.withdraw(1, None);
    assert_eq!(told(&log), there(&[(1, &[2, 3])]));
}

#[test]
fn a_phone_gets_what_it_asks_for_and_may_use() {
    let mut network = Network::with_amf();
    // Slice 3 is not in its subscription, and 9 is not in the network.
    let answer = network.select(AMF, tai(1), &[1, 2, 3, 9]);
    assert_eq!(answer, Ok(selected(&[1, 2], &[3, 9], &[])));
    let answer = network.select(AMF, tai(2), &[2]);
    assert_eq!(answer, Ok(selected(&[1], &[], &[2])));
    let answer = network.select(AMF, tai(1), &[]);
    assert_eq!(answer, Ok(selected(&[1], &[], &[])));
}

#[test]
fn a_phone_without_any_slice_is_refused() {
    let mut network = Network::with_amf();
    network.withdraw(1, None);
    let answer = network.select(AMF, tai(1), &[]);
    assert_eq!(answer, Err(Error::SnssaiNotSupported));
    let answer = network.select(AMF, tai(1), &[1, 2]);
    assert_eq!(answer, Ok(selected(&[2], &[], &[1])));
}

#[test]
fn an_amf_that_said_nothing_gets_an_answer_without_a_set() {
    let mut network = Network::new();
    let expected = SelectedSlices {
        amf_set: None,
        ..selected(&[1, 2], &[], &[])
    };
    assert_eq!(network.select(AMF, tai(1), &[1, 2]), Ok(expected));
}

#[test]
fn names_the_amfs_that_serve_all_slices() {
    let mut network = Network::with_amf();
    network.update(OTHER_AMF, other_set(), &[(1, &[1, 2]), (2, &[1, 2])]);
    // The one that asks comes first, if it can.
    let answer = network.select(AMF, tai(1), &[1, 2]);
    assert_eq!(answer, Ok(selected(&[1, 2], &[], &[])));
    let expected = SelectedSlices {
        amf_set: Some(other_set()),
        ..selected(&[1, 2], &[], &[])
    };
    assert_eq!(network.select(AMF, tai(2), &[1, 2]), Ok(expected));

    // If nobody has all, the phone gets what the one that asks has.
    network.update(OTHER_AMF, other_set(), &[(2, &[2])]);
    let answer = network.select(AMF, tai(2), &[1, 2]);
    assert_eq!(answer, Ok(selected(&[1], &[], &[2])));
}

#[test]
fn an_amf_hears_when_a_slice_goes_and_comes_back() {
    let mut network = Network::with_amf();
    let log = network.withdraw(1, None);
    let withdrawn = Event::SliceWithdrawn {
        slice: slice(1),
        areas: None,
    };
    assert_eq!(log.reported, [withdrawn]);
    assert_eq!(told(&log), there(&[(1, &[2, 3])]));
    // Only everywhere brings back what went away everywhere.
    assert_eq!(network.restore(1, Some(&[1])).sent, []);
    let log = network.restore(1, None);
    let restored = Event::SliceRestored {
        slice: slice(1),
        areas: None,
        except: BTreeSet::new(),
    };
    assert_eq!(log.reported, [restored]);
    assert_eq!(told(&log), there(&[(1, &[1, 2, 3]), (2, &[1])]));
}

#[test]
fn a_slice_comes_back_except_in_some_areas() {
    let mut network = Network::with_amf();
    network.withdraw(1, Some(&[1]));
    network.withdraw(1, None);
    // Area 1 was taken away on its own too, but only what is named stays away.
    let log = network.restore_except(1, None, &[2]);
    assert_eq!(told(&log), there(&[(1, &[1, 2, 3])]));
    let log = network.restore(1, Some(&[2]));
    assert_eq!(told(&log), there(&[(1, &[1, 2, 3]), (2, &[1])]));
}

#[test]
fn a_slice_goes_away_in_some_areas() {
    let mut network = Network::with_amf();
    let log = network.withdraw(1, Some(&[1, 2]));
    assert_eq!(told(&log), there(&[(1, &[2, 3])]));
    let log = network.restore(1, Some(&[2]));
    assert_eq!(told(&log), there(&[(1, &[2, 3]), (2, &[1])]));
    let nssf = network.0.node(NSSF).unwrap();
    assert!(!nssf.offers(slice(1), tac(1)));
    assert!(nssf.offers(slice(1), tac(2)));
    assert!(!nssf.offers(slice(9), tac(2)));
    let log = network.restore(1, Some(&[1]));
    assert_eq!(told(&log), there(&[(1, &[1, 2, 3]), (2, &[1])]));
}

#[test]
fn only_those_that_it_concerns_hear_of_a_change() {
    let mut network = Network::with_amf();
    // This one did not subscribe.
    network.update(OTHER_AMF, other_set(), &[(1, &[1, 2, 3])]);
    let log = network.withdraw(2, None);
    assert_eq!(told(&log), there(&[(1, &[1, 3]), (2, &[1])]));
    assert_eq!(network.withdraw(2, None).sent, [], "it is away already");
    assert_eq!(
        network.withdraw(3, Some(&[2])).sent,
        [],
        "it was never there"
    );
    assert_eq!(network.restore(9, None).sent, []);

    network.subscribe(AMF, &[1]).unwrap();
    assert_eq!(network.withdraw(1, Some(&[2])).sent, []);
    let log = network.withdraw(3, None);
    assert_eq!(told(&log), there(&[(1, &[1])]));
}

#[test]
fn each_notice_has_a_number_of_its_own() {
    let mut network = Network::with_amf();
    let logs = [network.withdraw(1, None), network.restore(1, None)];
    let [first, second] = logs.map(|log| match &log.sent[..] {
        [(AMF, nnssf::Message::Notify(notify))] => notify.id,
        other => panic!("unexpected {other:?}"),
    });
    assert_ne!(first, second);
}

#[test]
fn nothing_is_left_of_an_outage_that_is_over() {
    let mut network = Network::new();
    let before = network.0.node(NSSF).unwrap().clone();
    for areas in [None, Some(&[1, 2][..])] {
        network.withdraw(1, areas);
        assert_ne!(network.0.node(NSSF), Some(&before));
        network.restore(1, areas);
        assert_eq!(network.0.node(NSSF), Some(&before));
    }
}

#[test]
fn an_area_of_another_network_is_refused() {
    let mut network = Network::with_amf();
    let error = Err(Error::MandatoryIeIncorrect);
    assert_eq!(network.select(AMF, foreign_tai(), &[]), error);

    let areas = vec![foreign_tai()];
    let operation = Subscribe {
        areas,
        originated: Duration::ZERO,
    };
    let message = nnssf::Message::Subscribe(Request { id: ID, operation });
    let (_, reported) = network.ask(AMF, message);
    assert_eq!(reported, [Event::Refused(Error::MandatoryIeIncorrect)]);

    let supported = vec![AreaSlices {
        area: foreign_tai(),
        slices: slices(&[1]),
    }];
    let amf_set = set();
    let operation = UpdateAvailability {
        amf_set,
        supported,
        originated: Duration::ZERO,
    };
    let message = nnssf::Message::UpdateAvailability(Request { id: ID, operation });
    let (_, reported) = network.ask(AMF, message);
    assert_eq!(reported, [Event::Refused(Error::MandatoryIeIncorrect)]);
    // What it said before still counts.
    let log = network.withdraw(1, None);
    assert_eq!(told(&log), there(&[(1, &[2, 3])]));
}

/// When the AMF asked, and the number of its request.
fn at<T>(second: u64, number: u64, operation: impl FnOnce(Duration) -> T) -> Request<T> {
    Request {
        id: RequestId(number),
        operation: operation(Duration::from_secs(second)),
    }
}

fn delete(second: u64, number: u64) -> nnssf::Message {
    let delete = |originated| DeleteAvailability { originated };
    nnssf::Message::DeleteAvailability(at(second, number, delete))
}

/// TS 29.531 §5.3.2.6. The answer to a copy is different, as HTTP has it.
#[test]
fn forgets_what_an_amf_deletes() {
    let mut network = Network::with_amf();
    network.update(OTHER_AMF, other_set(), &[(1, &[1])]);
    let expected = [
        (Ok(()), Event::AvailabilityDeleted(set())),
        (
            Err(Error::ResourceNotFound),
            Event::Refused(Error::ResourceNotFound),
        ),
    ];
    for (result, event) in expected {
        let (answer, reported) = network.ask(AMF, delete(1, 1));
        let id = RequestId(1);
        let response = Response {
            overload: None,
            id,
            result,
        };
        assert_eq!(answer, nnssf::Message::DeleteAvailabilityResponse(response));
        assert_eq!(reported, [event]);
    }
    assert_eq!(network.withdraw(1, None).sent, []);
    network.restore(1, None);
    // No other AMF has slice 2 any more, and the one that asks says nothing about itself.
    let answer = network.select(OTHER_AMF, tai(1), &[2]).unwrap();
    assert_eq!(answer.allowed, [slice(1)]);
}

/// Copies of requests can arrive after newer ones.
#[test]
fn refuses_what_is_older_than_the_last_request() {
    let update = |second, number| {
        let update = |originated| UpdateAvailability {
            amf_set: set(),
            supported: there(&[(1, &[1])]),
            originated,
        };
        nnssf::Message::UpdateAvailability(at(second, number, update))
    };
    let subscribe = |second, number| {
        let areas = vec![tai(1)];
        let subscribe = |originated| Subscribe { areas, originated };
        nnssf::Message::Subscribe(at(second, number, subscribe))
    };
    let mut network = Network::new();
    network.ask(AMF, update(5, 5));
    network.ask(AMF, subscribe(5, ID.0));
    let late = [Event::Refused(Error::LateOverlappingRequest)];
    for message in [
        update(4, 7),
        update(5, 5),
        subscribe(5, 5),
        delete(5, 5),
        delete(4, 9),
    ] {
        assert_eq!(network.ask(AMF, message).1, late);
    }
    assert_eq!(told(&network.withdraw(1, None)), []);
    // The same again is not older, and each AMF counts for itself.
    assert_eq!(network.ask(AMF, subscribe(5, ID.0)).1, []);
    let known = [Event::AvailabilityUpdated(set())];
    assert_eq!(network.ask(OTHER_AMF, update(1, 1)).1, known);
    assert_eq!(network.ask(AMF, update(6, 1)).1, known);
    let gone = [Event::AvailabilityDeleted(set())];
    assert_eq!(network.ask(AMF, delete(7, 2)).1, gone);
    assert_eq!(network.ask(AMF, update(6, 1)).1, late);
}

#[test]
fn does_not_answer_answers() {
    let mut network = Network::with_amf();
    let response = Response {
        overload: None,
        id: ID,
        result: Ok(()),
    };
    let message = nnssf::Message::NotifyResponse(response);
    let log = network.send(AMF, Message::Nnssf(message));
    assert_eq!((log.sent, log.reported), (vec![], vec![]));

    let authorized = vec![];
    let operation = Notify {
        subscription: ID,
        authorized,
    };
    let message = nnssf::Message::Notify(Request { id: ID, operation });
    let log = network.send(AMF, Message::Nnssf(message));
    assert_eq!((log.sent, log.reported), (vec![], vec![Event::Ignored]));
}

#[test]
fn a_restart_keeps_what_went_away() {
    let mut network = Network::with_amf();
    let mut restarted = network.0.node(NSSF).unwrap().clone();
    network.withdraw(1, None);
    let before = network.0.node(NSSF).unwrap();
    restarted.restart_after(before);
    assert_eq!(&restarted, before);
}

#[test]
fn state_survives_saving() {
    let mut network = Network::with_amf();
    network.withdraw(1, Some(&[2]));
    let before = network.0.node(NSSF).unwrap();
    let saved = serde_json::to_string(before).unwrap();
    assert_eq!(&serde_json::from_str::<Nssf>(&saved).unwrap(), before);
}

#[test]
fn a_message_is_shown_as_what_it_carries() {
    let (slice, areas) = (slice(1), None);
    let command = Command::Withdraw { slice, areas };
    let shown = format!("{command:?}");
    assert_eq!(format!("{:?}", Message::Command(command)), shown);
    assert!(shown.starts_with("Withdraw"), "{shown}");
    let response = nnssf::Message::NotifyResponse(Response {
        overload: None,
        id: ID,
        result: Ok(()),
    });
    let shown = format!("{response:?}");
    assert_eq!(format!("{:?}", Message::Nnssf(response)), shown);
}
