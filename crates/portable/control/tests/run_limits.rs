//! What a run may use, by the usual limits and by those that its creator wants.

#![expect(
    clippy::unwrap_used,
    reason = "a test may panic, also in its helper functions"
)]

use std::time::Duration;

use prost::Message;
use rusty_core_control::v1alpha1::*;
use rusty_core_control::{Code, Control, Error, Limits};
use rusty_core_dataset::ReachedLimit;

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const LATE: &str = "
phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}
timeline: {late-registers: {at: 0s, who: late, do: register}}
";

fn call<A: Message + Default>(
    control: &mut Control,
    method: &str,
    request: &impl Message,
) -> Result<A, Error> {
    let answer = control.call(method, &request.encode_to_vec())?;
    Ok(A::decode(&*answer).unwrap())
}

fn create(control: &mut Control, limits: RunLimits) -> Result<Run, Error> {
    let request = CreateRunRequest {
        scenario: PING.to_owned(),
        limits: Some(limits),
        ..CreateRunRequest::default()
    };
    call(control, "CreateRun", &request)
}

fn play(control: &mut Control, run: &str, speed: Option<f64>) {
    let request = PlayRequest {
        run: run.to_owned(),
        speed,
        until_ns: None,
    };
    let _: Run = call(control, "Play", &request).unwrap();
}

fn pause(control: &mut Control, run: &str) {
    let run = run.to_owned();
    let _: Run = call(control, "Pause", &PauseRequest { run }).unwrap();
}

fn get(control: &mut Control, run: &str) -> Run {
    let run = run.to_owned();
    call(control, "GetRun", &GetRunRequest { run }).unwrap()
}

fn to_the_end(control: &mut Control, run: &str, inputs: u32) -> Run {
    play(control, run, None);
    while control.advance(Duration::ZERO, inputs).is_some() {}
    get(control, run)
}

#[test]
fn a_core_says_what_it_allows() {
    let mut control = Control::default();
    let hello: HelloResponse = call(&mut control, "Hello", &HelloRequest {}).unwrap();
    let limits = hello.limits.unwrap();
    assert_eq!(limits.events, 1_000_000_000);
    assert_eq!(limits.seconds, 24 * 60 * 60);
    assert_eq!(limits.memory_octets, 512 << 20);
    // They are those of a run that asks for none.
    let run = create(&mut control, RunLimits::default()).unwrap();
    let expected = RunLimits {
        phones: Some(limits.phones),
        events: Some(limits.events),
        seconds: Some(limits.seconds),
        memory_octets: Some(limits.memory_octets),
        recording_octets: None,
    };
    assert_eq!(run.limits, Some(expected));
}

/// The limits of a run whose creator only wants this number.
type Wants = fn(u64) -> RunLimits;

#[test]
fn a_run_can_have_stricter_limits_but_no_looser_ones() {
    let mut control = Control::default();
    let strict = RunLimits {
        phones: Some(1),
        events: Some(2),
        seconds: Some(3),
        memory_octets: Some(1 << 20),
        recording_octets: None,
    };
    assert_eq!(create(&mut control, strict).unwrap().limits, Some(strict));

    let usual = Limits::default();
    let wants: [(&str, u64, Wants); 4] = [
        ("phones", usual.phones.into(), |it| RunLimits {
            phones: Some(it.try_into().unwrap()),
            ..RunLimits::default()
        }),
        ("events", usual.events, |it| RunLimits {
            events: Some(it),
            ..RunLimits::default()
        }),
        ("seconds", usual.time.as_secs(), |it| RunLimits {
            seconds: Some(it),
            ..RunLimits::default()
        }),
        ("memory_octets", usual.memory_octets, |it| RunLimits {
            memory_octets: Some(it),
            ..RunLimits::default()
        }),
    ];
    for (name, most, wants) in wants {
        let run = create(&mut control, wants(most)).unwrap();
        let request = DeleteRunRequest { run: run.run };
        let _: DeleteRunResponse = call(&mut control, "DeleteRun", &request).unwrap();
        for (wrong, problem) in [(0, "at least 1".to_owned()), (most + 1, most.to_string())] {
            let error = create(&mut control, wants(wrong)).unwrap_err();
            assert_eq!(error.code, Code::InvalidArgument);
            assert!(error.message.contains(name), "{error}");
            assert!(error.message.contains(&problem), "{error}");
        }
    }
    // Nobody records here, so nobody can say how much.
    let recorded = RunLimits {
        recording_octets: Some(1),
        ..RunLimits::default()
    };
    let error = create(&mut control, recorded).unwrap_err();
    assert_eq!(error.code, Code::Unimplemented);
}

#[test]
fn a_run_can_have_as_many_events_as_its_limit() {
    let mut control = Control::default();
    create(&mut control, RunLimits::default()).unwrap();
    let whole = to_the_end(&mut control, "run-1", 1000);
    assert_eq!(whole.state(), RunState::Ended);
    let of = |events| RunLimits {
        events: Some(events),
        ..RunLimits::default()
    };
    create(&mut control, of(whole.events)).unwrap();
    assert_eq!(
        to_the_end(&mut control, "run-2", 1000).state(),
        RunState::Ended
    );
    assert_eq!(control.reached("run-2"), None);
    let most = whole.events - 1;
    create(&mut control, of(most)).unwrap();
    let last = to_the_end(&mut control, "run-3", 1000);
    assert_eq!(
        (last.state(), last.events),
        (RunState::Failed, whole.events)
    );
    assert_eq!(control.reached("run-3"), Some(ReachedLimit::Events(most)));

    // It gets as far each time, in whatever slices.
    let most = whole.events / 2;
    for (name, inputs) in [("run-4", 1000), ("run-5", 1)] {
        create(&mut control, of(most)).unwrap();
        let run = to_the_end(&mut control, name, inputs);
        assert_eq!(run.state(), RunState::Failed);
        let problem = format!("the run has reached the limit of {most} events");
        assert_eq!(run.problem, problem);
        assert_eq!(control.reached(name), Some(ReachedLimit::Events(most)));
        assert!(run.events > most, "{run:?}");
    }
    let [mut three, four] = ["run-4", "run-5"].map(|name| get(&mut control, name));
    three.run.clone_from(&four.run);
    assert_eq!(three, four);
    assert!(three.steps < whole.steps);
}

#[test]
fn a_run_ends_at_its_limit_of_memory_and_others_go_on() {
    let mut control = Control::default();
    let most = 160 * PING.len() as u64 + (12 << 10);
    let small = RunLimits {
        memory_octets: Some(most),
        ..RunLimits::default()
    };
    create(&mut control, small).unwrap();
    create(&mut control, RunLimits::default()).unwrap();
    play(&mut control, "run-1", None);
    let other = to_the_end(&mut control, "run-2", 1000);
    let run = get(&mut control, "run-1");
    assert_eq!(run.state(), RunState::Failed);
    let limit = ReachedLimit::MemoryOctets(most);
    assert_eq!(control.reached("run-1"), Some(limit));
    assert_eq!(
        run.problem,
        format!("the run has reached the limit of {limit}")
    );
    assert_eq!(other.state(), RunState::Ended);
}

/// The newest events that a core keeps are in its memory too.
#[test]
fn kept_events_count_as_memory() {
    const MORE: &str =
        "timeline: {more: {at: 0s, who: phone-1, do: ping, every: 1ms, times: 2000}}";
    let limits = |event_octets| Limits {
        memory_octets: (60 << 10) + 160 * (PING.len() + MORE.len()) as u64,
        event_octets,
        ..Limits::default()
    };
    // Kept events need up to twice their octets.
    let ends = [0, 30 << 10].map(|octets| {
        let mut control = Control::new(limits(octets));
        create(&mut control, RunLimits::default()).unwrap();
        // It only looks now and then, so this has more than enough to look at.
        let request = ChangeRunRequest {
            run: "run-1".to_owned(),
            change: MORE.to_owned(),
        };
        let _: ChangeRunResponse = call(&mut control, "ChangeRun", &request).unwrap();
        to_the_end(&mut control, "run-1", 1000).state()
    });
    assert_eq!(ends, [RunState::Ended, RunState::Failed]);
}

#[test]
fn only_the_time_in_which_a_run_plays_counts() {
    let of = |seconds| RunLimits {
        seconds: Some(seconds),
        ..RunLimits::default()
    };
    let at = Duration::from_secs;
    let mut control = Control::default();
    create(&mut control, of(10)).unwrap();
    // It is so slow that nearly nothing happens, but it is asked for in time.
    play(&mut control, "run-1", Some(0.001));
    assert!(control.advance(at(100), 1000).unwrap() <= at(10));
    assert!(control.advance(at(106), 1000).unwrap() <= at(4));
    pause(&mut control, "run-1");
    // Nobody has to look at a run while it is paused.
    play(&mut control, "run-1", Some(0.001));
    assert!(control.advance(at(1000), 1000).unwrap() <= at(4));
    assert!(control.advance(at(1003), 1000).unwrap() <= at(1));
    assert_eq!(get(&mut control, "run-1").state(), RunState::Playing);
    // A fork has time of its own, and the same limit.
    pause(&mut control, "run-1");
    let run = "run-1".to_owned();
    let fork: Run = call(&mut control, "ForkRun", &ForkRunRequest { run }).unwrap();
    assert_eq!(fork.limits.unwrap().seconds, Some(10));
    play(&mut control, "run-1", Some(0.001));
    play(&mut control, "run-2", Some(0.001));
    assert!(control.advance(at(2000), 1000).unwrap() <= at(1));
    assert!(control.advance(at(2001), 1000).unwrap() <= at(9));
    let run = get(&mut control, "run-1");
    assert_eq!(run.state(), RunState::Failed);
    assert_eq!(
        run.problem,
        "the run has reached the limit of 10 s of real time"
    );
    assert_eq!(get(&mut control, "run-2").state(), RunState::Playing);
    assert_eq!(control.advance(at(2010), 1000), None);
    assert_eq!(get(&mut control, "run-2").state(), RunState::Failed);
}

/// A run that pauses by itself, because it is where somebody wanted it, is as paused as any other.
#[test]
fn a_run_that_got_where_it_should_uses_no_time() {
    let mut control = Control::default();
    let limits = RunLimits {
        seconds: Some(10),
        ..RunLimits::default()
    };
    create(&mut control, limits).unwrap();
    let request = PlayRequest {
        run: "run-1".to_owned(),
        speed: None,
        until_ns: Some(1_000_000),
    };
    let _: Run = call(&mut control, "Play", &request).unwrap();
    assert_eq!(control.advance(Duration::from_secs(1), 100_000), None);
    assert_eq!(get(&mut control, "run-1").state(), RunState::Paused);
    play(&mut control, "run-1", None);
    assert_eq!(control.advance(Duration::from_secs(100), 100_000), None);
    assert_eq!(get(&mut control, "run-1").state(), RunState::Ended);
}

#[test]
fn single_steps_take_no_time() {
    let mut control = Control::default();
    let limits = RunLimits {
        seconds: Some(1),
        ..RunLimits::default()
    };
    create(&mut control, limits).unwrap();
    for _ in 0..3 {
        let request = StepRequest {
            run: "run-1".to_owned(),
            to: None,
        };
        let run: Run = call(&mut control, "Step", &request).unwrap();
        assert_eq!(run.state(), RunState::Paused);
        assert_eq!(control.advance(Duration::from_secs(1000), 1), None);
    }
}

#[test]
fn phones_that_come_later_count_too() {
    let mut control = Control::default();
    let one = RunLimits {
        phones: Some(1),
        ..RunLimits::default()
    };
    create(&mut control, one).unwrap();
    create(&mut control, RunLimits::default()).unwrap();
    let change = |control: &mut Control, run: &str| {
        let request = ChangeRunRequest {
            run: run.to_owned(),
            change: LATE.to_owned(),
        };
        call::<ChangeRunResponse>(control, "ChangeRun", &request)
    };
    let error = change(&mut control, "run-1").unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted);
    assert!(error.message.contains("the limit is 1"), "{error}");
    change(&mut control, "run-2").unwrap();
}

#[test]
fn phones_that_cannot_fit_are_refused() {
    let mut control = Control::default();
    let of = |octets| RunLimits {
        memory_octets: Some(octets),
        ..RunLimits::default()
    };
    let error = create(&mut control, of(1000)).unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted);
    let text = PING.len();
    let start = format!(
        "the scenario has {text} octets of text, which need about {}",
        160 * text
    );
    assert!(error.message.starts_with(&start), "{error}");
    let needs = 11264 + 160 * text as u64;
    let error = create(&mut control, of(needs - 1)).unwrap_err();
    let start = format!(
        "the scenario has 1 phone, 1 gNB and {text} octets of text, which need about {needs}"
    );
    assert!(error.message.starts_with(&start), "{error}");
    create(&mut control, of(needs + 10_000 + 160 * LATE.len() as u64)).unwrap();
    let request = ChangeRunRequest {
        run: "run-1".to_owned(),
        change: LATE.to_owned(),
    };
    let error = call::<ChangeRunResponse>(&mut control, "ChangeRun", &request).unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted);
    assert!(error.message.contains("2 phones"), "{error}");
}

/// Many steps that come much later take memory from the start, whether a scenario has them or a change.
#[test]
fn the_text_counts_as_memory() {
    let mut control = Control::default();
    let steps = |name: &str| -> String {
        let steps = 0..200;
        let steps = steps.map(|it| format!("  {name}-{it}: {{at: 3s, who: phone-1, do: ping}}\n"));
        steps.collect()
    };
    let limits = RunLimits {
        memory_octets: Some(5 << 19),
        ..RunLimits::default()
    };
    create(&mut control, limits).unwrap();
    let change = |control: &mut Control, name: &str| {
        let request = ChangeRunRequest {
            run: "run-1".to_owned(),
            change: format!("timeline:\n{}", steps(name)),
        };
        call::<ChangeRunResponse>(control, "ChangeRun", &request)
    };
    change(&mut control, "one").unwrap();
    let error = change(&mut control, "two").unwrap_err();
    assert_eq!(error.code, Code::ResourceExhausted);
    assert!(error.message.contains("octets of text"), "{error}");
    // Nothing of it is there, and what is there leaves less room for the rest.
    let kept = get(&mut control, "run-1");
    assert_eq!(kept.changes, 1);
    let saved: SavedRun = call(&mut control, "SaveRun", &SaveRunRequest { run: kept.run }).unwrap();
    let mut restore = |octets| {
        let request = RestoreRunRequest {
            snapshot: saved.snapshot.clone(),
            limits: Some(RunLimits {
                memory_octets: Some(octets),
                ..RunLimits::default()
            }),
            record: false,
        };
        call::<Run>(&mut control, "RestoreRun", &request)
    };
    restore(3 << 20).unwrap();
    let error = restore(1 << 20).unwrap_err();
    assert!(
        error.message.starts_with("change 1 in the snapshot: "),
        "{error}"
    );
}

#[test]
fn a_restored_run_has_limits_of_its_own() {
    let mut control = Control::default();
    create(&mut control, RunLimits::default()).unwrap();
    let whole = to_the_end(&mut control, "run-1", 1000);
    let request = SaveRunRequest {
        run: "run-1".to_owned(),
    };
    let saved: SavedRun = call(&mut control, "SaveRun", &request).unwrap();
    let restore = |control: &mut Control, events| {
        let request = RestoreRunRequest {
            snapshot: saved.snapshot.clone(),
            limits: Some(RunLimits {
                events: Some(events),
                ..RunLimits::default()
            }),
            ..RestoreRunRequest::default()
        };
        call::<Run>(control, "RestoreRun", &request)
    };
    assert_eq!(
        restore(&mut control, 0).unwrap_err().code,
        Code::InvalidArgument
    );
    // On its way to where it was saved, it can use too much as well.
    let run = restore(&mut control, whole.events / 2).unwrap();
    while control.advance(Duration::ZERO, 1000).is_some() {}
    let run = get(&mut control, &run.run);
    assert_eq!(run.state(), RunState::Failed);
    let limit = ReachedLimit::Events(whole.events / 2);
    assert_eq!(control.reached(&run.run), Some(limit));
    let run = restore(&mut control, whole.events).unwrap();
    while control.advance(Duration::ZERO, 1000).is_some() {}
    assert_eq!(get(&mut control, &run.run).state(), RunState::Ended);
}
