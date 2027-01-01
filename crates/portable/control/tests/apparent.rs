//! Only one call tells what a scenario does. All others can be left to somebody who has to find
//! that out.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use prost::Message;
use rusty_core_control::v1alpha1::{
    ChangeRunRequest, CreateRunRequest, DeleteRunRequest, Event, EventFilter, ForkRunRequest,
    GetRunRequest, HelloRequest, ListNodesRequest, ListRunsRequest, PauseRequest, PlayRequest, Run,
    StartRecordingRequest, StepRequest, StopRecordingRequest, StreamEventsRequest,
    StreamEventsResponse, step_request::To,
};
use rusty_core_control::{Code, Control, DEFINITION, Error, Limits, Next};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde_json::{Value, json};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
/// Whatever a scenario can do is in one of them.
const SCENARIOS: [&str; 9] = [
    include_str!("../../../../scenarios/dead-battery.yaml"),
    include_str!("../../../../scenarios/faults.yaml"),
    include_str!("../../../../scenarios/misbehaving-phones.yaml"),
    include_str!("../../../../scenarios/moving-phones.yaml"),
    include_str!("../../../../scenarios/policy-changes.yaml"),
    include_str!("../../../../scenarios/power-cut.yaml"),
    include_str!("../../../../scenarios/several-upfs.yaml"),
    include_str!("../../../../scenarios/slice-outages.yaml"),
    include_str!("../../../../scenarios/stolen-handover.yaml"),
];

fn call<A: Message + Default>(control: &mut Control, name: &str, request: &impl Message) -> A {
    let answer = control.call(name, &request.encode_to_vec()).unwrap();
    A::decode(&*answer).unwrap()
}

fn create(control: &mut Control, scenario: &str) {
    let request = CreateRunRequest {
        scenario: scenario.to_owned(),
        ..CreateRunRequest::default()
    };
    let _: Run = call(control, "CreateRun", &request);
}

fn play(control: &mut Control, until_ns: Option<u64>) {
    let request = PlayRequest {
        run: "run-1".to_owned(),
        until_ns,
        ..PlayRequest::default()
    };
    let _: Run = call(control, "Play", &request);
    while control.advance(Duration::ZERO, 1000).is_some() {}
}

fn ended(scenario: &str) -> Control {
    let mut control = Control::new(Limits {
        event_octets: usize::MAX,
        ..Limits::default()
    });
    create(&mut control, scenario);
    play(&mut control, None);
    control
}

fn read(control: &Control, method: &str, filter: EventFilter) -> Result<Vec<Event>, Error> {
    let request = StreamEventsRequest {
        run: "run-1".to_owned(),
        filter: Some(filter),
        stop_at_newest: true,
        ..StreamEventsRequest::default()
    };
    let mut stream = control.subscribe(method, &request.encode_to_vec())?;
    let mut events = Vec::new();
    while let Next::Answer(answer) = control.next(&mut stream)? {
        let answer = StreamEventsResponse::decode(&*answer).unwrap();
        assert_eq!(answer.dropped, 0);
        events.extend(answer.events);
    }
    Ok(events)
}

fn events(control: &Control, method: &str) -> Vec<Event> {
    read(control, method, EventFilter::default()).unwrap()
}

/// The numbers of the events that show what the scenario does, as `docs/control-api.md` says.
fn hidden(events: &[Event]) -> BTreeSet<u64> {
    let mut timers = BTreeSet::new();
    let mut away = BTreeSet::new();
    let mut hidden = BTreeSet::new();
    let mut vanishes = None;
    for event in events {
        let is_from = |name: &str| event.node == name || event.peer.as_deref() == Some(name);
        let name = event.name.as_deref().unwrap_or_default();
        // What a gNB that fails or starts again tells the phones, which would notice that by themselves.
        let sender = match &*event.kind {
            "sent" => Some(&*event.node),
            "received" | "lost" => event.peer.as_deref(),
            _ => None,
        };
        let is_signal = ["Silence", "Signal"].contains(&name)
            && sender.is_some_and(|sender| ["west", "middle", "east"].contains(&sender));
        // The timer of a UPF has this name too, and so has T310 of a phone.
        let has_other = ["upf", "visitors-", "meter-"];
        let is_silence = name == "Silence"
            && !is_signal
            && !has_other.iter().any(|other| event.node.starts_with(other));
        let is_timer = event.kind == "timer_set" && (is_silence || name == "Misbehave");
        if is_timer {
            timers.insert(event.id);
        }
        if name == "Vanished" {
            away.insert(&event.node);
        }
        // A phone that vanishes leaves what waited in its cell, and its gNB learns it at once.
        if ["received", "timer_expired", "started", "lost"].contains(&&*event.kind) {
            vanishes = None;
        }
        let is_taken_back = name == "Returned"
            && event.data.as_deref().unwrap_or_default().contains("Uplink")
            && event.peer.as_ref().is_some_and(|peer| away.contains(peer));
        if is_taken_back || is_silence && ["sent", "received"].contains(&&*event.kind) {
            vanishes = Some(event.time_ns);
        }
        let is_of_vanishing =
            ["limit", "timer_cancelled"].contains(&&*event.kind) && vanishes == Some(event.time_ns);
        if ["fault", "step"].contains(&&*event.kind)
            || is_of_vanishing
            || is_from("timeline")
            || away.contains(&event.node)
            || is_silence
            || is_signal
            || ["Misbehaves", "Misbehave", "NothingToReplay"].contains(&name)
            // It has no name of its own.
            || event.timer.is_some_and(|timer| timers.contains(&timer))
        {
            hidden.insert(event.id);
        }
        if name == "CameBack" {
            away.remove(&event.node);
        }
    }
    hidden
}

/// A small cell that gets full, and steps that change the limits of a link, a cell and a function.
fn crowded() -> String {
    let scenario = include_str!("../../../../scenarios/crowded-cell.yaml");
    let changes = "
timeline:
  small-cell: {at: 2s, for: 1s, who: village, do: change_limits, downlink: '20%'}
  slow-upf: {at: 2s, for: 1s, who: upf, do: change_limits, user_plane: {packets: '20%'}}
";
    let functions = "
limits:
  functions: {upf: {user_plane: {packets: 20000, queue: 2MB}}}
";
    [
        ("\ntimeline:\n", changes),
        ("\nlimits:\n", functions),
        ("    at: 10s\n    for: 5s\n", "    at: 3s\n    for: 1s\n"),
        ("  at: 20s\n", "  at: 4500ms\n"),
    ]
    .iter()
    .fold(scenario.to_owned(), |scenario, (old, new)| {
        assert!(scenario.contains(old), "{old}");
        scenario.replacen(old, new, 1)
    })
}

/// The data without the names of steps, and whether it had some.
fn without_steps(event: &Event) -> (Option<String>, bool) {
    let data = event.data.clone();
    if !["limit", "received", "lost"].contains(&&*event.kind) {
        return (data, false);
    }
    let Some(mut fields) = data.and_then(|data| serde_json::from_str::<Value>(&data).ok()) else {
        return (None, false);
    };
    let fields = fields.as_object_mut().unwrap();
    let had_some = fields.remove("steps").is_some();
    let is_empty = fields.is_empty();
    ((!is_empty).then(|| json!(fields).to_string()), had_some)
}

#[test]
fn what_the_scenario_does_is_left_out_and_nothing_else() {
    let mut kinds_with_steps = BTreeSet::new();
    let scenarios = SCENARIOS.map(ToOwned::to_owned);
    for scenario in scenarios.into_iter().chain([crowded()]) {
        let control = ended(&scenario);
        let all = events(&control, "StreamLabeledEvents");
        let hidden = hidden(&all);
        assert!(hidden.len() > 1);
        let causes: BTreeMap<_, _> = all.iter().map(|event| (event.id, event.cause)).collect();

        let expected = all.into_iter().filter(|event| !hidden.contains(&event.id));
        let expected: Vec<_> = expected
            .map(|event| {
                let mut cause = event.cause;
                while let Some(id) = cause.filter(|id| hidden.contains(id)) {
                    cause = causes[&id];
                }
                let has_none = ["started", "measured"].contains(&&*event.kind);
                let (data, had_steps) = without_steps(&event);
                if had_steps {
                    kinds_with_steps.insert(event.kind.clone());
                }
                Event {
                    cause: cause.filter(|_| !has_none),
                    label: None,
                    data,
                    ..event
                }
            })
            .collect();

        let found = events(&control, "StreamEvents");
        assert_eq!(found.len(), expected.len());
        for (found, expected) in found.iter().zip(&expected) {
            assert_eq!(found, expected);
        }
    }
    assert!(kinds_with_steps.contains("limit") && kinds_with_steps.contains("received"));
}

#[test]
fn nothing_happens_at_the_moment_a_phone_vanishes() {
    let vanishes = "
timeline:
  gone: {at: 3500ms, who: phone-1, do: vanish}
";
    let scenario = PING.replace("\ntimeline:\n", vanishes);
    let control = ended(&scenario.replace("  at: 5s", "  at: 10s"));
    let at_the_moment = |method| {
        let events = events(&control, method).into_iter();
        let then = events.filter(|event| event.time_ns == 3_500_000_000);
        then.collect::<Vec<_>>()
    };
    assert!(at_the_moment("StreamLabeledEvents").len() > 5);
    assert_eq!(at_the_moment("StreamEvents"), []);

    // The network notices some time later that the phone is gone, and does not know why.
    let events = events(&control, "StreamEvents");
    let released = events
        .iter()
        .find(|event| event.name.as_deref() == Some("PhoneReleased"));
    let released = released.unwrap();
    assert_eq!(released.time_ns, 8_500_000_000);
    assert!(released.data.as_ref().unwrap().contains("PhoneSilent"));
}

#[test]
fn a_cell_does_not_tell_at_which_moment_a_phone_vanishes() {
    // Its uplink is so slow that almost every phone has something waiting there.
    let scenario = include_str!("../../../../scenarios/crowded-cell.yaml")
        .replace("uplink: 5Mbps", "uplink: 200kbps")
        .replace(
            "\ntimeline:\n",
            "\ntimeline:\n  gone: {at: 5s, who: villagers, do: vanish, over: 3s}\n  \
             late: {at: 6s, for: 1s, who: {interface: radio}, do: delay, by: 7ms}\n",
        )
        .replace("    at: 10s\n", "    at: 8s\n")
        .replace("    for: 5s\n", "    for: 100ms\n")
        .replace("  at: 20s\n", "  at: 9s\n");
    let control = ended(&scenario);
    let all = events(&control, "StreamLabeledEvents");
    let gone = all
        .iter()
        .filter(|it| it.name.as_deref() == Some("Vanished"));
    let gone: BTreeMap<_, _> = gone.map(|it| (it.time_ns, it.node.clone())).collect();
    assert_eq!(gone.len(), 20);
    let at_the_moment = |events: &[Event]| {
        let of_phone = events.iter().filter(|event| {
            let phone = gone.get(&event.time_ns);
            phone.is_some_and(|it| event.node == *it || event.peer.as_ref() == Some(it))
        });
        of_phone.count()
    };
    let returned = |events: &[Event]| {
        let names = events.iter().filter_map(|event| event.name.as_deref());
        names.filter(|name| *name == "Returned").count()
    };
    assert!(at_the_moment(&all) > 100 && returned(&all) > 20);
    let apparent = events(&control, "StreamEvents");
    assert_eq!((at_the_moment(&apparent), returned(&apparent)), (0, 0));
}

/// In the name of each fault, and nowhere else.
const SECRET: &str = "zebra";

/// With faults of all kinds, a phone that misbehaves, and a fault that strikes nothing.
fn secretive() -> String {
    let secrets = "
timeline:
  zebra-slow: {at: 0s, do: delay, who: {interface: n2}, by: 1ms, for: 2s}
  zebra-broken: {at: 1s, do: change, who: {interface: radio}, chance: '50%', for: 3s}
  zebra-lost: {at: 0s, do: drop, who: {interface: n4}, count: 1}
  zebra-twice: {at: 0s, do: duplicate, who: {interface: n3}, by: 1ms, count: 2}
  zebra-crash: {at: 2s, do: restart, who: amf}
  zebra-cut: {at: 3s, do: disconnect, who: gnb-1}
  zebra-liar: {at: 4s, who: phone-1, do: malformed, times: 20, every: 1ms}
  zebra-narrow: {at: 0s, who: {interface: n3}, do: change_limits, rate: '1%', fault: true}
  zebra-busy: {at: 0s, who: amf, do: change_limits, time: 5ms, fault: true}
  zebra-gone: {at: 4500ms, who: phone-1, do: vanish, fault: true}
  zebra-never: {at: 4990ms, do: drop, who: {interface: n4}, count: 1}
";
    let limits = "
limits: {links: {n3: {rate: 1Mbps}}, functions: {amf: {at_once: 1, time: 1ms}}}
timeline:
";
    let secrets = secrets.replace("\ntimeline:\n", limits);
    let scenario = PING.replace("\ntimeline:\n", &secrets);
    assert_ne!(scenario, PING);
    scenario
}

fn has_secret(octets: &[u8]) -> bool {
    let mut parts = octets.windows(SECRET.len());
    parts.any(|part| part.eq_ignore_ascii_case(SECRET.as_bytes()))
}

/// All calls of the definition, with a request for each that does not show the truth by its nature.
fn requests() -> BTreeMap<String, Option<Vec<u8>>> {
    let run = || "run-1".to_owned();
    let known = [
        ("Hello", HelloRequest::default().encode_to_vec()),
        (
            "CreateRun",
            CreateRunRequest {
                scenario: secretive(),
                ..CreateRunRequest::default()
            }
            .encode_to_vec(),
        ),
        ("ListRuns", ListRunsRequest::default().encode_to_vec()),
        ("GetRun", GetRunRequest { run: run() }.encode_to_vec()),
        (
            "Play",
            PlayRequest {
                run: run(),
                ..PlayRequest::default()
            }
            .encode_to_vec(),
        ),
        ("Pause", PauseRequest { run: run() }.encode_to_vec()),
        (
            "Step",
            StepRequest {
                run: run(),
                to: Some(To::Messages(3)),
            }
            .encode_to_vec(),
        ),
        (
            "ChangeRun",
            ChangeRunRequest {
                run: run(),
                change: "timeline: {mine: {at: 0s, who: phone-1, do: ping}}".to_owned(),
            }
            .encode_to_vec(),
        ),
        ("ForkRun", ForkRunRequest { run: run() }.encode_to_vec()),
        (
            "StartRecording",
            StartRecordingRequest { run: run() }.encode_to_vec(),
        ),
        (
            "StopRecording",
            StopRecordingRequest { run: run() }.encode_to_vec(),
        ),
        (
            "ListNodes",
            ListNodesRequest {
                run: run(),
                ..ListNodesRequest::default()
            }
            .encode_to_vec(),
        ),
        (
            "StreamEvents",
            StreamEventsRequest {
                run: run(),
                stop_at_newest: true,
                ..StreamEventsRequest::default()
            }
            .encode_to_vec(),
        ),
        ("DeleteRun", DeleteRunRequest { run: run() }.encode_to_vec()),
    ];
    let mut known = BTreeMap::from(known);
    let files = prost_types::FileDescriptorSet::decode(DEFINITION).unwrap();
    let services = files.file.iter().flat_map(|file| &file.service);
    let methods = services.flat_map(|service| &service.method);
    let requests = methods.map(|method| (method.name().to_owned(), known.remove(method.name())));
    requests.collect()
}

#[test]
fn only_two_calls_name_a_fault() {
    let mut control = Control::default();
    create(&mut control, &secretive());
    // In the middle of it, and after a fault was added by somebody else.
    let change = ChangeRunRequest {
        run: "run-1".to_owned(),
        change: "timeline: {zebra-late: {at: 0s, do: delay, who: {interface: n2}, by: 1ms, \
                 for: 1s}}"
            .to_owned(),
    };
    play(&mut control, Some(1_500_000_000));
    control.call("ChangeRun", &change.encode_to_vec()).unwrap();
    for until in [Some(3_500_000_000), None] {
        play(&mut control, until);
        let mut without_request = Vec::new();
        for (name, request) in requests() {
            // Changes nothing of what the others show, and comes last.
            if name == "DeleteRun" {
                continue;
            }
            let Some(request) = request else {
                without_request.push(name);
                continue;
            };
            if Control::is_stream(&name) {
                let mut stream = control.subscribe(&name, &request).unwrap();
                while let Next::Answer(answer) = control.next(&mut stream).unwrap() {
                    assert!(!has_secret(&answer), "{name}");
                }
                continue;
            }
            match control.call(&name, &request) {
                Ok(answer) => assert!(!has_secret(&answer), "{name}"),
                Err(error) => assert!(!has_secret(error.message.as_bytes()), "{name}: {error}"),
            }
        }
        // The first two hold the scenario, and the last one is for whoever may know.
        assert_eq!(
            without_request,
            ["RestoreRun", "SaveRun", "StreamLabeledEvents"]
        );
    }

    // This finds what it looks for.
    let labeled = events(&control, "StreamLabeledEvents");
    let named: BTreeSet<_> = labeled
        .iter()
        .filter_map(|event| event.data.as_ref())
        .filter_map(|data| data.split('"').find(|part| part.starts_with(SECRET)))
        .collect();
    assert_eq!(named.len(), 12, "{named:?}");

    let labels: BTreeSet<_> = labeled.iter().filter_map(|event| event.label).collect();
    assert!(labels.len() > 10, "{labels:?}");
    for event in events(&control, "StreamEvents") {
        assert_eq!(event.label, None);
        for id in [Some(event.id), event.cause, event.timer]
            .into_iter()
            .flatten()
        {
            assert!(!labels.contains(&id), "{event:?}");
        }
    }
}

#[test]
fn a_filter_finds_nothing_that_is_left_out() {
    let control = ended(&secretive());
    let words = |word: &str| vec![word.to_owned()];
    let of_kind = |kind| EventFilter {
        kinds: words(kind),
        ..EventFilter::default()
    };
    let commands = EventFilter {
        interfaces: words("command"),
        ..EventFilter::default()
    };
    for filter in [of_kind("fault"), of_kind("step"), commands] {
        let error = read(&control, "StreamEvents", filter.clone()).unwrap_err();
        assert_eq!(error.code, Code::InvalidArgument);
        assert!(
            error.message.contains("only StreamLabeledEvents"),
            "{error}"
        );
        assert_ne!(read(&control, "StreamLabeledEvents", filter).unwrap(), []);
    }
    let named = |name| EventFilter {
        names: words(name),
        ..EventFilter::default()
    };
    let timeline = EventFilter {
        nodes: words("timeline"),
        ..EventFilter::default()
    };
    for filter in [named("Restarted"), named("Misbehave"), timeline] {
        assert_eq!(read(&control, "StreamEvents", filter.clone()).unwrap(), []);
        assert_ne!(read(&control, "StreamLabeledEvents", filter).unwrap(), []);
    }
}
