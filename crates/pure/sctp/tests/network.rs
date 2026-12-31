//! Two endpoints over a simulated network that loses, repeats and reorders packets.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{
    AMF_PORT, DELAY, GNB_PORT, Host, Net, by_stream, ip, message, millis, random_messages,
};
use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_node::Time;
use rusty_core_sctp::{AssociationId, CloseReason, Config, ConnectError, Event, SendError};

#[test]
fn both_sides_open_exchange_messages_and_close() {
    let mut net = Net::simple(1);
    let start = net.now;
    let (gnb, amf) = net.open();
    assert_eq!(net.now, start.after(4 * DELAY));
    assert_eq!(
        net.amf.events,
        [Event::Opened {
            association: amf,
            peer: ip("192.0.2.1"),
            peer_port: common::GNB_PORT,
            streams: 16,
        }]
    );

    let (request, response) = (message(0, b"request"), message(0, b"response"));
    net.on_gnb(|endpoint, ctx| endpoint.send(gnb, request.clone(), ctx))
        .unwrap();
    net.run(DELAY);
    assert_eq!(net.amf.messages(), [request]);
    net.on_amf(|endpoint, ctx| endpoint.send(amf, response.clone(), ctx))
        .unwrap();
    net.run(DELAY);
    assert_eq!(net.gnb.messages(), [response]);

    net.on_gnb(|endpoint, ctx| endpoint.shut_down(gnb, ctx));
    net.run(4 * DELAY);
    assert_eq!(net.gnb.closed(), Some(CloseReason::Finished));
    assert_eq!(net.amf.closed(), Some(CloseReason::Finished));
    assert_eq!(net.gnb.endpoint.next_timeout(), None);
    assert_eq!(net.amf.endpoint.next_timeout(), None);
}

/// Sends messages both ways as fast as the endpoints take them, closes, and checks that
/// everything arrived once and in order.
fn exchange(net: &mut Net, count: usize, longest: u64) {
    let (gnb, amf) = net.open();
    let mut rng = ChaCha8Rng::seed_from_u64(7);
    let to_amf = random_messages(&mut rng, count, longest);
    let to_gnb = random_messages(&mut rng, count, longest);
    let (mut up, mut down) = (to_amf.iter().peekable(), to_gnb.iter().peekable());
    let end = net.now.after(Duration::from_hours(1));
    while up.peek().is_some() || down.peek().is_some() {
        while let Some(&next) = up.peek() {
            match net.on_gnb(|endpoint, ctx| endpoint.send(gnb, next.clone(), ctx)) {
                Ok(()) => up.next(),
                Err(SendError::Full) => break,
                Err(error) => panic!("{error}"),
            };
        }
        while let Some(&next) = down.peek() {
            match net.on_amf(|endpoint, ctx| endpoint.send(amf, next.clone(), ctx)) {
                Ok(()) => down.next(),
                Err(SendError::Full) => break,
                Err(error) => panic!("{error}"),
            };
        }
        assert!(net.step(end));
    }
    // Everything that was accepted still arrives.
    net.on_gnb(|endpoint, ctx| endpoint.shut_down(gnb, ctx));
    net.run_until(|net| net.gnb.closed().is_some() && net.amf.closed().is_some());

    assert_eq!(by_stream(&net.amf.messages()), by_stream(&to_amf));
    // The peer may still send until it gets SHUTDOWN, so this direction is complete too.
    assert_eq!(by_stream(&net.gnb.messages()), by_stream(&to_gnb));
    assert_eq!(net.gnb.closed(), Some(CloseReason::Finished));
}

#[test]
fn everything_arrives_in_order_whatever_the_network_does() {
    let config = Config {
        send_buffer: 60_000,
        max_message: 20_000,
        ..Config::default()
    };
    for seed in 0..30 {
        let mut net = Net::new(&["192.0.2.1"], &["192.0.2.2"], &config, seed);
        net.loss = seed % 4 * 7;
        net.duplicates = seed % 3 * 5;
        net.jitter = millis(seed % 5 * 10);
        exchange(&mut net, 200, 20_000);
    }
}

#[test]
fn the_longest_message_does_not_wait_for_room() {
    let config = Config::default();
    let mut net = Net::simple(1);
    let (gnb, _) = net.open();
    let start = net.now;
    let longest = message(0, &vec![1; config.max_message]);
    net.on_gnb(|endpoint, ctx| endpoint.send(gnb, longest, ctx))
        .unwrap();
    net.run_until(|net| net.amf.messages().len() == 1);
    // The window doubles with each round trip of 20 ms.
    assert!(net.now.since(start) < millis(200));
}

#[test]
fn a_saved_endpoint_goes_on_where_it_stopped() {
    let run = |restores| {
        let mut net = Net::simple(5);
        (net.loss, net.duplicates, net.jitter) = (10, 5, millis(20));
        net.restores = restores;
        exchange(&mut net, 20, 5_000);
        let log: Vec<_> = net
            .log
            .into_iter()
            .map(|(at, it)| (at, it.octets))
            .collect();
        (net.gnb.events, net.amf.events, log)
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn it_works_over_ipv6() {
    let mut net = Net::new(&["2001:db8::1"], &["2001:db8::2"], &Config::default(), 1);
    net.loss = 10;
    exchange(&mut net, 50, 5_000);
}

#[test]
fn it_works_with_both_families_at_once() {
    let gnb = ["192.0.2.1", "2001:db8::1"];
    let mut net = Net::new(&gnb, &["192.0.2.2", "2001:db8::2"], &Config::default(), 1);
    net.loss = 10;
    exchange(&mut net, 50, 5_000);
}

#[test]
fn a_single_loss_is_repaired_without_waiting_for_a_timeout() {
    let mut net = Net::simple(1);
    let (gnb, _) = net.open();
    net.run(millis(100));
    let start = net.now;
    for i in 0..8 {
        net.loss = if i == 1 { 100 } else { 0 };
        let message = message(i % 2, &[u8::try_from(i).unwrap(); 1200]);
        net.on_gnb(|endpoint, ctx| endpoint.send(gnb, message, ctx))
            .unwrap();
        net.run(DELAY);
    }
    net.run_until(|net| net.amf.messages().len() == 8);
    assert!(
        net.now.since(start) < millis(200),
        "{:?}",
        net.now.since(start)
    );
}

/// Cuts some addresses off in the middle of an exchange. Everything still has to arrive.
fn fail_over(gnb: &[&str], amf: &[&str], down: &str) -> Net {
    let mut net = Net::new(gnb, amf, &Config::default(), 1);
    let (gnb, amf) = net.open();
    net.run(millis(500)); // Time to test the other paths.
    let mut expected = Vec::new();
    for i in 0..100_u8 {
        if i == 50 {
            net.down = vec![ip(down)];
        }
        let message = message(u16::from(i % 4), &[i; 100]);
        expected.push(message.clone());
        net.on_gnb(|endpoint, ctx| endpoint.send(gnb, message.clone(), ctx))
            .unwrap();
        net.on_amf(|endpoint, ctx| endpoint.send(amf, message, ctx))
            .unwrap();
        net.run(millis(100));
    }
    net.run(Duration::from_mins(3));
    for host in [&net.gnb, &net.amf] {
        assert_eq!(by_stream(&host.messages()), by_stream(&expected));
        assert_eq!(host.closed(), None);
    }
    net
}

/// The peer takes longer to acknowledge than we wait. So a chunk is repeated on the path
/// that works and then on the one that failed, before its acknowledgement comes.
#[test]
fn a_late_acknowledgement_does_not_hide_that_a_path_failed() {
    let config = Config {
        initial_timeout: millis(100),
        min_timeout: millis(100),
        max_timeout: Duration::from_secs(6),
        heartbeat_interval: Duration::from_secs(1), // Each one brings the timeout down again.
        ..Config::default()
    };
    let gnb = ["192.0.2.1", "198.51.100.1"];
    let amf = ["192.0.2.2", "198.51.100.2"];
    let mut net = Net::new(&gnb, &amf, &config, 1);
    let (id, _) = net.open();
    net.run(millis(500));
    net.down = vec![ip("192.0.2.2")];
    for i in 0..100 {
        net.on_gnb(|endpoint, ctx| endpoint.send(id, message(0, &[i]), ctx))
            .unwrap();
        net.run(millis(700));
    }
    assert_eq!(net.gnb.path_changes(), [(ip("192.0.2.2"), false)]);
    assert_eq!(net.amf.messages().len(), 100);
}

#[test]
fn an_association_survives_when_an_address_of_the_peer_fails() {
    let mut net = fail_over(&["192.0.2.1"], &["192.0.2.2", "198.51.100.2"], "192.0.2.2");
    assert_eq!(net.gnb.path_changes(), [(ip("192.0.2.2"), false)]);
    assert_eq!(net.amf.path_changes(), []);

    // It is noticed when the path works again, and new data goes there.
    net.down.clear();
    net.run(Duration::from_mins(3));
    assert_eq!(net.gnb.path_changes()[1..], [(ip("192.0.2.2"), true)]);
    let (now, gnb) = (net.now, net.gnb.opened().unwrap());
    net.on_gnb(|endpoint, ctx| endpoint.send(gnb, message(0, b"back"), ctx))
        .unwrap();
    let (.., to, _) = net.chunks_since(now)[0];
    assert_eq!(to, ip("192.0.2.2"));
}

#[test]
fn an_association_survives_when_one_of_our_own_addresses_fails() {
    fail_over(&["192.0.2.1", "198.51.100.1"], &["192.0.2.2"], "192.0.2.1");
}

/// What the peer sends shows which of our addresses works. If something from the other one gets no
/// answer after that, there is no reason to change back.
#[test]
fn we_stay_at_the_address_that_works() {
    let often = Config {
        heartbeat_interval: millis(500),
        ..Config::default()
    };
    let config = Config {
        heartbeat_interval: Duration::from_secs(5),
        max_timeout: Duration::from_secs(5),
        max_failures: 5,
        ..Config::default()
    };
    // Before, during and after the wait for the answer to a heartbeat, and with nothing working for
    // a while.
    let waits = (0..10_000).step_by(250);
    let cases = waits.flat_map(|wait| (0..5000).step_by(500).map(move |outage| (wait, outage)));
    for (wait, outage) in cases {
        for closes in [false, true] {
            let amf = ["192.0.2.2", "198.51.100.2"];
            let mut net = Net::new(&["192.0.2.1"], &amf, &config, 1);
            net.gnb = Host::new(&["192.0.2.1"], GNB_PORT, often.clone(), 3);
            let (_, id) = net.open();
            net.run(Duration::from_secs(20));
            net.down = vec![ip("192.0.2.2")];
            net.run(millis(wait));
            net.down = amf.map(ip).into();
            if closes {
                net.on_amf(|amf, ctx| amf.shut_down(id, ctx));
            } else {
                net.on_amf(|amf, ctx| amf.send(id, message(0, b"hello"), ctx))
                    .unwrap();
            }
            net.run(millis(outage));
            net.down = vec![ip("192.0.2.2")];
            net.run_until(|net| net.amf.closed().is_some() || !net.gnb.messages().is_empty());
            let finished = closes.then_some(CloseReason::Finished);
            assert_eq!(net.amf.closed(), finished, "{wait} ms, {outage} ms");
        }
    }
}

#[test]
fn an_association_survives_when_one_of_two_networks_fails() {
    let gnb = ["192.0.2.1", "198.51.100.1"];
    let amf = ["192.0.2.2", "198.51.100.2"];
    for down in gnb.iter().chain(&amf) {
        fail_over(&gnb, &amf, down);
    }
}

#[test]
fn a_peer_that_only_knows_one_address_learns_the_others() {
    let amf = ["192.0.2.2", "198.51.100.2"];
    let mut net = Net::new(&["192.0.2.1"], &amf, &Config::default(), 1);
    let first = [ip("192.0.2.2")];
    net.on_gnb(|gnb, ctx| gnb.connect(&first, AMF_PORT, ctx))
        .unwrap();
    net.run(millis(500));
    net.down = vec![ip("192.0.2.2")];
    let gnb = net.gnb.opened().unwrap();
    net.on_gnb(|endpoint, ctx| endpoint.send(gnb, message(0, b"hello"), ctx))
        .unwrap();
    net.run_until(|net| !net.amf.messages().is_empty());
}

#[test]
fn a_connection_can_open_through_the_second_address() {
    let amf = ["192.0.2.2", "198.51.100.2"];
    let mut net = Net::new(&["192.0.2.1"], &amf, &Config::default(), 1);
    net.down = vec![ip("192.0.2.2")];
    net.open();
}

#[test]
fn a_quiet_association_stays_open_and_notices_when_the_peer_is_gone() {
    let mut net = Net::simple(1);
    net.open();
    net.run(Duration::from_hours(5));
    assert_eq!(net.gnb.events.len(), 1);
    assert_eq!(net.amf.events.len(), 1);

    net.down = vec![ip("192.0.2.2")];
    net.run_until(|net| net.gnb.closed().is_some() && net.amf.closed().is_some());
    assert_eq!(net.gnb.closed(), Some(CloseReason::Unreachable));
    assert_eq!(net.amf.closed(), Some(CloseReason::Unreachable));
}

#[test]
fn a_peer_that_never_answers_is_given_up() {
    let mut net = Net::simple(1);
    net.loss = 100;
    net.connect();
    net.run(Duration::from_mins(10));
    assert_eq!(net.gnb.closed(), Some(CloseReason::Unreachable));
    // The first and eight repetitions, RFC 9260 §16.
    assert_eq!(net.log.len(), 9);
}

#[test]
fn two_sides_that_connect_at_once_share_one_association() {
    for (seed, head_start) in (0..20).zip([0, 1, 5, 9, 10, 11, 15, 20, 25, 30].iter().cycle()) {
        let mut net = Net::simple(seed);
        net.jitter = millis(seed);
        net.connect();
        net.run(millis(*head_start));
        let gnb = [ip("192.0.2.1")];
        let result = net.on_amf(|amf, ctx| amf.connect(&gnb, common::GNB_PORT, ctx));
        if result.is_err() {
            assert_eq!(result, Err(ConnectError::Exists));
        }
        net.run(Duration::from_secs(10));
        for host in [&net.gnb, &net.amf] {
            assert_eq!(host.events.len(), 1, "seed {seed}: {:?}", host.events);
        }
        let (gnb, amf) = (net.gnb.opened().unwrap(), net.amf.opened().unwrap());
        net.on_gnb(|endpoint, ctx| endpoint.send(gnb, message(0, b"up"), ctx))
            .unwrap();
        net.on_amf(|endpoint, ctx| endpoint.send(amf, message(0, b"down"), ctx))
            .unwrap();
        net.run(Duration::from_secs(1));
        assert_eq!(net.gnb.messages(), [message(0, b"down")]);
        assert_eq!(net.amf.messages(), [message(0, b"up")]);
    }
}

/// Replaces the gNB by one that remembers nothing.
fn lose_state(net: &mut Net, addresses: &[&str]) {
    net.gnb = Host::new(addresses, common::GNB_PORT, Config::default(), 99);
}

#[test]
fn a_peer_that_lost_its_state_can_come_back() {
    let mut net = Net::simple(1);
    let (_, amf) = net.open();
    net.on_amf(|endpoint, ctx| endpoint.send(amf, message(0, b"before"), ctx))
        .unwrap();
    lose_state(&mut net, &["192.0.2.1"]);
    net.amf.events.clear();
    net.connect();
    net.run(millis(100));
    let restarted = Event::Restarted {
        association: amf,
        streams: 16,
    };
    assert_eq!(net.amf.events, [restarted]);

    net.on_amf(|endpoint, ctx| endpoint.send(amf, message(0, b"after"), ctx))
        .unwrap();
    net.run(millis(100));
    assert_eq!(net.gnb.messages(), [message(0, b"after")]);
}

#[test]
fn a_restart_cannot_add_addresses() {
    let mut net = Net::simple(1);
    net.open();
    let saved = net.amf.saved();
    lose_state(&mut net, &["192.0.2.1", "198.51.100.1"]);
    net.connect();
    net.run(millis(100));
    // 11 is "Restart of an Association with New Addresses", RFC 9260 §3.3.10.11.
    let reason = CloseReason::AbortedByPeer { cause: Some(11) };
    assert_eq!(net.gnb.closed(), Some(reason));
    assert_eq!(net.amf.saved(), saved);
}

#[test]
fn a_peer_without_state_ends_the_association_of_the_other_side() {
    let mut net = Net::simple(1);
    let (_, amf) = net.open();
    lose_state(&mut net, &["192.0.2.1"]);
    net.on_amf(|endpoint, ctx| endpoint.send(amf, message(0, b"hello?"), ctx))
        .unwrap();
    net.run(millis(100));
    let reason = CloseReason::AbortedByPeer { cause: None };
    assert_eq!(net.amf.closed(), Some(reason));
}

#[test]
fn an_abort_ends_both_sides_at_once() {
    let mut net = Net::simple(1);
    let (gnb, _) = net.open();
    net.on_gnb(|endpoint, ctx| endpoint.abort(gnb, ctx));
    assert_eq!(net.gnb.endpoint.next_timeout(), None);
    net.run(DELAY);
    // 12 is "User-Initiated Abort", RFC 9260 §3.3.10.12.
    let reason = CloseReason::AbortedByPeer { cause: Some(12) };
    assert_eq!(net.amf.closed(), Some(reason));
}

#[test]
fn both_sides_can_close_at_once_and_lose_any_packet() {
    for seed in 0..40 {
        let mut net = Net::simple(seed);
        let (gnb, amf) = net.open();
        net.loss = 30;
        net.on_gnb(|endpoint, ctx| endpoint.send(gnb, message(0, &[1; 5000]), ctx))
            .unwrap();
        net.on_gnb(|endpoint, ctx| endpoint.shut_down(gnb, ctx));
        if seed % 2 == 0 {
            net.on_amf(|endpoint, ctx| endpoint.shut_down(amf, ctx));
        }
        net.run_until(|net| net.gnb.closed().is_some() && net.amf.closed().is_some());
        assert_eq!(net.amf.messages().len(), 1);
    }
}

#[test]
fn calls_that_cannot_work_say_why() {
    let mut net = Net::simple(1);
    let peer = [ip("192.0.2.2")];
    let mut connect = |peers: &[std::net::IpAddr], port| {
        net.on_gnb(|gnb, ctx| gnb.connect(peers, port, ctx))
            .unwrap_err()
    };
    assert_eq!(connect(&[], AMF_PORT), ConnectError::Address);
    for wrong in ["0.0.0.0", "224.0.0.1", "255.255.255.255", "2001:db8::2"] {
        assert_eq!(connect(&[ip(wrong)], AMF_PORT), ConnectError::Address);
    }
    assert_eq!(connect(&peer, 0), ConnectError::Port);

    let id = net.connect();
    let again = net.on_gnb(|gnb, ctx| gnb.connect(&peer, AMF_PORT, ctx));
    assert_eq!(again, Err(ConnectError::Exists));

    let send = |net: &mut Net, id, message| {
        net.on_gnb(|gnb, ctx| gnb.send(id, message, ctx))
            .unwrap_err()
    };
    assert_eq!(send(&mut net, id, message(0, b"early")), SendError::NotOpen);
    net.run(millis(100));
    assert_eq!(send(&mut net, id, message(16, b"!")), SendError::Stream);
    assert_eq!(send(&mut net, id, message(0, b"")), SendError::Empty);
    let long = vec![0; Config::default().max_message + 1];
    assert_eq!(send(&mut net, id, message(0, &long)), SendError::TooLong);
    let unknown = AssociationId::default();
    net.on_gnb(|gnb, ctx| gnb.abort(unknown, ctx));
    assert_eq!(send(&mut net, id, message(0, b"late")), SendError::NotOpen);
}

#[test]
fn time_can_start_anywhere() {
    let mut net = Net::simple(1);
    net.now = Time::from_nanos(u64::MAX / 2);
    exchange(&mut net, 10, 100);
}
