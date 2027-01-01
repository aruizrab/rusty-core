//! Tests of what apps do when their server does not answer, and of steps for servers.

use std::time::Duration;

use rusty_core_scenario::{
    EachTry, FaultInterface, MessageEffect, Reaction, Scenario, Step, What, json_schema,
};

const SECOND: Duration = Duration::from_secs(1);

/// A scenario whose phones have a stream with these keys, and with these steps.
fn with(stream: &str, steps: &str) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], servers: {{cloud: {{}}}}}}
gnbs: {{g: {{id: 000001/24, tracking_area: \"000001\"}}}}
phones: {{}}
groups:
  meters:
    count: 2
    first_supi: imsi-999700000000001
    gnbs: [g]
    open_session_after: 1s
    traffic: {{report: {{every: 1min, {stream}}}}}
timeline:
  start: {{at: 1s, who: meters, do: register}}
{steps}
capture: {{interfaces: []}}
stop: {{at: 1h}}
"
    )
}

const BOTH: &str = "uplink: {size: 1kB}, downlink: {size: 1kB}";

fn parse(yaml: &str) -> Scenario {
    Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"))
}

fn reaction(stream: &str) -> Option<Reaction> {
    let scenario = parse(&with(stream, ""));
    let traffic = scenario.groups["meters"].portions[0]
        .profile
        .traffic
        .as_ref();
    traffic.expect("traffic").streams["report"].on_failure
}

fn on_failure(written: &str) -> Reaction {
    reaction(&format!("{BOTH}, on_failure: {written}")).expect("it waits for an answer")
}

/// The only problem of a file, without its place, which has to begin with this word.
fn problem(yaml: &str, word: &str) -> String {
    let problems = Scenario::parse(yaml).expect_err(yaml);
    let [problem] = &problems[..] else {
        panic!("{yaml}{problems:?}")
    };
    let line = usize::try_from(problem.line).expect("a line number") - 1;
    let column = usize::try_from(problem.column).expect("a column number") - 1;
    let text = yaml.lines().nth(line).unwrap_or_default();
    let at = text.get(column..).unwrap_or_default();
    assert!(at.starts_with(word), "{problem} points at {at:?}");
    problem.message.clone()
}

/// The table of ADR 21. Presets that were released before there were reactions rely on `patient`, so it never
/// changes.
#[test]
fn reactions_are_as_in_the_record() {
    let patient = on_failure("patient");
    let expected = on_failure(
        "{answer_within: 10s, first_wait: 1s, grows_by: 2, longest_wait: 128s, random_part: \"50%\", tries: 10, \
         rest_for: 15min, each_try: send_again, ignores_waits: false}",
    );
    assert_eq!(patient, expected);
    let stubborn = on_failure(
        "{answer_within: 5s, first_wait: 0s, grows_by: 1, longest_wait: 0s, random_part: \"0%\", tries: unlimited, \
         each_try: send_again, ignores_waits: false}",
    );
    assert_eq!(on_failure("stubborn"), stubborn);
    let broken = on_failure(
        "{answer_within: 10s, first_wait: 50s, grows_by: 1, longest_wait: 50s, random_part: \"0%\", tries: unlimited, \
         each_try: restart_modem, ignores_waits: true}",
    );
    assert_eq!(on_failure("broken"), broken);
    let record = include_str!("../../../../docs/adr/0021-phone-profiles.md");
    for row in [
        "| 10s* | 5s [b] | 10s* |",
        "| 1s [a] | 0s [b] | 50s [c] |",
        "| 128s [a] | 0s | 50s |",
        "| 15min* | | |",
    ] {
        assert!(record.contains(row), "{row}");
    }
}

/// Only an app that waits for an answer notices that there is none.
#[test]
fn patient_is_the_default_where_an_answer_is_expected() {
    assert_eq!(reaction(BOTH), Some(Reaction::PATIENT));
    assert_eq!(reaction("uplink: {size: 1kB}"), None);
    assert_eq!(reaction("downlink: {size: 1kB}"), None);
}

#[test]
fn a_reaction_can_change_some_values_of_another() {
    let found = on_failure("{like: stubborn, answer_within: 20s, each_try: reopen_session}");
    assert_eq!(found.answer_within, 20 * SECOND);
    assert_eq!(found.each_try, EachTry::ReopenSession);
    assert_eq!(found.first_wait, Reaction::STUBBORN.first_wait);
    assert_eq!(found.tries, None);
    // It gives up now, and says how long it rests.
    let found = on_failure("{like: broken, tries: 3, rest_for: 1h}");
    assert_eq!((found.tries, found.rest_for), (Some(3), 3600 * SECOND));
    let found = on_failure("{like: patient, tries: unlimited, grows_by: 1.5}");
    assert_eq!((found.tries, found.rest_for), (None, Duration::ZERO));
    assert_eq!(found.grows_by_percent, 150);
    // A first wait that is longer than the longest one takes that with it.
    let found = on_failure("{like: stubborn, first_wait: 9s}");
    assert_eq!(found.longest_wait, 9 * SECOND);
}

#[test]
fn rejects_reactions_that_cannot_be() {
    for (reaction, word, message) in [
        (
            "angry",
            "angry",
            "\"angry\" is no reaction, expected patient, stubborn or broken",
        ),
        (
            "{like: patient, tries: 0}",
            "0",
            "`tries` is a whole number from 1 on, or `unlimited`",
        ),
        (
            "{like: patient, tries: forever}",
            "forever",
            "`tries` is a whole number from 1 on, or `unlimited`",
        ),
        (
            "{like: patient, longest_wait: 500ms}",
            "500ms",
            "`longest_wait` cannot be less than `first_wait`",
        ),
        (
            "{like: patient, answer_within: 0s}",
            "0s",
            "an app waits at least `1ms` for an answer",
        ),
        (
            "{like: patient, grows_by: 0.5}",
            "0.5",
            "`grows_by` is a number from 1 to 100 with up to two decimals",
        ),
        (
            "{like: stubborn, rest_for: 1min}",
            "1min",
            "an app that never gives up does not rest, so leave out `rest_for`",
        ),
        (
            "{like: stubborn, tries: 3}",
            "{like",
            "an app that gives up needs `rest_for`",
        ),
        (
            "{like: patient, each_try: pray}",
            "pray",
            "\"pray\" is no way to try again, expected send_again, reopen_session or restart_modem",
        ),
        (
            "{like: patient, ignores_waits: 1}",
            "1",
            "`ignores_waits` is `true` or `false`",
        ),
        (
            "{answer_within: 10s, first_wait: 1s, grows_by: 2, longest_wait: 1min, random_part: \"5%\", tries: 1, \
             each_try: send_again}",
            "{answer",
            "without `like`, `on_failure` needs all its keys, but `rest_for`, `ignores_waits` is not there",
        ),
    ] {
        let yaml = with(&format!("{BOTH}, on_failure: {reaction}"), "");
        assert_eq!(problem(&yaml, word), message, "{reaction}");
    }
    let yaml = with("uplink: {size: 1kB}, on_failure: patient", "");
    assert_eq!(
        problem(&yaml, "patient"),
        "only a stream with `uplink` and `downlink` waits for an answer, so leave out `on_failure`"
    );
}

/// The step with this in the scenario above.
fn step(step: &str) -> Step {
    let mut scenario = parse(&with(BOTH, &format!("  x: {{{step}}}")));
    scenario.timeline.remove("x").expect("the step")
}

#[test]
fn servers_can_fail_or_answer_late() {
    for server in ["internet", "cloud"] {
        let fails = step(&format!("at: 1min, for: 5min, who: {server}, do: fail"));
        let late = step(&format!("at: 1min, who: {server}, do: answer_late, by: 3s"));
        assert!(fails.fault && late.fault);
        let (What::Messages(fails), What::Messages(late)) = (fails.what, late.what) else {
            panic!("these are about messages");
        };
        assert_eq!(fails.effect, MessageEffect::Drop);
        assert_eq!(late.effect, MessageEffect::Delay(3 * SECOND));
        for messages in [&fails, &late] {
            assert_eq!(messages.interface, FaultInterface::N6);
            assert_eq!(messages.chance, 100);
        }
        // Nothing gets to one that fails, and nothing comes from it.
        assert_eq!(
            fails.end.as_ref().map(ToString::to_string).as_deref(),
            Some(server)
        );
        assert_eq!(
            late.from.as_ref().map(ToString::to_string).as_deref(),
            Some(server)
        );
    }
    let what = step("at: 1min, who: g, do: fail").what;
    assert!(matches!(what, What::Fail(_)), "{what:?}");
}

#[test]
fn rejects_steps_for_servers_that_cannot_be() {
    for (step, word, message) in [
        (
            "at: 1min, who: g, do: answer_late, by: 1s",
            "g",
            "the network has no server named g",
        ),
        (
            "at: 1min, who: internet, do: answer_late",
            "answer_late",
            "this step needs the key `by`",
        ),
        (
            "at: 1min, who: internet, do: answer_late, by: 0s",
            "0s",
            "`by` has to be more than zero, or nothing happens",
        ),
        (
            "at: 1min, who: [internet, cloud], do: answer_late, by: 1s",
            "[internet",
            "this step is for one server, so write its name here",
        ),
        (
            "at: 1min, who: [internet], do: fail",
            "internet",
            "internet is a server. `fail` for one needs only its name in `who`",
        ),
        (
            "at: 1min, do: answer_late, by: 1s",
            "answer_late",
            "this step needs the key `who`",
        ),
    ] {
        let yaml = with(BOTH, &format!("  x: {{{step}}}"));
        assert_eq!(problem(&yaml, word), message, "{step}");
    }
}

/// The schema does not know the word that only the reader uses.
#[test]
fn the_schema_has_no_hidden_words() {
    assert!(json_schema().contains("answer_late"));
    assert!(!json_schema().contains("fail_server"));
    let yaml = with(BOTH, "  x: {at: 1min, who: internet, do: fail_server}");
    Scenario::parse(&yaml).expect_err("nobody can write that");
}
