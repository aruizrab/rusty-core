//! Slices that take only so many phones and data sessions (TS 23.501 §5.15.11), through the whole core, against
//! `scenarios/full-slice.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_amf as amf;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_nsacf as nsacf;
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf as smf;
use rusty_core_types::{PduSessionId, Supi, collections::BTreeSet};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/full-slice.yaml");
const LIMITS: &str = "  nsacf:\n    slices:\n      \"2\": {phones: 6, sessions: 8}\n";

#[derive(Default)]
struct Log {
    /// The most phones and sessions in the slice at one time.
    most: [usize; 2],
    /// The phones that found it full.
    turned_away: BTreeSet<Supi>,
    /// The phones that got into it, now or earlier.
    admitted: BTreeSet<Supi>,
    /// The phones that got no session, also if they asked more than once.
    sessions_refused: BTreeSet<Supi>,
    /// How many phones and sessions went on without an answer.
    not_counted: [usize; 2],
    messages: usize,
    /// Which data sessions phones lost when they got into the slice after all, and which of them they opened again.
    moved: [BTreeSet<(NodeId, PduSessionId)>; 2],
    /// How often a phone got the slice while it was registered.
    returned: usize,
    /// The phones that are registered now.
    registered: BTreeSet<NodeId>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Reported(Event::Nsacf(nsacf::Event::Admitted { member, count, .. })) => {
                let most = &mut self.most[usize::from(member.session.is_some())];
                *most = (*most).max(*count);
                self.admitted.insert(member.supi);
            }
            EventKind::Reported(Event::Nsacf(nsacf::Event::Full { member, .. })) => {
                if member.session.is_some() {
                    self.sessions_refused.insert(member.supi);
                } else {
                    self.turned_away.insert(member.supi);
                }
            }
            EventKind::Reported(Event::Amf(amf::Event::SlicesNotCounted(_))) => {
                self.not_counted[0] += 1;
            }
            EventKind::Reported(Event::Amf(amf::Event::SlicesChanged { allowed, .. })) => {
                self.returned += usize::from(allowed.contains(&"2".parse().unwrap()));
            }
            EventKind::Reported(Event::Smf(smf::Event::DataSessionNotCounted { .. })) => {
                self.not_counted[1] += 1;
            }
            EventKind::Reported(Event::Phone(ue::Event::Registered { .. })) => {
                self.registered.insert(event.node);
            }
            EventKind::Reported(Event::Phone(ue::Event::WillOpenAgain { session, .. })) => {
                self.moved[0].insert((event.node, *session));
            }
            EventKind::Reported(Event::Phone(ue::Event::SessionOpened { session, .. })) => {
                let place = (event.node, *session);
                if self.moved[0].contains(&place) {
                    self.moved[1].insert(place);
                }
            }
            EventKind::Sent { message, .. }
                if matches!(message.with_keys(), Message::Nnsacf(_)) =>
            {
                self.messages += 1;
            }
            _ => {}
        }
    }
}

/// Runs a scenario to its end, and says what is wrong then.
fn run(yaml: &str) -> (Log, Vec<String>) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    let (_, wrong) = simulation.outcome();
    (log, wrong)
}

fn with_step(step: &str) -> String {
    EXAMPLE.replace("timeline:\n", &format!("timeline:\n  {step}\n"))
}

#[test]
fn a_full_slice_takes_others_when_some_have_left() {
    let (log, wrong) = run(EXAMPLE);
    assert_eq!(wrong, Vec::<String>::new());
    assert_eq!(log.most, [6, 8]);
    assert_eq!(log.registered.len(), 10);
    assert_eq!(log.turned_away.len(), 4);
    // Four of the first six, and one that got in later.
    assert_eq!(log.sessions_refused.len(), 5);
    // Two of the four are not among those who left, and got in later.
    assert_eq!(log.turned_away.intersection(&log.admitted).count(), 2);
}

/// They had them in their default slice, which they lose.
#[test]
fn phones_that_got_in_later_open_their_sessions_again() {
    let (log, wrong) = run(&EXAMPLE.replace(", sessions: 8", ""));
    assert_eq!(wrong, Vec::<String>::new());
    let [lost, back] = log.moved;
    assert_eq!((lost.len(), &back), (4, &lost));
}

/// While the slice was away, nobody waited for room in it. Once it is back, one phone gets the only place, and the other
/// one waits for that.
#[test]
fn a_phone_waits_for_a_slice_that_was_full_when_it_came_back() {
    for (kind, seed) in [("", 1), ("", 2), (", rest_after: 2s", 1)] {
        let (log, wrong) = run(&format!(
            r#"format: 2
seed: {seed}
network: {{plmn: 999-70, slices: ["1", "2"], nssf: {{}}, nsacf: {{slices: {{"2": {{phones: 1}}}}}}}}
gnbs: {{west: {{id: 000001/24, tracking_area: "000001"{kind}}}}}
phones: {{}}
groups:
  g: {{count: 2, first_supi: imsi-999700000000001, gnbs: [west], requested_slices: ["2"]}}
timeline:
  join: {{at: 1s, who: g, do: register}}
  away: {{at: 5s, for: 60s, who: nssf, do: withdraw_slice, slice: "2"}}
  first: {{at: 70s, who: g-1, do: deregister}}
capture: {{interfaces: []}}
stop: {{at: 200s}}
"#
        ));
        assert_eq!(wrong, Vec::<String>::new());
        assert_eq!(log.most, [1, 0]);
        assert_eq!(log.admitted.len(), 2, "{kind} {seed}");
    }
}

/// The slice comes back at 65 s. Without more questions, the phones would never hear of it.
#[test]
fn a_lost_message_keeps_nobody_out_of_a_slice_that_comes_back() {
    for (path, time, not_counted) in [
        ("from: nsacf", "5s", 0),
        ("from: nsacf", "60s", 2),
        ("from: amf, to: nsacf", "5s", 0),
    ] {
        let (log, wrong) = run(&format!(
            r#"format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1", "2"], nssf: {{}}, nsacf: {{slices: {{"2": {{phones: 5}}}}}}}}
gnbs: {{west: {{id: 000001/24, tracking_area: "000001"}}}}
phones: {{}}
groups:
  g: {{count: 2, first_supi: imsi-999700000000001, gnbs: [west], requested_slices: ["2"], open_session_after: 1s}}
timeline:
  join: {{at: 1s, who: g, do: register}}
  away: {{at: 5s, for: 60s, who: nssf, do: withdraw_slice, slice: "2"}}
  lose: {{at: 64s, for: {time}, who: {{interface: sbi, {path}}}, do: drop}}
capture: {{interfaces: []}}
stop: {{at: 200s}}
"#
        ));
        assert_eq!(wrong, Vec::<String>::new());
        assert_eq!(log.not_counted, [not_counted, 0], "{path} {time}");
        assert_eq!(log.returned, 2, "{path} {time}");
    }
}

/// The second phone waits for the slice while that is away, and says now and then that it is still there.
#[test]
fn a_phone_that_waits_asks_again_after_the_slice_was_away() {
    for periodic_update in ["10s", "20s", "10min"] {
        let (log, wrong) = run(&format!(
            r#"format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1", "2"], nssf: {{}}, periodic_update: {periodic_update}, nsacf: {{slices: {{"2": {{phones: 1}}}}}}}}
gnbs: {{west: {{id: 000001/24, tracking_area: "000001", inactivity_timer: 2s}}}}
phones: {{}}
groups:
  g: {{count: 2, first_supi: imsi-999700000000001, gnbs: [west], requested_slices: ["2"]}}
timeline:
  join: {{at: 1s, who: g, do: register, gap: 1s}}
  away: {{at: 10s, for: 20s, who: nssf, do: withdraw_slice, slice: "2"}}
  leave: {{at: 15s, who: g-1, do: deregister}}
capture: {{interfaces: []}}
stop: {{at: 120s}}
"#
        ));
        assert_eq!(wrong, Vec::<String>::new());
        assert_eq!(log.admitted.len(), 2, "{periodic_update}");
    }
}

#[test]
fn nobody_is_counted_without_limits() {
    let without = EXAMPLE.replace(LIMITS, "");
    assert_ne!(without, EXAMPLE);
    let (log, wrong) = run(&without);
    assert_eq!((wrong.len(), log.messages), (0, 0));
    // Then the slice also takes all.
    assert_eq!(log.registered.len(), 10);
}

/// Each of both limits works without the other, and then nobody asks about the other.
#[test]
fn one_limit_alone_counts_only_that() {
    let (phones, wrong) = run(&EXAMPLE.replace(", sessions: 8", ""));
    assert_eq!((wrong.len(), phones.most), (0, [6, 0]));
    let (sessions, wrong) = run(&EXAMPLE.replace("phones: 6, ", ""));
    assert_eq!((wrong.len(), sessions.most), (0, [0, 8]));
}

/// Otherwise nobody could use the slice while the function is away.
#[test]
fn a_function_that_does_not_answer_keeps_nobody_out() {
    let (log, wrong) = run(&with_step(
        "silent: {at: 0s, who: {interface: sbi, from: nsacf}, do: drop}",
    ));
    assert_eq!(wrong, Vec::<String>::new());
    // Its first answers are lost too, so nobody hears that the slice is full.
    assert!(
        log.not_counted.iter().all(|count| *count > 0),
        "{:?}",
        log.not_counted
    );
    assert_eq!(log.registered.len(), 10);
}

/// It counts from nothing then, as it keeps nothing. Those whom it has forgotten do not come again by themselves.
#[test]
fn a_function_that_restarts_goes_on_from_nothing() {
    let (log, wrong) = run(&with_step("crash: {at: 5s, who: nsacf, do: restart}"));
    assert_eq!(wrong, Vec::<String>::new());
    assert_eq!(log.turned_away.len(), 4);
    assert!(log.turned_away.is_subset(&log.admitted));
}

/// Otherwise those that were there before would never count again.
#[test]
fn a_function_that_restarts_counts_phones_that_register_again() {
    for (begin, fault) in [
        ("10s", "who: nsacf, do: restart"),
        ("0s", "for: 15s, who: {interface: sbi, to: nsacf}, do: drop"),
    ] {
        let (log, wrong) = run(&format!(
            r#"format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1", "2"], nsacf: {{slices: {{"2": {{phones: 2}}}}}}}}
gnbs: {{west: {{id: 000001/24, tracking_area: "000001"}}}}
phones: {{}}
groups:
  g: {{count: 4, first_supi: imsi-999700000000001, gnbs: [west], requested_slices: ["2"]}}
timeline:
  join: {{at: 1s, who: [g-1, g-2], do: register}}
  fault: {{at: {begin}, {fault}}}
  again: {{at: 20s, who: g-1, do: register}}
  gone: {{at: 20s, for: 10s, who: g-2, do: vanish}}
  more: {{at: 40s, who: [g-3, g-4], do: register}}
capture: {{interfaces: []}}
stop: {{at: 60s}}
"#
        ));
        assert_eq!(wrong, Vec::<String>::new());
        assert_eq!((log.most, log.turned_away.len()), ([2, 0], 2), "{fault}");
    }
}

/// Whatever of the messages is lost, late or doubled, all phones get in, and there are never too many.
#[test]
fn faults_keep_nobody_out_and_let_not_too_many_in() {
    for fault in [
        "chance: \"30%\", do: drop",
        "chance: \"50%\", do: duplicate, by: 700ms",
        "chance: \"50%\", do: delay, by: 700ms",
    ] {
        for from in ["nsacf", "amf", "smf"] {
            for seed in 1..=5 {
                let yaml = with_step(&format!(
                    "fault: {{at: 0s, who: {{interface: sbi, from: {from}}}, for: 50s, {fault}}}"
                ));
                let yaml = yaml.replace("seed: 1", &format!("seed: {seed}"));
                let (log, wrong) = run(&yaml);
                let which = format!("{fault} from {from}, seed {seed}: {:?} {wrong:?}", log.most);
                assert!(log.most[0] <= 6 && log.most[1] <= 8, "{which}");
                assert_eq!(log.registered.len(), 10, "{which}");
                // Requests about sessions that are lost for good cost some of them.
                assert!(wrong.is_empty() || fault.ends_with("drop"), "{which}");
            }
        }
    }
}
