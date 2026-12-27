//! Our SCTP against that of the Linux kernel, over real packets and in real time. Run by
//! scripts/check-sctp.sh.
#![cfg(target_os = "linux")]
#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

#[path = "../common/mod.rs"]
mod common;
mod lab;
mod vm;

use std::time::{Duration, Instant};

use common::{AMF_PORT, GNB_PORT, Host, ip};
use lab::{ITS_V4, ITS_V6, Lab, OUR_V4, OUR_V6, config};
use rusty_core_sctp::{CloseReason, Event};

/// The command that connects the kernel to us.
fn connect(own: &[&str], peer: &[&str], rest: &str) -> String {
    let (own, peer) = (own.join(" "), peer.join(" "));
    format!("peer connect {GNB_PORT} {own} to {AMF_PORT} {peer} send {rest}")
}

fn listen(own: &[&str]) -> String {
    format!("peer listen {AMF_PORT} {} &", own.join(" "))
}

/// The kernel connects, sends messages, gets them back, and closes.
fn the_kernel_connects(name: &str, ours: &[&str], its: &[&str]) {
    let mut lab = Lab::new(name, ours, AMF_PORT, true);
    lab.echoes = true;
    for (loss, messages) in [(0, "300 3000"), (10, "300 3000"), (3, "12 120000")] {
        lab.loss = loss;
        lab.vm
            .run(&connect(its, ours, &format!("{messages} close")));
        lab.wait_for_line("all ");
        lab.wait_for_line("association finished");
        lab.wait_until("closed", |lab| !lab.reasons().is_empty());
        assert_eq!(lab.reasons(), [CloseReason::Finished]);
        lab.host.events.clear();
        lab.seen = 0;
    }
    lab.loss = 0;
    lab.vm.run(&connect(its, ours, "10 100 abort"));
    lab.wait_for_line("done");
    lab.wait_until("aborted", |lab| !lab.reasons().is_empty());
    // The user of the kernel did it (RFC 9260 §3.3.10.12).
    let reason = CloseReason::AbortedByPeer { cause: Some(12) };
    assert_eq!(lab.reasons(), [reason]);
}

/// We connect to the kernel, send messages, get them back, and close.
fn we_connect(name: &str, ours: &[&str], its: &[&str]) {
    let mut lab = Lab::new(name, ours, GNB_PORT, true);
    lab.vm.run(&listen(its));
    lab.wait_for_line("listening");
    for (loss, count, longest) in [(0, 300, 3000), (10, 300, 3000), (3, 12, 120_000)] {
        lab.loss = loss;
        let id = lab.connect(&its[..1]);
        lab.exchange(id, count, longest, |_| {});
        lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
        lab.wait_for_line("association finished");
        lab.wait_until("closed", |lab| !lab.reasons().is_empty());
        assert_eq!(lab.reasons(), [CloseReason::Finished]);
        lab.host.events.clear();
        lab.seen = 0;
    }
    lab.loss = 0;
    let id = lab.connect(&its[..1]);
    lab.call(|endpoint, ctx| endpoint.abort(id, ctx));
    lab.wait_for_line("association lost");
}

fn restarts(lab: &Lab) -> usize {
    let events = lab.host.events.iter();
    events
        .filter(|event| matches!(event, Event::Restarted { .. }))
        .count()
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_kernel_connects_over_ipv4() {
    the_kernel_connects("its-4", &OUR_V4[..1], &ITS_V4[..1]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_kernel_connects_over_ipv6() {
    the_kernel_connects("its-6", &OUR_V6[..1], &ITS_V6[..1]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn we_connect_over_ipv4() {
    we_connect("our-4", &OUR_V4[..1], &ITS_V4[..1]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn we_connect_over_ipv6() {
    we_connect("our-6", &OUR_V6[..1], &ITS_V6[..1]);
}

/// Loses an address while messages are on their way, which must all arrive.
/// `command` is what the machine does about it.
fn an_address_fails(name: &str, ours: &[&str], its: &[&str], fails: &str, command: &str) {
    let mut lab = Lab::new(name, ours, GNB_PORT, true);
    lab.vm.run(&listen(its));
    lab.wait_for_line("listening");
    let id = lab.connect(&its[..1]);
    lab.exchange(id, 400, 3000, |lab| {
        lab.down.push(ip(fails));
        lab.vm.run(command);
    });
    lab.exchange(id, 100, 3000, |_| {});
    assert_eq!(lab.reasons(), []);
    lab.down.clear();
    lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
    lab.wait_for_line("association finished");
}

#[test]
#[ignore = "needs a virtual machine"]
fn an_address_of_the_kernel_fails() {
    // The kernel sends from the address of whatever link leads to us.
    let command = "ip link set eth0 down; ip route add 192.0.2.0/24 dev eth1";
    an_address_fails("fail-its", &OUR_V4[..1], &ITS_V4, ITS_V4[0], command);
}

#[test]
#[ignore = "needs a virtual machine"]
fn an_address_of_ours_fails() {
    an_address_fails("fail-our", &OUR_V4, &ITS_V4[..1], OUR_V4[0], "");
}

#[test]
#[ignore = "needs a virtual machine"]
fn one_of_two_networks_fails() {
    an_address_fails("fail-net", &OUR_V6, &ITS_V6, ITS_V6[0], "");
}

#[test]
#[ignore = "needs a virtual machine"]
fn a_network_fails_after_the_kernel_connected() {
    let mut lab = Lab::new("fail-accepted", &OUR_V4, AMF_PORT, true);
    lab.echoes = true;
    lab.vm.run(&connect(&ITS_V4, &OUR_V4, "3000 3000 close"));
    lab.wait_until("some messages", |lab| lab.host.messages().len() > 500);
    lab.down.push(ip(OUR_V4[0]));
    lab.wait_for_line("all ");
    lab.wait_for_line("association finished");
    lab.wait_until("closed", |lab| !lab.reasons().is_empty());
    assert_eq!(lab.reasons(), [CloseReason::Finished]);
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_kernel_restarts() {
    let mut lab = Lab::new("restart-its", &OUR_V4, AMF_PORT, true);
    lab.echoes = true;
    lab.vm
        .run(&format!("{} &", connect(&ITS_V4, &OUR_V4, "20 100 stay")));
    lab.wait_for_line("all ");
    // Its goodbye gets lost. The links stay down until that has happened and the next program
    // connects, because until then the kernel would answer a heartbeat of ours with an ABORT.
    lab.down = OUR_V4.map(ip).into();
    lab.vm.run("killall peer; wait");
    lab.wait_until("its goodbye", |lab| lab.has_lost("ABORT"));
    lab.vm.run(&connect(&ITS_V4, &OUR_V4, "20 100 close"));
    lab.wait_until("the next program", |lab| lab.has_lost("INIT"));
    lab.down.clear();
    assert_eq!((restarts(&lab), lab.reasons()), (0, vec![]));
    lab.wait_for_line("all ");
    lab.wait_for_line("association finished");
    lab.wait_until("closed", |lab| !lab.reasons().is_empty());
    assert_eq!(
        (restarts(&lab), lab.reasons()),
        (1, vec![CloseReason::Finished])
    );
}

#[test]
#[ignore = "needs a virtual machine"]
fn we_restart() {
    let mut lab = Lab::new("restart-our", &OUR_V6, GNB_PORT, true);
    lab.vm.run(&listen(&ITS_V6));
    lab.wait_for_line("listening");
    let id = lab.connect(&ITS_V6);
    lab.exchange(id, 20, 100, |_| {});
    lab.host = Host::new(&OUR_V6, GNB_PORT, config(), 2);
    lab.seen = 0;
    let id = lab.connect(&ITS_V6);
    lab.wait_for_line("association restarted");
    lab.exchange(id, 20, 100, |_| {});
    lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
    lab.wait_for_line("association finished");
}

/// The kernel gives up on us, or notices that we are back, by the heartbeats of both.
#[test]
#[ignore = "needs a virtual machine"]
fn a_quiet_association_stays_up() {
    let mut lab = Lab::new("quiet", &OUR_V4, AMF_PORT, true);
    lab.echoes = true;
    lab.vm
        .run(&format!("{} &", connect(&ITS_V4, &OUR_V4, "20 100 stay")));
    lab.wait_for_line("all ");
    let end = Instant::now() + Duration::from_secs(15);
    lab.wait_until("some time", |_| Instant::now() > end);
    assert_eq!(lab.reasons(), []);
    assert_eq!(lab.host.path_changes(), []);
    assert_eq!(lab.lines, [""; 0]);
}
