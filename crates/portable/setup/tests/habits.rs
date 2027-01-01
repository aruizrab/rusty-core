//! Phones that do one thing after the other by themselves, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

const NETWORK: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  town: {id: 000001/24, tracking_area: "000001"}
phones: {}
capture: {interfaces: []}
"#;

/// What phones do from when on, and what they send.
#[derive(Default)]
struct Log {
    /// The behavior, and the part of the day.
    behaves: BTreeMap<String, Vec<(Duration, String, Option<String>)>>,
    sent: BTreeMap<String, Vec<(Duration, String)>>,
    names: BTreeMap<NodeId, String>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(Event::Phone(report)) = event.kind else {
            return;
        };
        let at = event.time.since(Time::ZERO);
        let name = || self.names[&event.node].clone();
        match report {
            ue::Event::Behaves { behavior, part } => {
                let part = part.as_ref().map(ToString::to_string);
                let all = self.behaves.entry(name()).or_default();
                all.push((at, behavior.to_string(), part));
            }
            ue::Event::BurstSent { stream, .. } => {
                let all = self.sent.entry(name()).or_default();
                all.push((at, stream.to_string()));
            }
            _ => {}
        }
    }
}

/// Runs the network with these keys until the end. Everybody has to get all packets then.
fn run(rest: &str) -> Log {
    run_in(NETWORK, rest)
}

fn run_in(network: &str, rest: &str) -> Log {
    let yaml = format!("{network}{rest}");
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    log
}

const HOUR: Duration = Duration::from_secs(3600);

/// The share of the time that phones spend on each behavior between two moments, in tenths of a percent.
fn shares(log: &Log, from: Duration, to: Duration) -> BTreeMap<&str, u128> {
    let mut spent: BTreeMap<&str, Duration> = BTreeMap::new();
    for turns in log.behaves.values() {
        let ends = turns.iter().skip(1).map(|(at, ..)| *at);
        for ((at, behavior, _), end) in turns.iter().zip(ends.chain([Duration::MAX])) {
            let time = end.min(to).saturating_sub(from.max(*at));
            *spent.entry(behavior).or_default() += time;
        }
    }
    let all: Duration = spent.values().sum();
    let share = |time: Duration| (time.as_nanos() * 1000 + all.as_nanos() / 2) / all.as_nanos();
    spent
        .into_iter()
        .map(|(name, time)| (name, share(time)))
        .collect()
}

/// The shares of a long run are those of the file, in each part of the day.
#[test]
fn phones_spend_their_time_as_the_file_says() {
    let log = run(r#"
starts_at: "10:00"
groups:
  people:
    count: 1000
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    behaviors:
      rest: {lasts: 20min}
      browse: {lasts: 3min}
      stream: {lasts: 15min}
    habits:
      day: {from: "06:00", spend: {rest: "70%", browse: "20%", stream: "10%"}}
      evening: {from: "18:00", spend: {rest: "40%", stream: "60%"}}
timeline:
  start: {at: 0s, who: people, do: register, over: 1s}
stop: {at: 16h}
"#);
    assert_eq!(log.behaves.len(), 1000);
    for (from, to, expected) in [
        (0, 1, [700, 200, 100]),
        (0, 8, [700, 200, 100]),
        (8, 9, [400, 0, 600]),
        (8, 16, [400, 0, 600]),
    ] {
        let found = shares(&log, HOUR * from + Duration::from_secs(5), HOUR * to);
        for (name, expected) in ["rest", "browse", "stream"].into_iter().zip(expected) {
            let found = found.get(name).copied().unwrap_or_default();
            // The first hour has few independent turns for each phone.
            let most = if to - from == 1 { 30 } else { 12 };
            assert!(
                found.abs_diff(expected) <= most,
                "{name} from {from}: {found}"
            );
        }
    }
}

/// Some begin their day earlier than the file says and some later, but nobody by more than it allows.
#[test]
fn a_day_begins_a_little_earlier_or_later() {
    let log = run(r#"
starts_at: "05:00"
groups:
  workers:
    count: 100
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    behaviors: {sleep: {}, work: {traffic: {state: {every: 10min, first: 1s, uplink: {packets: 1, octets: 60}}}}}
    habits:
      night: {from: "22:00", spend: {sleep: "100%"}}
      day: {from: "06:00", spend: {work: "100%"}}
    early_or_late: 30min
timeline:
  start: {at: 0s, who: workers, do: register, over: 1s}
stop: {at: 2h}
"#);
    let begins: Vec<_> = (log.behaves.iter())
        .map(|(phone, turns)| {
            let [(_, sleep, night), (at, work, day)] = &turns[..] else {
                panic!("{turns:?}");
            };
            assert_eq!([sleep, work], ["sleep", "work"]);
            assert_eq!(
                [night.as_deref(), day.as_deref()],
                [Some("night"), Some("day")]
            );
            assert_eq!(log.sent[phone][0].0, *at + Duration::from_secs(1));
            *at
        })
        .collect();
    let half = HOUR / 2;
    assert!(begins.iter().all(|at| (half..=HOUR + half).contains(at)));
    // Spread over all of that.
    let early = begins.iter().filter(|at| **at < half * 3 / 2).count();
    let late = begins.iter().filter(|at| **at > HOUR + half / 2).count();
    assert!(early > 10 && late > 10, "{early} {late}");
}

const PEOPLE: &str = r#"
groups:
  people:
    count: 6
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    behaviors:
      rest: {lasts: 2min}
      chat: {lasts: 1min, traffic: {app: {every: {each_time: {average: 15s}}, uplink: {packets: 1, octets: 90}, downlink: {packets: 2, octets: 200}}}}
      watch: {lasts: 1min, traffic: {tv: {every: 10s, downlink: {rate: 50kbps}}}}
    habits: {always: {spend: {rest: "40%", chat: "40%", watch: "20%"}}}
stop: {at: 30min}
"#;

/// A step wins while it lasts. Before and after it, everything is as without it.
#[test]
fn a_step_only_hides_the_habits() {
    let start = "timeline:\n  start: {at: 0s, who: people, do: register, over: 1s}\n";
    let usual = run(&format!("{PEOPLE}{start}"));
    let [from, to] = [600, 900].map(Duration::from_secs);
    for (does, shows) in [
        ("do: change_traffic, behavior: chat, for: 5min", Some("app")),
        ("do: change_traffic, traffic: none, for: 5min", None),
    ] {
        let log = run(&format!(
            "{PEOPLE}{start}  news: {{at: 10min, who: people, {does}}}\n"
        ));
        for (phone, turns) in &usual.behaves {
            let is_free = |at: Duration| at < from || at > to;
            let same = |turns: &[(Duration, String, Option<String>)]| {
                let turns = turns.iter().filter(|(at, ..)| is_free(*at));
                turns.cloned().collect::<Vec<_>>()
            };
            assert_eq!(same(&log.behaves[phone]), same(turns));
            let bursts = |log: &Log, meanwhile: bool| {
                let sent = log.sent.get(phone).into_iter().flatten();
                let sent = sent.filter(|(at, _)| is_free(*at) != meanwhile);
                sent.cloned().collect::<Vec<_>>()
            };
            assert_eq!(bursts(&log, false), bursts(&usual, false), "{phone}");
            let meanwhile = bursts(&log, true);
            assert_eq!(meanwhile.is_empty(), shows.is_none());
            assert!(
                meanwhile
                    .iter()
                    .all(|(_, stream)| Some(stream.as_str()) == shows)
            );

            // It says what it does meanwhile, and then in which turn it is.
            let at = |time| {
                let found = log.behaves[phone].iter().find(|(at, ..)| *at == time);
                found.map(|(_, behavior, part)| (behavior.as_str(), part.as_deref()))
            };
            let before = turns.iter().rfind(|(at, ..)| *at <= to).unwrap();
            assert_eq!(at(from), shows.map(|_| ("chat", None)));
            assert_eq!(at(to), Some((before.1.as_str(), Some("always"))));
        }
    }
}

/// The turns do not depend on when a phone comes, whether it was away, or who else there is.
#[test]
fn nothing_else_changes_the_turns() {
    let start = "timeline:\n  start: {at: 0s, who: people, do: register, over: 1s}\n";
    let usual = run(&format!("{PEOPLE}{start}"));
    let away = run(&format!(
        "{PEOPLE}{start}  gone: {{at: 5min, who: people, do: vanish, for: 10min}}\n"
    ));
    let late = "timeline:\n  start: {at: 10min, who: people, do: register, over: 1s}\n";
    let late = run(&format!("{}{late}", PEOPLE.replace("count: 6", "count: 4")));
    let since = Duration::from_mins(16);
    for (phone, turns) in &late.behaves {
        let after = |turns: &[(Duration, String, Option<String>)]| {
            let turns = turns.iter().filter(|(at, ..)| *at > since);
            turns.cloned().collect::<Vec<_>>()
        };
        let expected = after(&usual.behaves[phone]);
        assert!(expected.len() > 1, "{phone}");
        assert_eq!(after(turns), expected);
        assert_eq!(after(&away.behaves[phone]), expected);
    }
}

/// A phone is about to send when its turn ends, but has no connection yet. It still does.
#[test]
fn what_waits_for_a_connection_outlasts_the_turn() {
    let town = r#"tracking_area: "000001""#;
    let network = NETWORK.replace(town, &format!("{town}, inactivity_timer: 5s"));
    let log = run_in(
        &network,
        r#"
starts_at: "10:00"
groups:
  people:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    behaviors:
      work: {traffic: {mail: {every: 58800ms, uplink: {packets: 1, octets: 100}}}}
      rest: {}
    habits:
      morning: {from: "10:00", spend: {work: "100%"}}
      later: {from: "10:01", spend: {rest: "100%"}}
timeline:
  join: {at: 0s, who: people, do: register}
  slow: {at: 30s, who: {interface: n2}, do: delay, by: 200ms}
stop: {at: 120s}
"#,
    );
    let sent: Vec<_> = log.sent["people-1"].iter().map(|(at, _)| *at).collect();
    let minute = Duration::from_mins(1);
    assert!(
        matches!(sent[..], [at] if (minute..minute + Duration::from_secs(1)).contains(&at)),
        "{sent:?}"
    );
}
