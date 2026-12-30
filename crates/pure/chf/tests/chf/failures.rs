//! Lost messages, copies and restarts.

use super::*;

const NOTHING: (u64, u64, u64, u64) = (0, 0, 0, 0);

#[test]
fn a_copy_counts_once_and_gets_the_same_answer() {
    let mut network = Network::new(TERMS, 500);
    let request = network.asks(1);
    let first = network.create(request.clone()).0.unwrap();
    assert_eq!(network.create(request.clone()).0, Ok(first));
    assert_eq!(network.chf().sessions(), 1);
    let charging = first.reference;
    let update = |id, octets| Request {
        id: RequestId(id),
        operation: Update {
            charging,
            used: used(octets),
        },
    };
    let answer = network.update(update(501, 800)).0;
    assert_eq!(answer, Ok(portion(500)));
    assert_eq!(network.update(update(501, 800)).0, answer);
    // An older one arrives late.
    assert_eq!(network.update(update(500, 900)).0, answer);
    let log = network.release(charging, 0).1;
    let cost = charged((charging, pdu(1)), 800, (800, 0, 0, 0));
    assert_eq!(log.reported, [cost]);
    // The session is over, and a late copy does not bring it back.
    let result = network.create(request).0;
    assert_eq!(result, Err(Error::ChargingFailed));
    assert_eq!(network.release(charging, 0).0, Err(Error::NotFound));
    assert_eq!(network.chf().sessions(), 0);
}

#[test]
fn a_new_session_replaces_one_with_the_same_number() {
    let mut network = Network::new(TERMS, 5000);
    let request = network.asks(1);
    let old = network.create(request.clone()).0.unwrap().reference;
    let renewed = network.command(Command::RenewData { supi: supi() });
    assert_eq!(renewed.notified(), [old]);
    network.wait(Duration::from_secs(1));
    let next = network.asks(1);
    let (created, log) = network.create(next);
    let Created {
        reference: new,
        granted,
    } = created.unwrap();
    // What the old one may have used is not there until its SMF says how much that was.
    assert_eq!(granted, last(0));
    assert_ne!(new, old);
    assert_eq!(log.notified(), [old]);
    network.answer(&log, old);
    // The CHF asks now and then whether its SMF still has it.
    let log = network.wait(Duration::from_secs(11));
    assert_eq!(log.notified()[0], old);
    network.answer(&log, old);
    // An older request does not replace a newer one.
    let mut older = request;
    older.id = RequestId(99);
    assert_eq!(network.create(older).0, Err(Error::ChargingFailed));
    // What the old one used still counts, and it gets no more. The first is of the period before.
    let (granted, log) = network.uses(old, 1000);
    assert_eq!((granted, &log.reported[..]), (last(0), &[][..]));
    assert_eq!(log.notified(), [new]);
    let log = network.release(old, 1100).1;
    let events = [
        Event::DataUsedUp { supi: supi() },
        charged((old, pdu(1)), 2100, (2000, 100, 0, 2)),
    ];
    assert_eq!(log.reported, events);
    assert_eq!(network.uses(new, 0).0, last(300));
}

#[test]
fn a_replaced_session_gets_nothing_that_is_free() {
    let mut network = Network::new(TERMS, 5000);
    let (old, _) = network.open(1);
    let (new, _) = network.open(1);
    let log = network.command(Command::AddMoney {
        supi: supi(),
        amount: Money(10),
    });
    assert_eq!(log.notified(), [new]);
    assert_eq!(network.release(new, 0).1.notified(), []);
    assert_eq!(network.uses(old, 0).0, last(0));
}

#[test]
fn it_forgets_sessions_that_nobody_ends() {
    let mut network = Network::new(TERMS, 5000);
    let (first, _) = network.open(1);
    for _ in 0..16 {
        network.open(1);
    }
    assert_eq!(network.uses(first, 0).0, last(0));
    let request = network.asks(1);
    let log = network.create(request).1;
    assert_eq!(log.reported, [charged((first, pdu(1)), 0, NOTHING)]);
}

#[test]
fn an_smf_that_restarted_has_no_sessions() {
    let mut network = Network::new(TERMS, 5000);
    let (old, _) = network.open(1);
    let mut request = network.asks(2);
    request.id = RequestId(5000);
    let (other, granted) = {
        let message = nchf::Message::Create(request.clone());
        let log = network.send(OTHER_SMF, Message::Nchf(message));
        match &log.sent[..] {
            [
                (OTHER_SMF, nchf::Message::CreateResponse(answer)),
                (SMF, nchf::Message::Notify(_)),
            ] => {
                let created = answer.result.unwrap();
                (created.reference, created.granted)
            }
            _ => panic!("{:?}", log.sent),
        }
    };
    assert_eq!(granted, last(0));
    let former = network.asks(3);
    let mut request = network.asks(3);
    // Whomever it asks about first.
    request.operation.supi = "imsi-999700000000002".parse().unwrap();
    request.operation.recovery_time = RecoveryTime(Duration::from_secs(1));
    let (result, log) = network.create(request);
    assert_eq!(result, Err(Error::UserUnknown));
    let events = [
        Event::PeerRestarted(SMF),
        charged((old, pdu(1)), 0, NOTHING),
        Event::Refused(Error::UserUnknown),
    ];
    assert_eq!(log.reported, events);
    // The session of the other SMF is still there, and can have what was set aside.
    assert_eq!(log.notified(), [other]);
    assert_eq!(network.chf().sessions(), 1);
    // A message of its former life arrives late.
    assert_eq!(network.create(former).0, Err(Error::ChargingFailed));
}

#[test]
fn a_notice_is_repeated_until_it_is_answered() {
    let mut network = Network::new(TERMS, 500);
    let (session, _) = network.open(1);
    let renew = Command::RenewData { supi: supi() };
    let log = network.command(renew);
    assert_eq!(log.notified(), [session]);
    // The next one does not need a second notice.
    assert_eq!(network.command(renew).notified(), []);
    assert_eq!(network.wait(Duration::from_secs(1)).notified(), []);
    assert_eq!(network.wait(Duration::from_secs(1)).notified(), [session]);
    assert_eq!(network.wait(Duration::from_secs(4)).notified(), [session]);
    network.answer(&log, session);
    let day = Duration::from_hours(24);
    assert_eq!(network.wait(day).notified(), []);
    // A copy of the answer is no surprise, and nobody answers the next one.
    network.answer(&log, session);
    network.command(renew);
    let log = network.wait(day);
    assert_eq!(log.notified().len(), 7);
    assert_eq!(log.reported, [Event::NotifyUnanswered(session)]);
    assert_eq!(network.command(renew).notified(), [session]);
}

#[test]
fn a_session_that_the_smf_does_not_have_ends() {
    let mut network = Network::new(TERMS, 5000);
    let (one, _) = network.open(1);
    let log = network.command(Command::AddMoney {
        supi: supi(),
        amount: Money(1),
    });
    assert_eq!(log.notified(), [one]);
    let (two, granted) = network.open(2);
    assert_eq!(granted, portion(100));
    let (_, nchf::Message::Notify(notice)) = &log.sent[0] else {
        panic!("no notice");
    };
    let answer = nchf::Message::NotifyResponse(Response {
        id: notice.id,
        result: Err(Error::NotFound),
    });
    // Another SMF has no say in this.
    let log = network.send(OTHER_SMF, Message::Nchf(answer.clone()));
    assert_eq!(log.reported, [Event::Ignored]);
    let log = network.send(SMF, Message::Nchf(answer));
    assert_eq!(log.reported, [charged((one, pdu(1)), 0, NOTHING)]);
    assert_eq!(log.notified(), [two]);
    assert_eq!(network.uses(two, 0).0, last(ALL + 100));
}

#[test]
fn a_restart_loses_only_what_was_set_aside() {
    let terms = Terms {
        renews_every: Some(Duration::from_secs(10)),
        ..TERMS
    };
    let mut network = Network::new(terms, 5000);
    let (one, _) = network.open(1);
    let (two, granted) = network.open(2);
    assert_eq!(granted, last(0));
    network.wait(Duration::from_secs(3));
    let (mut network, log) = network.restarted();
    // The first one shall still share, and the other one can have it now.
    assert_eq!((log.notified(), log.reported), (vec![one, two], vec![]));
    // The notice for the first one was repeated before, so its next pause is longer.
    assert_eq!(network.wait(Duration::from_secs(2)).notified(), [two]);
    network.uses(one, 1000);
    // Notices and periods go on.
    let (mut network, log) = network.restarted();
    assert_eq!(log.notified()[..2], [one, two]);
    let log = network.wait(Duration::from_secs(5));
    let began = Event::PeriodBegan {
        supi: supi(),
        included: 1000,
    };
    assert_eq!(log.reported, [began]);
    let log = network.release(one, 0).1;
    let cost = charged((one, pdu(1)), 1000, (1000, 0, 0, 0));
    assert_eq!(log.reported, [cost]);
}

/// Its SMF gave up while nobody could reach the CHF, so what it used is not known. It keeps nothing back.
#[test]
fn a_replaced_session_that_its_smf_forgot_ends() {
    let mut network = Network::new(TERMS, 5000);
    let (old, _) = network.open(1);
    network.uses(old, 100);
    let request = network.asks(1);
    let (created, log) = network.create(request);
    let new = created.unwrap().reference;
    let [(_, nchf::Message::Notify(notify))] = &log.sent[..] else {
        panic!("{:?}", log.sent);
    };
    let answer = nchf::Message::NotifyResponse(notify.respond(Err(Error::NotFound)));
    let log = network.send(SMF, Message::Nchf(answer));
    let bill = charged((old, pdu(1)), 100, (100, 0, 0, 0));
    assert_eq!(log.reported, [bill]);
    assert_eq!(log.notified(), [new]);
    assert_eq!(network.uses(new, 0).0, last(ALL - 100));
}
