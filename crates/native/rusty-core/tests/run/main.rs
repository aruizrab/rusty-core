//! `rusty-core run` in a virtual machine, as a normal user, with a radio and a phone of our own
//! outside. Run by scripts/check-sctp.sh.
#![cfg(target_os = "linux")]
#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::net::Ipv4Addr;
use std::time::Instant;

use rusty_core_codec::traffic::{TunnelDatagram, checksum};
use rusty_core_codec::{gtpu, ngap};
use rusty_core_node::Time;
use rusty_core_scenario::{Configuration, KeyFile};
use rusty_core_sctp::{AssociationId, Event};
use rusty_core_setup::{AMF, AnyNode, Between, Message, UPF};
use rusty_core_sim::{Outbound, Sim};
use rusty_core_types::Teid;
use rusty_core_ue::{Command, Phone};

#[path = "../../../../pure/sctp/tests/common/mod.rs"]
mod common;
#[path = "../../../../pure/sctp/tests/kernel/lab.rs"]
mod lab;
#[path = "../../../../portable/setup/tests/radio/mod.rs"]
mod radio;
#[path = "../../../../pure/sctp/tests/kernel/vm.rs"]
mod vm;

use common::GNB_PORT;
use lab::{ITS_V4, Lab, OUR_V4};
use radio::{GNB, open_session, ping};
use vm::{ICMP, IpPacket, UDP};

const CONFIGURATION: &str = "\
format: 1
network: {plmn: 999-70, slices: [1]}
n2: {addresses: [192.0.2.2, 198.51.100.2]}
n3: {address: 192.0.2.2}
gnbs: [{id: 000001/24, addresses: [192.0.2.1]}]
metrics: {}
capture: {interfaces: [n2, n3, n4], tables: [parquet, jsonl]}
";
const K: &str = "00112233445566778899aabbccddeeff";
const OPC: &str = "63bfa50ee6523365ff14c1f45f88737d";
const PRIVATE: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SUPI: &str = "imsi-999700000000001";
/// What a recording has instead. 0 is for strangers and 1 is taken.
const OTHER: &str = "999700000000002";
const GTP_U: u16 = 2152;

/// The machine with the core, and the radio outside.
struct Run {
    lab: Lab,
    connection: AssociationId,
    radio: Sim<AnyNode, Between>,
    started: Instant,
    /// How many messages of the AMF the radio has.
    taken: usize,
    /// The answers to pings that phones sent to a real network.
    pings: Vec<IpPacket>,
}

impl Run {
    /// Starts the core in the machine, and connects a radio.
    fn new(name: &str, has_module: bool, configuration: &str) -> Self {
        Self::prepared(name, has_module, configuration, &[])
    }

    /// The same, but the machine runs these commands first.
    fn prepared(name: &str, has_module: bool, configuration: &str, commands: &[&str]) -> Self {
        let keys = format!(
            "format: 1
home_network: [{{id: 1, profile: b, private_key: {PRIVATE}}}]
subscribers: [{{supi: {SUPI}, k: {K}, opc: {OPC}}}]
"
        );
        let mut lab = Lab::new(name, &OUR_V4, GNB_PORT, has_module);
        // Linux lets nobody send pings by default. This is the group of the core.
        lab.vm
            .run("echo 1000 1000 >/proc/sys/net/ipv4/ping_group_range");
        lab.vm
            .run("ip link set lo up; mkdir /run; mount -t tmpfs tmpfs /run");
        for command in commands {
            lab.vm.run(command);
        }
        lab.vm
            .run("cp /bin/rusty-core /run; user mark /run/rusty-core");
        for (file, content) in [("core", configuration), ("keys", &keys)] {
            let content = content.replace('\n', "\\n");
            lab.vm.run(&format!("printf '{content}' >/run/{file}.yaml"));
        }
        lab.vm
            .run("cd /run; chown 1000 keys.yaml; chmod 600 keys.yaml");
        lab.vm.run(
            "user with /run/rusty-core run core.yaml keys.yaml out >log 2>&1 & tail -F log 2>&1 &",
        );
        let kind = if has_module {
            "SCTP of the kernel"
        } else {
            "our own SCTP"
        };
        lab.wait_until("the core", |lab| {
            lab.lines.iter().any(|line| line.contains(kind))
        });
        let connection = lab.connect(&ITS_V4[..1]);

        let configuration = Configuration::parse(configuration).unwrap();
        let keys = KeyFile::parse(&keys, &configuration).unwrap();
        let address = Ipv4Addr::new(192, 0, 2, 1);
        Self {
            lab,
            connection,
            radio: radio::radio(&configuration, &keys, SUPI, address),
            started: Instant::now(),
            taken: 0,
            pings: Vec::new(),
        }
    }

    /// Tells the phone to do something, each second again, until that is done. The gNB may not
    /// be ready yet, and the UPF loses answers until it knows the tunnel to the gNB.
    fn repeat(&mut self, command: &Command, is_done: impl Fn(&Phone) -> bool) {
        self.repeat_until(command, |run| is_done(radio::phone(&run.radio)));
    }

    /// Waits until the core prints this after a time and an interface.
    fn wait_for_note(&mut self, text: &str) {
        self.lab.wait_until(text, |lab| {
            let mut lines = lab.lines.iter();
            lines.any(|line| line.contains(text))
        });
    }

    fn repeat_until(&mut self, command: &Command, is_done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        let mut told = 0;
        while !is_done(self) {
            let seconds = start.elapsed().as_secs();
            assert!(
                seconds < 20,
                "{command:?} did not work: {:#?}",
                self.lab.lines
            );
            if told <= seconds {
                radio::tell(&mut self.radio, command.clone());
                told += 1;
            }
            self.step();
        }
    }

    fn send_udp(&mut self, from: &str, port: u16, octets: &[u8]) {
        let packet = IpPacket {
            protocol: UDP,
            from: common::ip(from),
            to: common::ip(ITS_V4[0]),
            octets: udp(port, octets),
        };
        self.lab.vm.send(&packet);
    }

    /// The answer goes to the port that asked (TS 29.281 §4.4.2.2), and strangers get none.
    fn checks_echoes(&mut self) {
        let echo = |message| {
            let packet = gtpu::Packet {
                teid: Teid(0),
                sequence: Some(7),
                container: None,
                message,
            };
            packet.encode().unwrap()
        };
        let request = echo(gtpu::Message::EchoRequest);
        self.send_udp("192.0.2.77", 5000, &request);
        self.send_udp(OUR_V4[0], 5001, &request);
        self.lab
            .wait_until("an answer", |lab| !lab.other.is_empty());
        self.lab.wait_until("a refusal", |lab| {
            let refusal = "packets from addresses that are not on the list of gNBs: 1, the last from 192.0.2.77";
            lab.lines.iter().any(|line| line.contains(refusal))
        });
        let [answer] = &self.lab.other[..] else {
            panic!("{} packets instead of one", self.lab.other.len());
        };
        assert_eq!(answer.to, common::ip(OUR_V4[0]));
        assert_eq!(answer.octets[2..4], 5001_u16.to_be_bytes());
        assert_eq!(answer.octets[8..], echo(gtpu::Message::EchoResponse));
        self.lab.other.clear();
    }

    /// Answers a ping that came out of the machine.
    fn answer(&mut self, mut ping: IpPacket) {
        ping.octets[0] = 0;
        ping.octets[2..4].fill(0);
        let sum = checksum(&ping.octets).to_be_bytes();
        ping.octets[2..4].copy_from_slice(&sum);
        std::mem::swap(&mut ping.from, &mut ping.to);
        self.lab.vm.send(&ping);
        self.pings.push(ping);
    }

    fn step(&mut self) {
        self.lab.step();
        let messages = self.lab.host.messages();
        for message in &messages[self.taken..] {
            assert_eq!(message.protocol, common::NGAP);
            let decoded = ngap::Message::decode(&message.payload).unwrap();
            let is_common = message.stream == 0;
            assert_eq!(is_common, !decoded.message.is_ue_associated());
            let message = Message::N2(message.payload.clone());
            self.radio.send(AMF, GNB, message, &mut ());
        }
        self.taken = messages.len();
        for packet in std::mem::take(&mut self.lab.other) {
            if packet.protocol == ICMP {
                self.answer(packet);
                continue;
            }
            assert_eq!(packet.octets[2..4], GTP_U.to_be_bytes());
            let datagram = TunnelDatagram::new(packet.octets[8..].to_vec());
            self.radio.send(UPF, GNB, Message::N3(datagram), &mut ());
        }
        let now = Time::ZERO.after(self.started.elapsed());
        self.radio.run_until(now, &mut ());
        for Outbound { message, .. } in self.radio.take_outbound() {
            match message {
                Message::N2(octets) => {
                    let message = common::message(1, &octets);
                    self.lab.waiting.push_back((self.connection, message));
                }
                Message::N3(datagram) => {
                    self.send_udp(OUR_V4[0], GTP_U, &datagram.octets);
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

/// Adds a header of UDP, without a checksum (RFC 768).
fn udp(from: u16, octets: &[u8]) -> Vec<u8> {
    let length = u16::try_from(octets.len() + 8).unwrap();
    let mut packet = Vec::new();
    for field in [from, GTP_U, length, 0] {
        packet.extend(field.to_be_bytes());
    }
    packet.extend(octets);
    packet
}

fn a_phone_outside_reaches_the_data_network(name: &str, has_module: bool) {
    let mut run = Run::new(name, has_module, CONFIGURATION);
    run.checks_echoes();
    run.repeat(&Command::Register, Phone::is_registered);
    run.repeat(&open_session(), |phone| phone.data_sessions().count() == 1);
    run.repeat(&ping(), |phone| phone.answered_pings() >= 3);

    // Prometheus sees that too, once the interval is over.
    let lab = &mut run.lab;
    lab.vm.run(
        "sleep 1.5; wget -qO- http://127.0.0.5:9464/metrics | sed -n 's/.*reginitsucc_total/shown/p'",
    );
    lab.wait_for_line("shown{node=\"amf\"} 1");

    // It ends in order, and leaves a whole recording.
    lab.vm.run("killall -TERM rusty-core");
    lab.wait_for_line("recorded in out, sha256:");
    lab.vm
        .run("ls out | tr '\\n' ' '; echo; grep repeatable out/manifest.json");
    let files = "configuration.yaml events.jsonl events.parquet host.json manifest.json \
                 metrics.txt n2.pcapng n3.pcapng n4.pcapng validation.json";
    lab.wait_for_line(files);
    lab.wait_for_line("  \"repeatable\": false,");

    // Neither that nor what it printed holds a key or the subscriber. The other identity of the
    // subscriber and the beginning of a capture show that this finds things.
    // Captures have octets, and the other files have digits.
    lab.vm
        .run("cat out/* >all; hexdump -ve '1/1 \"%02x\"' all >all.hex");
    let known = SUPI.trim_start_matches("imsi-");
    for (what, is_there) in [
        (K, 1),
        (OPC, 1),
        (PRIVATE, 1),
        (known, 1),
        (OTHER, 0),
        ("0a0d0d0a", 0),
    ] {
        lab.vm.run(&format!(
            "grep -qi {what} log all all.hex; echo searched $?"
        ));
        assert_eq!(
            lab.wait_for_line("searched"),
            format!("searched {is_there}")
        );
    }
}

#[test]
#[ignore = "needs a virtual machine"]
fn over_our_own_sctp() {
    a_phone_outside_reaches_the_data_network("run-ours", false);
}

#[test]
#[ignore = "needs a virtual machine"]
fn over_the_sctp_of_the_kernel() {
    a_phone_outside_reaches_the_data_network("run-kernel", true);
}

/// Only one of its addresses is open, and the phone tries others first.
#[test]
#[ignore = "needs a virtual machine"]
fn over_our_own_sctp_to_a_real_network() {
    let mut run = Run::new("run-network", false, &with_real_network("access: sockets"));
    only_one_address_answers(&mut run, "198.51.100.2");

    // Without that right, it says so.
    let vm = &mut run.lab.vm;
    vm.run("killall -TERM rusty-core; while pidof rusty-core; do sleep 0.1; done");
    vm.run("echo 1 0 >/proc/sys/net/ipv4/ping_group_range");
    vm.run("user with /run/rusty-core run core.yaml keys.yaml 2>&1 | grep warning");
    run.lab
        .wait_for_line("warning: phones can reach every public address. These entries of n6.allow");
    run.lab
        .wait_for_line("warning: pings of phones will not be answered");
}

/// The host outside sees the address of the phone, because nothing here changes it.
#[test]
#[ignore = "needs a virtual machine"]
fn over_our_own_sctp_through_a_tun_device() {
    let configuration = with_real_network("access: tun, device: rusty0");
    let make = "user tun rusty0; ip link set rusty0 up; ip route add 10.0.0.0/9 dev rusty0";
    let commands = [
        "chmod 666 /dev/net/tun",
        make,
        "echo 1 >/proc/sys/net/ipv4/ip_forward",
    ];
    let mut run = Run::prepared("run-tun", false, &configuration, &commands);
    only_one_address_answers(&mut run, "10.0.0.1");

    // It notices when somebody deletes the device and makes it again.
    run.lab.vm.run("ip link delete rusty0");
    run.wait_for_note("the TUN device rusty0 does not work any more");
    run.lab.vm.run(make);
    run.wait_for_note("the TUN device rusty0 works again");
    let before = radio::phone(&run.radio).answered_pings();
    run.repeat(&ping(), |phone| phone.answered_pings() > before);

    // Without the device, it does not start.
    let vm = &mut run.lab.vm;
    vm.run("killall -TERM rusty-core; while pidof rusty-core; do sleep 0.1; done");
    vm.run("ip link set rusty0 down; user with /run/rusty-core run core.yaml keys.yaml 2>&1");
    run.lab.wait_for_line("the TUN device rusty0 is not up");
    let vm = &mut run.lab.vm;
    vm.run("ip link delete rusty0; user with /run/rusty-core run core.yaml keys.yaml 2>&1");
    run.lab.wait_for_line("there is no TUN device rusty0");
}

fn with_real_network(access: &str) -> String {
    format!("{CONFIGURATION}n6: {{{access}, allow: [198.51.100.1, 192.0.2.0/24]}}\n")
}

/// The unit test needs the rights of root.
#[test]
#[ignore = "needs a virtual machine"]
fn an_error_that_may_pass_does_not_break_off() {
    let mut lab = Lab::new("run-error", &OUR_V4, GNB_PORT, false);
    lab.vm.run("ip link set lo up");
    lab.vm
        .run("unit-tests an_error_that_may_pass_does_not_break_off --ignored 2>&1");
    lab.wait_for_line("test result: ok. 1 passed");
}

/// The host there sees the phone as `phone`.
fn only_one_address_answers(run: &mut Run, phone: &str) {
    run.repeat(&Command::Register, Phone::is_registered);
    run.repeat(&open_session(), |phone| phone.data_sessions().count() == 1);

    let to = |to: [u8; 4]| match ping() {
        Command::Ping { session, .. } => Command::Ping {
            session,
            to: Ipv4Addr::from(to).into(),
        },
        other => other,
    };
    // Where a cloud has secrets, a neighbor of the host outside, and the machine itself and the
    // gNB, although their network is open.
    let closed = [
        [169, 254, 169, 254],
        [198, 51, 100, 7],
        [192, 0, 2, 2],
        [192, 0, 2, 1],
    ];
    for address in closed {
        let last = format!("the last to {}", Ipv4Addr::from(address));
        let is_refusal =
            |line: &String| line.contains("not open to phones") && line.ends_with(&last);
        run.repeat_until(&to(address), |run| run.lab.lines.iter().any(is_refusal));
    }
    assert!(run.pings.is_empty());
    assert_eq!(radio::phone(&run.radio).answered_pings(), 0);

    run.repeat(&ping(), |phone| phone.answered_pings() >= 3);
    assert!(run.pings.len() >= 3);
    for answer in &run.pings {
        assert_eq!(answer.from, common::ip("198.51.100.1"));
        assert_eq!(answer.to, common::ip(phone));
    }
}

fn a_gnb_that_is_not_on_the_list_is_disconnected(name: &str, has_module: bool) {
    let others = CONFIGURATION.replace("[192.0.2.1]", "[192.0.2.99]");
    let mut run = Run::new(name, has_module, &others);
    let lab = &mut run.lab;
    lab.wait_until("a refusal", |lab| {
        let mut lines = lab.lines.iter();
        lines.any(|line| line.contains("are not on the list of gNBs: 1, the last from 192.0.2.1"))
    });
    let connection = run.connection;
    lab.wait_until("the end", |lab| {
        let mut events = lab.host.events.iter();
        events.any(|event| matches!(event, Event::Closed { association, .. } if *association == connection))
    });
}

#[test]
#[ignore = "needs a virtual machine"]
fn over_our_own_sctp_not_everybody_connects() {
    a_gnb_that_is_not_on_the_list_is_disconnected("run-ours-list", false);
}

#[test]
#[ignore = "needs a virtual machine"]
fn over_the_sctp_of_the_kernel_not_everybody_connects() {
    a_gnb_that_is_not_on_the_list_is_disconnected("run-kernel-list", true);
}

/// Where a machine has `addip_enable`, a peer could get past the list with an address from it.
#[test]
#[ignore = "needs a virtual machine"]
fn over_the_sctp_of_the_kernel_nobody_pretends_to_be_on_the_list() {
    let list = CONFIGURATION.replace("[192.0.2.1]", "[192.0.2.1, 192.0.2.7]");
    let commands = ["echo 1 >/proc/sys/net/sctp/addip_enable"];
    let mut run = Run::prepared("run-pretends", true, &list, &commands);
    run.lab.pretend("192.0.2.9", "192.0.2.7");
    run.wait_for_note(
        "another address than their own, see docs/sctp.md: 1, the last for 192.0.2.7",
    );
}
