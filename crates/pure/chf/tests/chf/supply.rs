//! More data, more money, and new periods.

use super::*;

const fn session_charge(log: &Log) -> Charge {
    match log.reported.as_slice() {
        [Event::SessionCharged { charge, .. }] => *charge,
        _ => panic!("another report"),
    }
}

fn add_money(amount: u64) -> Command {
    Command::AddMoney {
        supi: supi(),
        amount: Money(amount),
    }
}

/// How many included octets the phone has.
fn left(network: &mut Network) -> u64 {
    let command = Command::AddData {
        supi: supi(),
        amount: 0,
    };
    let log = network.command(command);
    match log.reported[..] {
        [Event::DataAdded { left, .. }] => left,
        _ => panic!("{:?}", log.reported),
    }
}

#[test]
fn money_opens_the_way_again() {
    let mut network = Network::new(TERMS, 5000);
    let (session, _) = network.open(1);
    assert_eq!(network.uses(session, ALL).0, last(0));
    // It has 1, so that is enough for 100 octets.
    let log = network.command(add_money(1));
    let added = Event::MoneyAdded {
        supi: supi(),
        amount: Money(1),
        balance: Some(Money(2)),
    };
    assert_eq!(log.reported, [added]);
    assert_eq!(log.notified(), [session]);
    assert_eq!(network.uses(session, 0).0, last(100));
    // Used up again, which is worth another report.
    let (granted, log) = network.uses(session, 100);
    assert_eq!(granted, last(0));
    assert!(matches!(log.reported[..], [Event::MoneyUsedUp { .. }]));
}

#[test]
fn too_little_money_changes_nothing() {
    let terms = Terms {
        included: 0,
        balance: Some(Money(0)),
        ..TERMS
    };
    let mut network = Network::new(terms, 5000);
    let (_, granted) = network.open(1);
    assert_eq!(granted, last(0));
    let log = network.command(add_money(1));
    assert_eq!((log.reported.len(), log.notified()), (1, vec![]));
}

#[test]
fn a_phone_that_begins_with_nothing_says_so() {
    let terms = Terms {
        used_before: 1000,
        balance: Some(Money(1)),
        ..TERMS
    };
    let chf = Chf::new(Config {
        portion: 5000,
        phones: [(supi(), terms)].into(),
    });
    let (_, log) = Network::with(chf, Time::ZERO);
    let events = [
        Event::DataUsedUp { supi: supi() },
        Event::MoneyUsedUp {
            supi: supi(),
            balance: Money(1),
        },
    ];
    assert_eq!(log.reported, events);
}

const FREE: Terms = Terms {
    when_empty: WhenEmpty::LetPass,
    ..TERMS
};

#[test]
fn everything_passes_for_free_if_the_contract_says_so() {
    let mut network = Network::new(FREE, 1000);
    let (session, granted) = network.open(1);
    // Nothing ever has to end, so it needs no quota.
    let suspended = |report_every| Granted::Suspended { report_every };
    assert_eq!(granted, suspended(1000));
    assert_eq!(network.uses(session, 1000).0, suspended(400));
    assert_eq!(network.uses(session, 450).0, suspended(1000));
    // What passed before the money came stays free.
    let log = network.command(add_money(2));
    assert_eq!(log.notified(), [session]);
    assert_eq!(network.uses(session, 300).0, suspended(100));
    let log = network.release(session, 10).1;
    let expected = Charge {
        included: 1000,
        paid: 410,
        unpaid: 350,
        cost: Money(10),
    };
    assert_eq!(session_charge(&log), expected);
}

#[test]
fn free_sessions_need_nothing_set_aside() {
    let mut network = Network::new(FREE, 5000);
    let all = Granted::Suspended { report_every: ALL };
    let (one, granted) = network.open(1);
    assert_eq!(granted, all);
    let request = network.asks(2);
    let (created, log) = network.create(request);
    let Created {
        reference: two,
        granted,
    } = created.unwrap();
    assert_eq!((granted, log.notified()), (all, vec![]));
    // The other one hears nothing of the end, and goes on.
    let (_, log) = network.uses(one, ALL);
    assert_eq!(log.notified(), []);
    // But it has to say what it used, so that only that is free.
    let log = network.command(add_money(2));
    assert_eq!(log.notified(), [one, two]);
    // Now it has some, so more of it changes nothing for what they used.
    network.answer(&log, one);
    network.uses(one, 0);
    let more = network.command(add_money(2));
    assert_eq!(more.notified(), []);
    network.answer(&log, two);
    network.uses(two, 50);
    let log = network.release(two, 30).1;
    let expected = Charge {
        paid: 30,
        unpaid: 50,
        cost: Money(2),
        ..Charge::default()
    };
    assert_eq!(session_charge(&log), expected);
}

#[test]
fn money_does_not_pay_for_what_was_free() {
    let terms = Terms {
        included: 0,
        balance: Some(Money(0)),
        ..FREE
    };
    let mut network = Network::new(terms, 5000);
    let (session, _) = network.open(1);
    network.command(Command::RenewData { supi: supi() });
    network.command(add_money(2));
    network.command(Command::RenewData { supi: supi() });
    // A new period does not change that, neither before nor after.
    let log = network.release(session, 70).1;
    let unpaid = Charge {
        unpaid: 70,
        ..Charge::default()
    };
    assert_eq!(session_charge(&log), unpaid);
}

#[test]
fn free_sessions_do_not_wake_each_other_again_and_again() {
    let mut network = Network::new(FREE, 1000);
    let one = network.open(1).0;
    let two = network.open(2).0;
    network.uses(one, 900);
    let mut waiting = vec![one, two];
    let mut rounds = 0;
    while let Some(session) = waiting.pop() {
        rounds += 1;
        assert!(rounds < 10, "it never ends");
        let log = network.uses(session, 0).1;
        for notified in log.notified() {
            network.answer(&log, notified);
            waiting.push(notified);
        }
    }
}

#[test]
fn data_can_be_added_and_taken() {
    let mut network = Network::new(TERMS, 300);
    let (session, _) = network.open(1);
    let take = |amount| Command::UseUpData {
        supi: supi(),
        amount,
    };
    let taken = |amount, left| Event::DataTaken {
        supi: supi(),
        amount,
        left,
    };
    let log = network.command(take(Some(100)));
    assert_eq!(log.reported, [taken(100, 900)]);
    assert_eq!(log.notified(), [session]);
    network.answer(&log, session);
    // This was used before.
    network.uses(session, 30);
    assert_eq!(left(&mut network), 870);
    // The session has to say what it used, and gets something else instead.
    let used_up = Event::DataUsedUp { supi: supi() };
    let log = network.command(take(None));
    assert_eq!(log.reported, [taken(870, 0), used_up]);
    assert_eq!(log.notified(), [session]);
    network.answer(&log, session);
    let (granted, log) = network.uses(session, 40);
    assert_eq!((granted, log.reported), (portion(300), vec![]));
    // There is nothing to take, so nobody has to ask.
    let log = network.command(take(None));
    assert_eq!((log.reported, log.sent.len()), (vec![taken(0, 0)], 0));
    let log = network.command(Command::AddData {
        supi: supi(),
        amount: 500,
    });
    let added = Event::DataAdded {
        supi: supi(),
        amount: 500,
        left: 500,
    };
    assert_eq!((log.reported, log.sent.len()), (vec![added], 0));
    // Data goes before money again.
    network.uses(session, 300);
    assert_eq!(left(&mut network), 200);
    let log = network.release(session, 0).1;
    assert_eq!(session_charge(&log).cost, Money(0));
    let used_up = Event::DataUsedUp { supi: supi() };
    let log = network.command(take(None));
    assert_eq!(log.reported, [taken(200, 0), used_up]);
}

#[test]
fn a_new_period_does_not_pay_for_the_one_before() {
    let terms = Terms {
        renews_every: Some(Duration::from_secs(10)),
        first_renewal: Some(Duration::from_secs(4)),
        ..TERMS
    };
    let mut network = Network::new(terms, 500);
    let (session, _) = network.open(1);
    network.uses(session, 400);
    let log = network.wait(Duration::from_secs(4));
    let began = Event::PeriodBegan {
        supi: supi(),
        included: 1000,
    };
    assert_eq!(log.reported, [began]);
    assert_eq!(log.notified(), [session]);
    network.answer(&log, session);
    // What it used until now is of the period before, the next is not.
    network.uses(session, 450);
    assert_eq!(left(&mut network), 1000);
    network.uses(session, 100);
    assert_eq!(left(&mut network), 900);
    let log = network.wait(Duration::from_millis(9999));
    assert_eq!(log.reported, []);
    let log = network.wait(Duration::from_millis(1));
    assert_eq!(log.reported, [began]);
    // One in between does not move the next one.
    network.wait(Duration::from_secs(5));
    let log = network.command(Command::RenewData { supi: supi() });
    assert_eq!(log.reported, [began]);
    let log = network.wait(Duration::from_secs(5));
    assert_eq!(log.reported, [began]);
}

#[test]
fn a_phone_can_come_later() {
    let mut network = Network::new(TERMS, 500);
    let other: Supi = "imsi-999700000000002".parse().unwrap();
    network.wait(Duration::from_secs(5));
    let terms = Terms {
        included: 0,
        renews_every: Some(Duration::from_secs(10)),
        ..TERMS
    };
    let add = Command::AddPhone { supi: other, terms };
    let used_up = Event::DataUsedUp { supi: other };
    assert_eq!(network.command(add).reported, [used_up]);
    let mut request = network.asks(1);
    request.operation.supi = other;
    assert_eq!(network.create(request).0.unwrap().granted, last(400));
    // It is there now, and keeps what it has.
    assert_eq!(network.command(add).reported, []);
    let log = network.wait(Duration::from_secs(10));
    let began = Event::PeriodBegan {
        supi: other,
        included: 0,
    };
    assert_eq!(log.reported, [began, used_up]);
    // One whose contract has no price has no account.
    let nobody: Supi = "imsi-999700000000003".parse().unwrap();
    let amount = Money(1);
    for command in [
        Command::RenewData { supi: nobody },
        Command::AddMoney {
            supi: nobody,
            amount,
        },
    ] {
        assert_eq!(network.command(command).reported, []);
    }
}
