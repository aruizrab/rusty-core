//! What is left after a function restarted: nothing that another one lost, and phones that
//! came before, come during and come long after the restart can all use the network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    time::Duration,
};

use rusty_core_node::Time;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Simulation};
use rusty_core_types::{PduSessionId, Supi};

const FUNCTIONS: [&str; 7] = ["amf", "ausf", "udm", "nssf", "pcf", "smf", "upf"];

/// Two gNBs, and these phones at the first one, with numbers from 1.
fn scenario(phones: &[&str], timeline: &str, faults: &str, stop: u32) -> Scenario {
    let phones = phones.iter().zip(1..).map(|(name, number)| {
        format!("  {name}: {{supi: imsi-99970000000000{number}, gnb: gnb-1}}\n")
    });
    let phones: String = phones.collect();
    let yaml = format!(
        "format: 1
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], nssf: {{}}, pcf: {{}}}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: 20s}}
  gnb-2: {{id: 000002/24, tracking_area: \"000001\", inactivity_timer: 20s}}
phones:
{phones}
timeline:
{timeline}
faults:
{faults}
capture: {{interfaces: []}}
stop: {{at: {stop}s}}
"
    );
    Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?} in\n{yaml}"))
}

/// Steps of a phone, at these milliseconds.
fn steps(phone: &str, steps: &[(u32, &str)]) -> Vec<(u32, String)> {
    let line = |(at, action): &(u32, &str)| {
        let step = format!("  - {{at: {at}ms, phone: {phone}, do: {action}}}\n");
        (*at, step)
    };
    steps.iter().map(line).collect()
}

fn in_order(mut steps: Vec<(u32, String)>) -> String {
    steps.sort_by_key(|(at, _)| *at);
    steps.into_iter().map(|(_, step)| step).collect()
}

type Sessions = BTreeSet<(Supi, PduSessionId)>;

struct Run {
    simulation: Simulation,
    phones: Vec<String>,
}

impl Run {
    fn new(phones: &[&str], timeline: &str, faults: &str, stop: u32) -> Self {
        let scenario = scenario(phones, timeline, faults, stop);
        Self {
            simulation: Simulation::new(&scenario).unwrap(),
            phones: phones.iter().map(|&phone| phone.to_owned()).collect(),
        }
    }

    fn until(&mut self, milliseconds: u64) {
        let end = Time::ZERO.after(Duration::from_millis(milliseconds));
        self.simulation.sim.run_until(end, &mut ());
    }

    fn node(&self, name: &str) -> &AnyNode {
        let mut names = self.simulation.names.iter();
        let (id, _) = names.find(|(_, other)| *other == name).unwrap();
        self.simulation.sim.node(*id).unwrap()
    }

    fn phone(&self, name: &str) -> &rusty_core_ue::Phone {
        let AnyNode::Phone(phone) = self.node(name) else {
            panic!("{name} is not a phone");
        };
        phone
    }

    fn supi(&self, name: &str) -> Supi {
        let position = self.phones.iter().position(|phone| phone == name).unwrap();
        let number = position + 1;
        format!("imsi-99970000000000{number}").parse().unwrap()
    }

    fn pings(&self) -> BTreeMap<&str, u64> {
        let phones = self.phones.iter().map(String::as_str);
        phones
            .map(|name| (name, self.phone(name).answered_pings()))
            .collect()
    }

    fn at_amf(&self) -> Sessions {
        let AnyNode::Amf(amf) = self.node("amf") else {
            panic!("no AMF");
        };
        amf.data_sessions().collect()
    }

    fn at_smf(&self) -> Vec<(Supi, PduSessionId, Option<Ipv4Addr>)> {
        let AnyNode::Smf(smf) = self.node("smf") else {
            panic!("no SMF");
        };
        smf.data_sessions().collect()
    }

    /// Every function has the same sessions as the SMF, and each session its own address. Returns
    /// whose they are.
    #[track_caller]
    fn all_agree(&self, context: &str) -> Vec<Supi> {
        let at_smf = self.at_smf();
        let sessions: Sessions = at_smf.iter().map(|(supi, id, _)| (*supi, *id)).collect();
        let addresses: BTreeSet<_> = at_smf
            .iter()
            .map(|(.., address)| address.unwrap())
            .collect();
        assert_eq!(addresses.len(), at_smf.len(), "{context}: {at_smf:?}");
        assert_eq!(self.at_amf(), sessions, "{context}");

        let AnyNode::Upf(upf) = self.node("upf") else {
            panic!("no UPF");
        };
        assert_eq!(upf.sessions().count(), sessions.len(), "{context}");
        let AnyNode::Pcf(pcf) = self.node("pcf") else {
            panic!("no PCF");
        };
        assert_eq!(pcf.sessions(), sessions.len(), "{context}");

        let AnyNode::Udm(udm) = self.node("udm") else {
            panic!("no UDM");
        };
        for name in &self.phones {
            let supi = self.supi(name);
            for id in (1..=15).map(|id| PduSessionId::new(id).unwrap()) {
                // A UDM that restarted does not learn again who serves a session (issue #686).
                if udm.serving_smf(supi, id).is_some() {
                    assert!(sessions.contains(&(supi, id)), "{context}: {name}");
                }
            }
            let of_phone = self.phone(name).data_sessions();
            let of_phone: Sessions = of_phone.map(|(id, _)| (supi, id)).collect();
            let of_smf = sessions.iter().filter(|(other, _)| *other == supi);
            let of_smf: Sessions = of_smf.copied().collect();
            assert_eq!(of_phone, of_smf, "{context}: {name}");
        }
        sessions.into_iter().map(|(supi, _)| supi).collect()
    }
}

/// A phone that is there before the restart and uses its session some time after it, one that comes
/// right after it, and one that comes long after it. All of them can use the network in the end.
/// What does not come back leaves nothing behind.
#[test]
fn phones_from_before_during_and_long_after_a_restart_are_served() {
    let phones = ["old", "silent", "during", "late"];
    let mut timeline = steps(
        "old",
        &[
            (1000, "register"),
            (2000, "open_session"),
            (3000, "ping"),
            (60_000, "ping"),
            // It has none if its session ended with the function. Otherwise this changes nothing.
            (70_000, "open_session"),
            (71_000, "ping"),
        ],
    );
    timeline.extend(steps(
        "silent",
        &[(1100, "register"), (2100, "open_session")],
    ));
    timeline.extend(steps(
        "during",
        &[
            (10_000, "register"),
            // After a restart of the AMF, the phone waits for ten seconds before it tries again.
            (25_000, "open_session"),
            (26_000, "ping"),
            // The SMF may refuse the first session after a restart of the UPF (issue #685).
            (40_000, "open_session"),
            (41_000, "ping"),
        ],
    ));
    timeline.extend(steps(
        "late",
        &[
            (200_000, "register"),
            (201_000, "open_session"),
            (202_000, "ping"),
        ],
    ));
    // The silent phone sends something at last, only to learn what became of its session.
    timeline.extend(steps("silent", &[(210_000, "ping")]));
    let timeline = in_order(timeline);
    for function in FUNCTIONS {
        for at in [5000, 10_000, 10_500] {
            let fault = format!("  crash: {{at: {at}ms, do: restart, node: {function}}}\n");
            let context = format!("{function} at {at} ms");
            let mut run = Run::new(&phones, &timeline, &fault, 220);
            run.until(220_000);
            let pings = run.pings();
            let is_served_at_once = pings["during"] == 2;
            assert!(is_served_at_once || function == "upf", "{context}");
            assert!(pings["during"] >= 1, "{context}");
            assert_eq!(pings["late"], 1, "{context}");
            assert!(pings["old"] >= 2, "{context}: {pings:?}");
            let left = run.all_agree(&context);
            let loses_sessions = ["amf", "smf", "upf"].contains(&function);
            let expected: Vec<_> = if loses_sessions {
                assert_eq!(pings["silent"], 0, "{context}");
                ["old", "during", "late"].map(|name| run.supi(name)).into()
            } else {
                assert_eq!((pings["old"], pings["silent"]), (3, 1), "{context}");
                phones.map(|name| run.supi(name)).into()
            };
            assert_eq!(left, expected, "{context}");
        }
    }
}
