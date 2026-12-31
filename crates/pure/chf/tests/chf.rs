//! Scripted SMFs ask the CHF.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use core::time::Duration;

use rusty_core_chf::{Charge, Chf, Command, Config, Event, Message, Terms, Timer, WhenEmpty};
use rusty_core_codec::sbi::{
    RecoveryTime, Request, RequestId, Response,
    nchf::{
        self, ChargingRef, Create, Created, Error, Granted, Notify, Release, Update, UsedUnits,
    },
    nsmf::SmContextRef,
};
use rusty_core_node::{EventKind, HideKeys, Input, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{Money, PduSessionId, Snssai, Supi};

#[path = "chf/failures.rs"]
mod failures;
#[path = "chf/random.rs"]
mod random;
#[path = "chf/supply.rs"]
mod supply;

const CHF: NodeId = NodeId::new(1, 0);
const SMF: NodeId = NodeId::new(2, 0);
const OTHER_SMF: NodeId = NodeId::new(2, 1);
const OPERATOR: NodeId = NodeId::new(3, 0);

/// 1000 octets are included, and 100 more cost 2 of 9.
const TERMS: Terms = Terms {
    included: 1000,
    used_before: 0,
    renews_every: None,
    first_renewal: None,
    price: Money(2),
    per: 100,
    balance: Some(Money(9)),
    when_empty: WhenEmpty::Stop,
};
const ALL: u64 = 1000 + 400;

fn supi() -> Supi {
    "imsi-999700000000001".parse().unwrap()
}

fn pdu(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

/// Uses both directions, so that a missing one shows.
const fn used(octets: u64) -> UsedUnits {
    UsedUnits {
        uplink: octets / 4,
        downlink: octets - octets / 4,
    }
}

const fn portion(octets: u64) -> Granted {
    Granted::Portion {
        octets,
        threshold: octets / 5,
    }
}

const fn last(octets: u64) -> Granted {
    Granted::Last { octets }
}

#[derive(Default)]
struct Log {
    sent: Vec<(NodeId, nchf::Message)>,
    reported: Vec<Event>,
    /// How often it looked whether a session is idle.
    looks: u32,
}

impl Log {
    /// The sessions that shall ask again, in order.
    fn notified(&self) -> Vec<ChargingRef> {
        let notice = |(_, message): &(NodeId, nchf::Message)| match message {
            nchf::Message::Notify(request) => Some(request.operation.charging),
            _ => None,
        };
        self.sent.iter().filter_map(notice).collect()
    }
}

impl Observer<Chf> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == CHF => match message.with_keys() {
                Message::Nchf(message) => self.sent.push((to, message.clone())),
                Message::Command(command) => panic!("the CHF sent {command:?}"),
            },
            EventKind::Reported(&(mut event)) => {
                if let Event::SessionCharged { used: all, .. } = &mut event {
                    // Each part is rounded on its own.
                    assert!(all.uplink.abs_diff(all.total() / 4) < 100, "{all:?}");
                    *all = used(all.total());
                }
                self.reported.push(event);
            }
            EventKind::Input(Input::Timer(Timer::Share(_))) => self.looks += 1,
            _ => {}
        }
    }
}

struct Network {
    sim: Sim<Chf>,
    next: u64,
}

impl Network {
    fn new(terms: Terms, portion: u64) -> Self {
        let phones = [(supi(), terms)].into();
        Self::with(Chf::new(Config { portion, phones }), Time::ZERO).0
    }

    fn with(chf: Chf, now: Time) -> (Self, Log) {
        let mut sim = Sim::new(1);
        sim.insert(CHF, chf, now).unwrap();
        let mut log = Log::default();
        sim.run_until(now, &mut log);
        (Self { sim, next: 100 }, log)
    }

    fn wait(&mut self, time: Duration) -> Log {
        let mut log = Log::default();
        self.sim.run_until(self.sim.now().after(time), &mut log);
        log
    }

    /// The CHF starts again, and has what is on its disk.
    fn restarted(self) -> (Self, Log) {
        let config = Config {
            portion: 1,
            phones: [].into(),
        };
        let mut chf = Chf::new(config);
        chf.restart_after(self.chf());
        let (network, log) = Self::with(chf, self.sim.now());
        let next = self.next;
        (Self { next, ..network }, log)
    }

    fn chf(&self) -> &Chf {
        self.sim.node(CHF).unwrap()
    }

    fn send(&mut self, from: NodeId, message: impl Into<Message>) -> Log {
        let mut log = Log::default();
        self.sim.send(from, CHF, message.into(), &mut log);
        self.sim.run_until(self.sim.now(), &mut log);
        log
    }

    fn command(&mut self, command: Command) -> Log {
        self.send(OPERATOR, Message::Command(command))
    }

    fn id(&mut self) -> RequestId {
        self.next += 1;
        RequestId(self.next)
    }

    fn asks(&mut self, session: u8) -> Request<Create> {
        let id = self.id();
        let operation = Create {
            supi: supi(),
            session: pdu(session),
            slice: Snssai::new(1, None),
            dnn: "internet".parse().unwrap(),
            notify: SmContextRef(id.0),
            originated: self.sim.now().since(Time::ZERO),
            recovery_time: RecoveryTime::ZERO,
        };
        Request { id, operation }
    }

    fn create(&mut self, request: Request<Create>) -> (Result<Created, Error>, Log) {
        let id = request.id;
        let mut log = self.send(SMF, Message::Nchf(nchf::Message::Create(request)));
        // Sessions can have to ask again before that, if this SMF has restarted.
        let is_answer = |sent: &(_, _)| matches!(sent.1, nchf::Message::CreateResponse(_));
        let answer = log.sent.iter().position(is_answer).unwrap();
        let (SMF, nchf::Message::CreateResponse(answer)) = log.sent.remove(answer) else {
            panic!("no answer");
        };
        assert_eq!(answer.id, id);
        (answer.result, log)
    }

    /// A session opens.
    fn open(&mut self, session: u8) -> (ChargingRef, Granted) {
        let request = self.asks(session);
        let created = self.create(request).0.unwrap();
        (created.reference, created.granted)
    }

    fn update(&mut self, request: Request<Update>) -> (Result<Granted, Error>, Log) {
        let id = request.id;
        let mut log = self.send(SMF, Message::Nchf(nchf::Message::Update(request)));
        let (_, nchf::Message::UpdateResponse(answer)) = log.sent.remove(0) else {
            panic!("no answer");
        };
        assert_eq!(answer.id, id);
        (answer.result, log)
    }

    /// A session used so much, and wants more.
    fn uses(&mut self, charging: ChargingRef, octets: u64) -> (Granted, Log) {
        let id = self.id();
        let used = used(octets);
        let operation = Update { charging, used };
        let (result, log) = self.update(Request { id, operation });
        (result.unwrap(), log)
    }

    /// The SMF says that it will ask again.
    fn answer(&mut self, log: &Log, charging: ChargingRef) {
        let id = log.sent.iter().find_map(|(_, message)| match message {
            nchf::Message::Notify(it) if it.operation.charging == charging => Some(it.id),
            _ => None,
        });
        let id = id.unwrap();
        let answer = nchf::Message::NotifyResponse(Response { id, result: Ok(()) });
        let log = self.send(SMF, Message::Nchf(answer));
        assert_eq!((log.reported, log.sent.len()), (vec![], 0));
    }

    /// Those that shall ask again do so. They used nothing.
    fn follow(&mut self, log: Log) {
        let mut logs = vec![log];
        while let Some(log) = logs.pop() {
            for charging in log.notified() {
                self.answer(&log, charging);
                logs.push(self.uses(charging, 0).1);
            }
        }
    }

    fn release(&mut self, charging: ChargingRef, octets: u64) -> (Result<(), Error>, Log) {
        let id = self.id();
        let used = used(octets);
        let operation = Release { charging, used };
        let request = nchf::Message::Release(Request { id, operation });
        let mut log = self.send(SMF, Message::Nchf(request));
        let (_, nchf::Message::ReleaseResponse(answer)) = log.sent.remove(0) else {
            panic!("no answer");
        };
        assert_eq!(answer.id, id);
        (answer.result, log)
    }
}

const fn charged(
    (charging, session): (ChargingRef, PduSessionId),
    octets: u64,
    (included, paid, unpaid, cost): (u64, u64, u64, u64),
) -> Event {
    Event::SessionCharged {
        charging,
        session,
        used: used(octets),
        charge: Charge {
            included,
            paid,
            unpaid,
            cost: Money(cost),
        },
    }
}

#[test]
fn a_session_gets_portions_until_nothing_is_left() {
    let mut network = Network::new(TERMS, 500);
    let (session, granted) = network.open(1);
    assert_eq!(granted, portion(500));
    assert_eq!(network.uses(session, 400).0, portion(500));
    let (granted, log) = network.uses(session, 600);
    assert_eq!(granted, last(400));
    assert_eq!(log.reported, [Event::DataUsedUp { supi: supi() }]);
    // A packet can be larger than what was left.
    let (granted, log) = network.uses(session, 403);
    assert_eq!(granted, last(0));
    let balance = Money(1);
    let event = Event::MoneyUsedUp {
        supi: supi(),
        balance,
    };
    assert_eq!(log.reported, [event]);
    assert_eq!(log.sent.len(), 0);
    let (result, log) = network.release(session, 0);
    assert_eq!(result, Ok(()));
    let cost = charged((session, pdu(1)), 1403, (1000, 400, 3, 8));
    assert_eq!(log.reported, [cost]);
    assert_eq!(network.chf().sessions(), 0);
}

#[test]
fn it_charges_only_for_what_was_used() {
    let mut network = Network::new(TERMS, 5000);
    let (session, granted) = network.open(1);
    assert_eq!(granted, last(ALL));
    let log = network.release(session, 1040).1;
    let cost = charged((session, pdu(1)), 1040, (1000, 40, 0, 2));
    assert_eq!(log.reported, [Event::DataUsedUp { supi: supi() }, cost]);
    // The next one uses the rest of what is paid for.
    let (session, granted) = network.open(1);
    assert_eq!(granted, last(360));
    let log = network.release(session, 60).1;
    let cost = charged((session, pdu(1)), 60, (0, 60, 0, 0));
    assert_eq!(log.reported, [cost]);
}

#[test]
fn sessions_share_what_there_is() {
    let mut network = Network::new(TERMS, 1000);
    let (one, granted) = network.open(1);
    assert_eq!(granted, portion(1000));
    // Half of all would be 700, but only 400 are not set aside. So the first one has to say what it used.
    let request = network.asks(2);
    let (created, log) = network.create(request);
    let Created {
        reference: two,
        granted,
    } = created.unwrap();
    // More may come, so it should ask before the end.
    assert_eq!(granted, portion(400));
    assert_eq!(log.notified(), [one]);
    // One used nothing, and has to share now. The other one hears that there is more.
    let (granted, log) = network.uses(one, 0);
    assert_eq!(granted, portion(700));
    assert_eq!(log.notified(), [two]);
    assert_eq!(network.uses(two, 400).0, portion(300));
    // Nobody has to hear of what goes back to the one who had it.
    let (granted, log) = network.uses(one, 100);
    assert_eq!((granted, log.notified()), (portion(450), vec![]));
    let log = network.release(one, 0).1;
    // The notice of before has no answer yet, so no second one is needed.
    assert_eq!(log.notified(), []);
}

#[test]
fn one_that_got_nothing_hears_when_another_one_ends() {
    let mut network = Network::new(TERMS, 5000);
    let (one, granted) = network.open(1);
    assert_eq!(granted, last(ALL));
    let (two, granted) = network.open(2);
    assert_eq!(granted, last(0));
    let log = network.release(one, 1000).1;
    assert_eq!(log.notified(), [two]);
    assert_eq!(network.uses(two, 0).0, last(400));
    let log = network.release(two, 0).1;
    assert_eq!(log.notified(), []);
}

#[test]
fn the_last_octet_is_for_one() {
    let mut network = Network::new(TERMS, 1000);
    let one = network.open(1).0;
    let two = network.open(2).0;
    assert_eq!(network.uses(two, 400).0, last(0));
    // Half of the one that is left would be none. One octet lets a packet pass.
    assert_eq!(network.uses(one, 999).0, last(1));
}

#[test]
fn a_portion_has_at_least_one_octet() {
    let mut network = Network::new(TERMS, 0);
    assert_eq!(network.open(1).1, portion(1));
}

#[test]
fn who_pays_later_always_gets_more() {
    let terms = Terms {
        balance: None,
        included: 0,
        ..TERMS
    };
    let mut network = Network::new(terms, 1000);
    let (session, granted) = network.open(1);
    assert_eq!(granted, portion(1000));
    assert_eq!(network.uses(session, 990).0, portion(1000));
    let log = network.release(session, 11).1;
    let used = match log.reported[..] {
        [Event::SessionCharged { charge, .. }] => (charge.paid, charge.cost),
        _ => panic!("{:?}", log.reported),
    };
    assert_eq!(used, (1001, Money(22)));
}

#[test]
fn it_refuses_who_is_unknown() {
    let mut network = Network::new(TERMS, 500);
    let mut request = network.asks(1);
    request.operation.supi = "imsi-999700000000002".parse().unwrap();
    let (result, log) = network.create(request);
    assert_eq!(result, Err(Error::UserUnknown));
    assert_eq!(log.reported, [Event::Refused(Error::UserUnknown)]);
    let (session, _) = network.open(1);
    let unknown = ChargingRef {
        number: session.number + 1,
        ..session
    };
    assert_eq!(network.release(unknown, 0).0, Err(Error::NotFound));
    // A session of another SMF is not there either.
    let operation = Update {
        charging: session,
        used: used(0),
    };
    let request = nchf::Message::Update(Request {
        id: RequestId(1),
        operation,
    });
    let log = network.send(OTHER_SMF, Message::Nchf(request.clone()));
    assert_eq!(log.reported, [Event::Refused(Error::NotFound)]);
    // What only a CHF sends is dropped.
    let notice = nchf::Message::Notify(Request {
        id: RequestId(1),
        operation: Notify {
            charging: session,
            context: SmContextRef(1),
        },
    });
    assert_eq!(notice.without_keys(), notice);
    let log = network.send(SMF, Message::Nchf(notice));
    assert_eq!((log.reported, log.sent.len()), (vec![Event::Ignored], 0));
}

/// Two sessions, of which the first one opened first and has not used anything.
fn idle_and_busy(portion: u64) -> (Network, ChargingRef, ChargingRef) {
    let mut network = Network::new(TERMS, portion);
    let idle = network.open(1).0;
    let request = network.asks(2);
    let (created, log) = network.create(request);
    let Created {
        reference: busy,
        granted,
    } = created.unwrap();
    assert_eq!((granted, log.notified()), (last(0), vec![idle]));
    network.answer(&log, idle);
    let (granted, log) = network.uses(idle, 0);
    // It is too new to be idle.
    assert_eq!((granted, log.notified()), (portion_of(700), vec![busy]));
    network.answer(&log, busy);
    assert_eq!(network.uses(busy, 0).0, portion_of(700));
    (network, idle, busy)
}

/// The same as [`portion`], for where that is something else.
const fn portion_of(octets: u64) -> Granted {
    portion(octets)
}

#[test]
fn an_idle_session_does_not_keep_all_for_itself() {
    let (mut network, idle, busy) = idle_and_busy(5000);
    network.wait(Duration::from_secs(10));
    let (granted, log) = network.uses(busy, 560);
    assert_eq!((granted, log.notified()), (portion(140), vec![idle]));
    network.answer(&log, idle);
    // Just enough to notice that it begins to use something.
    let (granted, log) = network.uses(idle, 0);
    assert_eq!((granted, log.notified()), (portion(9), vec![busy]));
    network.answer(&log, busy);
    assert_eq!(network.uses(busy, 0).0, portion(831));
    let (granted, log) = network.uses(busy, 831);
    assert_eq!((granted, log.notified()), (last(0), vec![idle]));
    // Now the other one would have to stop, so it gets the last octets too.
    network.answer(&log, idle);
    let (granted, log) = network.uses(idle, 0);
    assert_eq!((granted, log.notified()), (last(0), vec![busy]));
    network.answer(&log, busy);
    let (granted, log) = network.uses(busy, 0);
    assert_eq!((granted, log.notified()), (portion(8), vec![idle]));
    network.answer(&log, idle);
    assert_eq!(network.uses(idle, 0).0, portion(1));
    let (granted, log) = network.uses(busy, 8);
    assert_eq!((granted, log.notified()), (last(0), vec![idle]));
    network.answer(&log, idle);
    let (granted, log) = network.uses(idle, 0);
    assert_eq!((granted, log.notified()), (last(0), vec![busy]));
    network.answer(&log, busy);
    assert_eq!(network.uses(busy, 0).0, last(1));
    let log = network.uses(busy, 1).1;
    let over = Event::MoneyUsedUp {
        supi: supi(),
        balance: Money(1),
    };
    assert_eq!(log.reported, [over]);
    // Nothing goes on when there is nothing left.
    let log = network.wait(Duration::from_mins(5));
    assert_eq!((log.sent.len(), log.reported), (0, vec![]));
    assert_eq!(log.looks, 1);
    // Money brings both back, and the one that had to stop uses it.
    let log = network.command(Command::AddMoney {
        supi: supi(),
        amount: Money(9),
    });
    assert_eq!(log.notified(), [idle, busy]);
    network.answer(&log, idle);
    assert_eq!(network.uses(idle, 0).0, last(0));
    // The other one hears if it begins to use something.
    assert_eq!(network.uses(busy, 0).0, portion(495));
}

#[test]
fn an_idle_session_can_begin_again() {
    let (mut network, idle, busy) = idle_and_busy(5000);
    network.wait(Duration::from_secs(10));
    let log = network.uses(busy, 100).1;
    network.answer(&log, idle);
    let log = network.uses(idle, 0).1;
    network.answer(&log, busy);
    assert_eq!(network.uses(busy, 0).0, portion(1287));
    // It lacks something now, so the other one has to share.
    let (granted, log) = network.uses(idle, 13);
    assert_eq!((granted, log.notified()), (last(0), vec![busy]));
    network.answer(&log, busy);
    assert_eq!(network.uses(busy, 0).0, portion(643));
    assert_eq!(network.uses(idle, 0).0, portion(643));
}

/// Both used something a moment ago. Then the one that has the last octet becomes idle.
#[test]
fn the_chf_looks_again_when_a_session_has_to_stop() {
    for restarts in [false, true] {
        let (mut network, quiet, busy) = idle_and_busy(5000);
        if restarts {
            let (again, log) = network.restarted();
            network = again;
            network.follow(log);
            for session in [quiet, busy] {
                let log = network.uses(session, 0).1;
                network.follow(log);
            }
        }
        network.wait(Duration::from_secs(9));
        for (session, octets, left) in [(busy, 699, portion(1)), (quiet, 700, last(0))] {
            let (granted, log) = network.uses(session, octets);
            assert_eq!(granted, left);
            network.follow(log);
        }
        assert_eq!(network.uses(quiet, 0).0, last(0));
        let log = network.wait(Duration::from_secs(20));
        assert_eq!((log.notified()[0], log.looks), (busy, 2));
        network.answer(&log, busy);
        let (granted, log) = network.uses(busy, 0);
        assert_eq!((granted, log.notified()), (last(0), vec![quiet]));
        network.answer(&log, quiet);
        assert_eq!(network.uses(quiet, 0).0, last(1));
        // The other one has never asked for it, as far as anybody knows.
        let log = network.wait(Duration::from_mins(5));
        assert_eq!((log.sent.len(), log.looks), (0, 1));
    }
}

/// The CHF hears late that one used something, so it cannot know that it does not any more.
#[test]
fn a_new_session_gets_a_part_of_little_data() {
    let mut network = Network::new(TERMS, 1_000_000);
    network.command(Command::AddData {
        supi: supi(),
        amount: 8600,
    });
    let one = network.open(1).0;
    network.wait(Duration::from_secs(27));
    let (two, granted) = network.open(2);
    assert_eq!(granted, last(0));
    let log = network.uses(one, 100).1;
    assert_eq!(network.uses(one, 0).0, portion(4950));
    assert_eq!(log.notified(), [two]);
    assert_eq!(network.uses(two, 0).0, portion(4950));
}

/// Its SMF may never say what it used.
#[test]
fn a_replaced_session_does_not_wait_for_data() {
    let mut network = Network::new(TERMS, 5000);
    let one = network.open(1).0;
    let request = network.asks(2);
    let log = network.create(request).1;
    let (two, granted) = network.open(2);
    assert_eq!(granted, last(0));
    network.answer(&log, one);
    let log = network.uses(one, 0).1;
    assert_eq!(log.notified(), [two]);
    network.answer(&log, two);
    assert_eq!(network.uses(two, 0).0, portion(700));
    let log = network.wait(Duration::from_mins(5));
    assert_eq!((log.sent.len(), log.looks), (0, 1));
}

/// It looks again and again only while that can help.
#[test]
fn one_octet_cannot_be_shared() {
    let mut network = Network::new(TERMS, 1_000_000);
    let one = network.open(1).0;
    let request = network.asks(2);
    let (created, log) = network.create(request);
    let two = created.unwrap().reference;
    network.answer(&log, one);
    assert_eq!(network.uses(one, 1399).0, last(1));
    assert_eq!(network.uses(two, 0).0, last(0));
    let log = network.wait(Duration::from_mins(5));
    assert_eq!((log.sent.len(), log.looks), (0, 1));
    assert_eq!(network.uses(one, 0).0, last(1));
}

/// What it lacked before says nothing about later.
#[test]
fn a_session_that_had_to_stop_can_become_idle() {
    let (mut network, one, two) = idle_and_busy(5000);
    let log = network.uses(one, 700).1;
    network.answer(&log, two);
    network.uses(two, 700);
    network.wait(Duration::from_secs(20));
    let log = network.command(Command::AddMoney {
        supi: supi(),
        amount: Money(19),
    });
    network.follow(log);
    // Both have some time to go on.
    network.wait(Duration::from_secs(9));
    assert_eq!(network.uses(two, 1).1.notified(), []);
    let log = network.wait(Duration::from_secs(1));
    assert_eq!(log.notified(), [one]);
    network.uses(two, 100);
    network.answer(&log, one);
    // It has not used anything of the 500 that it got.
    assert_eq!(network.uses(one, 0).0, portion(9));
}

#[test]
fn nobody_has_to_share_what_nobody_lacks() {
    let mut network = Network::new(TERMS, 100);
    let one = network.open(1).0;
    network.open(2);
    let log = network.wait(Duration::from_secs(20));
    assert_eq!(log.looks, 0);
    let (granted, log) = network.uses(one, 100);
    assert_eq!((granted, log.notified()), (portion(100), vec![]));
}

/// Nobody knows which one begins first.
#[test]
fn idle_sessions_get_equal_parts() {
    let (mut network, one, two) = idle_and_busy(5000);
    network.wait(Duration::from_secs(10));
    let log = network.uses(two, 100).1;
    network.follow(log);
    // The first one has little now.
    network.wait(Duration::from_secs(20));
    assert_eq!(network.uses(two, 0).0, portion(650));
    assert_eq!(network.uses(one, 0).0, portion(650));
}
