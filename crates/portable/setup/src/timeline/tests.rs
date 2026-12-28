//! Tests of who is told what and when, without a network that does anything about it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_scenario::Scenario;
use rusty_core_sim::{Action, Hook, Nodes};
use rusty_core_types::PduSessionId;
use rusty_core_ue::{Command, Traffic};

use crate::{AnyNode, Event, Message, Simulation, simulation::phone_node};

const TWO_GROUPS: &str = include_str!("../../../../../scenarios/two-groups.yaml");
const TRAFFIC: &str = include_str!("../../../../../scenarios/traffic.yaml");

/// What happens in the timeline of a scenario.
struct Run {
    told: Vec<Told>,
}

/// Somebody is told something.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Told {
    at: Duration,
    /// The phone, also if the network is told something about it.
    phone: String,
    message: Message,
    /// The step that says so.
    step: String,
}

/// No step in these tests asks about the nodes.
struct Nobody;

impl Nodes<AnyNode> for Nobody {
    fn node(&self, _: NodeId) -> Option<&AnyNode> {
        None
    }
}

impl Run {
    fn new(yaml: &str) -> Self {
        let scenario = Scenario::parse(yaml).expect("a valid scenario");
        let simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut hook = simulation.sim.hook().clone();
        let end = Time::ZERO.after(scenario.stop.at);
        let mut run = Self { told: Vec::new() };
        let mut next_id = EventId::default();
        let mut steps = BTreeMap::new();
        while let Some(now) = hook.next_time().filter(|now| *now < end) {
            match hook.act(now, &Nobody) {
                Some(Action::Report(report)) => {
                    let Event::Step(said) = report.event else {
                        panic!("{:?}", report.event)
                    };
                    let id = next_id.take_next();
                    steps.insert(id, said.step().step.clone());
                    hook.timeline.said(id);
                }
                Some(Action::Send {
                    cause, to, message, ..
                }) => {
                    let phone = match &message {
                        Message::AmfCommand(rusty_core_amf::Command::Deregister {
                            supi, ..
                        }) => phone_node(*supi),
                        _ => to,
                    };
                    run.told.push(Told {
                        at: now.since(Time::ZERO),
                        phone: simulation.names[&phone].clone(),
                        message,
                        step: steps[&cause.expect("a step says so")].clone(),
                    });
                }
                Some(Action::Strike { .. }) | None => {}
            }
        }
        run
    }

    /// What the phones of this group are told.
    fn of_group(&self, group: &str) -> Vec<&Told> {
        let prefix = format!("{group}-");
        let told = self.told.iter();
        told.filter(|told| told.phone.starts_with(&prefix))
            .collect()
    }

    /// When each phone of a group registers, by its number.
    fn arrivals(&self, group: &str) -> Vec<Duration> {
        let told = self.of_group(group);
        let registers = Message::Command(Command::Register);
        let registers = told.iter().filter(|told| told.message == registers);
        let number = |told: &Told| -> u32 { told.phone[group.len() + 1..].parse().unwrap() };
        let mut arrivals: Vec<_> = registers.map(|told| (number(told), told.at)).collect();
        arrivals.sort_unstable();
        arrivals.into_iter().map(|(_, at)| at).collect()
    }

    /// When one phone is told what, in whole milliseconds.
    fn of(&self, phone: &str) -> Vec<(u128, &'static str)> {
        let told = self.told.iter().filter(|told| told.phone == phone);
        let told = told.map(|told| {
            let word = match told.message {
                Message::Command(Command::Register) => "register",
                Message::Command(Command::Deregister) => "deregister",
                Message::Command(Command::SwitchOff) => "switch_off",
                Message::Command(Command::OpenSession { .. }) => "open_session",
                Message::Command(Command::Misbehave { .. }) => "misbehave",
                Message::AmfCommand(_) => "network_deregister",
                _ => "other",
            };
            (told.at.as_millis(), word)
        });
        told.collect()
    }

    /// The traffic of the phones of a group, and when it starts.
    fn traffic(&self, group: &str) -> BTreeMap<String, (Duration, Traffic, Time)> {
        let told = self.of_group(group).into_iter();
        let traffic = told.filter_map(|told| match &told.message {
            Message::Command(Command::StartTraffic { traffic, until, .. }) => {
                Some((told.phone.clone(), (told.at, *traffic, *until)))
            }
            _ => None,
        });
        traffic.collect()
    }

    /// The phones of a group that send real packets.
    fn real(&self, group: &str) -> BTreeSet<String> {
        let traffic = self.traffic(group).into_iter();
        let real = traffic.filter(|(_, (_, traffic, _))| traffic.real);
        real.map(|(phone, _)| phone).collect()
    }
}

/// The scenario with one piece of text, which must exist, replaced.
fn edited(yaml: &str, from: &str, to: &str) -> String {
    assert!(
        yaml.contains(from),
        "the scenario does not contain {from:?}"
    );
    yaml.replacen(from, to, 1)
}

/// [`TWO_GROUPS`], which goes on for a minute, with these steps for its sensors.
fn sensors(steps: &str) -> String {
    let own = "  sensors-start: {at: 2s, who: sensors, do: register, gap: 100ms}\n";
    edited(TWO_GROUPS, own, steps).replace("at: 10s", "at: 60s")
}

#[test]
fn a_step_spreads_over_the_phones_of_a_group() {
    let start = Duration::from_secs(2);
    let run = Run::new(TWO_GROUPS);
    let steady = run.arrivals("sensors");
    let expected = (0..30).map(|index| start + Duration::from_millis(100) * index);
    assert!(steady.iter().copied().eq(expected), "{steady:?}");

    let together = Run::new(&edited(TWO_GROUPS, ", gap: 100ms", ""));
    assert_eq!(together.arrivals("sensors"), [start; 30]);

    let random = run.arrivals("people");
    let range = Duration::from_secs(1)..Duration::from_secs(9);
    assert!(random.iter().all(|at| range.contains(at)), "{random:?}");
    let different: BTreeSet<_> = random.iter().collect();
    assert_eq!(different.len(), random.len());
    assert!(run.told.is_sorted_by_key(|told| told.at));
}

/// With 4,000 phones, each quarter has 1,000 of them, give or take 27 (one standard
/// deviation).
#[test]
fn random_times_are_spread_evenly() {
    let yaml = edited(TWO_GROUPS, "count: 20", "count: 4000");
    let yaml = yaml.replace("imsi-999700000001001", "imsi-999700000009001");
    let mut quarters = [0_u32; 4];
    for at in Run::new(&yaml).arrivals("people") {
        let quarter = (at.as_secs() - 1) / 2;
        quarters[usize::try_from(quarter).unwrap()] += 1;
    }
    let is_near = |count: &u32| (850..=1150).contains(count);
    assert!(quarters.iter().all(is_near), "{quarters:?}");
}

/// Changing this value changes every run with `over`, so do it only on purpose and
/// say so in the changelog. Computed with `sha256sum`.
#[test]
fn random_times_stay_the_same_between_versions() {
    let first = Run::new(TWO_GROUPS).arrivals("people")[0];
    assert_eq!(first, Duration::from_nanos(1_036_032_344));
}

#[test]
fn a_phone_opens_its_session_after_it_registers() {
    let run = Run::new(TWO_GROUPS);
    let second = run.of("sensors-2");
    assert_eq!(second, [(2100, "register"), (3100, "open_session")]);
    for told in run.of_group("sensors") {
        assert_eq!(told.step, "sensors-start", "{told:?}");
        if let Message::Command(Command::OpenSession { session, .. }) = told.message {
            assert_eq!(session, PduSessionId::new(1).unwrap());
        }
    }

    let without = edited(TWO_GROUPS, "    open_session_after: 1s\n", "");
    let without = Run::new(&without);
    assert_eq!(without.arrivals("sensors").len(), 30);
    assert_eq!(without.of_group("sensors").len(), 30);
}

#[test]
fn changing_one_group_leaves_the_others_as_they_were() {
    let original = Run::new(TWO_GROUPS);
    for (from, to) in [
        ("count: 30", "count: 3"),
        ("imsi-999700000001001", "imsi-999700000005001"),
        ("gap: 100ms", "over: 1s"),
        ("open_session_after: 1s", "open_session_after: 2s"),
        ("sensors", "cameras"),
        ("sensors-start", "cameras-start"),
    ] {
        assert!(TWO_GROUPS.contains(from), "{from}");
        let changed = Run::new(&TWO_GROUPS.replace(from, to));
        assert_eq!(
            changed.of_group("people"),
            original.of_group("people"),
            "{to}"
        );
    }
}

#[test]
fn a_larger_group_keeps_the_times_that_it_had() {
    let larger = Run::new(&edited(TWO_GROUPS, "count: 20", "count: 25"));
    let larger = larger.arrivals("people");
    assert_eq!(larger.len(), 25);
    assert_eq!(larger[..20], Run::new(TWO_GROUPS).arrivals("people"));
}

#[test]
fn the_seed_changes_random_times_and_nothing_else() {
    let (one, two) = (
        Run::new(TWO_GROUPS),
        Run::new(&edited(TWO_GROUPS, "seed: 1", "seed: 2")),
    );
    assert_eq!(one.of_group("sensors"), two.of_group("sensors"));
    assert_ne!(one.arrivals("people"), two.arrivals("people"));
}

#[test]
fn steps_at_the_same_time_are_in_the_order_of_their_names() {
    let phone = "phones:\n  one: {supi: imsi-999700000009000, gnb: gnb-1}";
    let yaml = edited(TWO_GROUPS, "phones: {}", phone);
    let steps = "timeline:\n  r2: {at: 2s, who: one, do: ping}\n  \
                 r1: {at: 2s, who: one, do: register}\n  t: {at: 2s, who: sensors-1, do: ping}";
    let run = Run::new(&edited(&yaml, "timeline:", steps));
    let at_two = |told: &&Told| told.at == Duration::from_secs(2);
    let at_two = run.told.iter().filter(at_two);
    let at_two: Vec<_> = at_two.map(|told| (&*told.step, &*told.phone)).collect();
    let expected = [
        ("r1", "one"),
        ("r2", "one"),
        ("sensors-start", "sensors-1"),
        ("t", "sensors-1"),
    ];
    assert_eq!(at_two, expected);
}

#[test]
fn a_group_can_do_what_a_phone_can() {
    let run = Run::new(&sensors(
        "  a: {at: 2s, who: sensors, do: register, gap: 100ms}\n  \
         b: {at: 20s, who: sensors, do: switch_off}\n  \
         c: {at: 30s, who: sensors, do: register}\n  \
         d: {at: 40s, who: sensors-3, do: deregister, gap: 7s}\n  \
         e: {at: 50s, who: sensors, do: flood, over: 1s}\n",
    ));
    let both = [
        (20_000, "switch_off"),
        (30_000, "register"),
        // It opens a data session after each registration.
        (31_000, "open_session"),
    ];
    let mut second = run.of("sensors-2");
    let mut third = run.of("sensors-3");
    for (told, start) in [(&mut second, 2_100), (&mut third, 2_200)] {
        assert_eq!(
            told[..2],
            [(start, "register"), (start + 1000, "open_session")]
        );
        assert_eq!(told[2..5], both);
        let (at, misbehaves) = told.pop().unwrap();
        assert_eq!(misbehaves, "misbehave");
        assert!((50_000..51_000).contains(&at), "{at}");
    }
    assert_eq!(second.len(), 5);
    // One phone waits for nobody.
    assert_eq!(third[5..], [(40_000, "deregister")]);
}

/// Otherwise it would open a session of a registration that is over, or two in the new one.
#[test]
fn a_phone_opens_no_session_for_a_registration_that_is_over() {
    let opens = |at: &str, action: &str| {
        let run = Run::new(&sensors(&format!(
            "  a: {{at: 2s, who: sensors, do: register}}\n  \
             b: {{at: {at}, who: sensors-1, do: {action}}}\n"
        )));
        assert_eq!(run.of("sensors-2").len(), 2);
        let told = run.of("sensors-1").into_iter();
        let opens = told.filter(|(_, word)| *word == "open_session");
        opens.map(|(at, _)| at).collect::<Vec<_>>()
    };
    for (at, action, expected) in [
        ("2500ms", "register", &[3500][..]),
        ("2500ms", "deregister", &[]),
        ("2500ms", "switch_off", &[]),
        ("2500ms", "network_deregister", &[]),
        ("2500ms", "flood", &[3000]),
        ("3s", "switch_off", &[]),
        ("3s", "register", &[4000]),
        ("3001ms", "register", &[3000, 4001]),
        ("3001ms", "switch_off", &[3000]),
        // The registration wins over a removal at the same moment.
        ("2s", "network_deregister", &[3000]),
    ] {
        assert_eq!(opens(at, action), expected, "{action} at {at}");
    }
}

#[test]
fn traffic_starts_with_the_data_session() {
    let run = Run::new(TRAFFIC);
    for (group, count) in [("people", 20), ("cameras", 4), ("meters", 30)] {
        let traffic = run.traffic(group);
        assert_eq!(traffic.len(), count, "{group}");
        for (phone, (at, _, until)) in traffic {
            assert_eq!(until, Time::from_nanos(29_000_000_000), "{phone}");
            let told = run.told.iter().filter(|told| told.phone == phone);
            let opens = |told: &&Told| {
                matches!(told.message, Message::Command(Command::OpenSession { .. }))
            };
            let opens: Vec<_> = told.filter(opens).map(|told| told.at).collect();
            assert_eq!(opens, [at], "{phone}");
        }
    }
}

/// With 4,000 phones, a tenth is 400, give or take 19 (one standard deviation).
#[test]
fn the_share_of_real_packets_is_kept() {
    let many = |share: &str| {
        let yaml = edited(TRAFFIC, "count: 20", "count: 4000").replace("\"10%\"", share);
        // The other groups need identities that are still free.
        let yaml = yaml.replace("000001001", "000009001");
        Run::new(&yaml.replace("000002001", "000009101")).real("people")
    };
    let tenth = many("\"10%\"");
    assert!((320..=480).contains(&tenth.len()), "{}", tenth.len());
    assert_eq!(many("\"0%\"").len(), 0);
    assert_eq!(many("\"100%\"").len(), 4000);
    // Whoever sends real packets also does with a larger share.
    assert!(tenth.is_subset(&many("\"50%\"")));

    let absent = edited(TRAFFIC, "    real_packets: \"10%\"\n", "");
    assert_eq!(Run::new(&absent).real("people").len(), 20);
}

/// Which phones do so is part of the result of a seed, so change it only on purpose.
/// Computed with Python.
#[test]
fn the_choice_of_phones_stays_the_same_between_versions() {
    let chosen = Run::new(TRAFFIC).real("people");
    assert_eq!(chosen, ["people-13", "people-17"].map(str::to_owned).into());
}

#[test]
fn changing_one_group_leaves_the_traffic_of_the_others() {
    let original = Run::new(TRAFFIC).traffic("people");
    for (from, to) in [
        ("every: 5s", "every: 1ms"),
        ("cameras", "aliens"),
        ("count: 30", "count: 3"),
    ] {
        assert!(TRAFFIC.contains(from), "{from}");
        let changed = Run::new(&TRAFFIC.replace(from, to));
        assert_eq!(changed.traffic("people"), original, "{to}");
    }
}
