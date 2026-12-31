//! Calls the API as a client would, through the octets of its messages.

#![expect(
    clippy::unwrap_used,
    reason = "a test may panic, also in its helper functions"
)]

use std::io;
use std::time::Duration;

use prost::Message;
use rusty_core_control::{Code, Control, DEFINITION, Error, Limits, Next, v1alpha1::*};
use rusty_core_dataset::Recorder;
use rusty_core_node::Time;
use rusty_core_scenario::Scenario;
use rusty_core_setup::Simulation;
use rusty_core_types::collections::BTreeMap;
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const FAULTS: &str = include_str!("../../../../scenarios/faults.yaml");
const GROUPS: &str = include_str!("../../../../scenarios/two-groups.yaml");
const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const SECOND: u64 = 1_000_000_000;

fn call<A: Message + Default>(
    control: &mut Control,
    method: &str,
    request: &impl Message,
) -> Result<A, Error> {
    let answer = control.call(method, &request.encode_to_vec())?;
    Ok(A::decode(&*answer).expect("an answer that can be read"))
}

fn create(control: &mut Control, scenario: &str) -> Result<Run, Error> {
    let scenario = scenario.to_owned();
    call(
        control,
        "CreateRun",
        &CreateRunRequest {
            scenario,
            ..CreateRunRequest::default()
        },
    )
}

fn get(control: &mut Control, run: &str) -> Result<Run, Error> {
    let run = run.to_owned();
    call(control, "GetRun", &GetRunRequest { run })
}

fn play(
    control: &mut Control,
    run: &str,
    speed: Option<f64>,
    until_ns: Option<u64>,
) -> Result<Run, Error> {
    let run = run.to_owned();
    let request = PlayRequest {
        run,
        speed,
        until_ns,
    };
    call(control, "Play", &request)
}

/// Plays until no run plays any more, some inputs at a time.
fn advance(control: &mut Control, inputs: u32) {
    while control.advance(Duration::ZERO, inputs).is_some() {}
}

fn all(run: &str) -> StreamEventsRequest {
    StreamEventsRequest {
        run: run.to_owned(),
        stop_at_newest: true,
        ..StreamEventsRequest::default()
    }
}

/// What a stream has until it waits or ends.
fn read(
    control: &Control,
    request: &StreamEventsRequest,
) -> Result<Vec<StreamEventsResponse>, Error> {
    // It has everything that a recording has, so tests can compare the two.
    let mut stream = control.subscribe("StreamLabeledEvents", &request.encode_to_vec())?;
    let mut answers = Vec::new();
    while let Next::Answer(answer) = control.next(&mut stream)? {
        // Few events are long, so an answer is hardly longer than what it is meant to have.
        assert!(answer.len() < 300 << 10, "{}", answer.len());
        answers.push(StreamEventsResponse::decode(&*answer).unwrap());
    }
    Ok(answers)
}

fn events(control: &Control, request: &StreamEventsRequest) -> Vec<Event> {
    let answers = read(control, request).unwrap();
    answers.into_iter().flat_map(|it| it.events).collect()
}

/// A run that has ended.
fn ended(scenario: &str, limits: Limits) -> Control {
    let mut control = Control::new(limits);
    create(&mut control, scenario).unwrap();
    play(&mut control, "run-1", None, None).unwrap();
    advance(&mut control, 1000);
    control
}

fn code<T: std::fmt::Debug>(result: Result<T, Error>) -> Code {
    result.unwrap_err().code
}

#[test]
fn a_first_call_says_what_the_core_can_do() {
    let mut control = Control::default();
    let hello: HelloResponse = call(&mut control, "Hello", &HelloRequest {}).unwrap();
    assert_eq!(hello.version, rusty_core_dataset::VERSION);
    assert_eq!(hello.mode(), Mode::Sim);
    assert_eq!(hello.role(), Role::Owner);
    let capabilities: Vec<_> = hello.capabilities().collect();
    let expected = [
        Capability::CreateRuns,
        Capability::Play,
        Capability::Fork,
        Capability::Save,
        Capability::Change,
    ];
    assert_eq!(capabilities, expected);
    assert_eq!(hello.limits.unwrap().runs, Limits::default().runs);
}

#[test]
fn a_run_starts_paused_and_plays_to_its_end() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap();
    let scenario = Scenario::parse(PING).unwrap();
    let end_ns = u64::try_from(scenario.stop.at.as_nanos()).unwrap();
    let expected = Run {
        run: "run-1".to_owned(),
        state: RunState::Paused.into(),
        end_ns,
        scenario_sha256: scenario.hash(),
        seed: scenario.seed,
        gnbs: 1,
        phones: 1,
        limits: run.limits,
        ..Run::default()
    };
    assert_eq!(run, expected);
    assert_eq!(control.advance(Duration::ZERO, 1000), None);
    assert_eq!(get(&mut control, "run-1").unwrap(), expected);

    let run = play(&mut control, "run-1", None, None).unwrap();
    assert_eq!(run.state(), RunState::Playing);
    advance(&mut control, 1000);
    let run = get(&mut control, "run-1").unwrap();
    assert_eq!((run.state(), run.time_ns), (RunState::Ended, end_ns));
    let state = [run.ready_gnbs, run.registered_phones, run.data_sessions];
    assert_eq!(state, [1, 1, 1]);
    assert!(run.events > 100, "{}", run.events);

    for until in [None, Some(1)] {
        let again = play(&mut control, "run-1", None, until);
        assert_eq!(code(again), Code::FailedPrecondition);
    }
}

/// The phone still takes itself for registered.
#[test]
fn a_phone_that_the_core_forgot_does_not_count() {
    let restart = "timeline:\n  crash: {at: 4500ms, who: amf, do: restart}";
    let yaml = PING.replacen("timeline:", restart, 1);
    let mut control = ended(&yaml, Limits::default());
    let run = get(&mut control, "run-1").unwrap();
    assert_eq!(run.state(), RunState::Ended);
    assert_eq!((run.registered_phones, run.data_sessions), (0, 0));
}

/// The file `name` of the dataset of the same run.
fn recorded_file(yaml: &str, name: &str) -> Vec<u8> {
    let scenario = Scenario::parse(yaml).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
    let new = |_: &str| io::Result::Ok(Vec::new());
    let mut recorder = Recorder::new(&scenario, yaml, names, addresses, new).unwrap();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut recorder);
    recorder
        .finish(Some(&simulation))
        .unwrap()
        .files
        .remove(name)
        .unwrap()
}

/// The rows of the event table of the same run, as `events.jsonl` has them.
fn recorded(yaml: &str) -> Vec<Value> {
    let yaml = yaml.replace("\ncapture:", "\ncapture:\n  tables: [jsonl]");
    let file = recorded_file(&yaml, "events.jsonl");
    let lines = file.split(|octet| *octet == b'\n');
    let lines = lines.filter(|line| !line.is_empty());
    lines
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

fn hexadecimal(octets: &[u8]) -> String {
    let digits = octets.iter().flat_map(|octet| [octet >> 4, octet & 0xF]);
    digits
        .filter_map(|digit| char::from_digit(digit.into(), 16))
        .collect()
}

/// As a row of `events.jsonl`.
fn row(event: &Event) -> Value {
    let hex = |octets: &Vec<u8>| hexadecimal(octets);
    let data = event.data.as_ref();
    let mut row = json!({
        "id": event.id, "cause": event.cause, "label": event.label, "time_ns": event.time_ns,
        "node": event.node, "kind": event.kind, "peer": event.peer, "timer": event.timer,
        "expires_ns": event.expires_ns, "interface": event.interface, "name": event.name,
        "octets": event.octets.as_ref().map(hex),
        "data": data.map(|data| serde_json::from_str::<Value>(data).unwrap()),
    });
    row.as_object_mut()
        .unwrap()
        .retain(|_, value| !value.is_null());
    row
}

#[test]
fn a_gnb_says_where_its_antenna_is_as_in_the_recording() {
    let started = |rows: Vec<Value>| -> Vec<Value> {
        let rows = rows.into_iter();
        rows.filter(|row| row["kind"] == "started" && row["data"]["antenna"].is_object())
            .collect()
    };
    let recorded = started(recorded(MOVING));
    assert_eq!(recorded.len(), 3);
    let mut control = Control::default();
    create(&mut control, MOVING).unwrap();
    play(&mut control, "run-1", None, Some(SECOND)).unwrap();
    advance(&mut control, 1000);
    let streamed = events(&control, &all("run-1"));
    assert_eq!(started(streamed.iter().map(row).collect()), recorded);
}

/// However the run is played.
#[test]
fn a_stream_has_the_rows_of_the_recording() {
    let recorded = recorded(FAULTS);
    let check = |control: &Control| {
        let events = events(control, &all("run-1"));
        let rows: Vec<_> = events.iter().map(row).collect();
        assert_eq!(rows.len(), recorded.len());
        for (row, recorded) in rows.iter().zip(&recorded) {
            assert_eq!(row, recorded);
        }
    };
    check(&ended(FAULTS, Limits::default()));

    let mut control = Control::default();
    create(&mut control, FAULTS).unwrap();
    // One input at a time, with pauses at any place and moment, and at several speeds.
    play(&mut control, "run-1", None, Some(SECOND)).unwrap();
    advance(&mut control, 1);
    assert_eq!(get(&mut control, "run-1").unwrap().time_ns, SECOND);
    let mut now = Duration::ZERO;
    for speed in [0.5, 3.0, 1000.0].into_iter().cycle().take(60) {
        play(&mut control, "run-1", Some(speed), None).unwrap();
        for _ in 0..5 {
            control.advance(now, 3);
            now += Duration::from_millis(7);
        }
        let request = PauseRequest {
            run: "run-1".to_owned(),
        };
        let run: Run = call(&mut control, "Pause", &request).unwrap();
        assert_eq!(run.state(), RunState::Paused);
    }
    play(&mut control, "run-1", None, None).unwrap();
    advance(&mut control, 1);
    check(&control);
}

/// Otherwise, every call would make more events than anybody has the time to read.
#[test]
fn only_runs_with_a_speed_keep_up_with_the_clock() {
    let mut control = Control::default();
    let speeds = [None, Some(2.0), Some(1.0)];
    for (number, speed) in (1..).zip(speeds) {
        create(&mut control, PING).unwrap();
        play(&mut control, &format!("run-{number}"), speed, None).unwrap();
    }
    let run = "run-3".to_owned();
    let _: Run = call(&mut control, "Pause", &PauseRequest { run }).unwrap();
    control.keep_up(Duration::ZERO, 1000);
    control.keep_up(Duration::from_millis(300), 1000);
    let times = ["run-1", "run-2", "run-3"].map(|run| get(&mut control, run).unwrap().time_ns);
    assert_eq!(times, [0, 600_000_000, 0]);
    assert_eq!(get(&mut control, "run-1").unwrap().steps, 0);
}

#[test]
fn the_speed_decides_how_the_time_passes() {
    let mut control = Control::default();
    create(&mut control, PING).unwrap();
    play(&mut control, "run-1", Some(2.0), None).unwrap();
    // The first call starts the clock, whatever it shows.
    let started = Duration::from_secs(100);
    let wait = control.advance(started, 1000).unwrap();
    assert_eq!(get(&mut control, "run-1").unwrap().time_ns, 0);
    assert!(wait <= Duration::from_millis(500), "{wait:?}");

    let quarter = Duration::from_millis(250);
    control.advance(started + quarter, 1000);
    assert_eq!(get(&mut control, "run-1").unwrap().time_ns, SECOND / 2);
    // Too few inputs for all that is due, so it does not wait.
    let wait = control.advance(started + 6 * quarter, 1);
    assert_eq!(wait, Some(Duration::ZERO));
    // It catches up. A clock that goes back does no harm.
    control.advance(started + 6 * quarter, 1000);
    assert_eq!(get(&mut control, "run-1").unwrap().time_ns, 3 * SECOND);
    control.advance(started, 1000);
    assert_eq!(get(&mut control, "run-1").unwrap().time_ns, 3 * SECOND);

    for speed in [0.0, -1.0, 0.0001, 1001.0, f64::NAN, f64::INFINITY] {
        let result = play(&mut control, "run-1", Some(speed), None);
        assert_eq!(code(result), Code::InvalidArgument, "{speed}");
    }
}

/// A long time in which nothing happens but measurements, which are not late.
#[test]
fn the_time_also_passes_while_nothing_happens() {
    let mut control = Control::default();
    let long = PING.replace("at: 5s", "at: 60s");
    assert_ne!(long, PING);
    create(&mut control, &long).unwrap();
    play(&mut control, "run-1", Some(1.0), None).unwrap();
    let mut now = Duration::ZERO;
    let mut second = 0;
    while let Some(wait) = control.advance(now, 1000) {
        assert!(wait <= Duration::from_secs(1), "{wait:?} at {now:?}");
        assert!(
            second == now.as_secs() || wait > Duration::ZERO,
            "at {now:?}"
        );
        let run = get(&mut control, "run-1").unwrap();
        assert_eq!(u128::from(run.time_ns), now.as_nanos());
        second = now.as_secs();
        now += wait;
    }
    assert_eq!(now, Duration::from_mins(1));
}

/// Whoever waits as long as told finds the run where it can go on, however its speed is rounded.
#[test]
fn a_run_gets_to_its_end_with_the_waits_that_it_asks_for() {
    for speed in [0.3, 3.0, 7.3, 1000.0] {
        let mut control = Control::default();
        create(&mut control, PING).unwrap();
        play(&mut control, "run-1", Some(speed), None).unwrap();
        let mut now = Duration::ZERO;
        let mut calls = 0;
        while let Some(wait) = control.advance(now, 1000) {
            now += wait;
            calls += 1;
            assert!(calls < 200, "it hangs at {now:?} with speed {speed}");
        }
        let took = now.as_secs_f64() * speed;
        assert!((5.0..5.000_001).contains(&took), "{took} at {speed}");
    }
}

/// The last measurements come after the last message, at the same moment.
#[test]
fn a_run_ends_only_after_all_that_happens_at_its_end() {
    let whole = recorded(PING).len() as u64;
    let mut control = Control::default();
    create(&mut control, PING).unwrap();
    loop {
        play(&mut control, "run-1", None, None).unwrap();
        control.advance(Duration::ZERO, 1);
        let run = "run-1".to_owned();
        let run: Run = call(&mut control, "Pause", &PauseRequest { run }).unwrap();
        assert_eq!(run.state() == RunState::Ended, run.events == whole);
        if run.state() == RunState::Ended {
            break;
        }
    }
}

#[test]
fn it_pauses_where_it_should() {
    let mut control = Control::default();
    let end = create(&mut control, PING).unwrap().end_ns;
    play(&mut control, "run-1", None, Some(SECOND + 1)).unwrap();
    advance(&mut control, 1000);
    let run = get(&mut control, "run-1").unwrap();
    assert_eq!((run.state(), run.time_ns), (RunState::Paused, SECOND + 1));
    for until in [SECOND, end + 1, u64::MAX] {
        let result = play(&mut control, "run-1", None, Some(until));
        assert_eq!(code(result), Code::OutOfRange, "{until}");
    }
}

#[test]
fn what_cannot_run_is_refused_and_leaves_nothing_behind() {
    let limits = Limits {
        runs: 2,
        phones: 300,
        scenario_octets: 10_000,
        ..Limits::default()
    };
    let mut control = Control::new(limits);
    let error = create(&mut control, "format: 2\nseed: x\n").unwrap_err();
    assert_eq!(error.code, Code::InvalidArgument);
    assert!(error.message.contains("\n2:7: "), "{error}");
    assert!(!error.message.contains(" more"), "that is all: {error}");
    let taken = PING.replace("gnb-1", "amf");
    assert_eq!(
        code(create(&mut control, &taken)),
        Code::InvalidArgument,
        "the name of another node"
    );
    let error = create(&mut control, &PING.replace('\n', "\n# comment\n").repeat(9)).unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted);
    let more = GROUPS.replace("count: 30", "count: 281"); // And 20 others.
    let more = more.replace("every: 100ms", "every: 1ms");
    assert_ne!(more, GROUPS);
    let error = create(&mut control, &more).unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted);
    assert!(error.message.contains("300"), "{error}");
    let list = |control: &mut Control| -> Vec<String> {
        let runs: ListRunsResponse = call(control, "ListRuns", &ListRunsRequest {}).unwrap();
        runs.runs.into_iter().map(|run| run.run).collect()
    };
    assert_eq!(list(&mut control), [""; 0]);

    create(&mut control, PING).unwrap();
    create(&mut control, PING).unwrap();
    assert_eq!(code(create(&mut control, PING)), Code::ResourceExhausted);
    let delete = DeleteRunRequest {
        run: "run-1".to_owned(),
    };
    let _: DeleteRunResponse = call(&mut control, "DeleteRun", &delete).unwrap();
    // Nobody takes the new run for the old one.
    assert_eq!(create(&mut control, PING).unwrap().run, "run-3");
    assert_eq!(list(&mut control), ["run-2", "run-3"]);
}

/// A scenario in which 100 phones move between gNBs that all know each other.
fn moving(gnbs: usize, movement: &str, more: &str) -> String {
    let names: Vec<_> = (0..gnbs).map(|number| format!("g{number}")).collect();
    let lines = names.iter().zip(1..).map(|(name, id)| {
        format!(
            "  {name}: {{id: {id:06x}/24, tracking_area: '000001', position: {{x: {id}, y: 0}}}}\n"
        )
    });
    format!(
        "format: 2\nseed: 1\nnetwork: {{plmn: 999-70, slices: ['1']}}\n\
         radio: {{environment: urban_macro}}\ngnbs:\n{}phones: {{}}\n\
         capture: {{interfaces: []}}\nstop: {{at: 1h}}\ngroups:\n  walkers:\n    count: 100\n    \
         first_supi: imsi-999700000000001\n    gnbs: [{}]\n    \
         {movement}\ntimeline:\n  start: {{at: 0s, who: walkers, do: register}}\n{more}",
        lines.collect::<String>(),
        names.join(", ")
    )
}

#[test]
fn nothing_in_a_scenario_is_without_a_limit() {
    let limits = Limits {
        gnbs: 3,
        faults: 2,
        points: 4,
        listed_gnbs: 5,
        ..Limits::default()
    };
    let path = |points: usize| {
        let points = vec!["{x: 0, y: 0}, {x: 9, y: 0}"; points / 2].join(", ");
        format!("points: [{points}]\n    mobility: {{model: path, speed: 5km/h}}")
    };
    let place = |far: u32| {
        format!(
            "area: {{from: {{x: 0, y: 0}}, to: {{x: {far}, y: 0}}}}\n    \
             mobility: {{model: random_waypoint, speed: 500km/h}}"
        )
    };
    let faults = |count: usize| {
        let faults =
            (0..count).map(|number| format!("  f{number}: {{at: 1s, do: restart, who: amf}}\n"));
        faults.collect::<String>()
    };
    let mut control = Control::new(limits);
    create(&mut control, &moving(3, &path(4), &faults(2))).unwrap();
    create(&mut control, &moving(3, &place(1000), "")).unwrap();
    for (scenario, problem) in [
        (moving(4, &path(4), ""), "4 gNBs, and the limit is 3"),
        (
            moving(3, &path(6), ""),
            "6 points on a path, and the limit is 4",
        ),
        (
            moving(3, &path(4), &faults(3)),
            "3 faults, and the limit is 2",
        ),
        (
            moving(3, &path(4), "").replace("{x: 3, y: 0}", "{x: 3, y: 0}, xn: [g0, g1, g0]"),
            "6 entries in the lists of gNBs, groups and UPFs, and the limit is 5",
        ),
        // It turns every few milliseconds.
        (
            moving(3, &place(1), ""),
            "turns on the way of a phone, and the limit is 10000",
        ),
    ] {
        let error = create(&mut control, &scenario).unwrap_err();
        assert_eq!(error.code, Code::ResourceExhausted, "{error}");
        assert!(error.message.contains(problem), "{error}");
    }

    // A step of a group counts once for each phone.
    let phone_steps = 20;
    let limits = Limits {
        phone_steps,
        ..Limits::default()
    };
    let group = |count: u32| {
        let group = format!(
            "groups:\n  a: {{count: {count}, first_supi: imsi-999700000000901, gnbs: [gnb-1]}}\n"
        );
        let steps = "timeline:\n  a: {at: 1s, who: a, do: register}\n";
        PING.replace("timeline:\n", &format!("{group}{steps}"))
    };
    let mut other = Control::new(limits);
    create(&mut other, &group(16)).unwrap();
    let error = create(&mut other, &group(17)).unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted, "{error}");
    let problem = "21 things to do in steps, and the limit is 20";
    assert!(error.message.contains(problem), "{error}");

    // Also what is wrong in it does not get longer and longer.
    let steps = (0..150).map(|number| format!("  s{number}: {{at: 0s, who: x, do: ping}}\n"));
    let steps = steps.collect::<String>();
    let wrong = PING.replace("timeline:\n", &format!("timeline:\n{steps}"));
    let error = create(&mut control, &wrong).unwrap_err();
    assert_eq!(error.message.lines().count(), 52, "{error}");
    assert!(error.message.ends_with("\nand 100 more"), "{error}");
}

#[test]
fn errors_are_short_and_say_what_is_wrong() {
    let mut control = Control::default();
    let long = "é".repeat(1 << 20);
    let error = get(&mut control, &long).unwrap_err();
    assert_eq!(error.code, Code::NotFound);
    assert!((3990..=4010).contains(&error.message.len()), "{error}");
    assert!(error.message.ends_with("é..."), "{error}");
    let error = control.call(&long, &[]).unwrap_err();
    assert!(error.message.len() < 4010, "{error}");

    let error = control.call("StreamEvents", &[]).unwrap_err();
    assert!(error.message.contains("answers with a stream"), "{error}");
    let error = control.subscribe("Hello", &[]).unwrap_err();
    assert!(error.message.contains("no stream"), "{error}");
    let run = create(&mut control, PING).unwrap().run;
    let error = play(&mut control, &run, Some(5e-324), None).unwrap_err();
    assert!(error.message.contains("a speed of 5e-324 is"), "{error}");
}

/// Every message on N2 becomes several, and so do all that they lead to.
fn flood() -> String {
    let faults = (0..5).map(|number| {
        format!(
            "  f{number}: {{at: 0s, for: 1h, do: duplicate, by: 1us, who: {{interface: n2}}}}\n"
        )
    });
    format!("{PING}{}", faults.collect::<String>())
}

#[test]
fn single_steps_do_not_get_past_the_limit_of_what_waits() {
    let limits = Limits {
        waiting: 200,
        ..Limits::default()
    };
    // Where it is too much for the first time.
    let mut control = Control::new(limits);
    create(&mut control, &flood()).unwrap();
    play(&mut control, "run-1", None, None).unwrap();
    control.advance(Duration::ZERO, u32::MAX);
    let steps = get(&mut control, "run-1").unwrap().steps;

    for to in [None, Some(step_request::To::NextMessage(true))] {
        let mut control = Control::new(limits);
        create(&mut control, &flood()).unwrap();
        let last = loop {
            let run = step(&mut control, "run-1", to).unwrap();
            if run.state() != RunState::Paused {
                break run;
            }
        };
        assert_eq!((last.state(), last.steps), (RunState::Failed, steps));
        assert!(
            last.problem.contains("the limit of 200 messages"),
            "{last:?}"
        );
    }

    // A run that is restored gets there with its last step.
    let mut control = Control::default();
    create(&mut control, &flood()).unwrap();
    step(&mut control, "run-1", Some(step_request::To::Steps(steps))).unwrap();
    advance(&mut control, 1000);
    let snapshot = save(&mut control, "run-1").unwrap();
    let mut control = Control::new(limits);
    restore(&mut control, snapshot).unwrap();
    advance(&mut control, 1000);
    let restored = get(&mut control, "run-1").unwrap();
    assert_eq!(
        (restored.state(), restored.steps),
        (RunState::Failed, steps)
    );
}

#[test]
fn a_run_with_too_much_under_way_fails() {
    let mut control = Control::new(Limits {
        waiting: 200,
        ..Limits::default()
    });
    create(&mut control, &flood()).unwrap();
    play(&mut control, "run-1", None, None).unwrap();
    // Not even one long call goes on for much longer.
    assert_eq!(control.advance(Duration::ZERO, u32::MAX), None);
    let run = get(&mut control, "run-1").unwrap();
    assert_eq!(run.state(), RunState::Failed);
    assert!(
        run.problem.contains("the limit of 200 messages"),
        "{}",
        run.problem
    );
    let error = play(&mut control, "run-1", None, None).unwrap_err();
    assert_eq!(error.code, Code::FailedPrecondition);
    assert!(error.message.contains(&run.problem), "{error}");
    // It stays where it is.
    assert_eq!(control.advance(Duration::ZERO, 1000), None);
    assert_eq!(get(&mut control, "run-1").unwrap(), run);
    // What happened until then is still there, and a stream ends.
    let request = StreamEventsRequest {
        stop_at_newest: false,
        ..all("run-1")
    };
    assert_eq!(events(&control, &request).len() as u64, run.events);
    let mut stream = control
        .subscribe("StreamLabeledEvents", &request.encode_to_vec())
        .unwrap();
    while let Next::Answer(_) = control.next(&mut stream).unwrap() {}
    assert_eq!(control.next(&mut stream), Ok(Next::End));
}

#[test]
fn as_much_as_the_limit_may_be_under_way() {
    let is_enough = |waiting| {
        let mut control = Control::new(Limits {
            waiting,
            ..Limits::default()
        });
        create(&mut control, PING).unwrap();
        play(&mut control, "run-1", None, None).unwrap();
        advance(&mut control, 100_000);
        let run = get(&mut control, "run-1").unwrap();
        let problem = match run.state() {
            RunState::Ended => String::new(),
            _ => {
                format!("the run has reached the limit of {waiting} messages and timers that wait")
            }
        };
        assert_eq!(run.problem, problem);
        problem.is_empty()
    };
    let limit = (1..1000).find(|limit| is_enough(*limit)).unwrap();
    assert!(limit > 1, "no limit was too low");
}

/// A file from elsewhere can lead there too.
#[test]
fn restoring_a_run_with_too_much_under_way_fails() {
    let mut control = Control::default();
    create(&mut control, PING).unwrap();
    play(&mut control, "run-1", None, Some(SECOND)).unwrap();
    advance(&mut control, 1000);
    let snapshot = save(&mut control, "run-1").unwrap();
    let mut control = Control::new(Limits {
        waiting: 1,
        ..Limits::default()
    });
    restore(&mut control, snapshot).unwrap();
    advance(&mut control, 1000);
    let run = get(&mut control, "run-1").unwrap();
    assert_eq!(run.state(), RunState::Failed);
    assert!(
        run.problem.contains("the limit of 1 messages"),
        "{}",
        run.problem
    );
}

/// One input can lead to thousands of packets, so the number of inputs alone says little.
#[test]
fn a_burst_of_packets_does_not_keep_anybody_waiting() {
    let mut control = Control::default();
    let traffic = "traffic: {app: {every: {each_time: {average: 1s}}, uplink: {packets: 5000, octets: 100}}}, real_packets: 100%";
    let groups = format!(
        "groups:\n  a: {{count: 20, first_supi: imsi-999700000000901, gnbs: [gnb-1], \
         open_session_after: 100ms, {traffic}}}\ntimeline:\n  a: {{at: 0s, who: a, do: register}}\n"
    );
    create(&mut control, &PING.replace("timeline:\n", &groups)).unwrap();
    play(&mut control, "run-1", None, Some(2 * SECOND)).unwrap();
    let (mut most, mut steps) = (0, 0);
    let mut before = get(&mut control, "run-1").unwrap();
    while control.advance(Duration::ZERO, 100).is_some() {
        let run = get(&mut control, "run-1").unwrap();
        if run.events - before.events > most {
            most = run.events - before.events;
            steps = run.steps - before.steps;
        }
        before = run;
    }
    // The last input of a call may be such a burst.
    assert!((5000..7000).contains(&most), "{most}");
    assert!(steps < 100, "it has enough after the burst");
}

#[test]
fn names_of_runs_have_to_be_exact() {
    let mut control = Control::default();
    create(&mut control, PING).unwrap();
    for run in ["", "1", "run-", "run-2", "run-01", "run-+1", "Run-1"] {
        assert_eq!(code(get(&mut control, run)), Code::NotFound, "{run}");
        assert_eq!(code(read(&control, &all(run))), Code::NotFound, "{run}");
    }
}

#[test]
fn a_filter_leaves_out_what_does_not_fit() {
    let control = ended(FAULTS, Limits::default());
    let everything = events(&control, &all("run-1"));
    let texts = |values: &[&str]| values.iter().map(|&it| it.to_owned()).collect::<Vec<_>>();
    let filter = EventFilter {
        kinds: texts(&["sent", "received"]),
        nodes: texts(&["gnb-1"]),
        interfaces: texts(&["n2"]),
        names: Vec::new(),
    };
    let fits = |event: &&Event| {
        let nodes = [Some(&event.node), event.peer.as_ref()];
        ["sent", "received"].contains(&event.kind.as_str())
            && nodes.into_iter().flatten().any(|node| node == "gnb-1")
            && event.interface.as_deref() == Some("n2")
    };
    let expected: Vec<_> = everything.iter().filter(fits).cloned().collect();
    assert!(expected.iter().any(|event| event.node == "amf"));
    let name = expected[0].name.clone().unwrap();
    let mut request = all("run-1");
    request.filter = Some(filter.clone());
    assert_eq!(events(&control, &request), expected);

    let names = vec![name.clone()];
    request.filter = Some(EventFilter { names, ..filter });
    let expected: Vec<_> = expected
        .into_iter()
        .filter(|event| event.name.as_ref() == Some(&name))
        .collect();
    assert_eq!(events(&control, &request), expected);

    for filter in [
        EventFilter {
            kinds: texts(&["Sent"]),
            ..EventFilter::default()
        },
        EventFilter {
            interfaces: texts(&["N2"]),
            ..EventFilter::default()
        },
    ] {
        request.filter = Some(filter);
        assert_eq!(code(read(&control, &request)), Code::InvalidArgument);
    }
}

/// Otherwise, each step of a run would tell everybody that there was nothing for them.
#[test]
fn a_stream_without_events_that_fit_says_little() {
    // Only how far it came, to go on from there.
    let mut control = Control::default();
    let answers = nothing_fits(&mut control, PING);
    let events = get(&mut control, "run-1").unwrap().events;
    let expected = StreamEventsResponse {
        cursor: events,
        ..StreamEventsResponse::default()
    };
    assert_eq!(answers, [expected]);

    // In a long run, also now and then on the way.
    let mut control = Control::default();
    let answers = nothing_fits(&mut control, GROUPS);
    let cursors: Vec<_> = answers.iter().map(|answer| answer.cursor).collect();
    let (last, others) = cursors.split_last().unwrap();
    assert_eq!(*last, get(&mut control, "run-1").unwrap().events);
    assert!(!others.is_empty(), "{cursors:?}");
    let mut before = 0;
    for cursor in others {
        assert!((4096..8192).contains(&(cursor - before)), "{cursors:?}");
        before = *cursor;
    }
}

/// Nobody could tell it later, because the next answer only counts from where the last one was.
#[test]
fn a_reader_hears_at_once_what_it_missed_if_nothing_fits() {
    let limits = Limits {
        event_octets: 20_000,
        ..Limits::default()
    };
    let mut control = Control::new(limits);
    let answers = nothing_fits(&mut control, GROUPS);
    let missed: u64 = answers.iter().map(|answer| answer.dropped).sum();
    let events = get(&mut control, "run-1").unwrap().events;
    // Most are gone before each of its turns.
    assert!(missed > events / 2, "{missed} of {events}");
}

/// All answers to a reader for whom no event fits, while the run plays to its end.
fn nothing_fits(control: &mut Control, scenario: &str) -> Vec<StreamEventsResponse> {
    let run = create(control, scenario).unwrap().run;
    let request = StreamEventsRequest {
        filter: Some(EventFilter {
            nodes: vec!["nobody".to_owned()],
            ..EventFilter::default()
        }),
        stop_at_newest: false,
        ..all(&run)
    };
    let stream = control.subscribe("StreamLabeledEvents", &request.encode_to_vec());
    let mut stream = stream.unwrap();
    play(control, &run, None, None).unwrap();
    let mut answers = Vec::new();
    loop {
        control.advance(Duration::ZERO, 60);
        match control.next(&mut stream).unwrap() {
            Next::Answer(answer) => {
                answers.push(StreamEventsResponse::decode(&*answer).unwrap());
            }
            Next::Wait => {}
            Next::End => return answers,
        }
    }
}

/// Every node or event is compared with it, while all others wait.
#[test]
fn long_lists_are_refused() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    let mut ask = |names: Vec<String>| {
        let filter = |filter| StreamEventsRequest {
            filter: Some(filter),
            ..all(&run)
        };
        let nodes = ListNodesRequest {
            run: run.clone(),
            names: names.clone(),
            ..ListNodesRequest::default()
        };
        let nodes: Result<ListNodesResponse, _> = call(&mut control, "ListNodes", &nodes);
        let by_node = filter(EventFilter {
            nodes: names.clone(),
            ..EventFilter::default()
        });
        let by_name = filter(EventFilter {
            names,
            ..EventFilter::default()
        });
        let subscribe = |request: StreamEventsRequest| {
            let stream = control.subscribe("StreamLabeledEvents", &request.encode_to_vec());
            stream.map(|_| ())
        };
        [nodes.map(|_| ()), subscribe(by_node), subscribe(by_name)]
    };
    let names = |count, length| (0..count).map(|it| format!("{it:0length$}")).collect();
    assert_eq!(ask(names(1000, 256)), [Ok(()), Ok(()), Ok(())]);
    for refused in [names(1001, 4), names(1, 257)] {
        assert_eq!(ask(refused).map(code), [Code::InvalidArgument; 3]);
    }
}

#[test]
fn a_list_of_kinds_is_not_long() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    let mut ask = |count| {
        let request = ListNodesRequest {
            run: run.clone(),
            kinds: vec![NodeKind::Amf.into(); count],
            ..ListNodesRequest::default()
        };
        let nodes: Result<ListNodesResponse, _> = call(&mut control, "ListNodes", &request);
        nodes
    };
    assert_eq!(ask(1000).unwrap().nodes.len(), 1);
    assert_eq!(code(ask(1001)), Code::InvalidArgument);
}

/// Measurements are not inputs, but there can be millions of them while nothing else happens.
/// Whoever wants to pause such a run must not have to wait until they are done.
#[test]
fn a_run_that_only_measures_does_not_keep_anybody_waiting() {
    let yaml = PING.replace("capture:", "capture:\n  measure_every: 1ms");
    let yaml = yaml.replace("at: 5s", "at: 5000h");
    for speed in [None, Some(1000.0)] {
        let mut control = Control::default();
        let run = create(&mut control, &yaml).unwrap().run;
        play(&mut control, &run, speed, None).unwrap();
        // The second time, the clock has jumped.
        for now in [Duration::ZERO, Duration::from_secs(3600)] {
            let before = get(&mut control, &run).unwrap().events;
            control.advance(now, 100);
            let after = get(&mut control, &run).unwrap().events;
            assert!(after - before < 10_000, "{after} events");
        }
        let later = get(&mut control, &run).unwrap();
        assert!(later.events > 0);
        assert_eq!(later.state(), RunState::Playing);
        let pause = PauseRequest { run };
        let paused: Run = call(&mut control, "Pause", &pause).unwrap();
        assert_eq!(paused.state(), RunState::Paused);
    }
}

#[test]
fn a_stream_goes_on_from_its_cursor() {
    let mut control = Control::default();
    create(&mut control, PING).unwrap();
    play(&mut control, "run-1", None, Some(SECOND)).unwrap();
    advance(&mut control, 1000);
    let mut request = all("run-1");
    let mut got = events(&control, &request);
    request.after = get(&mut control, "run-1").unwrap().events;
    assert_eq!(request.after, got.len() as u64);
    assert_eq!(read(&control, &request).unwrap(), []);

    // Without `stop_at_newest`, it waits.
    request.stop_at_newest = false;
    let mut stream = control
        .subscribe("StreamLabeledEvents", &request.encode_to_vec())
        .unwrap();
    assert_eq!(control.next(&mut stream), Ok(Next::Wait));
    play(&mut control, "run-1", None, None).unwrap();
    advance(&mut control, 1000);
    while let Next::Answer(answer) = control.next(&mut stream).unwrap() {
        let answer = StreamEventsResponse::decode(&*answer).unwrap();
        assert_eq!(answer.dropped, 0);
        got.extend(answer.events);
        assert_eq!(answer.cursor, got.len() as u64);
    }
    assert_eq!(control.next(&mut stream), Ok(Next::End));
    assert_eq!(got, events(&control, &all("run-1")));

    request.after = got.len() as u64 + 1;
    assert_eq!(code(read(&control, &request)), Code::OutOfRange);

    let run = "run-1".to_owned();
    let _: DeleteRunResponse = call(&mut control, "DeleteRun", &DeleteRunRequest { run }).unwrap();
    assert_eq!(code(control.next(&mut stream)), Code::NotFound);
}

#[test]
fn a_reader_learns_how_many_events_it_missed() {
    let everything = events(&ended(PING, Limits::default()), &all("run-1"));
    let limits = Limits {
        event_octets: 20_000,
        ..Limits::default()
    };
    let control = ended(PING, limits);
    let answers = read(&control, &all("run-1")).unwrap();
    let dropped = usize::try_from(answers[0].dropped).unwrap();
    assert!(dropped > 0);
    let kept: Vec<_> = answers.iter().flat_map(|it| &it.events).cloned().collect();
    assert!(kept.len() > 10, "{}", kept.len());
    assert_eq!(kept, everything[dropped..]);
    assert!(answers[1..].iter().all(|answer| answer.dropped == 0));

    // Only those after its cursor.
    let mut request = all("run-1");
    request.after = dropped as u64 - 3;
    assert_eq!(read(&control, &request).unwrap()[0].dropped, 3);
    request.after = dropped as u64;
    assert_eq!(read(&control, &request).unwrap()[0].dropped, 0);

    // It hears of them also if no event fits.
    request.after = 0;
    let nodes = vec!["nobody".to_owned()];
    request.filter = Some(EventFilter {
        nodes,
        ..EventFilter::default()
    });
    let answers = read(&control, &request).unwrap();
    assert_eq!(answers[0].dropped, dropped as u64);
    let last = answers.last().unwrap();
    assert_eq!(last.cursor, everything.len() as u64);
}

/// Otherwise clients would have to raise their limit.
#[test]
fn long_streams_come_in_answers_of_limited_size() {
    let control = ended(GROUPS, Limits::default());
    let answers = read(&control, &all("run-1")).unwrap();
    assert!(answers.len() > 1, "{}", answers.len());
    let longest = answers.iter().map(Message::encoded_len).max().unwrap();
    assert!(longest < 1 << 20, "{longest}");
}

#[test]
fn nodes_show_their_state_page_by_page() {
    let mut control = ended(PING, Limits::default());
    let list = |control: &mut Control, request: &ListNodesRequest| {
        call::<ListNodesResponse>(control, "ListNodes", request)
    };
    let mut request = ListNodesRequest {
        run: "run-1".to_owned(),
        ..ListNodesRequest::default()
    };
    let all = list(&mut control, &request).unwrap();
    assert_eq!(all.next_page_token, "");
    let nodes: BTreeMap<_, _> = all.nodes.iter().map(|it| (&*it.name, it)).collect();
    assert_eq!(nodes.len(), 8, "{nodes:?}");
    let amf = AmfState {
        registered_phones: 1,
        connected_phones: 1,
    };
    assert_eq!(nodes["amf"].state, Some(node::State::Amf(amf)));
    let upf = UpfState { data_sessions: 1 };
    assert_eq!(nodes["upf"].state, Some(node::State::Upf(upf)));
    let gnb = GnbState {
        ready: true,
        phones: 1,
    };
    assert_eq!(nodes["gnb-1"].state, Some(node::State::Gnb(gnb)));
    assert_eq!(nodes["gnb-1"].address, "10.128.0.1");
    let phone = PhoneState {
        registered: true,
        gnb: "gnb-1".to_owned(),
        data_sessions: vec![DataSession {
            number: 1,
            address: "10.0.0.1".to_owned(),
            data_network: "internet".to_owned(),
        }],
        answered_pings: 2,
        ..PhoneState::default()
    };
    assert_eq!(nodes["phone-1"].state, Some(node::State::Phone(phone)));

    let mut paged = Vec::new();
    request.page_size = 2;
    loop {
        let page = list(&mut control, &request).unwrap();
        assert!(page.nodes.len() <= 2);
        paged.extend(page.nodes);
        request.page_token = page.next_page_token;
        if request.page_token.is_empty() {
            break;
        }
    }
    assert_eq!(paged, all.nodes);

    request.kinds = vec![NodeKind::Gnb.into(), NodeKind::Amf.into()];
    let names = |answer: ListNodesResponse| -> Vec<_> {
        answer.nodes.into_iter().map(|node| node.name).collect()
    };
    let found = names(list(&mut control, &request).unwrap());
    assert_eq!(found, ["amf", "gnb-1"]);
    request.names = vec!["gnb-1".to_owned(), "phone-1".to_owned()];
    let found = names(list(&mut control, &request).unwrap());
    assert_eq!(found, ["gnb-1"]);

    request.kinds = vec![99];
    let result = list(&mut control, &request);
    assert_eq!(code(result), Code::InvalidArgument);
    request.kinds.clear();
    request.page_token = "x".to_owned();
    let result = list(&mut control, &request);
    assert_eq!(code(result), Code::InvalidArgument);
}

#[test]
fn optional_functions_are_nodes_of_their_own_kind() {
    let with = "network:\n  nssf: {}\n  pcf: {}\n";
    let mut control = ended(&PING.replace("network:\n", with), Limits::default());
    for (kind, name) in [(NodeKind::Nssf, "nssf"), (NodeKind::Pcf, "pcf")] {
        let request = ListNodesRequest {
            run: "run-1".to_owned(),
            kinds: vec![kind.into()],
            ..ListNodesRequest::default()
        };
        let answer: ListNodesResponse = call(&mut control, "ListNodes", &request).unwrap();
        let nodes = answer.nodes.iter().map(|it| (&*it.name, &it.state));
        assert_eq!(nodes.collect::<Vec<_>>(), [(name, &None)]);
    }
}

/// Every key in a part of `keys.json`. RAND is not one, and messages carry it.
fn exported(value: &Value, keys: &mut Vec<Vec<u8>>) {
    match value {
        Value::Array(values) => values.iter().for_each(|value| exported(value, keys)),
        Value::Object(entries) => {
            for (_, value) in entries.iter().filter(|(name, _)| *name != "rand") {
                exported(value, keys);
            }
        }
        Value::String(text) if text.len() >= 32 => {
            let octets = (0..text.len()).step_by(2);
            let octets = octets.map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap());
            keys.push(octets.collect());
        }
        _ => {}
    }
}

#[test]
fn no_answer_has_a_key() {
    let eap = PING.replace("supi:", "authentication: eap_aka_prime\n    supi:");
    assert_ne!(eap, PING);
    for yaml in [PING, &eap] {
        let mut control = ended(yaml, Limits::default());
        let mut keys = Vec::new();
        let file = recorded_file(yaml, "keys.json");
        exported(&serde_json::from_slice(&file).unwrap(), &mut keys);
        assert!(keys.len() >= 7, "only {} keys", keys.len());

        let mut answers = Vec::new();
        let run = ListNodesRequest {
            run: "run-1".to_owned(),
            ..ListNodesRequest::default()
        };
        answers.extend(control.call("ListNodes", &run.encode_to_vec()).unwrap());
        answers.extend(control.call("ListRuns", &[]).unwrap());
        for answer in read(&control, &all("run-1")).unwrap() {
            answers.extend(answer.encode_to_vec());
        }
        for key in keys {
            let list = serde_json::to_vec(&key).unwrap();
            let hex = hexadecimal(&key);
            for form in [key, list, hex.into_bytes()] {
                assert!(!answers.windows(form.len()).any(|it| it == form));
            }
        }
    }
}

#[test]
fn every_call_of_the_definition_is_answered() {
    let files = prost_types::FileDescriptorSet::decode(DEFINITION).unwrap();
    let services = files.file.iter().flat_map(|file| &file.service);
    let methods: Vec<_> = services.flat_map(|service| &service.method).collect();
    assert_eq!(methods.len(), 17);
    let mut control = Control::default();
    for method in methods {
        assert!(!method.client_streaming());
        assert_eq!(Control::is_stream(method.name()), method.server_streaming());
        let result = if method.server_streaming() {
            control.subscribe(method.name(), &[]).map(|_| ())
        } else {
            control.call(method.name(), &[]).map(|_| ())
        };
        let is_missing = result.is_err_and(|error| error.code == Code::Unimplemented);
        assert!(!is_missing, "{}", method.name());
    }
}

#[test]
fn octets_that_make_no_sense_are_refused() {
    let mut control = Control::default();
    create(&mut control, PING).unwrap();
    let nonsense = [0xFF; 9];
    for method in ["Hello", "CreateRun", "ListRuns", "GetRun", "Play"] {
        let result = control.call(method, &nonsense);
        assert_eq!(code(result), Code::InvalidArgument, "{method}");
    }
    let result = control.subscribe("StreamEvents", &nonsense);
    assert_eq!(code(result), Code::InvalidArgument);
    for method in ["", "hello", "StreamEvents", "Fork"] {
        assert_eq!(code(control.call(method, &[])), Code::Unimplemented);
    }
    let result = control.subscribe("Hello", &[]);
    assert_eq!(code(result), Code::Unimplemented);
}

#[test]
fn runs_do_not_influence_each_other() {
    let alone = events(&ended(PING, Limits::default()), &all("run-1"));
    let mut control = Control::default();
    for scenario in [FAULTS, PING] {
        create(&mut control, scenario).unwrap();
    }
    play(&mut control, "run-1", None, None).unwrap();
    play(&mut control, "run-2", None, None).unwrap();
    advance(&mut control, 7);
    assert_eq!(events(&control, &all("run-2")), alone);
}

fn step(control: &mut Control, run: &str, to: Option<step_request::To>) -> Result<Run, Error> {
    let run = run.to_owned();
    call(control, "Step", &StepRequest { run, to })
}

fn save(control: &mut Control, run: &str) -> Result<String, Error> {
    let run = run.to_owned();
    let saved: SavedRun = call(control, "SaveRun", &SaveRunRequest { run })?;
    Ok(saved.snapshot)
}

fn restore(control: &mut Control, snapshot: String) -> Result<Run, Error> {
    call(
        control,
        "RestoreRun",
        &RestoreRunRequest {
            snapshot,
            ..RestoreRunRequest::default()
        },
    )
}

fn fork(control: &mut Control, run: &str) -> Result<Run, Error> {
    let run = run.to_owned();
    call(control, "ForkRun", &ForkRunRequest { run })
}

#[test]
fn steps_go_as_far_as_somebody_wants() {
    use step_request::To;
    let mut control = Control::default();
    let run = create(&mut control, GROUPS).unwrap().run;
    assert_eq!(step(&mut control, &run, None).unwrap().steps, 1);
    let to = Some(To::Steps(9));
    assert_eq!(step(&mut control, &run, to).unwrap().steps, 10);

    let before = step(&mut control, &run, Some(To::NextMessage(true))).unwrap();
    let request = StreamEventsRequest {
        after: before.events,
        ..all(&run)
    };
    let after = step(&mut control, &run, Some(To::NextMessage(true))).unwrap();
    assert_eq!(after.state(), RunState::Paused);
    let new = events(&control, &request);
    let arrived = |event: &&Event| event.kind == "received";
    assert_eq!(new.iter().filter(arrived).count(), 1);

    // Many at once are the same as one after another.
    let mut other = Control::default();
    create(&mut other, GROUPS).unwrap();
    step(&mut other, &run, Some(To::Steps(10))).unwrap();
    let three = Some(To::Messages(3));
    let there = step(&mut other, &run, three).unwrap();
    let third = step(&mut control, &run, Some(To::Messages(1))).unwrap();
    assert_eq!(there, third);

    let event = new.last().unwrap().id + 100;
    let there = step(&mut control, &run, Some(To::Event(event))).unwrap();
    let ids = events(&control, &all(&run));
    assert!(ids.last().unwrap().id >= event);
    assert!(there.time_ns < there.end_ns);

    // A long way does not keep others waiting, so it goes on after the answer.
    let far = step(&mut control, &run, Some(To::Steps(1500))).unwrap();
    assert_eq!(far.state(), RunState::Playing);
    advance(&mut control, 7);
    let far = get(&mut control, &run).unwrap();
    assert_eq!(
        (far.state(), far.steps),
        (RunState::Paused, there.steps + 1500)
    );

    let newest = events(&control, &all(&run)).last().unwrap().id;
    for (to, expected) in [
        (To::Event(newest), Code::OutOfRange),
        (To::Steps(0), Code::InvalidArgument),
        (To::Messages(0), Code::InvalidArgument),
        (To::NextMessage(false), Code::InvalidArgument),
    ] {
        let error = step(&mut control, &run, Some(to)).unwrap_err();
        assert_eq!(error.code, expected);
        if expected == Code::OutOfRange {
            // The number is that of the event, not how many there were.
            let next = format!("the next is {}", newest + 1);
            assert!(error.message.ends_with(&next), "{error}");
        }
    }
    // The very next one can be a goal.
    step(&mut control, &run, Some(To::Event(newest + 1))).unwrap();
    step(&mut control, &run, Some(To::Steps(u64::MAX))).unwrap();
    advance(&mut control, 100_000);
    assert_eq!(get(&mut control, &run).unwrap().state(), RunState::Ended);
    let ended = step(&mut control, &run, None);
    assert_eq!(code(ended), Code::FailedPrecondition);
}

/// However it was interrupted, copied and saved.
#[test]
fn forks_and_restored_runs_have_the_same_events() {
    let mut control = Control::default();
    let first = create(&mut control, FAULTS).unwrap().run;
    step(&mut control, &first, Some(step_request::To::Steps(200))).unwrap();
    advance(&mut control, 150);
    let snapshot = save(&mut control, &first).unwrap();

    let forked = fork(&mut control, &first).unwrap();
    assert_eq!((&*forked.run, forked.state()), ("run-2", RunState::Paused));
    let restoring = restore(&mut control, snapshot.clone()).unwrap();
    assert_eq!(restoring.state(), RunState::Restoring);
    // It is not where it should be yet, so only its state can be seen.
    let run = &*restoring.run;
    for refused in [
        play(&mut control, run, None, None),
        step(&mut control, run, None),
        fork(&mut control, run),
        save(&mut control, run).map(|_| Run::default()),
        change(&mut control, run, CHANGE).map(|_| Run::default()),
        call(
            &mut control,
            "Pause",
            &PauseRequest {
                run: run.to_owned(),
            },
        ),
    ] {
        assert_eq!(code(refused), Code::FailedPrecondition);
    }
    control.advance(Duration::ZERO, 150);
    // Each second that it measures counts too.
    let steps = get(&mut control, run).unwrap().steps;
    assert!((100..=150).contains(&steps), "{steps}");
    advance(&mut control, 150);

    let there = get(&mut control, &first).unwrap();
    assert_eq!(there.parent, "");
    for (other, parent) in [("run-2", "run-1"), ("run-3", "")] {
        let same = Run {
            run: other.to_owned(),
            parent: parent.to_owned(),
            ..there.clone()
        };
        assert_eq!(get(&mut control, other).unwrap(), same);
    }
    assert_eq!(save(&mut control, "run-3").unwrap(), snapshot);
    // The fork says where it comes from, also in its file.
    let saved = save(&mut control, "run-2").unwrap();
    let saved: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved["parent"]["until"]["time_ns"], json!(there.time_ns));
    // What happens in one changes nothing in the others.
    let mut expected = Vec::new();
    for run in ["run-2", "run-1", "run-3"] {
        assert_eq!(get(&mut control, run).unwrap().steps, 200);
        play(&mut control, run, None, None).unwrap();
        advance(&mut control, 1000);
        let found = events(&control, &all(run));
        if expected.is_empty() {
            expected = found;
        } else {
            assert_eq!(found, expected, "{run}");
        }
    }
    assert_ne!(expected.len(), 0);
}

#[test]
fn a_snapshot_that_does_not_fit_is_refused_or_fails() {
    let limits = Limits {
        runs: 2,
        phones: 1,
        ..Limits::default()
    };
    let mut control = Control::new(limits);
    let run = create(&mut control, PING).unwrap().run;
    step(&mut control, &run, Some(step_request::To::Steps(50))).unwrap();
    let snapshot = save(&mut control, &run).unwrap();

    for wrong in ["", "{}", "x", &snapshot[1..]] {
        let refused = restore(&mut control, wrong.to_owned());
        assert_eq!(code(refused), Code::InvalidArgument, "{wrong}");
    }
    let mut changed: Value = serde_json::from_str(&snapshot).unwrap();
    changed["scenario"] = json!(FAULTS);
    let too_many = restore(&mut control, changed.to_string());
    assert_eq!(code(too_many), Code::ResourceExhausted);

    // Somebody changed it, which only shows at its place.
    let mut changed: Value = serde_json::from_str(&snapshot).unwrap();
    changed["check"] = json!("0".repeat(64));
    let failed = restore(&mut control, changed.to_string()).unwrap().run;
    advance(&mut control, 1000);
    let shown = get(&mut control, &failed).unwrap();
    assert_eq!(shown.state(), RunState::Failed);
    assert!(shown.problem.contains("its checksum does not fit"));
    assert_eq!(
        code(play(&mut control, &failed, None, None)),
        Code::FailedPrecondition
    );
    // Its streams end, because nothing else will happen.
    let waiting = StreamEventsRequest {
        stop_at_newest: false,
        ..all(&failed)
    };
    let stream = control.subscribe("StreamEvents", &waiting.encode_to_vec());
    let mut stream = stream.unwrap();
    while let Next::Answer(_) = control.next(&mut stream).unwrap() {}
    assert_eq!(control.next(&mut stream), Ok(Next::End));

    // Every way to make a run counts.
    assert_eq!(code(fork(&mut control, &run)), Code::ResourceExhausted);
    assert_eq!(
        code(restore(&mut control, snapshot)),
        Code::ResourceExhausted
    );
}

fn change(control: &mut Control, run: &str, change: &str) -> Result<ChangeRunResponse, Error> {
    let (run, change) = (run.to_owned(), change.to_owned());
    call(control, "ChangeRun", &ChangeRunRequest { run, change })
}

const CHANGE: &str = "
phones:
  late: {supi: imsi-999700000000901, gnb: gnb-1}
timeline:
  begin: {at: 1ms, who: late, do: register}
  slow: {at: 0s, do: delay, by: 1ms, who: {interface: n2}}
";

/// What was added is in the events, with its name, and happens again after the run was saved,
/// although the run played while it was added.
#[test]
fn what_is_added_to_a_run_is_repeated_when_it_is_restored() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    play(&mut control, &run, None, None).unwrap();
    control.advance(Duration::ZERO, 50);
    let answer = change(&mut control, &run, CHANGE).unwrap();
    let shown = answer.run.unwrap();
    assert_eq!((&*shown.run, shown.state()), (&*run, RunState::Playing));
    assert_eq!((shown.phones, shown.changes), (2, 1));
    control.advance(Duration::ZERO, 20);
    let more = "timeline: {crash: {at: 5ms, do: restart, who: amf}}";
    let second = change(&mut control, &run, more).unwrap();
    let before = save(&mut control, &run).unwrap();
    advance(&mut control, 1000);
    assert_eq!(get(&mut control, &run).unwrap().state(), RunState::Ended);

    let all_events = events(&control, &all(&run));
    let event = |id: u64| all_events.iter().find(|event| event.id == id).unwrap();
    let added = event(answer.event);
    assert_eq!((&*added.node, &*added.kind), ("timeline", "reported"));
    let data: Value = serde_json::from_str(added.data()).unwrap();
    assert_eq!(
        data,
        json!({"phones": ["late"], "steps": ["begin", "slow"]})
    );
    let fault = |name: &str| {
        let mut faults = all_events.iter().filter(|event| event.kind == "fault");
        faults.find(|event| event.data().contains(name)).unwrap()
    };
    let began = event(fault("crash").cause.unwrap());
    assert_eq!((began.name(), began.cause), ("Began", Some(second.event)));
    fault("slow");
    let late = all_events.iter().filter(|event| event.node == "late");
    let late: Vec<_> = late.map(Event::name).collect();
    assert!(late.contains(&"NetworkAuthenticated"), "{late:?}");

    for snapshot in [before, save(&mut control, &run).unwrap()] {
        let restored = restore(&mut control, snapshot).unwrap().run;
        advance(&mut control, 7);
        let shown = get(&mut control, &restored).unwrap();
        assert_eq!(shown.changes, 2);
        if shown.state() != RunState::Ended {
            play(&mut control, &restored, None, None).unwrap();
            advance(&mut control, 1000);
        }
        assert_eq!(events(&control, &all(&restored)), all_events);
    }
}

#[test]
fn a_fork_can_change_without_the_original() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    play(&mut control, &run, None, Some(SECOND / 2)).unwrap();
    advance(&mut control, 1000);
    let forked = fork(&mut control, &run).unwrap().run;
    change(&mut control, &forked, CHANGE).unwrap();
    for run in [&run, &forked] {
        play(&mut control, run, None, None).unwrap();
    }
    advance(&mut control, 1000);
    let [original, changed] = [run, forked].map(|run| get(&mut control, &run).unwrap());
    assert_eq!((original.phones, original.changes), (1, 0));
    assert_eq!((changed.phones, changed.changes), (2, 1));
    assert_eq!(changed.registered_phones, 2);
}

#[test]
fn changes_have_limits_too() {
    let limits = Limits {
        phones: 2,
        changes: 2,
        faults: 1,
        points: 2,
        listed_gnbs: 1,
        scenario_octets: PING.len() + 2 * CHANGE.len(),
        ..Limits::default()
    };
    let mut control = Control::new(limits);
    let run = create(&mut control, PING).unwrap().run;
    let refused = |control: &mut Control, text: &str, expected: Code, message: &str| {
        let before = save(control, &run).unwrap();
        let error = change(control, &run, text).unwrap_err();
        assert_eq!(error.code, expected);
        assert!(error.message.contains(message), "{}", error.message);
        assert_eq!(save(control, &run).unwrap(), before);
    };
    let group = |count: u32| {
        format!(
            "groups: {{g: {{count: {count}, first_supi: imsi-999700000001000, gnbs: [gnb-1]}}}}"
        )
    };
    let too_much = Code::ResourceExhausted;
    refused(
        &mut control,
        &group(2),
        too_much,
        "would have 3 phones, and the limit is 2",
    );
    refused(
        &mut control,
        &"#".repeat(3 * CHANGE.len()),
        too_much,
        "octets",
    );
    refused(
        &mut control,
        "phones: 3",
        Code::InvalidArgument,
        "added to the run:\n1:9: ",
    );
    refused(
        &mut control,
        "stop: {at: 1h}",
        Code::InvalidArgument,
        "unknown field `stop`",
    );
    let one_more =
        "timeline: {a: {at: 0s, do: restart, who: amf}, b: {at: 0s, do: restart, who: smf}}";
    refused(&mut control, one_more, too_much, "would have 2 faults");
    let moving = |model: &str, place: &str| {
        let mobility = format!("mobility: {{model: {model}, speed: 500km/h}}, {place}, gnbs");
        group(1).replace("gnbs", &mobility)
    };
    refused(
        &mut control,
        &moving("path", "points: [{x: 0, y: 0}, {x: 9, y: 0}, {x: 0, y: 0}]"),
        too_much,
        "3 points on a path",
    );
    refused(
        &mut control,
        &group(1).replace("[gnb-1]", "[gnb-1, gnb-2]"),
        too_much,
        "would have 2 entries in the lists of gNBs, groups and UPFs",
    );
    // The run is short, so even this phone does not turn often enough in it.
    refused(
        &mut control,
        &moving(
            "random_waypoint",
            "area: {from: {x: 0, y: 0}, to: {x: 1, y: 0}}",
        ),
        Code::InvalidArgument,
        "`area` needs the section `radio`",
    );
    change(&mut control, &run, CHANGE).unwrap();
    let step = "timeline: {go: {at: 0s, who: late, do: register}}";
    // What was added counts, also in a fork.
    let forked = fork(&mut control, &run).unwrap().run;
    let crash = "timeline: {crash: {at: 0s, do: restart, who: amf}}".to_owned();
    for run in [&run, &forked] {
        for (more, problem) in [(&group(1), "3 phones"), (&crash, "2 faults")] {
            let error = change(&mut control, run, more).unwrap_err();
            assert_eq!(error.code, too_much);
            assert!(error.message.contains(problem), "{error}");
        }
    }
    change(&mut control, &run, step).unwrap();
    refused(&mut control, step, too_much, "more than 2 changes");

    play(&mut control, &run, None, None).unwrap();
    advance(&mut control, 1000);
    let late = change(&mut control, &run, step);
    assert_eq!(code(late), too_much);
}

#[test]
fn what_is_added_cannot_turn_without_end() {
    let mut control = Control::default();
    let area = |edge: u32, next: &str| {
        format!(
            "area: {{from: {{x: 0, y: 0}}, to: {{x: {edge}, y: 0}}}}{next}\
             mobility: {{model: random_waypoint, speed: 500km/h}}"
        )
    };
    let run = create(&mut control, &moving(1, &area(100_000, "\n    "), ""))
        .unwrap()
        .run;
    let group = format!(
        "groups: {{more: {{count: 1, first_supi: imsi-999700000001000, gnbs: [g0], {}}}}}",
        area(1, ", ")
    );
    let error = change(&mut control, &run, &group).unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted);
    assert!(error.message.contains("turns on the way"), "{error}");
}

#[test]
fn a_scenario_and_its_changes_can_be_as_long_as_the_limit() {
    let add = |scenario_octets| {
        let mut control = Control::new(Limits {
            scenario_octets,
            ..Limits::default()
        });
        let run = create(&mut control, PING).unwrap().run;
        change(&mut control, &run, CHANGE)
    };
    let both = PING.len() + CHANGE.len();
    assert!(add(both).is_ok());
    // The scenario alone still fits.
    for limit in [PING.len(), both - 1] {
        assert_eq!(code(add(limit)), Code::ResourceExhausted);
    }
}

/// To repeat a change can take long, so nobody waits for more than one.
#[test]
fn a_turn_repeats_one_change_at_most() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    for time in ["1s", "2s", "3s"] {
        let step = format!("timeline: {{after-{time}: {{at: {time}, who: phone-1, do: ping}}}}");
        change(&mut control, &run, &step).unwrap();
    }
    let snapshot = save(&mut control, &run).unwrap();
    let restored = restore(&mut control, snapshot).unwrap().run;
    for changes in 1..=3 {
        control.advance(Duration::ZERO, 1000);
        let shown = get(&mut control, &restored).unwrap();
        assert_eq!(
            (shown.state(), shown.changes),
            (RunState::Restoring, changes)
        );
    }
    advance(&mut control, 1000);
    assert_eq!(
        get(&mut control, &restored).unwrap().state(),
        RunState::Paused
    );
}

/// Whoever restores a file did not write its changes, so the error says which one is wrong.
#[test]
fn a_damaged_change_in_a_snapshot_is_named() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    change(&mut control, &run, CHANGE).unwrap();
    let step = "timeline: {go: {at: 0s, who: late, do: register}}";
    change(&mut control, &run, step).unwrap();
    let snapshot = save(&mut control, &run).unwrap();
    let damaged = snapshot.replace("timeline: {go: {at: 0s", "timelin: {go: {at: 0s");
    assert_ne!(damaged, snapshot);
    let error = restore(&mut control, damaged).unwrap_err();
    assert_eq!(error.code, Code::InvalidArgument);
    assert!(
        error.message.starts_with("change 2 in the snapshot: "),
        "{error}"
    );
}

/// A copy is short, but it can have as many phones and lists as its group.
#[test]
fn copies_have_the_same_limits() {
    let group = "groups: {g: {count: 3, first_supi: imsi-999700000001000, gnbs: [gnb-1]}}";
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    change(&mut control, &run, group).unwrap();
    let before = save(&mut control, &run).unwrap();
    let copy = "copies: {h: {of: g, count: 4}}";
    change(&mut control, &run, copy).unwrap();
    let snapshot = save(&mut control, &run).unwrap();
    let limits = Limits::default();
    for (strict, problem) in [
        (
            Limits {
                phones: 7,
                ..limits
            },
            "would have 8 phones, and the limit is 7",
        ),
        (
            Limits {
                listed_gnbs: 1,
                ..limits
            },
            "would have 2 entries in the lists of gNBs, groups and UPFs",
        ),
    ] {
        let mut control = Control::new(strict);
        let error = restore(&mut control, snapshot.clone()).unwrap_err();
        assert_eq!(error.code, Code::ResourceExhausted);
        assert!(error.message.contains(problem), "{error}");

        let run = restore(&mut control, before.clone()).unwrap().run;
        advance(&mut control, 1000);
        let error = change(&mut control, &run, copy).unwrap_err();
        assert_eq!(error.code, Code::ResourceExhausted);
        assert!(error.message.contains(problem), "{error}");
    }
    let run = restore(&mut control, snapshot).unwrap().run;
    advance(&mut control, 1000);
    // The copy of a group that is not there says so.
    let error = change(&mut control, &run, "copies: {i: {of: x, count: 1}}").unwrap_err();
    assert_eq!(error.code, Code::InvalidArgument);
    assert!(error.message.contains("no group named x"), "{error}");
}

/// A snapshot from elsewhere cannot go beyond the limits of changes either.
#[test]
fn restoring_changes_has_the_same_limits() {
    let mut control = Control::default();
    let run = create(&mut control, PING).unwrap().run;
    change(&mut control, &run, CHANGE).unwrap();
    let step = "timeline: {go: {at: 0s, who: late, do: register}}";
    change(&mut control, &run, step).unwrap();
    let snapshot = save(&mut control, &run).unwrap();
    let limits = Limits::default();
    for (strict, problem) in [
        (
            Limits {
                phones: 1,
                ..limits
            },
            "would have 2 phones, and the limit is 1",
        ),
        (
            Limits {
                changes: 1,
                ..limits
            },
            "more than 1 changes",
        ),
        (
            Limits {
                scenario_octets: PING.len() + CHANGE.len(),
                ..limits
            },
            "octets",
        ),
    ] {
        let mut control = Control::new(strict);
        let error = restore(&mut control, snapshot.clone()).unwrap_err();
        assert_eq!(error.code, Code::ResourceExhausted);
        assert!(error.message.contains(problem), "{error}");
    }
}

#[test]
fn without_room_for_events_a_run_goes_the_same_way() {
    let ends = [Limits::default(), Limits::NONE].map(|limits| {
        let mut control = Control::new(limits);
        create(&mut control, PING).unwrap();
        play(&mut control, "run-1", None, None).unwrap();
        advance(&mut control, 1_000);
        get(&mut control, "run-1").unwrap()
    });
    assert!(ends[0].events > 100, "{:?}", ends[0]);
    let limits = ends[0].limits;
    assert_eq!(
        Run {
            limits,
            ..ends[1].clone()
        },
        ends[0]
    );
}
