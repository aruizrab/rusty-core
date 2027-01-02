//! Records runs that are not as they should be, and reads what `validation.json` says.

use std::time::Duration;

use rusty_core_dataset::{Dataset, Moment, Recorder};
use rusty_core_node::{EventId, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::Simulation;
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");

/// Runs a scenario up to `end`, or to its own end.
fn record(yaml: &str, end: Option<Duration>) -> (Dataset<Vec<u8>>, Value) {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut recorder = Recorder::new(
        &scenario,
        yaml,
        simulation.names.clone(),
        simulation.addresses.clone(),
        |_| Ok(Vec::new()),
    )
    .expect("memory can be written");
    let time = Time::ZERO.after(end.unwrap_or(scenario.stop.at));
    simulation.sim.run_until(time, &mut recorder);
    if end.is_some() {
        recorder.stopped_at(Moment {
            time,
            next_event: EventId::default(),
        });
    }
    let dataset = recorder
        .finish(Some(&simulation))
        .expect("memory can be written");
    let report = serde_json::from_slice(&dataset.files["validation.json"]);
    (dataset, report.expect("valid JSON"))
}

/// The example with more steps, which its timeline ends with.
fn with_steps(steps: &str) -> String {
    format!("{PING}{steps}\n")
}

fn results(report: &Value) -> [&Value; 4] {
    ["recording", "steps", "faults", "outcome"].map(|check| &report["checks"][check]["result"])
}

#[test]
fn a_run_that_did_what_it_should_is_valid() {
    let (dataset, report) = record(PING, None);

    assert_eq!(dataset.problems, Vec::<String>::new());
    assert_eq!(report["valid"], true, "{report}");
    assert_eq!(results(&report), ["passed"; 4]);
    let manifest: Value = serde_json::from_slice(&dataset.files["manifest.json"]).unwrap();
    assert!(manifest["files"]["validation.json"]["sha256"].is_string());
}

#[test]
fn a_run_that_was_stopped_is_invalid_and_names_the_steps_that_never_ran() {
    let (dataset, report) = record(PING, Some(Duration::from_millis(1500)));

    assert_eq!(report["valid"], false);
    assert_eq!(
        results(&report),
        ["failed", "failed", "passed", "not_checked"]
    );
    let steps = report["checks"]["steps"]["problems"].as_array().unwrap();
    assert!(
        steps
            .iter()
            .any(|step| step == "the step `ping` at 3.000000000 s never ran"),
        "{report}"
    );
    assert_eq!(dataset.problems.len(), 2);
}

#[test]
fn a_step_that_a_phone_cannot_do_makes_a_run_invalid() {
    // The phone has no data session with this number.
    let yaml = with_steps("  lost: {at: 4500ms, who: phone-1, do: ping, session: 7}");

    let (_, report) = record(&yaml, None);

    assert_eq!(report["valid"], false, "{report}");
    assert_eq!(
        results(&report),
        ["passed", "failed", "passed", "passed"],
        "{report}"
    );
    assert_eq!(
        report["checks"]["steps"]["problems"],
        json!(["phone-1 could not send a ping at 4.500000000 s"])
    );
}

#[test]
fn an_end_that_differs_from_the_scenario_makes_a_run_invalid() {
    // The core only has IPv4.
    let yaml = with_steps(
        "  ipv6: {at: 4500ms, who: phone-1, do: open_session, session: 2, session_type: ipv6}",
    );

    let (_, report) = record(&yaml, None);

    assert_eq!(report["valid"], false);
    assert_eq!(
        report["checks"]["outcome"]["problems"],
        json!(["phone-1 does not have data session 2"]),
        "{report}"
    );
}

#[test]
fn a_fault_that_strikes_nothing_makes_a_run_invalid() {
    // It waits for more messages than the run has.
    let yaml = with_steps("  idle: {at: 0s, who: {interface: n2}, do: drop, skip: 1000}");

    let (dataset, report) = record(&yaml, None);

    assert_eq!(report["valid"], false);
    assert_eq!(results(&report), ["passed", "passed", "failed", "passed"]);
    assert_eq!(dataset.problems, ["faults: fault `idle` struck nothing"]);
}

#[test]
fn to_cut_an_association_that_is_cut_already_strikes_nothing() {
    let yaml = with_steps(
        "  cut: {at: 3500ms, who: gnb-1, do: disconnect}\n  \
         cut-again: {at: 3600ms, who: gnb-1, do: disconnect}",
    );

    let (dataset, report) = record(&yaml, None);

    assert_eq!(
        dataset.problems,
        ["faults: fault `cut-again` struck nothing"],
        "{report}"
    );
}

#[test]
fn what_a_fault_may_have_caused_does_not_make_a_run_invalid() {
    let yaml = with_steps("  deaf: {at: 2500ms, who: {interface: n6}, do: drop}");

    let (_, report) = record(&yaml, None);

    assert_eq!(report["valid"], true, "{report}");
    assert_eq!(results(&report), ["passed"; 4]);
    assert_eq!(
        report["checks"]["outcome"]["notes"],
        json!(["phone-1 has 0 of 2 answers to its pings"]),
        "{report}"
    );
}

/// Whether its recording marks it or not, it was asked for.
#[test]
fn a_step_that_is_no_fault_has_to_strike_something_too() {
    let yaml =
        with_steps("  idle: {at: 0s, who: {interface: n2}, do: drop, skip: 1000, fault: false}");

    let (dataset, _) = record(&yaml, None);

    assert_eq!(dataset.problems, ["faults: fault `idle` struck nothing"]);
}

#[test]
fn a_step_that_nobody_was_there_to_do_makes_a_run_invalid() {
    // No phone is registered yet at the gNB.
    let yaml = with_steps("  early: {at: 500ms, who: {at_gnb: gnb-1}, do: ping}");

    let (dataset, _) = record(&yaml, None);

    assert_eq!(
        dataset.problems,
        ["steps: the step `early` had nobody to do it"]
    );
}

#[test]
fn a_run_that_was_stopped_names_the_rounds_that_never_ran() {
    let yaml = with_steps("  again: {at: 3500ms, who: phone-1, do: ping, every: 400ms}");

    let (_, report) = record(&yaml, Some(Duration::from_millis(4100)));

    let steps = report["checks"]["steps"]["problems"].as_array().unwrap();
    assert!(
        steps
            .iter()
            .any(|step| step == "the step `again` at 4.300000000 s never ran"),
        "{report}"
    );
}

/// A fault excuses only what came after it struck.
/// An attack by habit costs a phone its data session, which it opens again after it. If it vanishes meanwhile, it
/// cannot.
#[test]
fn what_an_attack_by_habit_may_have_caused_does_not_make_a_run_invalid() {
    let (start, _) = PING.split_once("phones:").unwrap();
    let bots = "phones: {}
groups:
  bots:
    count: 20
    first_supi: imsi-999700000001001
    gnbs: [gnb-1]
    open_session_after: 1s
    behaviors: {rest: {lasts: 1min}, attack: {lasts: 1min, misbehave: {do: flood, every: 1s}}}
    habits: {always: {spend: {rest: 50%, attack: 50%}}}
timeline:
  start: {at: 1s, who: bots, do: register}
  gone: {at: 5min, who: bots, do: vanish}
capture: {interfaces: []}
stop: {at: 6min}
";
    let (_, report) = record(&format!("{start}{bots}"), None);

    assert_eq!(report["valid"], true, "{report}");
    let notes = report["checks"]["steps"]["notes"].as_array().unwrap();
    let is_about_it = |note: &Value| {
        let note = note.as_str().unwrap();
        note.contains("could not open a data session at 300.000000000 s")
    };
    assert!(notes.iter().any(is_about_it), "{report}");
}

/// The attack goes on after a step that makes the phone register, so that step makes nothing certain.
#[test]
fn a_phone_that_attacks_by_habit_may_be_told_to_register() {
    let (start, _) = PING.split_once("phones:").unwrap();
    let bot = "phones: {}
groups:
  bots:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [gnb-1]
    open_session_after: 1s
    behaviors: {attack: {misbehave: {do: flood, every: 1s}}}
timeline:
  start: {at: 1s, who: bots, do: register}
  again: {at: 100s, who: bots, do: register}
capture: {interfaces: []}
stop: {at: 2min}
";
    let (_, report) = record(&format!("{start}{bot}"), None);
    assert_eq!(report["valid"], true, "{report}");
}

#[test]
fn what_failed_before_a_fault_struck_makes_a_run_invalid() {
    let yaml = with_steps(
        "  early: {at: 500ms, who: phone-1, do: ping}\n  \
         later: {at: 900ms, who: {interface: n2}, do: duplicate}",
    );

    let (dataset, report) = record(&yaml, None);

    assert_eq!(
        dataset.problems,
        ["steps: phone-1 could not send a ping at 0.500000000 s"],
        "{report}"
    );
}

/// The problems and the notes of the check of steps.
fn steps(yaml: &str) -> (Value, Value) {
    let (_, report) = record(yaml, None);
    let check = &report["checks"]["steps"];
    (check["problems"].clone(), check["notes"].clone())
}

/// The example, running for longer, with more steps.
fn long(steps: &str) -> String {
    with_steps(steps).replace("  at: 5s\n", "  at: 30s\n")
}

fn count(list: &Value) -> usize {
    list.as_array().map_or(0, Vec::len)
}

/// Without a gNB, a phone can do nothing of what it is told. That its session is missing later follows from it.
#[test]
fn a_phone_that_heard_no_gnb_is_excused() {
    let first = "    tracking_area: \"000001\"\n";
    let off = format!("{first}    on_at_start: false\n");
    let on = "  on: {at: 10s, who: gnb-1, do: switch_on}\n  \
              later: {at: 15s, who: phone-1, do: ping}";
    let yaml = long(on).replacen(first, &off, 1);
    let (problems, notes) = steps(&yaml);
    assert_eq!((count(&problems), count(&notes) > 0), (0, true), "{notes}");
}

#[test]
fn misbehavior_excuses_only_what_failed_after_it() {
    let ping_before = long(
        "  early: {at: 500ms, who: phone-1, do: ping}\n  \
         bad: {at: 4500ms, who: phone-1, do: malformed}",
    );
    let (problems, _) = steps(&ping_before);
    assert_eq!(
        problems,
        json!(["phone-1 could not send a ping at 0.500000000 s"])
    );

    // It registers anew afterwards, which changes nothing about the ping before that.
    let ping_between = long(
        "  bad: {at: 4500ms, who: phone-1, do: flood, every: 100ms, times: 5}\n  \
         p: {at: 6s, who: phone-1, do: ping}\n  \
         re: {at: 7s, who: phone-1, do: register}",
    );
    let (problems, notes) = steps(&ping_between);
    assert_eq!(
        (count(&problems), count(&notes)),
        (0, 1),
        "{problems}{notes}"
    );

    let ping_after = long(
        "  bad: {at: 4500ms, who: phone-1, do: flood, every: 100ms, times: 5}\n  \
         re: {at: 7s, who: phone-1, do: register}\n  \
         s: {at: 9s, who: phone-1, do: ping, session: 7}",
    );
    let (problems, _) = steps(&ping_after);
    assert_eq!(count(&problems), 1, "{problems}");
}

#[test]
fn misbehavior_does_not_excuse_that_there_is_nothing_to_replay() {
    let yaml = with_steps("  old: {at: 500ms, who: phone-1, do: replay}");

    let (problems, _) = steps(&yaml);

    assert_eq!(count(&problems), 1, "{problems}");
}

#[test]
fn an_outage_excuses_only_what_failed_after_it() {
    let yaml = long(
        "  lost: {at: 4500ms, who: phone-1, do: ping, session: 7}\n  \
         off: {at: 8s, for: 1s, who: nssf, do: withdraw_slice, slice: \"1\"}\n  \
         then: {at: 12s, who: phone-1, do: ping, session: 7}",
    )
    .replace("  security:", "  nssf: {}\n  security:");

    let (problems, notes) = steps(&yaml);

    assert_eq!(
        problems,
        json!(["phone-1 could not send a ping at 4.500000000 s"])
    );
    assert_eq!(count(&notes), 1, "{notes}");
}

#[test]
fn a_phone_that_the_core_should_refuse_may_be_unable() {
    let yaml = PING.replace(
        "    gnb: gnb-1\n",
        "    gnb: gnb-1\n    subscription: unknown\n",
    );

    let (_, report) = record(&yaml, None);

    assert_eq!(report["valid"], true, "{report}");
}

#[test]
fn traffic_that_a_step_ends_is_not_a_step_that_failed() {
    let group = "groups:\n  m:\n    count: 1\n    gnbs: [gnb-1]\n    first_supi: imsi-999700000000100\n    \
                 open_session_after: 1s\n    traffic: {app: {every: 2s, uplink: {packets: 2, octets: 200}}}\n";
    let reopen = "\n  other: {at: 15s, who: m-1, do: open_session, session: 2}";
    for (end, then) in [
        ("network_deregister", ""),
        ("close_session", ""),
        ("network_close_session", ""),
        ("close_session", reopen),
    ] {
        let yaml = long(&format!(
            "  in: {{at: 1s, who: m, do: register}}\n  out: {{at: 10s, who: m-1, do: {end}}}{then}"
        ))
        .replace("\ncapture:", &format!("\n{group}\ncapture:"));

        let (dataset, report) = record(&yaml, None);

        assert_eq!(dataset.problems, Vec::<String>::new(), "{end}: {report}");
    }
}

/// The example with a group of two phones and a second gNB.
fn crowd(steps: &str) -> String {
    let group = "groups:\n  m: {count: 2, gnbs: [gnb-1], first_supi: imsi-999700000000100}\n";
    let gnb = "  gnb-2:\n    id: 000002/24\n    tracking_area: \"000001\"\n";
    long(&format!("  in: {{at: 1s, who: m, do: register}}\n{steps}"))
        .replace("\ncapture:", &format!("\n{group}\ncapture:"))
        .replace("\nphones:", &format!("{gnb}\nphones:"))
}

#[test]
fn a_step_with_nobody_in_a_first_stage_only_did_something() {
    let yaml = crowd(
        "  parts: {at: 4500ms, who: m, do: deregister, \
         stages: [{share: \"1%\"}, {share: \"100%\", wait: 1s}]}",
    );

    let (dataset, report) = record(&yaml, None);

    assert_eq!(dataset.problems, Vec::<String>::new(), "{report}");
}

#[test]
fn a_fault_with_nobody_to_strike_is_named_once() {
    let yaml =
        crowd("  none: {at: 4500ms, who: {of: [gnb-1, gnb-2], share: \"1%\"}, do: disconnect}");

    let (dataset, _) = record(&yaml, None);

    assert_eq!(dataset.problems, ["faults: fault `none` struck nothing"]);
}

#[test]
fn the_outage_of_another_slice_excuses_nothing() {
    let yaml = long(
        "  a: {at: 5s, for: 1s, who: nssf, do: withdraw_slice, slice: \"3\"}\n  \
         b: {at: 20s, for: 1s, who: nssf, do: withdraw_slice, slice: \"1\"}\n  \
         p: {at: 10s, who: phone-1, do: ping, session: 7}",
    )
    .replace("  slices: [\"1\"]", "  slices: [\"1\", \"3\"]\n  nssf: {}");

    let (problems, _) = steps(&yaml);

    assert_eq!(
        problems,
        json!(["phone-1 could not send a ping at 10.000000000 s"])
    );
}

#[test]
fn the_end_of_the_run_may_cut_a_round_short() {
    // The second round begins at 4.9 s, and the turn of the second phone would be at 5.2 s.
    let yaml = crowd("  again: {at: 4500ms, who: m, do: ping, gap: 300ms, every: 400ms}")
        .replace("  at: 30s\n", "  at: 5s\n");

    let (_, report) = record(&yaml, None);

    // The phones have no data session, which is another problem.
    let problems = report["checks"]["steps"]["problems"].to_string();
    assert!(!problems.contains("never ran"), "{report}");
}

/// The group of two phones, in a run that ends at 6 s, and what the report says of its steps.
fn cut_short(step: &str, end: Option<Duration>) -> String {
    let yaml = crowd(step).replace("  at: 30s\n", "  at: 6s\n");
    let (_, report) = record(&yaml, end);
    report["checks"]["steps"]["problems"].to_string()
}

#[test]
fn a_step_that_does_not_repeat_has_to_reach_everyone() {
    let late = "  late: {at: 4500ms, who: {at_gnb: gnb-1}, do: open_session, session: 3, gap: 2s}";
    let waits = late.replace("at: 4500ms", "after: in, wait: 3500ms");
    // Whether another step waits for something makes no difference.
    let beside = format!("{late}\n  other: {{{NEVER}, who: phone-1, do: ping, optional: true}}");
    for steps in [late, &waits, &beside] {
        let problems = cut_short(steps, None);

        let expected = "step late was cut short by the end of the run, with 2 times left to do it";
        assert!(problems.contains(expected), "{steps}: {problems}");
        assert!(!problems.contains("never ran"), "{steps}: {problems}");
    }

    // Whose turn is exactly at the end still does it: the third phone, 2 * 750 ms after the first.
    let problems = cut_short(&late.replace("2s", "750ms"), None);
    assert!(!problems.contains("cut short"), "{problems}");
}

#[test]
fn a_run_stopped_in_a_round_names_those_whose_turn_had_not_come() {
    let yaml =
        crowd("  again: {at: 4500ms, who: m, do: open_session, session: 3, gap: 2s, every: 10s}");
    let (_, report) = record(&yaml, Some(Duration::from_secs(5)));
    let problems = report["checks"]["steps"]["problems"].to_string();

    assert!(
        problems.contains("the step `again` for m-2 at 6.500000000 s never ran"),
        "{problems}"
    );
}

#[test]
fn a_step_with_nobody_in_any_stage_makes_a_run_invalid() {
    let yaml = crowd(
        "  parts: {at: 4500ms, who: m, do: deregister, \
         stages: [{share: \"1%\"}, {share: \"2%\", wait: 1s}]}",
    );

    let (dataset, _) = record(&yaml, None);

    assert_eq!(
        dataset.problems,
        ["steps: the step `parts` had nobody to do it"]
    );
}

/// Nobody can say what happens in a network with limits, but a step that changes one strikes nothing.
#[test]
fn limits_do_not_make_a_run_invalid() {
    let slow = "who: {interface: n6}, do: change_limits, delay: 30s";
    for step in [
        format!("  slow: {{at: 2500ms, {slow}}}"),
        // It holds after the last message.
        format!("  slow: {{at: 4900ms, {slow}, fault: true}}"),
    ] {
        let (dataset, report) = record(&with_steps(&step), None);

        assert_eq!(dataset.problems, [""; 0], "{report}");
        assert_eq!(results(&report), ["passed"; 4]);
    }
    let yaml = with_steps(&format!("  slow: {{at: 2500ms, {slow}}}"));
    let (_, report) = record(&yaml, None);
    assert_eq!(
        report["checks"]["outcome"]["notes"],
        json!(["phone-1 has 0 of 2 answers to its pings"]),
        "{report}"
    );
}

/// With short delays, the phone may still be closing its data session when it is told to send a ping. Then nobody can
/// say what it can do, until it is told to register again. That it has nothing to replay has nothing to do with it.
#[test]
fn short_delays_excuse_orders_that_met() {
    let close = "  y-close: {at: 4500ms, who: phone-1, do: close_session}";
    let ping = |at: &str| format!("\n  z-{at}: {{at: {at}, who: phone-1, do: ping}}");
    let delays = "\nlimits: {cell: {delay: 4ms}, links: {n2: {delay: 4ms}}}\ngnbs:";
    let delayed = |steps: &str| long(steps).replacen("\ngnbs:", delays, 1);
    let soon = "phone-1 could not send a ping at 4.510000000 s";
    let late = "phone-1 could not send a ping at 6.000000000 s";

    let met = format!("{close}{}", ping("4510ms"));
    let apart = format!("{close}{}", ping("6s"));
    assert_eq!(steps(&long(&met)), (json!([soon]), json!([])));
    assert_eq!(steps(&delayed(&met)), (json!([]), json!([soon])));
    assert_eq!(steps(&delayed(&apart)), (json!([late]), json!([])));
    let both = steps(&delayed(&format!("{met}{}", ping("6s"))));
    let twice = format!("{soon}, 2 times in all");
    assert_eq!(both, (json!([]), json!([twice])));
    let again = "\n  z-again: {at: 6s, who: phone-1, do: register}";
    let after = steps(&delayed(&format!("{met}{again}{}", ping("8s"))));
    let last = "phone-1 could not send a ping at 8.000000000 s";
    assert_eq!(after, (json!([last]), json!([soon])));

    let before = "  a: {at: 500ms, who: phone-1, do: ping}";
    let early = "phone-1 could not send a ping at 0.500000000 s";
    let all = steps(&delayed(&format!("{before}\n{met}")));
    assert_eq!(all, (json!([early]), json!([soon])));

    let replay = "  a: {at: 500ms, who: phone-1, do: replay}";
    let (problems, notes) = steps(&delayed(&format!("{replay}\n{met}")));
    assert_eq!(
        problems,
        json!(["phone-1 had nothing to replay at 0.500000000 s"])
    );
    assert_eq!(notes, json!([soon]));

    // Misbehavior has nothing to do with it, whether it came before or after.
    let flood = "  a: {at: 500ms, who: phone-1, do: flood, every: 100ms, times: 2}
  b: {at: 900ms, who: phone-1, do: ping}";
    let excused = "phone-1 could not send a ping at 0.900000000 s";
    let all = steps(&delayed(&format!("{flood}\n{met}")));
    assert_eq!(all, (json!([]), json!([soon, excused])));
    let flood = "\n  z-a: {at: 5s, who: phone-1, do: flood, every: 100ms, times: 2}";
    let after = format!("{met}{flood}{}{again}{}", ping("5500ms"), ping("8s"));
    let excused = "phone-1 could not send a ping at 5.500000000 s";
    let all = steps(&delayed(&after));
    assert_eq!(all, (json!([last]), json!([soon, excused])));
}

/// A ping of a phone whose session has no way to its gNB needs signaling, and closing a session does too. Both can get lost
/// when the phone goes to another gNB at that moment.
#[test]
fn short_delays_excuse_signaling_that_meets_a_handover() {
    let ping = r#"format: 2
seed: 3956
network: {plmn: 999-70, slices: ["1", "2"]}
radio: {environment: urban_macro}
gnbs:
  g0: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, inactivity_timer: 5s}
  g1: {id: 000002/24, tracking_area: "000002", position: {x: 400, y: 0}, inactivity_timer: 5s}
phones: {}
groups:
  w: {count: 3, first_supi: imsi-999700000000001, gnbs: [g0,g1], mobility: {model: random_waypoint, speed: 120km/h, pause: 1s}, open_session_after: 1s, area: {from: {x: -100, y: -50}, to: {x: 500, y: 50}}}
limits: {cell: {delay: 50ms}, links: {n2: {delay: 50ms}, n3: {delay: 50ms}, n4: {delay: 50ms}, n6: {delay: 50ms}, xn: {delay: 50ms}, sbi: {delay: 50ms}}}
timeline:
  s0: {at: 2s, who: w, do: register}
  s2: {at: 27926ms, who: w-2, do: open_session, session: 2}
  s3: {at: 37040ms, who: w-2, do: ping}
capture: {interfaces: []}
stop: {at: 60s}
"#;
    let close = r#"format: 2
seed: 12399
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  g0: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  g1: {id: 000002/24, tracking_area: "000001", position: {x: 400, y: 0}}
phones: {}
groups:
  w: {count: 1, first_supi: imsi-999700000000001, gnbs: [g0,g1], mobility: {model: random_waypoint, speed: 120km/h, pause: 1s}, open_session_after: 1s, area: {from: {x: -100, y: -50}, to: {x: 500, y: 50}}}
limits: {cell: {delay: {each_time: {average: 5ms}}}, links: {n2: {delay: {each_time: {average: 5ms}}}, n3: {delay: {each_time: {average: 5ms}}}, n4: {delay: {each_time: {average: 5ms}}}, n6: {delay: {each_time: {average: 5ms}}}, xn: {delay: {each_time: {average: 5ms}}}, sbi: {delay: {each_time: {average: 5ms}}}}}
timeline:
  s0: {at: 2s, who: w, do: register}
  s1: {at: 15071ms, who: w-1, do: deregister}
  s1b: {at: 24607ms, who: w-1, do: register}
  s2: {at: 36181ms, who: w-1, do: ping}
  s3: {at: 48109ms, who: w-1, do: ping}
  s4: {at: 60051ms, who: w-1, do: register}
  s5: {at: 69482ms, who: w-1, do: close_session}
  s5b: {at: 78810ms, who: w-1, do: open_session}
capture: {interfaces: []}
stop: {at: 78816ms}
"#;
    for (yaml, note) in [
        (ping, "w-2 could not send a ping at 37.600000000 s"),
        (close, "w-1 could not open a data session at 78.810000000 s"),
    ] {
        let (without, delays) = (without_limits(yaml), steps(yaml));
        assert_eq!(steps(&without), (json!([]), json!([])));
        assert_eq!(delays, (json!([]), json!([note])));
    }
}

fn without_limits(yaml: &str) -> String {
    let lines = yaml.lines().filter(|line| !line.starts_with("limits:"));
    lines.collect::<Vec<_>>().join("\n")
}

/// A limit that comes later is no reason, but it does not take away the one that was there before.
#[test]
fn orders_that_met_have_their_excuse_before_a_limit_comes() {
    let met = "  y: {at: 4500ms, who: phone-1, do: close_session}
  z: {at: 4510ms, who: phone-1, do: ping}";
    let early = "phone-1 could not send a ping at 0.500000000 s";
    let soon = "phone-1 could not send a ping at 4.510000000 s";
    let delays = "\nlimits: {links: {n4: {delay: 4ms}, n2: {delay: 4ms}}}\ngnbs:";
    for later in [
        "who: gnb-1, do: change_limits, downlink: 10Mbps",
        "who: {interface: n4}, do: change_limits, delay: 200ms",
        "who: {interface: n4}, do: change_limits, delay: \"110%\"",
    ] {
        let limit = format!("  zz: {{at: 20s, for: 5s, {later}}}");
        let yaml = long(&format!("{met}\n{limit}")).replacen("\ngnbs:", delays, 1);
        assert_eq!(steps(&yaml), (json!([]), json!([soon])), "{later}");
        let ping = "  a: {at: 500ms, who: phone-1, do: ping}";
        let yaml = long(&format!("{ping}\n{limit}")).replacen("\ngnbs:", delays, 1);
        assert_eq!(steps(&yaml), (json!([early]), json!([])), "{later}");
    }
}

/// Session 2 is only opened at 40 s, and what the phone is told in between does not change that.
#[test]
fn short_delays_do_not_excuse_pings_without_end() {
    let pings = "  o: {at: 3s, who: phone-1, do: open_session}
  p: {at: 3200ms, who: phone-1, do: ping, session: 2, every: 200ms, times: 50}
  late: {at: 20s, who: phone-1, do: open_session, session: 2}";
    let yaml = long(pings);
    let delays = "\nlimits: {links: {n2: {delay: 4ms}}}\ngnbs:";
    let delayed = yaml.replacen("\ngnbs:", delays, 1);
    let all = "phone-1 could not send a ping at 3.200000000 s, 50 times in all";
    for yaml in [yaml, delayed] {
        let (problems, _) = steps(&yaml);
        assert!(
            problems.as_array().unwrap().contains(&json!(all)),
            "{problems}"
        );
    }
}

/// A limit excuses only what failed after it was there, and one that limits nothing excuses nothing.
#[test]
fn what_failed_before_a_limit_makes_a_run_invalid() {
    let early = "  early: {at: 500ms, who: phone-1, do: ping}";
    let failed = "phone-1 could not send a ping at 0.500000000 s";
    let change = "do: change_limits, phones";
    for step in [
        format!("  z: {{at: 900ms, who: gnb-1, {change}: 7}}"),
        format!("  z: {{at: 100ms, who: gnb-1, {change}: none}}"),
        format!("  z: {{{NEVER}, optional: true, who: gnb-1, {change}: 7}}"),
        "  z: {at: 100ms, who: gnb-1, do: change_limits, delay: 0s}".to_owned(),
        "  z: {at: 100ms, who: {interface: n3}, do: change_limits, delay: 0s}".to_owned(),
    ] {
        let (problems, _) = steps(&with_steps(&format!("{early}\n{step}")));
        assert_eq!(problems, json!([failed]), "{step}");
    }
    let limited = with_steps(early).replacen("\ngnbs:", "\nlimits: {cell: {phones: 7}}\ngnbs:", 1);
    let step = format!("{early}\n  a: {{at: 400ms, who: gnb-1, {change}: 7}}");
    for yaml in [limited, with_steps(&step)] {
        assert_eq!(steps(&yaml), (json!([]), json!([failed])), "{yaml}");
    }
}

/// Phone 1 registers only once, so what waits for a second time never comes.
const NEVER: &str = "when: {kind: reported, node: phone-1, name: Registered, nth: 2}";

#[test]
fn a_step_whose_event_never_comes_makes_a_run_invalid() {
    let yaml = with_steps(&format!(
        "  late: {{{NEVER}, who: phone-1, do: ping}}\n  \
         behind: {{after: late, who: phone-1, do: ping}}"
    ));

    let (_, report) = record(&yaml, None);

    assert_eq!(report["valid"], false);
    assert_eq!(
        report["checks"]["steps"]["problems"],
        json!([
            "step late never began, because Registered happened 1 of 2 times in time",
            "step behind never began, because step late never began"
        ])
    );
}

#[test]
fn an_optional_step_need_not_begin() {
    let yaml = with_steps(&format!(
        "  late: {{{NEVER}, who: amf, do: restart, optional: true}}\n  \
         behind: {{after: late, who: {{interface: n2}}, do: drop}}"
    ));

    let (dataset, report) = record(&yaml, None);

    assert_eq!(dataset.problems, Vec::<String>::new(), "{report}");
    assert_eq!(results(&report), ["passed"; 4]);

    // Stopping the run is the only problem of one that was stopped.
    let (_, report) = record(&yaml, Some(Duration::from_millis(4500)));
    let expected = ["failed", "passed", "passed", "not_checked"];
    assert_eq!(results(&report), expected, "{report}");
}

#[test]
fn an_optional_fault_may_strike_nothing() {
    let idle = "  idle: {at: 0s, who: {interface: n2}, do: drop, skip: 1000, optional: true}";

    let (dataset, report) = record(&with_steps(idle), None);

    assert_eq!(dataset.problems, Vec::<String>::new());
    assert_eq!(results(&report), ["passed"; 4]);
}

#[test]
fn a_run_that_was_stopped_names_the_steps_that_still_waited() {
    let yaml = with_steps(&format!(
        "  late: {{{NEVER}, who: phone-1, do: ping}}\n  \
         behind: {{after: late, who: phone-1, do: ping}}"
    ));

    let (_, report) = record(&yaml, Some(Duration::from_millis(4500)));

    assert_eq!(
        report["checks"]["steps"]["problems"],
        json!(["the step `behind` never ran", "the step `late` never ran"])
    );
}

/// Each turn that is left is named once, also those that would come after the end of the scenario.
#[test]
fn a_run_that_was_stopped_names_what_its_end_would_cut_short() {
    let step = |spread: &str| {
        let who =
            "when: {kind: reported, node: m-1, name: Registered, nth: 2}, who: m, do: register";
        let yaml = crowd(&format!(
            "  later: {{at: 20s, who: m-1, do: register}}\n  again: {{{who}, {spread}}}"
        ));
        record(&yaml, Some(Duration::from_millis(29_500))).1["checks"]["steps"].take()
    };
    let cut = |left| {
        let text = "step again was cut short by the end of the run, with";
        json!([format!("{text} {left} left to do it")])
    };

    assert_eq!(step("every: 4s, times: 5")["problems"], cut("4 times"));
    let stages = "stages: [{count: 1}, {count: 2, wait: 15s}]";
    assert_eq!(step(stages)["problems"], cut("1 time"));
    assert_eq!(step("gap: 15s")["problems"], cut("1 time"));
}

#[test]
fn an_optional_step_may_have_nobody_to_do_it() {
    let steps = |optional| {
        let late = format!("  late: {{{NEVER}, who: phone-1, do: ping, optional: true}}");
        with_steps(&format!(
            "{late}\n  those: {{at: 4500ms, who: {{step: late}}, do: ping{optional}}}"
        ))
    };

    let (dataset, _) = record(&steps(""), None);
    assert_eq!(
        dataset.problems,
        ["steps: the step `those` had nobody to do it"]
    );
    let (dataset, _) = record(&steps(", optional: true"), None);
    assert_eq!(dataset.problems, Vec::<String>::new());
}

/// What a phone missed because its UPF does not reach its gNB is the scenario's doing.
#[test]
fn phones_out_of_reach_of_their_upf_are_only_a_note() {
    let yaml = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
  upfs: {central: {}, edge: {gnbs: [west]}}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, inactivity_timer: 5s}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 800, y: 0}, inactivity_timer: 5s}
phones: {}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    points: [{x: 0, y: 0}, {x: 800, y: 0}]
    mobility: {model: path, speed: 50km/h}
    open_session_after: 1s
    traffic: {push: {every: 15s, downlink: {packets: 1, octets: 300}}}
timeline: {go: {at: 1s, who: g, do: register}}
capture: {interfaces: []}
stop: {at: 2min}
"#;

    let (_, report) = record(yaml, None);

    assert_eq!(report["valid"], true, "{report}");
    let notes = report["checks"]["outcome"]["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{report}");
    let note = notes[0].as_str().unwrap();
    let start = "g-1 was at a gNB that its UPF does not reach, and missed ";
    assert!(note.starts_with(start), "{note}");
}

/// Until the phone is told to register while it hears a gNB, because then it starts anew.
#[test]
fn a_phone_that_heard_no_gnb_may_be_unable_afterwards() {
    // No phone has this data session. The phone hears no gNB from about 15 s to 35 s.
    let ping = |at: u32| format!("ping: {{at: {at}s, who: one, do: ping, session: 7}}");
    let register = |at: u32| format!("again: {{at: {at}s, who: one, do: register}}");
    let after = |first: String, ping: String| format!("{first}\n  {ping}");
    let found = [
        (1, ping(5), "problem"),
        (1, ping(25), "note"),
        (1, ping(70), "note"),
        (1, after(register(20), ping(70)), "note"),
        (20, after(register(21), ping(22)), "note"),
        (1, after(register(50), ping(70)), "problem"),
    ];
    for (join, orders, expected) in found {
        let yaml = format!(
            r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: urban_macro, lowest_level: -95}}
gnbs:
  west: {{id: 000001/24, tracking_area: "000001", position: {{x: 0, y: 0}}}}
phones: {{}}
groups:
  one: {{count: 1, first_supi: imsi-999700000000001, gnbs: [west], area: {{from: {{x: 100, y: 0}}, to: {{x: 100, y: 0}}}}}}
capture: {{interfaces: []}}
stop: {{at: 90s}}
timeline:
  join: {{at: {join}s, who: one, do: register}}
  away: {{at: 10s, who: one, do: move, to: {{x: 2000, y: 0}}, speed: 500km/h}}
  home: {{at: 25s, who: one, do: move, to: {{x: 100, y: 0}}, speed: 500km/h}}
  {orders}
"#
        );
        let (problems, notes) = steps(&yaml);
        let counts = (count(&problems), count(&notes));
        let expected = if expected == "note" { (0, 1) } else { (1, 0) };
        assert_eq!(counts, expected, "{join}, {orders}: {problems}{notes}");
    }
}
