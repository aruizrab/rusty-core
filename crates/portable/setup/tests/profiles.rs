//! Groups whose phones have different profiles, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::{OpenScenario, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use rusty_core_ue as ue;

const YAML: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  a: {id: 000001/24, tracking_area: "000001"}
  b: {id: 000002/24, tracking_area: "000001"}
profiles:
  talker:
    open_session_after: 1s
    traffic:
      app: {every: {from: 1s, to: 4s}, first: random, uplink: {packets: 1, octets: 100}}
      push: {every: 3s, downlink: {packets: 1, octets: 100}}
  listener: {open_session_after: 2s}
  silent: {}
  unknown: {subscription: unknown}
phones: {}
groups:
  g: {count: 40, first_supi: imsi-999700000000001, gnbs: [a, b], profile: MIX}
timeline:
  start: {at: 1s, who: g, do: register, over: 2s}
capture: {interfaces: []}
stop: {at: 20s}
"#;

/// What each phone was told and what traffic it began, in order.
#[derive(Default, PartialEq, Debug)]
struct Log(BTreeMap<String, Vec<(Time, String)>>, BTreeMap<u64, String>);

struct Named<'a>(&'a BTreeMap<rusty_core_node::NodeId, String>, Log);

impl Observer<AnyNode> for Named<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Sent { to, message } = event.kind
            && let Message::Command(command) = message.without_keys()
        {
            let told = (event.time, format!("{command:?}"));
            let name = self
                .0
                .get(&to)
                .cloned()
                .unwrap_or_else(|| format!("{to:?}"));
            self.1.0.entry(name).or_default().push(told);
        }
        if let EventKind::Reported(Event::Phone(
            report @ (ue::Event::BurstSent { .. } | ue::Event::TrafficOrdered { .. }),
        )) = event.kind
        {
            let name = self.0[&event.node].clone();
            let sent = (event.time, format!("{report:?}"));
            self.1.0.entry(name).or_default().push(sent);
        }
    }
}

fn run(yaml: &str) -> (Simulation, BTreeMap<String, Vec<(Time, String)>>) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|error| panic!("{error:?}"));
    run_scenario(&scenario)
}

fn run_scenario(scenario: &Scenario) -> (Simulation, BTreeMap<String, Vec<(Time, String)>>) {
    let mut simulation = Simulation::new(scenario).unwrap();
    let names = simulation.names.clone();
    let mut log = Named(&names, Log::default());
    simulation
        .sim
        .run_until(Time::ZERO.after(scenario.stop.at), &mut log);
    (simulation, log.1.0)
}

/// The phones of each profile.
fn by_profile(yaml: &str) -> BTreeMap<String, BTreeSet<String>> {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut found = BTreeMap::<_, BTreeSet<_>>::new();
    for member in scenario.members() {
        let profile = member.profile.map_or_default(ToString::to_string);
        let own = found.entry(profile).or_default();
        own.insert(member.name.to_string());
    }
    found
}

fn told(log: &BTreeMap<String, Vec<(Time, String)>>, what: &str) -> BTreeSet<String> {
    let told = log
        .iter()
        .filter(|(_, told)| told.iter().any(|(_, command)| command.contains(what)));
    told.map(|(name, _)| name.clone()).collect()
}

#[test]
fn each_phone_does_what_its_profile_says() {
    let yaml = YAML.replace(
        "MIX",
        "{talker: \"50%\", listener: \"25%\", silent: \"25%\"}",
    );
    let (simulation, log) = run(&yaml);
    let of = by_profile(&yaml);
    assert_eq!(told(&log, "OpenSession"), &of["talker"] | &of["listener"]);
    assert_eq!(told(&log, "BurstSent"), of["talker"]);
    assert_eq!(told(&log, "TrafficOrdered"), of["talker"]);
    assert_eq!(simulation.outcome().1, Vec::<String>::new());
}

/// The table of phones shows these numbers.
#[test]
fn a_phone_does_what_it_drew() {
    let yaml = YAML.replace("MIX", "[talker, silent]");
    let (_, log) = run(&yaml);
    let scenario = Scenario::parse(&yaml).unwrap();
    let talkers = scenario.members().filter(|phone| {
        phone
            .profile
            .is_some_and(|profile| profile.as_str() == "talker")
    });
    let mut found = 0;
    for phone in talkers {
        let did = &log[phone.name.as_str()];
        let times = |what: &str| {
            let times = did.iter().filter(|(_, did)| did.contains(what));
            times
                .map(|(time, _)| u128::from(time.as_nanos()))
                .collect::<Vec<_>>()
        };
        // Both streams start when the data session opens, and this one says so at once.
        let start = times("TrafficOrdered")[0];
        let bursts = times("BurstSent");
        let drawn = |key: &str| u128::from(phone.values[key].as_u64().unwrap());
        assert_eq!(bursts[0] - start, drawn("traffic/app/first"));
        assert_eq!(bursts[1] - bursts[0], drawn("traffic/app/every"));
        found += 1;
    }
    assert_eq!(found, 20);
}

/// The name of a profile and the others in the mix change nothing for a phone.
#[test]
fn a_profile_is_the_same_as_its_keys_in_the_group() {
    let keys = "open_session_after: 1s, traffic: {app: {every: {from: 1s, to: 4s}, first: random, uplink: {packets: 1, octets: 100}}, \
         push: {every: 3s, downlink: {packets: 1, octets: 100}}}";
    let (_, alone) = run(&YAML.replace("profile: MIX", keys));
    let (_, one) = run(&YAML.replace("MIX", "talker"));
    assert_eq!(alone, one);
    let mixed = YAML.replace("MIX", "[talker, silent]");
    let (_, log) = run(&mixed);
    for phone in &by_profile(&mixed)["talker"] {
        assert_eq!(log[phone], alone[phone], "{phone}");
    }
}

#[test]
fn a_step_is_only_for_phones_with_the_profile() {
    let steps = "timeline:
  all: {at: 10s, who: {of: g, profile: talker}, do: ping}
  exact: {at: 11s, who: {profile: [silent, talker], count: 5}, do: deregister}
  part: {at: 12s, who: {profile: listener, share: \"50%\"}, do: close_session}
";
    let yaml = YAML.replace("MIX", "[talker, listener, silent]");
    let yaml = yaml.replace("timeline:\n", steps);
    let (_, log) = run(&yaml);
    let of = by_profile(&yaml);
    assert_eq!(told(&log, "Ping"), of["talker"]);
    let left = told(&log, "Deregister");
    assert_eq!(left.len(), 5);
    assert!(left.is_disjoint(&of["listener"]), "{left:?}");
    let closed = told(&log, "CloseSession");
    assert!(
        !closed.is_empty() && closed.is_subset(&of["listener"]),
        "{closed:?}"
    );
}

/// Phones that the core has to refuse can be anywhere in a group, also in one whose devices are not
/// allowed.
#[test]
fn some_phones_of_a_group_are_refused() {
    let yaml = YAML.replace("MIX", "[talker, unknown]");
    let stolen = "groups:
  stolen: {count: 10, first_supi: imsi-999700000001001, gnbs: [a], profile: [talker, unknown]}
";
    let yaml = yaml.replace("groups:\n", stolen);
    let yaml = yaml.replace("who: g,", "who: [g, stolen],");
    let yaml = yaml.replace("slices:", "eir: {prohibited: [stolen]}, slices:");
    let scenario = Scenario::parse(&yaml).unwrap();
    let (simulation, _) = run_scenario(&scenario);
    assert_eq!(simulation.outcome().1, Vec::<String>::new());
    let phones = simulation.sim.nodes().filter_map(|(id, node)| match node {
        AnyNode::Phone(phone) if phone.is_registered() => Some(simulation.names[&id].clone()),
        _ => None,
    });
    let of = by_profile(&yaml);
    let expected = of["talker"].iter().filter(|name| name.starts_with("g-"));
    assert_eq!(phones.collect::<BTreeSet<_>>(), expected.cloned().collect());
}

/// Added groups have their own mix, and steps choose from all.
#[test]
fn a_run_can_get_a_group_with_profiles() {
    let yaml = YAML.replace("MIX", "[talker, silent]");
    let open = OpenScenario::parse(&yaml).unwrap();
    let mut simulation = Simulation::new(&open.scenario()).unwrap();
    simulation.remember();
    simulation
        .sim
        .run_until(Time::ZERO.after(Duration::from_secs(5)), &mut ());
    let piece = "groups: {h: {count: 9, first_supi: imsi-999700000001001, gnbs: [a], \
                 profile: [silent, late]}}
profiles: {late: {open_session_after: 1s}}
timeline:
  come: {at: 1s, who: h, do: register}
  leave: {at: 5s, who: {profile: silent}, do: deregister}";
    let added = open.add(piece, Duration::from_secs(5));
    let added = added.unwrap_or_else(|error| panic!("{error:?}"));
    simulation.change(&added, &mut ()).unwrap();
    simulation
        .sim
        .run_until(Time::ZERO.after(Duration::from_secs(20)), &mut ());

    let all = added.grown.scenario();
    for member in all.members() {
        let id = simulation
            .names
            .iter()
            .find(|(_, name)| **name == *member.name.as_str());
        let Some(AnyNode::Phone(phone)) = simulation.sim.node(*id.unwrap().0) else {
            panic!("{member:?} is no phone");
        };
        let profile = member.profile.unwrap().as_str();
        assert_eq!(phone.is_registered(), profile != "silent", "{member:?}");
        assert_eq!(
            phone.data_sessions().count(),
            usize::from(profile != "silent")
        );
    }
}
