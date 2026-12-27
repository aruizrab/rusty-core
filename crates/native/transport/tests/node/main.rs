//! Which SCTP the core uses on a machine, and whether peers can use it. Each test starts a
//! virtual machine in which the example `echo` runs, and plays the radios with our own
//! SCTP. Run by scripts/check-sctp.sh.
#![cfg(target_os = "linux")]
#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

#[path = "../../../../pure/sctp/tests/common/mod.rs"]
mod common;
#[path = "../../../../pure/sctp/tests/kernel/lab.rs"]
mod lab;
#[path = "../../../../pure/sctp/tests/kernel/vm.rs"]
mod vm;

use std::net::IpAddr;

use common::{AMF_PORT, GNB_PORT, Host, chunks, init, ip, message, millis, names};
use lab::{ITS_V4, ITS_V6, Lab, OUR_V4, OUR_V6, config};
use rusty_core_sctp::packet::{Builder, Chunk, Parameter, ParameterKind};
use rusty_core_sctp::{CloseReason, Config, Datagram};
use vm::{IpPacket, Output, SCTP};

const OURS: &str = "using our own SCTP in user space, because ";
const KERNEL: &str = "using the SCTP of the kernel, because ";

/// The kernel names this cause when its user ends an association (RFC 9260 §3.3.10.12), and
/// so do we.
const BY_USER: Option<u16> = Some(12);

/// The command that starts the core.
fn echo(choice: &str, own: &[&str]) -> String {
    format!("/run/echo {choice} 38412 {}", own.join(" "))
}

fn start(name: &str, ours: &[&str], has_module: bool) -> Lab {
    let mut lab = Lab::new(name, ours, GNB_PORT, has_module);
    // Only a real file system can keep the capabilities of a file.
    lab.vm
        .run("mkdir /run; mount -t tmpfs tmpfs /run; cp /bin/echo-n2 /run/echo");
    lab
}

/// Ends the core without a warning, and waits until it is gone. Its port is taken until then.
fn kill(lab: &mut Lab) {
    let wait = "while pidof echo >/dev/null; do usleep 10000; done";
    lab.vm.run(&format!("killall -9 echo; {wait}"));
}

/// Waits until our side says that its only association is over, and why.
fn wait_for_end(lab: &mut Lab, reason: CloseReason) {
    lab.wait_until("closed", |lab| !lab.reasons().is_empty());
    assert_eq!(lab.reasons(), [reason]);
    lab.host.events.clear();
    lab.seen = 0;
}

/// Everything that peers do to an association, whichever SCTP the core uses.
fn peers_come_and_go(name: &str, ours: &[&str], its: &[&str], has_module: bool, line: &str) {
    let mut lab = start(name, ours, has_module);
    lab.vm.run(&format!("{} &", echo("auto", its)));
    lab.wait_for_line(line);

    // One that says goodbye, also while packets get lost.
    for (loss, count, longest) in [(0, 300, 3000), (10, 100, 3000), (0, 12, 120_000)] {
        lab.loss = loss;
        let id = lab.connect(&its[..1]);
        lab.wait_for_line("Opened");
        lab.exchange(id, count, longest, |_| {});
        lab.hides_aborts = true;
        lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
        wait_for_end(&mut lab, CloseReason::Finished);
        let line = lab.wait_for_line("Closed");
        assert!(line.contains("Finished"), "{line}");
        lab.hides_aborts = false;
    }
    lab.loss = 0;

    // One that breaks off. If the core sends a heartbeat over the other link at this moment, the
    // answer is also an ABORT, but without a cause, and can overtake the first one. So there is
    // only one link here.
    let id = lab.connect(&its[..1]);
    lab.exchange(id, 10, 100, |_| {});
    lab.down.extend([ip(ours[1]), ip(its[1])]);
    lab.call(|endpoint, ctx| endpoint.abort(id, ctx));
    let line = lab.wait_for_line("Closed");
    assert!(line.contains("AbortedByPeer { cause: Some(12) }"), "{line}");
    lab.down.clear();

    // One that forgets everything and comes back, and then loses an address.
    let id = lab.connect(&its[..1]);
    lab.exchange(id, 10, 100, |_| {});
    // Until it is back, it would answer a heartbeat over the other link in the same way.
    lab.host = Host::new(ours, GNB_PORT, config(), 2);
    lab.seen = 0;
    lab.deaf_to.push(ip(its[1]));
    let id = lab.connect(&its[..1]);
    lab.deaf_to.clear();
    lab.wait_for_line("Restarted");
    lab.exchange(id, 10, 100, |_| {});
    lab.down.push(ip(ours[0]));
    let line = lab.wait_for_line("PathChanged");
    assert!(
        line.contains(ours[0]) && line.contains("reachable: false"),
        "{line}"
    );
    lab.exchange(id, 10, 100, |_| {});
    lab.down.clear();
    let line = lab.wait_for_line("PathChanged");
    assert!(line.contains("reachable: true"), "{line}");

    // And then disappears.
    lab.down.extend(ours.iter().map(|address| ip(address)));
    let line = lab.wait_for_line("Closed");
    assert!(line.contains("Unreachable"), "{line}");
}

/// Lets nothing pass over the second link. If a heartbeat goes over it while the core breaks off, the
/// answer is also an ABORT, but without a cause, and can overtake the one with the cause.
fn only_one_link(lab: &mut Lab) {
    lab.down.extend([ip(OUR_V4[1]), ip(ITS_V4[1])]);
}

/// Everything that the core does to associations. `echo` obeys some messages.
fn the_core_ends_associations(name: &str, has_module: bool, line: &str) {
    let mut lab = start(name, &OUR_V4, has_module);
    lab.vm.run(&format!("{} &", echo("auto", &ITS_V4)));
    lab.wait_for_line(line);
    let aborted = CloseReason::AbortedByPeer { cause: BY_USER };

    for (command, reason) in [("shut down", CloseReason::Finished), ("abort", aborted)] {
        let id = lab.connect(&ITS_V4[..1]);
        lab.exchange(id, 10, 100, |_| {});
        only_one_link(&mut lab);
        lab.waiting.push_back((id, message(0, command.as_bytes())));
        wait_for_end(&mut lab, reason);
        lab.down.clear();
    }

    // A message that is longer than allowed. The peer has to have a higher limit to send it.
    let usual = config();
    let generous = Config {
        max_message: 2 * usual.max_message,
        receive_window: 2 * usual.receive_window,
        ..usual
    };
    lab.host = Host::new(&OUR_V4, GNB_PORT + 1, generous, 2);
    let id = lab.connect(&ITS_V4[..1]);
    let too_long = vec![0; config().max_message + 1];
    lab.waiting.push_back((id, message(0, &too_long)));
    lab.wait_until("closed", |lab| !lab.reasons().is_empty());
    assert!(
        matches!(lab.reasons()[..], [CloseReason::AbortedByPeer { .. }]),
        "{:?}",
        lab.reasons()
    );
    lab.wait_for_line("Closed { association: AssociationId(");
    lab.host.events.clear();

    // `echo` allows two at a time, and the third is refused.
    for port in [GNB_PORT + 2, GNB_PORT + 3] {
        lab.host = Host::new(&OUR_V4, port, config(), 3);
        lab.seen = 0;
        lab.connect(&ITS_V4[..1]);
    }
    let second = std::mem::replace(&mut lab.host, Host::new(&OUR_V4, GNB_PORT + 4, config(), 4));
    lab.seen = 0;
    let peers = [ip(ITS_V4[0])];
    lab.call(|endpoint, ctx| endpoint.connect(&peers, AMF_PORT, ctx))
        .unwrap();
    lab.wait_until("refused", |lab| !lab.reasons().is_empty());
    assert!(
        matches!(lab.reasons()[..], [CloseReason::AbortedByPeer { .. }]),
        "{:?}",
        lab.reasons()
    );

    // The core ends, and tells everybody.
    lab.host = second;
    lab.seen = lab.host.events.len();
    let id = lab.host.opened().unwrap();
    only_one_link(&mut lab);
    lab.waiting.push_back((id, message(0, b"end")));
    wait_for_end(&mut lab, aborted);
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_core_ends_associations_of_ours() {
    the_core_ends_associations("ends-ours", false, OURS);
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_core_ends_associations_of_the_kernel() {
    the_core_ends_associations("ends-kernel", true, KERNEL);
}

#[test]
#[ignore = "needs a virtual machine"]
fn without_the_module_it_uses_ours() {
    let line = format!("{OURS}the kernel has no SCTP loaded, and raw sockets are allowed");
    peers_come_and_go("ours-4", &OUR_V4, &ITS_V4, false, &line);
}

#[test]
#[ignore = "needs a virtual machine"]
fn without_the_module_it_uses_ours_over_ipv6() {
    peers_come_and_go("ours-6", &OUR_V6, &ITS_V6, false, OURS);
}

#[test]
#[ignore = "needs a virtual machine"]
fn with_the_module_it_uses_the_kernel() {
    let line = format!("{KERNEL}its module is loaded");
    peers_come_and_go("kernel-4", &OUR_V4, &ITS_V4, true, &line);
}

#[test]
#[ignore = "needs a virtual machine"]
fn with_the_module_it_uses_the_kernel_over_ipv6() {
    peers_come_and_go("kernel-6", &OUR_V6, &ITS_V6, true, KERNEL);
}

#[test]
#[ignore = "needs a virtual machine"]
fn it_moves_when_the_module_appears() {
    let mut lab = start("moves", &OUR_V4, false);
    lab.vm.run(&format!("{} &", echo("auto", &ITS_V4)));
    lab.wait_for_line(OURS);
    let id = lab.connect(&ITS_V4[..1]);
    lab.exchange(id, 20, 1000, |_| {});

    lab.vm.run("/modules/load");
    lab.wait_for_line("Closed");
    lab.wait_for_line(&format!("{KERNEL}its module was loaded"));
    // The radio hears of it, and can come back. If it sends something before the core has
    // noticed the module, it hears it from the kernel, which gives no cause.
    lab.wait_until("closed", |lab| !lab.reasons().is_empty());
    assert!(
        matches!(lab.reasons()[..], [CloseReason::AbortedByPeer { .. }]),
        "{:?}",
        lab.reasons()
    );
    lab.host.events.clear();
    lab.seen = 0;
    let id = lab.connect(&ITS_V4[..1]);
    lab.exchange(id, 20, 1000, |_| {});
    lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
    wait_for_end(&mut lab, CloseReason::Finished);
}

#[test]
#[ignore = "needs a virtual machine"]
fn a_normal_user_needs_the_capability_or_the_module() {
    let mut lab = start("user", &OUR_V4, false);
    let run = |lab: &mut Lab, how: &str, rest: &str| {
        let command = echo("auto", &ITS_V4);
        lab.vm.run(&format!("user {how} {command} {rest}"));
    };
    let exchange = |lab: &mut Lab| {
        let id = lab.connect(&ITS_V4[..1]);
        lab.exchange(id, 20, 1000, |_| {});
        lab.call(|endpoint, ctx| endpoint.shut_down(id, ctx));
        wait_for_end(lab, CloseReason::Finished);
        kill(lab);
    };

    // The file does not have the capability.
    run(&mut lab, "with", "");
    let line = lab.wait_for_line("SCTP does not work");
    assert!(line.contains("allow the capability NET_RAW"), "{line}");
    assert!(line.contains("modprobe sctp"), "{line}");

    // It has it, but it is not allowed. The program has to start anyway.
    lab.vm.run("user mark /run/echo");
    run(&mut lab, "without", "");
    lab.wait_for_line("SCTP does not work");

    // It has it, and it is allowed.
    run(&mut lab, "with", "&");
    lab.wait_for_line(OURS);
    exchange(&mut lab);

    // It is not allowed, but the kernel loads its module when asked for SCTP.
    lab.vm
        .run("mkdir /sbin; ln -s /modules/load /sbin/modprobe");
    run(&mut lab, "without", "&");
    lab.wait_for_line(&format!("{KERNEL}our own cannot open a raw socket"));
    exchange(&mut lab);

    // The module is loaded.
    run(&mut lab, "without", "&");
    lab.wait_for_line(&format!("{KERNEL}its module is loaded"));
    exchange(&mut lab);
}

/// The kernel still says goodbye to the radios of the old core, and one of them is out of reach.
#[test]
#[ignore = "needs a virtual machine"]
fn a_core_can_start_right_after_another() {
    let mut lab = start("again", &OUR_V4, true);
    lab.vm.run(&format!("{} &", echo("auto", &ITS_V4)));
    lab.wait_for_line(KERNEL);
    let id = lab.connect(&ITS_V4[..1]);
    lab.exchange(id, 10, 100, |_| {});
    lab.down.extend(OUR_V4.map(ip));
    kill(&mut lab);
    lab.vm.run(&format!("{} &", echo("auto", &ITS_V4)));
    lab.wait_for_line(KERNEL);

    // From the same port, a radio first gets the rest of that goodbye, and has to try twice.
    lab.down.clear();
    lab.host = Host::new(&OUR_V4, GNB_PORT + 1, config(), 2);
    lab.seen = 0;
    let id = lab.connect(&ITS_V4[..1]);
    lab.exchange(id, 10, 100, |_| {});
}

#[test]
#[ignore = "needs a virtual machine"]
fn the_choice_can_be_forced() {
    let mut lab = start("forced", &OUR_V4, false);
    lab.vm.run(&echo("kernel", &ITS_V4));
    let line = lab.wait_for_line("SCTP does not work");
    assert!(!line.contains("NET_RAW"), "{line}");

    lab.vm.run(&format!("{} &", echo("user-space", &ITS_V4)));
    lab.wait_for_line(&format!("{OURS}the settings ask for it"));
    lab.vm.run("/modules/load");
    lab.wait_for_line("the SCTP module of the kernel was loaded and ends");

    lab.vm.run(&format!("{} &", echo("kernel", &ITS_V4)));
    lab.wait_for_line(&format!("{KERNEL}the settings ask for it"));
    lab.vm.run(&echo("auto", &ITS_V4));
    let line = lab.wait_for_line("SCTP does not work");
    assert!(line.contains("choose another port"), "{line}");

    // Less room than a message needs.
    kill(&mut lab);
    lab.vm.run("echo 16384 >/proc/sys/net/core/wmem_max");
    lab.vm.run(&format!("{} &", echo("auto", &ITS_V4)));
    lab.wait_for_line(KERNEL);
    let id = lab.connect(&ITS_V4[..1]);
    lab.waiting.push_back((id, message(0, &vec![0; 100_000])));
    lab.wait_for_line("the message is too long");
}

/// Sends one chunk to the core from an address that is not ours, and returns the answer.
fn ask(lab: &mut Lab, from: IpAddr, tag: u32, chunk: &Chunk<'_>) -> [Datagram; 1] {
    lab.vm.send(&IpPacket {
        protocol: SCTP,
        from,
        to: ip(ITS_V4[0]),
        octets: Builder::new(GNB_PORT, AMF_PORT, tag).with(chunk).finish(),
    });
    loop {
        if let Output::Packet(packet) = lab.vm.output.recv_timeout(millis(20_000)).unwrap()
            && packet.to == from
        {
            return [Datagram {
                source: None,
                destination: from,
                octets: packet.octets,
            }];
        }
    }
}

/// A peer can name other addresses, and where the machine has `addip_enable`, it can also ask to
/// use one of them first (RFC 5061 §4.2.4). That must not get it past a list of allowed peers.
#[test]
#[ignore = "needs a virtual machine"]
fn a_peer_cannot_pretend_to_have_an_address() {
    let mut lab = start("pretends", &OUR_V4, true);
    lab.vm.run("echo 1 >/proc/sys/net/sctp/addip_enable");
    lab.vm.run(&format!("{} &", echo("kernel", &ITS_V4)));
    lab.wait_for_line(KERNEL);

    let (own, other) = (ip("192.0.2.9"), ip("192.0.2.7"));
    let mut parameters = Vec::new();
    Parameter::write_address(&mut parameters, other);
    // Set Primary Address: its type, its length, a number for the answer, and the address.
    parameters.extend([0xC0, 0x04, 0, 16, 0, 0, 0, 1]);
    Parameter::write_address(&mut parameters, other);
    let answer = ask(&mut lab, own, 0, &Chunk::Init(init(&parameters)));
    let Some(Chunk::InitAck(init_ack)) = chunks(&answer).next() else {
        panic!("{:?}", names(&answer));
    };
    let cookie = Parameter::list(init_ack.parameters).find_map(|it| match it.kind {
        ParameterKind::Cookie(cookie) => Some(cookie),
        _ => None,
    });
    let cookie = Chunk::CookieEcho(cookie.unwrap());
    let answer = ask(&mut lab, own, init_ack.tag, &cookie);
    assert_eq!(names(&answer), ["COOKIE ACK"]);
    lab.down = vec![own, other];

    // The next one is the first that the core hears of.
    lab.connect(&ITS_V4[..1]);
    let line = lab.wait_for_line("Opened");
    assert!(line.contains(OUR_V4[0]), "{line}");
}
