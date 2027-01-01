//! Servers that fail, and what apps do about it, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

/// What phones report, with the millisecond, under their names.
#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    all: Vec<(String, u128, ue::Event)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(report)) = event.kind {
            let name = self.names[&event.node].clone();
            let at = event.time.since(Time::ZERO).as_millis();
            self.all.push((name, at, report.clone()));
        }
    }
}

impl Log {
    /// In which seconds phones whose names begin like this reported such a thing.
    fn times(&self, phones: &str, is_meant: impl Fn(&ue::Event) -> bool) -> Vec<u64> {
        let all = self
            .all
            .iter()
            .filter(|(name, ..)| name.starts_with(phones));
        all.filter(|(.., report)| is_meant(report))
            .map(|(_, at, _)| u64::try_from(at / 1000).unwrap())
            .collect()
    }
}

const fn registers(report: &ue::Event) -> bool {
    matches!(report, ue::Event::Registered { .. })
}

const fn misses_answer(report: &ue::Event) -> bool {
    matches!(report, ue::Event::NoAnswer { .. })
}

const fn is_answered(report: &ue::Event) -> bool {
    matches!(report, ue::Event::AnswersAgain { .. })
}

const fn misbehaves(report: &ue::Event) -> bool {
    matches!(report, ue::Event::Misbehaves(_))
}

const fn opens(report: &ue::Event) -> bool {
    matches!(report, ue::Event::SessionOpened { .. })
}

/// Runs the network with these keys for half an hour. Returns what the phones did, and how the network is at the end.
fn run(rest: &str) -> (Log, Simulation) {
    let yaml = format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], servers: {{cloud: {{}}}}}}
gnbs: {{town: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: 10s}}}}
phones: {{}}
capture: {{interfaces: []}}
stop: {{at: 30min}}
{rest}"
    );
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    (log, simulation)
}

/// A group of ten with these keys, and a stream with these.
fn group(name: &str, first: u32, keys: &str, stream: &str) -> String {
    format!(
        "  {name}: {{count: 10, first_supi: imsi-99970000000{first:04}, gnbs: [town], open_session_after: 1s, {keys} \
         traffic: {{state: {{every: 1min, first: random, uplink: {{size: 200B}}, downlink: {{size: 100B}}, \
         {stream}}}}}}}\n"
    )
}

fn phones(simulation: &Simulation) -> Vec<&ue::Phone> {
    let nodes = simulation.names.keys();
    let phones = nodes.filter_map(|node| match simulation.sim.node(*node) {
        Some(AnyNode::Phone(phone)) => Some(&**phone),
        _ => None,
    });
    phones.collect()
}

const START: &str = "timeline:\n  start: {at: 1s, who: [a, b], do: register}\n";

/// The same outage leads to no registration of patient and stubborn devices, and to one of each broken one in each
/// minute. All of them go on when it is over.
#[test]
fn only_broken_devices_register_again_and_again() {
    let groups = [
        group("a", 1, "", "on_failure: broken"),
        group("b", 1001, "", "on_failure: stubborn"),
        group("c", 2001, "", "session: 1"),
    ];
    let (log, simulation) = run(&format!(
        "groups:\n{}timeline:\n  start: {{at: 1s, who: [a, b, c], do: register}}\n  \
         outage: {{at: 5min, for: 10min, who: internet, do: fail}}\n",
        groups.concat()
    ));
    assert_eq!(log.times("b-", registers).len(), 10);
    assert_eq!(log.times("c-", registers).len(), 10);
    let broken = log.times("a-", registers);
    for minute in 7..15 {
        let is_then = |at: &&u64| (60 * minute..60 * (minute + 1)).contains(*at);
        assert_eq!(broken.iter().filter(is_then).count(), 10, "{minute}");
    }
    assert_eq!(broken.iter().filter(|at| **at > 960).count(), 0);
    assert_eq!(log.times("b-", misbehaves).len(), 0);
    assert_eq!(log.times("c-", misbehaves).len(), 0);
    for group in ["a-", "b-", "c-"] {
        assert_ne!(log.times(group, misses_answer), [] as [u64; 0]);
    }
    // Whoever did not give up gets an answer soon.
    for group in ["a-", "b-"] {
        let found = log.times(group, is_answered);
        assert_eq!(found.len(), 10, "{group}");
        assert!(found.iter().all(|at| (900..=960).contains(at)), "{found:?}");
    }
    let phones = phones(&simulation);
    assert!(
        phones
            .iter()
            .all(|phone| phone.data_sessions().count() == 1)
    );
}

/// Each app has its own server.
#[test]
fn a_server_fails_alone() {
    let groups = [
        group("a", 1, "server: cloud,", "on_failure: stubborn"),
        group("b", 1001, "", "on_failure: stubborn"),
    ];
    for (server, fails, goes_on) in [("cloud", "a-", "b-"), ("internet", "b-", "a-")] {
        let (log, _) = run(&format!(
            "groups:\n{}{START}  outage: {{at: 5min, for: 2min, who: {server}, do: fail}}\n",
            groups.concat()
        ));
        assert_ne!(log.times(fails, misses_answer), [] as [u64; 0]);
        assert_eq!(log.times(goes_on, misses_answer).len(), 0);
    }
}

/// A server that is slower than an app waits looks as if it did not answer, until its answers come.
#[test]
fn an_app_only_notices_answers_that_are_too_late() {
    let groups = [
        group("a", 1, "", "on_failure: {like: patient, answer_within: 4s}"),
        group(
            "b",
            1001,
            "",
            "on_failure: {like: patient, answer_within: 20s}",
        ),
    ];
    let (log, simulation) = run(&format!(
        "groups:\n{}{START}  slow: {{at: 5min, for: 5min, who: internet, do: answer_late, by: 8s}}\n",
        groups.concat()
    ));
    assert!(log.times("a-", misses_answer).len() > 10);
    assert!(log.times("a-", is_answered).len() > 10);
    assert_eq!(log.times("b-", misses_answer).len(), 0);
    // Late, but nothing is lost.
    assert!(
        simulation.outcome().1.is_empty(),
        "{:?}",
        simulation.outcome().1
    );
}

/// A modem that restarts closes all data sessions of the phone, and gets all of them back.
#[test]
fn a_restart_brings_all_sessions_back() {
    let (log, simulation) = run("groups:
  a:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [town]
    open_session_after: 1s
    traffic:
      state: {every: 1min, uplink: {size: 200B}, downlink: {size: 100B}, on_failure: broken}
timeline:
  start: {at: 1s, who: a, do: register}
  second: {at: 1min, who: a, do: open_session, session: 2}
  outage: {at: 5min, for: 4min, who: internet, do: fail}
");
    // At the beginning two, and two for each restart.
    let restarts = log.times("a-", misbehaves).len();
    assert!(restarts >= 3, "{restarts}");
    assert_eq!(log.times("a-", opens).len(), 2 + 2 * restarts);
    let phones = phones(&simulation);
    assert!(
        phones
            .iter()
            .all(|phone| phone.data_sessions().count() == 2)
    );
}

/// The network takes the phone out while its modem restarts again and again. The timeline has the last word.
#[test]
fn a_phone_that_leaves_stays_away() {
    let (log, simulation) = run(&format!(
        "groups:\n{}{}timeline:\n  start: {{at: 1s, who: [a, b], do: register}}\n  \
         outage: {{at: 5min, who: internet, do: fail}}\n  leave: {{at: 8min, who: a, do: deregister, over: 1min}}\n",
        group("a", 1, "", "on_failure: broken"),
        group(
            "b",
            1001,
            "",
            "on_failure: {like: broken, each_try: reopen_session}"
        ),
    ));
    assert!(log.times("a-", registers).iter().all(|at| *at < 540));
    let online = phones(&simulation)
        .into_iter()
        .filter(|phone| phone.is_registered());
    assert_eq!(online.count(), 10);
    // Those that only reopen their sessions go on with that.
    assert!(
        log.times("b-", opens)
            .iter()
            .filter(|at| **at > 1000)
            .count()
            > 50
    );
}

/// The UPF learns later than the phone that a data session is open. It keeps what comes for the phone until then, or an app
/// that asks at once would never get an answer.
#[test]
fn apps_get_answers_again_if_messages_of_the_core_take_time() {
    let reopens = "on_failure: {like: patient, each_try: reopen_session}";
    let groups = [
        group("a", 1, "", "on_failure: broken"),
        group("b", 1001, "", reopens),
    ];
    for link in ["n2", "n4", "sbi"] {
        let (log, _) = run(&format!(
            "limits: {{links: {{{link}: {{delay: 1ms}}}}}}\ngroups:\n{}{START}  \
             outage: {{at: 5min, for: 1min, who: internet, do: fail}}\n",
            groups.concat()
        ));
        for group in ["a-", "b-"] {
            assert_eq!(log.times(group, is_answered).len(), 10, "{link} {group}");
            let misses = log.times(group, misses_answer);
            assert!(misses.iter().all(|at| *at < 400), "{link} {misses:?}");
        }
    }
}

/// The timeline can't know that an app is just closing or opening the session again, so that changes nothing.
#[test]
fn a_step_can_close_a_session_while_an_app_reopens_it() {
    let stream = "on_failure: {like: patient, each_try: reopen_session, random_part: \"0%\"}";
    let scenario = |close: &str| {
        let group =
            "a: {count: 1, first_supi: imsi-999700000000001, gnbs: [town], open_session_after: 1s";
        format!(
            "limits: {{links: {{n2: {{delay: 5ms}}}}}}\ngroups:\n  {group}, traffic: {{state: {{every: 1min, \
             uplink: {{size: 200B}}, downlink: {{size: 100B}}, {stream}}}}}}}\ntimeline:\n  \
             start: {{at: 1s, who: a, do: register}}\n  \
             outage: {{at: 90s, for: 2min, who: internet, do: fail}}\n{close}"
        )
    };
    let (log, _) = run(&scenario(""));
    let is_closed = |report: &ue::Event| matches!(report, ue::Event::SessionClosed { .. });
    let closed = log.all.iter().find(|(.., report)| is_closed(report));
    let (_, closed, _) = closed.unwrap();
    for later in 0..80 {
        let at = closed - 50 + later;
        let step = format!("  close: {{at: {at}ms, who: a, do: close_session}}\n");
        let (log, simulation) = run(&scenario(&step));
        let fails = |report: &ue::Event| matches!(report, ue::Event::SessionNotClosed { .. });
        assert_eq!(log.times("a-", fails), [] as [u64; 0], "{later}");
        assert_eq!(phones(&simulation)[0].data_sessions().count(), 0, "{later}");
    }
}
