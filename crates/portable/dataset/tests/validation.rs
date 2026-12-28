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
