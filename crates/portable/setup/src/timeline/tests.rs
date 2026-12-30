//! Tests of who is told what and when, without a network that does anything about it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rusty_core_node::{EventId, NodeId, Time};
use rusty_core_scenario::Scenario;
use rusty_core_sim::{Action, Hook, Incident, Nodes};
use rusty_core_types::PduSessionId;
use rusty_core_ue::{Command, Traffic};

use crate::{AnyNode, Event, Message, Simulation, StepEvent, simulation::phone_node};

const TWO_GROUPS: &str = include_str!("../../../../../scenarios/two-groups.yaml");
const TRAFFIC: &str = include_str!("../../../../../scenarios/traffic.yaml");

/// What happens in the timeline of a scenario.
struct Run {
    told: Vec<Told>,
    said: Vec<(Duration, StepEvent)>,
    /// The steps that restart or disconnect a node, with its name.
    struck: Vec<(Duration, String)>,
    /// The steps that disconnect a gNB, and whether the AMF is told.
    cut: Vec<(Duration, String, bool)>,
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

    fn all(&self) -> Box<dyn Iterator<Item = (NodeId, &AnyNode)> + '_> {
        Box::new(std::iter::empty())
    }
}

impl Run {
    fn new(yaml: &str) -> Self {
        let scenario = Scenario::parse(yaml).expect("a valid scenario");
        let simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut hook = simulation.sim.hook().clone();
        let end = Time::ZERO.after(scenario.stop.at);
        let mut run = Self {
            told: Vec::new(),
            said: Vec::new(),
            struck: Vec::new(),
            cut: Vec::new(),
        };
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
                    run.said.push((now.since(Time::ZERO), said));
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
                Some(Action::Strike {
                    node, cause, event, ..
                }) => {
                    if let Incident::Disconnect { tells_other, .. } = event {
                        let step = steps[&cause.expect("a step says so")].clone();
                        run.cut.push((now.since(Time::ZERO), step, tells_other));
                    }
                    let name = simulation.names[&node].clone();
                    run.struck.push((now.since(Time::ZERO), name));
                }
                None => {}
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

    /// Who does this step, in this order.
    fn who(&self, step: &str) -> Vec<&str> {
        let told = self.told.iter().filter(|told| told.step == step);
        told.map(|told| &*told.phone).collect()
    }

    /// When how many did this step, in milliseconds, and in which round and stage.
    fn rows(&self, step: &str) -> Vec<(u128, u32, u32, Option<usize>)> {
        let said = self
            .said
            .iter()
            .filter(|(_, said)| said.step().step == step);
        let rows = said.filter_map(|(at, said)| {
            let (round, stage, members) = match *said {
                StepEvent::Began { members, .. } => (1, 1, members),
                StepEvent::NextRound { round, members, .. } => (round, 1, members),
                StepEvent::NextStage { stage, members, .. } => (1, stage, Some(members)),
                StepEvent::Undone(_)
                | StepEvent::NeverBegan { .. }
                | StepEvent::CutShort { .. } => return None,
            };
            Some((at.as_millis(), round, stage, members))
        });
        rows.collect()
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
                Message::Command(Command::StartTraffic { .. }) => "start_traffic",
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

/// An AMF that restarts at the same moment never had the association, no matter which of the two
/// comes first. But that has to be the AMF, and not only a step that could be for it.
#[test]
fn the_amf_hears_of_a_lost_gnb_unless_it_restarts_then() {
    let mut found = BTreeMap::<_, BTreeSet<_>>::new();
    for zap in [
        "at: 5s, who: amf",
        "at: 5s, who: smf",
        "at: 5s, who: {of: [amf, smf], share: \"50%\"}",
        "at: 5s, who: {of: [smf, amf], count: 1}",
        "at: 5s, who: {of: [smf, amf], count: 1}, gap: 1s",
        "at: 5s, who: [amf, smf], gap: 1s",
        "at: 5s, who: [smf, amf], gap: 1s",
        "at: 4s, who: [smf, amf], gap: 1s",
        "at: 5s, who: [amf, smf], over: 1s",
        "at: 5s, who: [amf, smf], stages: [{count: 1}, {count: 2, wait: 2s}]",
        "at: 3s, who: [amf, smf], stages: [{count: 1}, {count: 2, wait: 2s}]",
        "at: 3s, who: [amf, smf], stages: [{count: 1}, {count: 2, wait: 2s, over: 1s}]",
        "at: 3s, who: {of: [amf, smf], count: 1}, every: 2s",
        "at: 3s, who: [smf, amf], gap: 1s, every: 2s",
    ] {
        for (name, seed) in ["a", "z"]
            .iter()
            .flat_map(|name| (1..9).map(move |seed| (name, seed)))
        {
            let steps = format!(
                "timeline:\n  m: {{at: 5s, who: gnb-1, do: disconnect}}\n  \
                 {name}: {{{zap}, do: restart}}\n"
            );
            let yaml = edited(TWO_GROUPS, "timeline:\n", &steps);
            let run = Run::new(&edited(&yaml, "seed: 1", &format!("seed: {seed}")));
            let at = Duration::from_secs(5);
            let restarts = run.struck.contains(&(at, "amf".to_owned()));
            let mut cut = run.cut.iter().filter(|(_, step, _)| step == "m");
            assert_eq!(
                cut.next(),
                Some(&(at, "m".to_owned(), !restarts)),
                "{name}: {zap}, {seed}"
            );
            found.entry(zap).or_default().insert(restarts);
        }
    }
    // Chance decides, so both happen.
    let both = found.values().filter(|found| found.len() == 2);
    assert_eq!(both.count(), 6, "{found:?}");
}

/// Phones that come back shortly before the end do what there is still time for.
#[test]
fn a_late_registration_leads_to_less() {
    let again = |at: &str| {
        let steps = format!(
            "timeline:\n  zz-leave: {{at: 20s, who: cameras, do: deregister}}\n  \
             zz-return: {{at: {at}, who: cameras, do: register}}\n"
        );
        let told = Run::new(&edited(TRAFFIC, "timeline:\n", &steps)).of("cameras-1");
        let late = told.into_iter().filter(|(at, _)| *at > 20_000);
        late.map(|(_, word)| word).collect::<Vec<_>>()
    };
    // They open their sessions after one second.
    assert_eq!(
        again("27999ms"),
        ["register", "open_session", "start_traffic"]
    );
    assert_eq!(again("28s"), ["register", "open_session"]);
    assert_eq!(again("28999ms"), ["register", "open_session"]);
    assert_eq!(again("29s"), ["register"]);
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

/// [`TWO_GROUPS`], in which nobody does anything but these steps, for a minute.
fn only(steps: &str) -> String {
    let (before, after) = TWO_GROUPS.split_once("timeline:\n").unwrap();
    let (_, after) = after.split_once("\n\n").unwrap();
    format!("{before}timeline:\n{steps}\n\n{after}").replace("at: 10s", "at: 60s")
}

fn many(count: u32, steps: &str) -> String {
    let yaml = only(steps).replace("count: 20", &format!("count: {count}"));
    yaml.replace("imsi-999700000001001", "imsi-999700000009001")
}

/// With 4,000 phones, 80% are 3,200, give or take 25 (one standard deviation).
#[test]
fn a_share_is_a_chance_for_each_phone() {
    let share = |count: u32, step: &str, share: u32| {
        let steps =
            format!("  {step}: {{at: 1s, who: {{of: people, share: \"{share}%\"}}, do: ping}}");
        let run = Run::new(&many(count, &steps));
        let who = run.who(step).into_iter().map(str::to_owned);
        who.collect::<BTreeSet<_>>()
    };
    let most = share(4000, "a", 80);
    assert!((3075..=3325).contains(&most.len()), "{}", most.len());
    assert_eq!(share(4000, "a", 100).len(), 4000);
    // A larger share has all of a smaller one.
    let half = share(4000, "a", 50);
    assert!(half.is_subset(&most));
    // The name of a step decides who it is.
    assert_ne!(share(4000, "b", 50), half);

    // New phones change nothing for the others.
    let number = |phone: &String| -> u32 { phone["people-".len()..].parse().unwrap() };
    let mut before = most;
    before.retain(|phone| number(phone) <= 3000);
    assert_eq!(share(3000, "a", 80), before);
}

/// Changing this changes who does what in every run with a share, so do it only on purpose and
/// say so in the changelog. Computed with `sha256sum`.
#[test]
fn a_share_has_the_same_phones_in_every_version() {
    let steps = "  a: {at: 1s, who: {of: people, share: \"20%\"}, do: ping}";
    assert_eq!(
        Run::new(&only(steps)).who("a"),
        ["people-6", "people-10", "people-14"]
    );
}

#[test]
fn a_count_is_exact() {
    let count = |count: u32, all: u32| {
        let steps = format!("  a: {{at: 1s, who: {{of: people, count: {count}}}, do: ping}}");
        let run = Run::new(&many(all, &steps));
        let who = run.who("a").into_iter().map(str::to_owned);
        who.collect::<BTreeSet<_>>()
    };
    let seven = count(7, 20);
    assert_eq!(seven.len(), 7);
    assert_eq!(count(20, 20).len(), 20);
    assert!(seven.is_subset(&count(8, 20)));
    // One more phone takes the place of one other at most.
    let with_another: Vec<_> = (21..60).map(|all| count(7, all)).collect();
    let mut before = &seven;
    for next in &with_another {
        assert!(before.difference(next).count() <= 1);
        assert_eq!(next.len(), 7);
        before = next;
    }
    assert_ne!(*before, seven);
}

#[test]
fn a_list_queues_in_its_order() {
    let run = Run::new(&only(
        "  a: {at: 1s, who: [sensors-2, people-1, sensors-1], do: ping, gap: 1s}\n  \
         b: {at: 1s, who: [gnb-2, gnb-1], do: disconnect, gap: 500ms}",
    ));
    assert_eq!(run.who("a"), ["sensors-2", "people-1", "sensors-1"]);
    let at: Vec<_> = run.told.iter().map(|told| told.at.as_secs()).collect();
    assert_eq!(at, [1, 2, 3]);
    let struck = [(1000, "gnb-2"), (1500, "gnb-1")];
    let struck = struck.map(|(at, name)| (Duration::from_millis(at), name.to_owned()));
    assert_eq!(run.struck, struck);
    assert_eq!(run.rows("b"), [(1000, 1, 1, Some(2))]);
}

#[test]
fn a_step_can_choose_by_who_did_another_one() {
    let run = Run::new(&only(
        "  a: {at: 1s, who: {of: people, count: 8}, do: ping, over: 1s}\n  \
         b: {at: 1500ms, who: {step: a}, do: ping}\n  \
         c: {at: 3s, who: {step: a}, do: ping}\n  \
         d: {at: 3s, who: {of: [people, sensors-1], except: a}, do: ping}\n  \
         e: {at: 3s, who: {step: a, except: b, share: \"50%\"}, do: ping}",
    ));
    let who = |step| run.who(step).into_iter().collect::<BTreeSet<_>>();
    let (first, by_then) = (who("a"), who("b"));
    // Not all of them had begun it by then.
    assert!(
        by_then.len() < 8 && by_then.is_subset(&first),
        "{by_then:?}"
    );
    assert!(!by_then.is_empty());
    assert_eq!(who("c"), first);
    let others = who("d");
    assert_eq!(others.len(), 13);
    assert!(others.contains("sensors-1") && others.is_disjoint(&first));
    let late: BTreeSet<_> = first.difference(&by_then).copied().collect();
    assert!(who("e").is_subset(&late));
}

#[test]
fn stages_reach_more_and_more() {
    let run = Run::new(&many(
        1000,
        "  a: {at: 1s, who: people, do: ping, stages: [{share: \"1%\"}, \
         {share: \"10%\", wait: 2s, over: 1s}, {share: \"100%\", wait: 3s, gap: 1ms}]}\n  \
         b: {at: 1s, who: people, do: ping, stages: [{count: 3}, {count: 10, wait: 1s}]}",
    ));
    let rows = run.rows("a");
    let members: Vec<_> = rows.iter().map(|row| row.3.unwrap()).collect();
    let [first, second, third] = members[..] else {
        panic!("{rows:?}")
    };
    assert!((1..=20).contains(&first), "{first}");
    assert!((60..=130).contains(&(first + second)), "{second}");
    assert_eq!(first + second + third, 1000);
    let when: Vec<_> = rows.iter().map(|row| (row.0, row.2)).collect();
    assert_eq!(when, [(1000, 1), (3000, 2), (6000, 3)]);
    // Everybody does it once.
    assert_eq!(run.who("a").iter().collect::<BTreeSet<_>>().len(), 1000);
    assert_eq!(run.who("a").len(), 1000);
    let at = |place: usize| {
        let told = run.told.iter().filter(|told| told.step == "a");
        told.map(|told| told.at).nth(place).unwrap()
    };
    assert_eq!(at(first - 1), Duration::from_secs(1));
    let range = Duration::from_secs(3)..Duration::from_secs(4);
    assert!(range.contains(&at(first)) && range.contains(&at(first + second - 1)));
    assert!(at(first) < at(first + second - 1));
    assert_eq!(at(first + second), Duration::from_secs(6));
    let queue = Duration::from_millis(u64::try_from(third - 1).unwrap());
    assert_eq!(at(999), Duration::from_secs(6) + queue);

    let expected = [(1000, 1, 1, Some(3)), (2000, 1, 2, Some(7))];
    assert_eq!(run.rows("b"), expected);
    assert_eq!(run.who("b").iter().collect::<BTreeSet<_>>().len(), 10);
}

#[test]
fn a_step_repeats_with_the_same_phones() {
    let run = Run::new(&only(
        "  a: {at: 1s, who: {of: people, share: \"50%\"}, do: ping, over: 1s, every: 20s}\n  \
         b: {at: 1s, who: people-1, do: ping, every: 1s, times: 3}\n  \
         c: {at: 0s, who: gnb-2, do: restart, every: 30s}",
    ));
    let rows = run.rows("a");
    let members = rows[0].3;
    let expected = [1, 21, 41].iter().zip(1..);
    let expected = expected.map(|(at, round)| (at * 1000, round, 1, members));
    assert!(rows.iter().copied().eq(expected), "{rows:?}");
    let members = members.unwrap();
    let of_a = run.told.iter().filter(|told| told.step == "a");
    let of_a: Vec<_> = of_a.map(|told| (&*told.phone, told.at)).collect();
    let rounds: Vec<BTreeMap<_, _>> = of_a
        .chunks(members)
        .map(|round| round.iter().copied().collect())
        .collect();
    let [first, second, third] = &rounds[..] else {
        panic!("{rounds:?}")
    };
    assert!(first.keys().eq(second.keys()) && first.keys().eq(third.keys()));
    // The random times are new in each round.
    let later = |by| move |at: &Duration| *at + Duration::from_secs(by);
    assert!(!first.values().map(later(20)).eq(second.values().copied()));

    let when: Vec<_> = run.rows("b").iter().map(|row| (row.0, row.1)).collect();
    assert_eq!(when, [(1000, 1), (2000, 2), (3000, 3)]);
    // The run stops at 60 s, before the third.
    let struck: Vec<_> = run.struck.iter().map(|(at, _)| at.as_secs()).collect();
    assert_eq!(struck, [0, 30]);
}

/// A phone that misbehaves does so by itself, so this is one round.
#[test]
fn a_phone_is_told_once_to_misbehave() {
    let run = Run::new(&only(
        "  a: {at: 1s, who: people, do: flood, every: 1s, times: 3}",
    ));
    assert_eq!(run.rows("a"), [(1000, 1, 1, Some(20))]);
    assert_eq!(run.who("a").len(), 20);
}

#[test]
fn what_a_link_suffers_repeats() {
    let run = Run::new(&only(
        "  a: {at: 1s, who: {interface: n2}, do: drop, for: 2s, every: 20s}",
    ));
    let said: Vec<_> = run
        .said
        .iter()
        .map(|(at, said)| (at.as_secs(), matches!(said, StepEvent::Undone(_))))
        .collect();
    let expected = [1, 21, 41].map(|at| [(at, false), (at + 2, true)]);
    assert_eq!(said, expected.concat());
    assert_eq!(run.rows("a")[0], (1000, 1, 1, None));
}

/// The seed draws it once, and the table says what it was.
#[test]
fn a_stage_can_wait_for_a_random_time() {
    let steps = "timeline:
  part: {at: 6s, who: people, do: ping,
         stages: [{count: 5}, {count: 20, wait: {from: 100ms, to: 900ms}}]}
  then: {after: part, who: people-1, do: ping}";
    let yaml = edited(TWO_GROUPS, "timeline:", steps);
    let waits = [1, 2, 3].map(|seed| {
        let run = Run::new(&edited(&yaml, "seed: 1", &format!("seed: {seed}")));
        let (at, wait) = run
            .said
            .iter()
            .find_map(|(at, said)| match said {
                StepEvent::NextStage { wait_ns, .. } => Some((*at, wait_ns.unwrap())),
                _ => None,
            })
            .unwrap();
        let wait = Duration::from_nanos(wait);
        assert!((Duration::from_millis(100)..Duration::from_millis(900)).contains(&wait));
        assert_eq!(at, Duration::from_secs(6) + wait);
        assert_eq!(run.rows("then")[0].0, at.as_millis());
        wait
    });
    assert!(waits[0] != waits[1] && waits[1] != waits[2], "{waits:?}");
}

/// A step without `who` is for all who did the one before, whoever that was.
#[test]
fn a_step_can_follow_whoever_did_another() {
    let steps = "timeline:
  some: {at: 6s, who: {of: people, share: \"50%\"}, do: ping, over: 1s}
  each: {each_after: some, wait: 1s, do: ping, over: 500ms}";
    let run = Run::new(&edited(TWO_GROUPS, "timeline:", steps));
    let [some, each] = ["some", "each"].map(|step| {
        let own = run.told.iter().filter(|told| told.step == step);
        own.map(|told| (told.phone.clone(), told.at))
            .collect::<BTreeMap<_, _>>()
    });
    assert!((1..20).contains(&some.len()), "{}", some.len());
    assert!(some.keys().eq(each.keys()));
    let waits = some
        .values()
        .zip(each.values())
        .map(|(one, two)| two.saturating_sub(*one));
    let second = Duration::from_secs(1);
    assert!(
        waits
            .clone()
            .all(|wait| (second..second * 3 / 2).contains(&wait))
    );
}
