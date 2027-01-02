//! UPFs with limits of their own, in the network of `scenarios/several-upfs.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventId, EventKind, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/several-upfs.yaml");

/// How long messages took on each link, and pings.
#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    sent: BTreeMap<EventId, Time>,
    links: BTreeMap<(&'static str, String, String), Vec<Duration>>,
    pings: BTreeMap<String, Duration>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let name = |id: &NodeId| self.names[id].clone();
        match &event.kind {
            EventKind::Sent { .. } => {
                self.sent.insert(event.id, event.time);
            }
            EventKind::Input(Input::Message { from, message }) => {
                let on = match message.with_keys() {
                    Message::N3(_) => "n3",
                    Message::N4(_) => "n4",
                    Message::N6(_) => "n6",
                    _ => return,
                };
                let sent = event.cause.and_then(|cause| self.sent.get(&cause)).unwrap();
                let link = (on, name(from), name(&event.node));
                let took = event.time.since(*sent);
                self.links.entry(link).or_default().push(took);
            }
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { after, .. })) => {
                let phone = name(&event.node);
                self.pings.insert(phone, *after);
            }
            _ => {}
        }
    }
}

impl Log {
    /// How long every message on a link took, in milliseconds.
    fn on(&self, on: &'static str, from: &str, to: &str) -> u128 {
        let took = &self.links[&(on, from.to_owned(), to.to_owned())];
        assert!(
            took.windows(2).all(|two| two[0] == two[1]),
            "{from} {to} {took:?}"
        );
        took[0].as_millis()
    }
}

/// The example, with these keys for its UPFs and the section `limits`.
fn run(central: &str, edge: &str, west: &str, rest: &str) -> Log {
    let yaml = EXAMPLE
        .replacen(
            "    central:\n",
            &format!("    central:\n      {central}\n"),
            1,
        )
        .replacen("    edge:\n", &format!("    edge:\n      {edge}\n"), 1)
        .replacen("  west:\n", &format!("  west:\n    {west}\n"), 1)
        .replacen("\ngnbs:\n", &format!("\n{rest}\ngnbs:\n"), 1);
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert!(!simulation.has_interference() || scenario.timeline.contains_key("cut-off"));
    log
}

const CENTRAL: &str = "limits: {links: {n3: {delay: 20ms}, n4: {delay: 10ms}, n6: {delay: 3ms}}}";
const EDGE: &str = "limits: {links: {n3: {delay: 1ms}}}";
const SECTION: &str = "limits: {links: {n3: {delay: 5ms}, n4: {delay: 6ms}, n6: {delay: 7ms}}}";

#[test]
fn a_upf_can_have_delays_of_its_own() {
    let log = run(CENTRAL, EDGE, "", SECTION);

    for (on, from, to, millis) in [
        ("n3", "east", "central", 20),
        ("n3", "central", "east", 20),
        ("n3", "west", "edge", 1),
        ("n3", "edge", "west", 1),
        ("n4", "smf", "central", 10),
        ("n4", "central", "smf", 10),
        // What it does not say itself is as for the others.
        ("n4", "smf", "edge", 6),
        ("n6", "central", "internet", 3),
        ("n6", "internet", "central", 3),
        ("n6", "edge", "cache", 7),
    ] {
        assert_eq!(log.on(on, from, to), millis, "{on} {from} {to}");
    }
    // There and back, over N3 and N6.
    assert_eq!(log.pings["sensors-1"].as_millis(), 16);
    assert_eq!(log.pings["sensors-2"].as_millis(), 46);
}

/// Each number for itself.
#[test]
fn what_a_gnb_says_about_n3_counts_first() {
    let own = "limits: {links: {n3: {delay: 2ms}}}";
    let log = run(CENTRAL, EDGE, own, SECTION);

    assert_eq!(log.on("n3", "west", "edge"), 2);
    assert_eq!(log.on("n3", "edge", "west"), 2);
    assert_eq!(log.on("n3", "east", "central"), 20);

    // It says nothing about N3, so the UPF counts.
    let own = "limits: {links: {n2: {delay: 2ms}}}";
    let log = run(CENTRAL, EDGE, own, SECTION);
    assert_eq!(log.on("n3", "west", "edge"), 1);

    let own = "limits: {links: {n3: {rate: 1Gbps}}}";
    let log = run(CENTRAL, EDGE, own, SECTION);
    let took = &log.links[&("n3", "west".to_owned(), "edge".to_owned())];
    // The rate adds a little to the delay of the UPF.
    let expected = Duration::from_millis(1)..Duration::from_micros(1200);
    assert!(took.iter().all(|took| expected.contains(took)), "{took:?}");
}

/// What is wrong with the example with these keys and this step for links, which wants more than there is.
fn problem(own: [(&str, &str); 2], who: &str, change: &str) -> Option<String> {
    let step =
        format!("\ntimeline:\n  more: {{at: 20s, who: {{{who}}}, do: change_limits, {change}}}\n");
    let mut yaml = EXAMPLE.replacen("\ntimeline:\n", &step, 1);
    for (name, limits) in own {
        let (start, end) = yaml.split_once(&format!("  {name}:\n")).unwrap();
        // One space more than the name, so that it fits a gNB and a UPF.
        let space = " ".repeat(start.len() - start.trim_end_matches(' ').len() + 4);
        yaml = format!("{start}  {name}:\n{space}{limits}\n{end}");
    }
    let problems = Scenario::parse(&yaml).err()?;
    Some(problems.first()?.message.clone())
}

/// A share needs a delay of which it is one, on every link that the step is about.
#[test]
fn a_step_changes_a_share_of_what_a_upf_has() {
    let all = "limits: {links: {n3: {delay: 1ms}, n4: {delay: 2ms}, n6: {delay: 3ms}}}";
    let share = "delay: \"300%\"";
    let lacks = |link: &str| {
        Some(format!(
            "{link} usually has no `delay`, so there is no share of it"
        ))
    };
    let central = [("central", all), ("edge", "weight: 1")];
    for (who, problem_of) in [
        ("interface: n4, from: smf, to: central", None),
        (
            "interface: n4, from: smf, to: edge",
            lacks("this link of edge"),
        ),
        ("interface: n4", lacks("this link of edge")),
        ("interface: n6, from: central", None),
        ("interface: n6, from: edge", lacks("this link of edge")),
        ("interface: n3, from: central, to: east", None),
        (
            "interface: n3, from: edge, to: west",
            lacks("the link between west and edge"),
        ),
        (
            "interface: n3, to: west",
            lacks("the link between west and edge"),
        ),
    ] {
        assert_eq!(problem(central, who, share), problem_of, "{who}");
    }

    // A gNB can say it for the links to every UPF.
    let west = [
        ("west", "limits: {links: {n3: {delay: 1ms}}}"),
        ("edge", "weight: 1"),
    ];
    assert_eq!(problem(west, "interface: n3, from: west", share), None);
    let east = lacks("the link between east and central");
    assert_eq!(problem(west, "interface: n3, from: east", share), east);

    let only_n3 = [
        ("central", "limits: {links: {n3: {delay: 1ms}}}"),
        ("edge", "weight: 1"),
    ];
    let of_central = lacks("this link of central");
    assert_eq!(
        problem(only_n3, "interface: n4, to: central", share),
        of_central
    );
}

/// Nothing is on a link between a gNB and a UPF that does not reach it, so what it lacks does not count.
#[test]
fn a_share_only_needs_a_delay_on_links_that_there_are() {
    let share = "delay: \"200%\"";
    let n3 = "limits: {links: {n3: {delay: 10ms}}}";
    // Only edge reaches west, and only central reaches east.
    let edge = [("central", "gnbs: [east]"), ("edge", n3)];
    assert_eq!(problem(edge, "interface: n3, from: west", share), None);
    assert_eq!(problem(edge, "interface: n3, from: edge", share), None);
    assert!(problem(edge, "interface: n3, from: east", share).is_some());
    assert!(problem(edge, "interface: n3", share).is_some());

    // The same if the gNB says it.
    let west = [("central", "gnbs: [east]"), ("west", n3)];
    assert_eq!(problem(west, "interface: n3, from: edge", share), None);
    assert!(problem(west, "interface: n3, from: central", share).is_some());
}

/// On N6, a server at one of the ends says which links it is about.
#[test]
fn a_share_on_n6_only_needs_a_delay_to_that_server() {
    let share = "delay: \"200%\"";
    let n6 = "limits: {links: {n6: {delay: 10ms}}}";
    let own = |name| [(name, n6), ("west", "limits: {cell: {delay: 1ms}}")];
    for who in ["from: cache", "to: cache", "from: edge, to: cache"] {
        let who = format!("interface: n6, {who}");
        // Only edge reaches this server.
        assert_eq!(problem(own("edge"), &who, share), None, "{who}");
        assert!(problem(own("central"), &who, share).is_some(), "{who}");
    }
    assert!(problem(own("edge"), "interface: n6, to: internet", share).is_some());
    assert!(problem(own("edge"), "interface: n6", share).is_some());
}

/// What is wrong anywhere is wrong too where no link is.
#[test]
fn a_step_for_no_link_is_checked_as_well() {
    let yaml = EXAMPLE
        .replacen("    central:\n", "    central:\n      gnbs: []\n", 1)
        .replacen("      gnbs: [west]\n", "", 1);
    let who = "{interface: n3, from: central}";
    let step = format!("\ntimeline:\n  x: {{at: 20s, who: {who}, do: change_limits, queue: 1B}}\n");
    let problems = Scenario::parse(&yaml.replacen("\ntimeline:\n", &step, 1)).unwrap_err();
    let short = &problems[0].message;
    assert!(short.starts_with("a queue needs at least 2kB"), "{short}");
}

/// Of very many links, the one that is different counts, wherever it is.
#[test]
fn a_single_link_among_many_is_checked() {
    let with = |different: &str, change: &str| {
        let upfs: Vec<_> = (0..20)
            .map(|upf| {
                let queue = if upf == 11 { different } else { "1MB" };
                format!("    u{upf}: {{limits: {{links: {{n3: {{queue: {queue}}}}}}}}}\n")
            })
            .collect();
        let gnbs: Vec<_> = (1..=20)
            .map(|gnb| {
                let id = format!("id: {gnb:06}/24, tracking_area: \"000001\"");
                format!("  g{gnb}: {{{id}, limits: {{links: {{n3: {{delay: 2ms}}}}}}}}\n")
            })
            .collect();
        let yaml = format!(
            "format: 2\nseed: 1\nnetwork:\n  plmn: 999-70\n  slices: [\"1\"]\n  upfs:\n{}gnbs:\n{}\
             limits: {{links: {{n3: {{rate: 1Gbps}}}}}}\nphones: {{}}\ntimeline:\n  \
             x: {{at: 1s, for: 1s, who: {{interface: n3}}, do: change_limits, {change}}}\n\
             capture: {{interfaces: []}}\nstop: {{at: 3s}}\n",
            upfs.concat(),
            gnbs.concat()
        );
        Scenario::parse(&yaml)
            .err()
            .map(|all| all[0].message.clone())
    };
    assert_eq!(with("1MB", "queue: \"1%\""), None);
    let short = with("100kB", "queue: \"1%\"").unwrap();
    assert!(short.starts_with("a queue needs at least 2kB"), "{short}");
    let none = with("none", "queue: \"1%\"").unwrap();
    assert_eq!(
        none,
        "the link between g1 and u11 usually has no `queue`, so there is no share of it"
    );
}

/// A step can wait until a link is full that only has a rate because of its UPF, but for no other one.
#[test]
fn a_step_waits_until_a_link_of_a_upf_is_full() {
    let edge = "      limits: {links: {n3: {rate: 3Mbps}, n4: {rate: 1Gbps}, n6: {rate: 1Gbps}}}\n";
    let yaml = |wait: &str| {
        let wait = format!("{{kind: limit, {wait}}}");
        let step = format!("\ntimeline:\n  react: {{when: {wait}, who: viewers-1, do: ping}}\n");
        EXAMPLE
            .replacen("    central:\n", "    central:\n      gnbs: [east]\n", 1)
            .replacen("    edge:\n", &format!("    edge:\n{edge}"), 1)
            .replacen("\ntimeline:\n", &step, 1)
    };
    for (wait, can_come) in [
        ("limit: n3", true),
        ("limit: n3, node: edge", true),
        ("limit: n3, node: west", true),
        ("limit: n3, peer: edge", true),
        ("limit: n3, node: edge, peer: west", true),
        ("limit: n3, node: west, peer: edge", true),
        ("limit: n3, node: central", false),
        ("limit: n3, node: east", false),
        ("limit: n3, node: central, peer: west", false),
        ("limit: n4", true),
        ("limit: n4, node: smf, peer: edge", true),
        ("limit: n4, node: edge, peer: smf", true),
        ("limit: n4, node: smf, peer: central", false),
        ("limit: n6, node: cache", true),
        ("limit: n6, node: edge, peer: internet", true),
        ("limit: n6, node: central", false),
        ("limit: n2", false),
    ] {
        let scenario = Scenario::parse(&yaml(&format!("{wait}, name: Full")));
        assert_eq!(scenario.is_ok(), can_come, "{wait}: {:?}", scenario.err());
    }

    let scenario = Scenario::parse(&yaml("limit: n3, node: edge, name: Full")).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    // Nobody else tells this phone to send a ping.
    assert!(log.pings.contains_key("viewers-1"));
}

/// How many queues `validate` calls useless.
fn useless_queues(yaml: &str) -> usize {
    let (_, hints) = Scenario::parse_with_hints(yaml).unwrap();
    let mut hints: Vec<_> = hints.into_iter().collect();
    hints.retain(|hint| hint.message.starts_with("nothing ever waits here"));
    hints.len()
}

/// Nor does it matter if the gNB has the rate and the UPF the queue.
#[test]
fn a_queue_of_a_upf_can_go_with_the_rate_of_a_gnb() {
    let yaml = |gnb: &str| {
        let edge = "    edge:\n      limits: {links: {n3: {queue: 1MB}}}\n";
        let rate = format!("  {gnb}:\n    limits: {{links: {{n3: {{rate: 1Gbps}}}}}}\n");
        let yaml = EXAMPLE.replacen("    edge:\n", edge, 1);
        yaml.replacen(&format!("  {gnb}:\n"), &rate, 1)
    };
    assert_eq!(useless_queues(&yaml("west")), 0);
    let scenario = Scenario::parse(&yaml("west")).unwrap();
    let mut upfs = scenario.network.upfs.values();
    let edge = upfs.find_map(|upf| upf.limits.as_ref()).unwrap();
    let link = edge.n3_to.values().next().unwrap();
    assert!(link.rate.is_some());
    assert_eq!(link.queue, Some(1_000_000));

    // This UPF does not reach the other gNB.
    assert_eq!(useless_queues(&yaml("east")), 1);
}

/// A gNB can leave the rate to its UPF, as it can leave it to the section.
#[test]
fn a_queue_of_a_gnb_can_go_with_the_rate_of_its_upf() {
    let yaml = |upf: &str| {
        let upf = format!("    {upf}:\n      limits: {{links: {{n3: {{rate: 1Gbps}}}}}}\n");
        let name = upf.lines().next().unwrap().to_owned() + "\n";
        let yaml = EXAMPLE.replacen(&name, &upf, 1);
        let yaml = yaml.replacen("    central:\n", "    central:\n      gnbs: [east]\n", 1);
        let west = "  west:\n    limits: {links: {n3: {queue: 1MB}}}\n";
        yaml.replacen("  west:\n", west, 1)
    };
    assert_eq!(useless_queues(&yaml("edge")), 0);
    let scenario = Scenario::parse(&yaml("edge")).unwrap();
    let mut edge = scenario.network.upfs.iter();
    let edge = edge.find_map(|(_, upf)| upf.limits.as_ref()).unwrap();
    let link = edge.n3_to.values().next().unwrap();
    assert!(link.rate.is_some());
    assert_eq!(link.queue, Some(1_000_000));

    // A UPF can also take the rate of all links away, and then nothing waits.
    let none = EXAMPLE
        .replacen(
            "\ngnbs:\n",
            "\nlimits: {links: {n3: {rate: 1Gbps}}}\ngnbs:\n",
            1,
        )
        .replacen("    central:\n", "    central:\n      gnbs: [east]\n", 1)
        .replacen(
            "  west:\n",
            "  west:\n    limits: {links: {n3: {queue: 1MB}}}\n",
            1,
        );
    assert_eq!(useless_queues(&none), 0);
    let edge = "    edge:\n      limits: {links: {n3: {rate: none}}}\n";
    assert_eq!(useless_queues(&none.replacen("    edge:\n", edge, 1)), 1);

    // The other one does not reach it.
    assert_eq!(useless_queues(&yaml("central")), 1);
}

/// A queue of all links does something if only one UPF has a rate, or a step gives it one.
#[test]
fn a_queue_in_the_section_can_go_with_the_rate_of_a_upf() {
    let all = "\nlimits: {links: {n6: {queue: 1MB}}}\ngnbs:\n";
    let yaml = EXAMPLE.replacen("\ngnbs:\n", all, 1);
    assert_eq!(useless_queues(&yaml), 1);
    for (link, useless) in [("n6", 0), ("n4", 1)] {
        let edge = format!("    edge:\n      limits: {{links: {{{link}: {{rate: 1Gbps}}}}}}\n");
        let yaml = yaml.replacen("    edge:\n", &edge, 1);
        assert_eq!(useless_queues(&yaml), useless, "{link}");
    }
}

/// The keys mean the same as for all links, so what is wrong there is wrong here.
#[test]
fn a_queue_of_a_upf_needs_a_rate() {
    let own = EXAMPLE.replacen(
        "    central:\n",
        "    central:\n      limits: {links: {n3: {queue: 1MB}}}\n",
        1,
    );
    let everywhere = EXAMPLE.replacen(
        "\ngnbs:\n",
        "\nlimits: {links: {n3: {queue: 1MB}}}\ngnbs:\n",
        1,
    );
    assert_eq!([&own, &everywhere].map(|yaml| useless_queues(yaml)), [1, 1]);
    let messages = |yaml: &str| {
        let problems = Scenario::parse(&yaml.replacen("1MB", "1kB", 1)).unwrap_err();
        problems
            .iter()
            .map(|it| it.message.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(messages(&own), messages(&everywhere));
}

/// A UPF alone can have limits, also the one that is there without the section `upfs`.
#[test]
fn limits_of_a_upf_count_without_any_others() {
    let log = run(CENTRAL, "weight: 1", "", "");
    assert_eq!(log.on("n3", "east", "central"), 20);
    assert_eq!(log.on("n3", "west", "edge"), 0);

    let one = include_str!("../../../../scenarios/one-ping.yaml");
    let with = |limits: &str| {
        let network = format!("\nnetwork:\n  upfs: {{upf: {{limits: {{links: {limits}}}}}}}\n");
        Scenario::parse(&one.replacen("\nnetwork:\n", &network, 1)).unwrap()
    };
    let slow = with("{n6: {delay: 8ms}}");
    assert!(!slow.has_limits());
    // 64 messages, and 16 late ones.
    assert_eq!(slow.settles_within(), Duration::from_millis(8 * 80));
    let mut simulation = Simulation::new(&slow).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(slow.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(log.pings["phone-1"].as_millis(), 16);

    assert!(with("{n6: {rate: 1Gbps}}").has_limits());
    assert!(with("{n6: {delay: 1s}}").has_limits());
}

/// Nothing is different if a file spells out what holds anyway.
#[test]
fn the_usual_limits_are_no_limits_of_their_own() {
    let parse = |yaml: &str| Scenario::parse(yaml).unwrap();
    let with = |own: &str| {
        let yaml = EXAMPLE.replacen("    central:\n", &format!("    central:\n{own}"), 1);
        parse(&yaml.replacen("\ngnbs:\n", &format!("\n{SECTION}\ngnbs:\n"), 1)).hash()
    };
    let same = "      limits: {links: {n4: {delay: 6ms}}}\n";
    assert_eq!(with(same), with(""));
    assert_ne!(with(&same.replace("6ms", "5ms")), with(""));

    // Nor if a gNB says what holds for this UPF anyway.
    let west = |n3: &str| {
        let own = format!("  west:\n    limits: {{links: {{n2: {{delay: 1ms}}{n3}}}}}\n");
        let yaml = EXAMPLE.replacen("  west:\n", &own, 1);
        let upf = "    central:\n      limits: {links: {n3: {delay: 9ms}}}\n";
        parse(&yaml.replacen("    central:\n", upf, 1))
    };
    let links = |scenario: &Scenario| {
        let upfs = scenario.network.upfs.values();
        let own = upfs.filter_map(|upf| upf.limits.as_ref());
        own.map(|own| own.n3_to.len()).sum::<usize>()
    };
    assert_eq!(links(&west("")), 0);
    assert_eq!(links(&west(", n3: {delay: 9ms}")), 0);
    assert_eq!(links(&west(", n3: {delay: 8ms}")), 1);
}
