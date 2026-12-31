//! The configuration of a core in real time, and its keys.

use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_crypto::Profile;
use rusty_core_scenario::{
    Access, Authentication, Ciphering, Configuration, Interface, KeyFile, N6, Problem, Protection,
    SctpChoice, TableFormat,
};

const SMALL: &str = "
format: 1
network:
  plmn: 999-70
  slices: [2-0000FF, 1]
";

const K: &str = "00112233445566778899001122334455";
const OPC: &str = "63bfa50ee6523365ff14c1f45f88737d";
/// Of the test data in TS 33.501 §C.4.3.1.
const PRIVATE: &str = "c53c22208b61860b06c62e5406a7b330c2b577aa5558981510d128247d38bd1d";

fn configuration() -> Configuration {
    Configuration::parse(SMALL).expect("it is valid")
}

fn keys(home_network: &str, subscribers: &str) -> String {
    format!("format: 1\nhome_network:{home_network}\nsubscribers:{subscribers}\n")
}

fn good_keys() -> String {
    keys(
        &format!("\n  - {{id: 1, profile: a, private_key: {PRIVATE}}}"),
        &format!("\n  - {{supi: imsi-999700000000001, k: {K}, opc: {OPC}}}"),
    )
}

fn problems<T: std::fmt::Debug>(result: Result<T, Vec<Problem>>) -> Vec<String> {
    let problems = result.expect_err("something is wrong");
    problems.iter().map(ToString::to_string).collect()
}

#[test]
fn a_small_configuration_serves_only_this_machine() {
    let found = configuration();
    let slices: Vec<_> = found.slices.iter().map(ToString::to_string).collect();
    assert_eq!(slices, ["1", "2-0000FF"]);
    assert_eq!(found.ciphering, Ciphering::Nea2);
    let traffic = found.user_traffic;
    let required = [Protection::Required; 2];
    assert_eq!([traffic.integrity, traffic.ciphering], required);
    let local = Ipv4Addr::new(127, 0, 0, 5);
    assert_eq!(found.n2.addresses, [local]);
    assert_eq!(found.n2.sctp, SctpChoice::Auto);
    assert_eq!(found.n3_address, local);
    assert_eq!(found.n6, N6::default());
    assert_eq!(found.n6.access, Access::Simulated);
    assert_eq!(found.gnbs, None);
    assert!(!found.protected_links);
    assert_eq!(found.metrics, None);
    assert_eq!(found.capture.interfaces, []);
    assert_eq!(found.capture.measure_every, Duration::from_secs(1));
    assert_eq!(found.capture.tables, [TableFormat::Parquet]);
    assert!(!found.capture.real_identities);
    assert!(!found.capture.user_packets);
    assert_eq!(found.capture.size_limit, 10 << 30);
    assert!(!found.capture.allow_gaps);
}

#[test]
fn everything_can_be_configured() {
    let yaml = "
format: 1
network: {plmn: 001-01, slices: [1], ciphering: nea0, user_traffic: {integrity: not_needed, ciphering: preferred}, periodic_update: 10min}
n2: {addresses: [192.0.2.1, \"2001:db8::1\"], sctp: user_space, limits: {gnbs: 2, new_phones: 30}}
n3: {address: 192.0.2.2}
n6: {access: sockets, allow: [192.168.1.0/24, 10.0.0.1]}
gnbs:
  - {id: 000001/24, addresses: [192.0.2.10, '2001:db8::10', '::ffff:192.0.2.11']}
  - {id: 000001/22, addresses: [192.0.2.10]}
protected_links: true
capture: {interfaces: [n4, n2, n3], tables: [parquet], measure_every: 10s, real_identities: true, size_limit_mib: 3, allow_gaps: true}
";
    let found = Configuration::parse(yaml).unwrap();
    assert_eq!(found.ciphering, Ciphering::Nea0);
    let traffic = found.user_traffic;
    let expected = [Protection::NotNeeded, Protection::Preferred];
    assert_eq!([traffic.integrity, traffic.ciphering], expected);
    assert_eq!(found.periodic_update, Some(Duration::from_secs(600)));
    let addresses: Vec<_> = found.n2.addresses.iter().map(ToString::to_string).collect();
    assert_eq!(addresses, ["192.0.2.1", "2001:db8::1"]);
    assert_eq!(found.n2.sctp, SctpChoice::UserSpace);
    let limits = found.n2.limits;
    assert_eq!((limits.gnbs, limits.new_phones), (2, 30));
    assert_eq!(limits.new_phones_at_gnb, 1000);
    assert_eq!(found.n3_address, Ipv4Addr::new(192, 0, 2, 2));
    assert_eq!(found.n6.access, Access::Sockets);
    let allow: Vec<_> = found.n6.allow.iter().map(ToString::to_string).collect();
    assert_eq!(allow, ["192.168.1.0/24", "10.0.0.1/32"]);
    assert_eq!(
        found.capture.interfaces,
        [Interface::N2, Interface::N3, Interface::N4]
    );
    assert_eq!(found.capture.tables, [TableFormat::Parquet]);
    assert_eq!(found.capture.measure_every, Duration::from_secs(10));
    assert_eq!(found.capture.size_limit, 3 << 20);
    assert!(found.capture.allow_gaps);
    assert!(found.capture.real_identities);
    assert!(!found.capture.user_packets);
    let packets = yaml.replace("real_identities", "user_packets");
    let found_packets = Configuration::parse(&packets).unwrap().capture;
    assert!(found_packets.user_packets && !found_packets.real_identities);
    assert!(found.protected_links);
    let gnbs = found.gnbs.unwrap();
    let gnbs = gnbs.iter().map(|(id, addresses)| {
        let addresses: Vec<_> = addresses.iter().map(ToString::to_string).collect();
        format!("{id} {}", addresses.join(" "))
    });
    let expected = [
        "000001/22 192.0.2.10",
        "000001/24 192.0.2.10 192.0.2.11 2001:db8::10",
    ];
    assert_eq!(gnbs.collect::<Vec<_>>(), expected);
}

#[test]
fn prometheus_can_ask_only_where_the_configuration_says() {
    let parse = |metrics: &str| Configuration::parse(&format!("{SMALL}metrics: {metrics}\n"));
    for (metrics, expected) in [
        ("{}", "127.0.0.5:9464"),
        ("{port: 80}", "127.0.0.5:80"),
        ("{address: 0.0.0.0}", "0.0.0.0:9464"),
        ("{address: '::1', port: 9091}", "[::1]:9091"),
        ("{address: '::ffff:192.0.2.1'}", "192.0.2.1:9464"),
    ] {
        let found = parse(metrics).unwrap().metrics.unwrap();
        assert_eq!(found.to_string(), expected);
    }
    let expected = [
        "6:20: 224.0.0.1 is not the address of one machine",
        "6:37: Prometheus needs to know the port, so 0 is not possible",
    ];
    assert_eq!(problems(parse("{address: 224.0.0.1, port: 0}")), expected);
    for wrong in [
        "",
        "9464",
        "{port: 65536}",
        "{address: localhost}",
        "{path: /x}",
    ] {
        assert_eq!(problems(parse(wrong)).len(), 1, "{wrong}");
    }
}

#[test]
fn mistakes_in_the_list_of_gnbs_are_reported() {
    let of = |gnbs: &str| problems(Configuration::parse(&format!("{SMALL}gnbs: {gnbs}\n")));
    let nobody = "6:7: no gNB could attach. Leave `gnbs` out to accept all";
    assert_eq!(of("[]"), [nobody]);
    let gnbs = "
  - {id: 000001/24, addresses: [224.0.0.1, 127.0.0.5]}
  - {id: 000001/24, addresses: [\"2001:db8::1\"]}";
    let expected = [
        "7:33: 224.0.0.1 is not the address of one machine",
        "7:44: 127.0.0.5 is the address of the core itself",
        "8:10: gNB 000001/24 is already on line 7",
        "8:32: a gNB needs an IPv4 address, for N3",
    ];
    assert_eq!(of(gnbs), expected);
}

#[test]
fn contradictions_are_reported_together() {
    let yaml = "
format: 2
network: {plmn: 001-01, slices: [1, 1], periodic_update: 3s}
n2: {addresses: [0.0.0.0, 192.0.2.1, '::ffff:192.0.2.1']}
n3: {address: 224.0.0.1}
n6: {allow: [10.0.0.0/8]}
capture: {interfaces: [n1, n2, n2, xn], measure_every: 1us, size_limit_mib: 0}
";
    let expected = [
        "2:9: format 2 is not supported, this version reads format 1",
        "3:37: slice 1 is already on line 3",
        "3:58: phones cannot be told this time. `periodic_update` has to be 1 to 31 times `2s`, \
         `30s`, `1min`, `10min`, `1h`, `10h` or `320h`",
        "4:18: gNBs are told this address, so \"any\" is not possible here. Name those of this machine",
        "4:38: the address 192.0.2.1 is already on line 4",
        "5:15: 224.0.0.1 is not the address of one machine",
        "6:14: phones reach only a simulated host. Set `access` to `sockets` or `tun` too",
        "7:24: phones outside send N1 inside N2, so capture `n2`",
        "7:32: this interface is already on line 7",
        "7:36: gNBs outside do not send Xn to the core",
        "7:56: `measure_every` has to be at least `1ms`",
        "7:77: `size_limit_mib` has to be at least 1",
    ];
    assert_eq!(problems(Configuration::parse(yaml)), expected);
    let written_as_ipv6 = "n2: {addresses: [\"::ffff:0.0.0.0\", \"::ffff:224.0.0.1\"]}\n";
    let written_as_ipv6 = SMALL.to_owned() + written_as_ipv6;
    assert_eq!(problems(Configuration::parse(&written_as_ipv6)).len(), 2);
    let none = SMALL.to_owned() + "n2: {addresses: []}\n";
    let expected = ["6:17: N2 needs at least one address"];
    assert_eq!(problems(Configuration::parse(&none)), expected);
    for size in ["10GiB", "-1", "1.5", "4294967296"] {
        let wrong = format!("{SMALL}capture: {{size_limit_mib: {size}}}\n");
        let expected = ["6:27: a size in MiB has to be a whole number up to 4294967295"];
        assert_eq!(problems(Configuration::parse(&wrong)), expected, "{size}");
    }
}

#[test]
fn a_tun_device_needs_a_name() {
    let parse = |n6: &str| Configuration::parse(&format!("{SMALL}n6: {n6}\n"));
    let found = parse("{access: tun, device: rusty0, allow: [10.0.0.0/8]}").unwrap();
    assert_eq!(found.n6.access, Access::Tun("rusty0".to_owned()));
    let invalid = "a device has a name of 1 to 15 visible ASCII characters, without a slash or \
                   colon";
    for (n6, at, message) in [
        (
            "{access: tun}",
            14,
            "set `device` to the name of the TUN device too",
        ),
        ("{access: tun, device: ../../etc}", 27, invalid),
        ("{access: tun, device: ..}", 27, invalid),
        ("{access: tun, device: 'a b'}", 27, invalid),
        ("{access: tun, device: ''}", 27, invalid),
        ("{access: tun, device: sixteen-letters0}", 27, invalid),
        (
            "{access: sockets, device: rusty0}",
            31,
            "only a TUN device has a name. Set `access` to `tun` too",
        ),
    ] {
        assert_eq!(problems(parse(n6)), [format!("6:{at}: {message}")], "{n6}");
    }
}

/// It would say that the core can protect itself in a way that it cannot, or that keys may be
/// in this file.
#[test]
fn unknown_words_are_refused() {
    for line in [
        "seed: 1",
        "subscribers: []",
        "n2: {port: 1}",
        "n2: {sctp: tcp}",
        "n2: {limits: {phones: 1}}",
        "n2: {limits: {gnbs: 0}}",
        "n2: {limits: {new_phones: -1}}",
        "capture: {export_keys: true}",
        "capture: {tables: [csv]}",
        "capture: {tables: []}",
        "capture: {tables: [jsonl, jsonl]}",
    ] {
        let yaml = format!("{SMALL}{line}\n");
        assert_eq!(problems(Configuration::parse(&yaml)).len(), 1, "{line}");
    }
}

#[test]
fn keys_are_read() {
    let found = KeyFile::parse(&good_keys(), &configuration()).unwrap();
    let [(id, key)] = found.home_network.iter().collect::<Vec<_>>()[..] else {
        panic!("{found:?}");
    };
    assert_eq!((id.get(), key.profile), (1, Profile::A));
    assert_eq!(key.private_key.as_bytes()[..2], [0xc5, 0x3c]);
    let [(supi, subscriber)] = found.subscribers.iter().collect::<Vec<_>>()[..] else {
        panic!("{found:?}");
    };
    assert_eq!(supi.to_string(), "imsi-999700000000001");
    assert_eq!(subscriber.k.as_bytes()[..3], [0x00, 0x11, 0x22]);
    assert_eq!(subscriber.opc.as_bytes()[14..], [0x73, 0x7d]);
    assert_eq!(subscriber.slices, configuration().slices);
}

/// As many as our goals name (docs/goals.md).
#[test]
fn many_subscribers_fit() {
    let entry =
        |number| format!("\n  - {{supi: imsi-999700{number:09}, k: {K}, opc: {OPC}, slices: [1]}}");
    let subscribers: String = (1..=100_000).map(entry).collect();
    let keys = KeyFile::parse(&keys(" []", &subscribers), &configuration()).unwrap();
    assert_eq!(keys.subscribers.len(), 100_000);
}

/// Digits only, and what looks like a number in scientific notation, are text all the same.
#[test]
fn keys_that_look_like_numbers_are_read() {
    for k in [
        "0".repeat(32),
        "12345678901234567890123456789012".to_owned(),
        "1234567890123456789012345678e012".to_owned(),
        "0123456789ABCDEF0123456789abcdef".to_owned(),
    ] {
        let yaml = good_keys().replace(K, &k);
        let found = KeyFile::parse(&yaml, &configuration()).unwrap();
        let subscriber = found.subscribers.values().next().unwrap();
        let octets = subscriber.k.as_bytes();
        let hex = octets.map(|octet| format!("{octet:02x}")).concat();
        assert_eq!(hex, k.to_lowercase());
    }
}

#[test]
fn a_subscriber_can_have_some_slices() {
    let yaml = good_keys().replace("opc:", "slices: [1], opc:");
    let found = KeyFile::parse(&yaml, &configuration()).unwrap();
    let subscriber = found.subscribers.values().next().unwrap();
    assert_eq!(subscriber.slices, ["1".parse().unwrap()]);
}

#[test]
fn a_subscriber_can_have_another_method() {
    let method = |yaml: &str| {
        let found = KeyFile::parse(yaml, &configuration()).unwrap();
        found.subscribers.values().next().unwrap().authentication
    };
    assert_eq!(method(&good_keys()), Authentication::FiveGAka);
    for (written, expected) in [
        ("5g_aka", Authentication::FiveGAka),
        ("eap_aka_prime", Authentication::EapAkaPrime),
    ] {
        let line = format!("authentication: {written}, opc:");
        assert_eq!(method(&good_keys().replace("opc:", &line)), expected);
    }
}

#[test]
fn mistakes_in_the_keys_are_reported_together() {
    let home_network = format!(
        "
  - {{id: 0, profile: c, private_key: 12}}
  - {{id: 1, profile: b, private_key: {}}}
  - {{id: 2, profile: a, private_key: {PRIVATE}}}
  - {{id: 2, profile: a, private_key: {PRIVATE}}}",
        "0".repeat(64)
    );
    let subscribers = format!(
        "
  - {{supi: 1, k: 1, opc: {OPC}0}}
  - {{supi: imsi-999700000000001, k: {K}, opc: {OPC}, slices: [1, 3, 1]}}
  - {{supi: imsi-999700000000001, k: {K}, opc: {OPC}, slices: []}}
  - {{supi: imsi-001010000000001, k: {K}, opc: {OPC}, authentication: aka}}"
    );
    let found = problems(KeyFile::parse(
        &keys(&home_network, &subscribers),
        &configuration(),
    ));
    let without_columns = |line: &String| {
        let mut parts = line.splitn(3, ':');
        let line = parts.next().unwrap().to_owned();
        line + parts.nth(1).unwrap()
    };
    let found: Vec<_> = found.iter().map(without_columns).collect();
    let expected = [
        "3 this has to be a number from 1 to 255",
        "3 this has to be `a` or `b`",
        "3 this has to be a private key of 64 hexadecimal digits",
        "4 this is not a key for this profile",
        "6 there is already a key 2 on line 5",
        "8 this has to be `imsi-` and 6 to 15 digits",
        "8 this has to be a key of 32 hexadecimal digits",
        "8 this has to be a key of 32 hexadecimal digits",
        "9 this has to be a slice of the network",
        "9 slice 1 is already on line 9",
        "10 this subscriber is already on line 9",
        "10 a subscriber needs at least one slice. Without `slices`, it may use all",
        "11 this SUPI does not belong to network 999-70, and roaming is not supported",
        "11 this has to be `5g_aka` or `eap_aka_prime`",
    ];
    assert_eq!(found, expected);
}

/// Damages the file in every place, so that a key ends up where something else belongs.
#[test]
fn no_error_and_no_debug_output_shows_a_key() {
    let configuration = configuration();
    let whole = good_keys();
    let mut damaged = vec![
        whole.replace("k: ", "k:"),
        whole.replace("k: ", ""),
        whole.replace("supi: ", "{} "),
        whole.replace("id: 1", &format!("id: {K}")),
        whole.replace("id: 1", &format!("{K}: 1")),
        whole.replace("imsi-999700000000001", OPC),
        whole.replace("profile: a", &format!("profile: {PRIVATE}")),
        whole.replace("format: 1", &format!("format: {K}")),
        whole.replace("subscribers:", &format!("subscribers: &{K}")),
        whole.replace("opc:", &format!("slices: [{K}], opc:")),
        whole.replace("opc:", &format!("slices: {K}, opc:")),
        whole.replace("opc:", &format!("authentication: {K}, opc:")),
    ];
    for (at, _) in whole.char_indices() {
        for new in ["", "\"", "{", "]", ": ", "\n", "0", "*", "!"] {
            damaged.push(format!("{}{new}{}", &whole[..at], &whole[at + 1..]));
        }
    }
    let secret: Vec<_> = [K, OPC, PRIVATE]
        .iter()
        .flat_map(|key| (0..key.len() - 5).map(|at| &key[at..at + 6]))
        .collect();
    let mut errors = 0;
    for yaml in damaged {
        let text = match KeyFile::parse(&yaml, &configuration) {
            Ok(keys) => format!("{keys:?}"),
            Err(problems) => {
                errors += 1;
                format!("{problems:?}")
            }
        };
        let text = text.replace("imsi-999700000000001", "").to_lowercase();
        let shown = secret.iter().find(|part| text.contains(**part));
        assert_eq!(shown, None, "{text}\n{yaml}");
    }
    assert!(errors > 1000, "{errors}");
}

/// The examples in the documentation are right.
#[test]
fn the_documented_files_are_valid() {
    let text = include_str!("../../../../docs/run.md");
    let blocks: Vec<_> = text.split("```yaml\n").skip(1).collect();
    let blocks = blocks
        .iter()
        .map(|block| block.split("```").next().unwrap());
    let [small, whole, prometheus, keys] = blocks.collect::<Vec<_>>()[..] else {
        panic!("there are other examples now");
    };
    let small = Configuration::parse(small).unwrap();
    let mut whole = Configuration::parse(whole).unwrap();
    let keys = keys.replacen("...", PRIVATE, 1).replacen("...", K, 1);
    let keys = keys.replacen("...", OPC, 1);
    assert_eq!(KeyFile::parse(&keys, &whole).unwrap().subscribers.len(), 1);
    // What the longer one spells out are the defaults.
    let metrics = whole.metrics.take().unwrap().to_string();
    assert_eq!(metrics, "127.0.0.5:9464");
    assert!(prometheus.contains(&metrics));
    whole.slices.pop();
    whole.capture.interfaces.clear();
    assert_eq!(whole.n6.access, Access::Sockets);
    assert_eq!(whole.n6.allow.len(), 1);
    whole.n6 = N6::default();
    assert_eq!(whole.gnbs.take().map(|gnbs| gnbs.len()), Some(1));
    assert_eq!(whole, small);
}
