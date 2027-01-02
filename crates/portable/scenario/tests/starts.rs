//! Tests of when steps begin, against `scenarios/moving-phones.yaml`.

use std::time::Duration;

use rusty_core_scenario::{Anchor, EventInterface, Name, Problem, Scenario, SeenKind, Span, Step};

const EXAMPLE: &str = include_str!("../../../../scenarios/moving-phones.yaml");

/// The example with a PCF and with these steps, one on each line, before its own.
fn written(steps: &[&str]) -> String {
    let steps = steps.iter().map(|step| format!("\n  {step}"));
    let steps = format!("\ntimeline:{}\n", steps.collect::<String>());
    let example = EXAMPLE.replacen("\nnetwork:\n", "\nnetwork:\n  pcf: {}\n", 1);
    example.replacen("\ntimeline:\n", &steps, 1)
}

fn parse(steps: &[&str]) -> Scenario {
    let parsed = Scenario::parse(&written(steps));
    parsed.unwrap_or_else(|problems| panic!("{steps:?}: {problems:?}"))
}

fn step(text: &str) -> Step {
    let mut scenario = parse(&[&format!("a: {{{text}, who: amf, do: restart}}")]);
    scenario.timeline.remove("a").expect("the step")
}

fn name(text: &str) -> Name {
    text.parse().expect("a valid name")
}

const fn seconds(from: u64, to: u64) -> Span {
    let mut span = Span::fixed(Duration::from_secs(from));
    span.to = Duration::from_secs(to);
    span
}

/// Expects one problem with these steps, at the word that is given.
fn rejects(steps: &[&str], word: &str, message: &str) {
    let yaml = written(steps);
    let problems = Scenario::parse(&yaml).expect_err(message);
    let [
        Problem {
            line,
            column,
            message: found,
        },
    ] = &problems[..]
    else {
        panic!("{steps:?}: {problems:?}")
    };
    let line = usize::try_from(*line).expect("a line number") - 1;
    let column = usize::try_from(*column).expect("a column number") - 1;
    let text = yaml.lines().nth(line).unwrap_or_default();
    let at = text.get(column..).unwrap_or_default();
    assert!(at.starts_with(word), "{steps:?}: points at {at:?}");
    assert_eq!(found, message, "{steps:?}");
}

#[test]
fn reads_when_a_step_begins() {
    for (text, from, wait) in [
        ("at: 2s", Anchor::At(seconds(2, 2)), seconds(0, 0)),
        (
            "at: {from: 2s, to: 9s}",
            Anchor::At(seconds(2, 9)),
            seconds(0, 0),
        ),
        (
            "after: bus-starts",
            Anchor::After(name("bus-starts")),
            seconds(0, 0),
        ),
        (
            "with: bus-starts, wait: {from: 1s, to: 2s}",
            Anchor::With(name("bus-starts")),
            seconds(1, 2),
        ),
    ] {
        let start = step(text).start;
        assert_eq!(
            (start.from, start.when, start.wait),
            (from, None, wait),
            "{text}"
        );
    }
    assert!(!step("at: 2s").optional);

    let step = step(
        "at: 2s, when: {kind: received, name: HandoverRequest, node: middle, peer: west, \
         interface: xn, nth: 3}, within: 5s, wait: 1s, optional: true",
    );
    assert!(step.optional);
    assert_eq!(step.start.from, Anchor::At(seconds(2, 2)));
    assert_eq!(step.start.wait, seconds(1, 1));
    let when = step.start.when.expect("an event");
    assert_eq!((when.nth, when.within), (3, Some(Duration::from_secs(5))));
    assert_eq!(when.event.kind, SeenKind::Received);
    assert_eq!(when.event.name.as_deref(), Some("HandoverRequest"));
    assert_eq!(when.event.node, Some(name("middle")));
    assert_eq!(when.event.peer, Some(name("west")));
    assert_eq!(when.event.interface, Some(EventInterface::Xn));
}

#[test]
fn an_event_alone_counts_from_the_start_of_the_run() {
    let alone = step("when: {kind: reported, name: Registered}").start;
    assert_eq!(alone.from, Anchor::At(seconds(0, 0)));
    let when = alone.when.expect("an event");
    assert_eq!((when.nth, when.within), (1, None));
}

#[test]
fn accepts_events_that_can_happen() {
    for event in [
        "kind: sent",
        "kind: sent, node: walkers",
        "kind: sent, node: walkers-3, name: RegistrationRequest",
        "kind: received, node: walkers, peer: west, name: AuthenticationRequest",
        "kind: sent, node: timeline, peer: bus, interface: command, name: Register",
        "kind: sent, interface: n6",
        "kind: sent, node: smf, name: CreateSmContextResponse",
        "kind: received, node: upf, peer: internet",
        "kind: reported, node: bus-1, name: HandedOver",
        "kind: reported, node: internet, name: TrafficReceived",
    ] {
        parse(&[&format!("a: {{when: {{{event}}}, who: amf, do: restart}}")]);
    }
    // Only a cell with limits gives something back.
    for event in ["node: west, peer: bus, interface: radio", "node: bus-1"] {
        parse(&[
            "a: {at: 2s, who: west, do: change_limits, downlink: 1Mbps}",
            &format!(
                "b: {{when: {{kind: received, name: NotSent, {event}}}, who: amf, do: restart}}"
            ),
        ]);
    }
    for (event, change) in [
        (
            "limit: downlink, name: Full",
            "west, do: change_limits, downlink: 1Mbps",
        ),
        (
            "limit: downlink, node: west, peer: bus, name: Dropped",
            "west, do: change_limits, downlink: 1Mbps",
        ),
        ("name: Returned", "west, do: change_limits, uplink: 1Mbps"),
        (
            "limit: phones, node: east, name: Free",
            "east, do: change_limits, phones: 3",
        ),
        (
            "limit: phones, node: east, name: Refused",
            "east, do: change_limits, phones: 3",
        ),
        (
            "limit: n2, peer: west, name: SentAgain",
            "{interface: n2}, do: change_limits, rate: 1Mbps",
        ),
        (
            "limit: function, node: amf, peer: ausf, name: Dropped",
            "amf, do: change_limits, at_once: 1, time: 5ms",
        ),
        (
            "limit: user_plane, node: upf",
            "upf, do: change_limits, user_plane: {rate: 1Mbps}",
        ),
    ] {
        parse(&[
            &format!("a: {{at: 2s, who: {change}}}"),
            &format!("b: {{when: {{kind: limit, {event}}}, who: amf, do: restart}}"),
        ]);
    }
    // Such a phone sends anything without protection.
    parse(&[
        "a: {at: 2s, who: bus-1, do: malformed}",
        "b: {when: {kind: sent, name: UlNasTransport}, who: amf, do: restart}",
    ]);
}

#[test]
fn rejects_events_that_cannot_happen() {
    let impossible = "no such event can happen between these nodes in this scenario";
    for (event, word, message) in [
        (
            "kind: sent, node: nobody",
            "nobody",
            "there is no node or group named nobody",
        ),
        (
            "kind: sent, node: nssf",
            "nssf",
            "there is no node or group named nssf",
        ),
        (
            "kind: sent, peer: walkers-21",
            "walkers-21",
            "there is no node or group named walkers-21",
        ),
        ("kind: sent, node: walkers, peer: amf", "sent", impossible),
        (
            "kind: sent, node: walkers, interface: n2",
            "sent",
            impossible,
        ),
        ("kind: sent, node: west, peer: west", "sent", impossible),
        ("kind: sent, interface: nnssf", "sent", impossible),
        ("kind: reported, node: timeline", "reported", impossible),
        (
            "kind: reported, name: Registered, peer: amf",
            "amf",
            "a report has no `peer`, only a message has one",
        ),
        (
            "kind: reported, interface: n2",
            "n2",
            "a report has no `interface`, only a message has one",
        ),
        ("kind: sent, nth: 0", "0", "`nth` has to be more than zero"),
        (
            "kind: sent, interface: n6, name: Data",
            "Data",
            "these messages have no names in the event tables",
        ),
        (
            "kind: sent, node: ausf, name: Authenticate",
            "Authenticate",
            "nothing here is called Authenticate, expected one of AuthenticateResponse, \
             ConfirmAuth, ConfirmResponse, ContinueEapResponse, GenerateAuthData",
        ),
        (
            // A cell gives it back, so nobody sends it.
            "kind: sent, node: bus-1, interface: radio, name: NotSent",
            "NotSent",
            "nothing here is called NotSent, expected one of Arrive, Data, HearsBetter, HearsSecond, Listen, \
             ListenForCall, LostSecond, Release, Resume, Silence, StopListening, \
             StopListeningForCall, UsesSecond",
        ),
        (
            // No cell has limits here.
            "kind: received, node: west, peer: bus, interface: radio, name: NotSent",
            "NotSent",
            "nothing here is called NotSent, expected one of Arrive, Data, HearsBetter, HearsSecond, Listen, \
             ListenForCall, LostSecond, Release, Resume, Silence, StopListening, \
             StopListeningForCall, UsesSecond",
        ),
        (
            "kind: reported, node: internet, name: Registered",
            "Registered",
            "nothing here is called Registered, expected one of Dropped, PingAnswered, \
             TrafficEnded, TrafficOrdered, TrafficReceived, TrafficSent, Unexpected",
        ),
        (
            "kind: received, name: RegistrationAccept",
            "RegistrationAccept",
            "RegistrationAccept is always encrypted, so its row in the event tables has no name. \
             Wait for a report instead, such as `{kind: reported, name: Registered}`",
        ),
    ] {
        let step = format!("a: {{when: {{{event}}}, who: amf, do: restart}}");
        rejects(&[&step], word, message);
    }
    // Nobody hands phones over without a radio model.
    let still = include_str!("../../../../scenarios/two-groups.yaml");
    let step = "\ntimeline:\n  a: {when: {kind: sent, interface: xn}, who: amf, do: restart}\n";
    let problems = Scenario::parse(&still.replacen("\ntimeline:\n", step, 1));
    assert_eq!(problems.expect_err("no Xn")[0].message, impossible);
}

#[test]
fn only_connected_upfs_send_packets_to_each_other() {
    let example = include_str!("../../../../scenarios/chained-upfs.yaml");
    let step = "\ntimeline:\n  a: {when: {kind: sent, node: near-east, peer: central, interface: n9, \
                name: Data}, who: amf, do: restart}\n";
    let connected = example.replacen("\ntimeline:\n", step, 1);
    Scenario::parse(&connected).expect("they are connected");

    let example = include_str!("../../../../scenarios/two-groups.yaml");
    let step = "\ntimeline:\n  a: {when: {kind: sent, interface: n9}, who: amf, do: restart}\n";
    let problems = Scenario::parse(&example.replacen("\ntimeline:\n", step, 1));
    let problems = problems.expect_err("only one UPF");
    let impossible = "no such event can happen between these nodes in this scenario";
    assert_eq!(problems[0].message, impossible);

    let waits = |event: &str, limits: &str, example: &str| {
        let step = format!(
            "\ntimeline:\n  a: {{when: {{kind: limit, {event}}}, who: amf, do: restart}}\n"
        );
        let yaml = example.replacen("\ntimeline:\n", &step, 1);
        let yaml = yaml.replacen("\ngnbs:\n", &format!("\nlimits: {{{limits}}}\ngnbs:\n"), 1);
        Scenario::parse(&yaml).map_err(|problems| problems[0].message.clone())
    };
    let chain = include_str!("../../../../scenarios/chained-upfs.yaml");
    let slow = "links: {n9: {rate: 1Mbps}}";
    let link = "limit: n9, node: near-east, peer: central, name: Full";
    waits(link, slow, chain).expect("N9 can get full");
    let unset = "nothing sets this limit, neither `limits` nor a step";
    let n3 = "links: {n3: {rate: 1Mbps}}";
    assert_eq!(waits(link, n3, chain).expect_err("only N3"), unset);
    waits("limit: n9, peer: upf", slow, chain).expect_err("nothing is called upf");
    waits("limit: n9, peer: regional", slow, chain).expect("from near-west and central");
    let apart = "limit: n9, node: near-east, peer: near-west";
    assert_eq!(waits(apart, slow, chain).expect_err("no link"), unset);
    let later = "\ntimeline:\n  narrow: {at: 2s, who: {interface: n9, to: central}, do: change_limits, \
                 rate: 1Mbps}\n";
    let narrowed = chain.replacen("\ntimeline:\n", later, 1);
    waits(link, n3, &narrowed).expect("a step makes it narrow");
    let busy = "functions: {central: {user_plane: {packets: 100}}}";
    let inside = "limit: user_plane, node: central, peer: near-east, name: Dropped";
    waits(inside, busy, chain).expect("packets come from there");
    for event in ["limit: n9", "limit: user_plane, peer: upf"] {
        let problem = waits(event, n3, example).expect_err("only one UPF");
        assert_eq!(problem, impossible, "{event}");
    }
}

#[test]
fn rejects_limits_that_cannot_get_full() {
    let impossible = "no such event can happen between these nodes in this scenario";
    let unset = "nothing sets this limit, neither `limits` nor a step";
    let no_rates = "nobody keeps to rates here, because there is neither a contract nor a step \
                    that sets a rate or gives `flows`";
    let change = "a: {at: 2s, who: west, do: change_limits, downlink: 1Mbps}";
    let step = |event: &str| format!("b: {{when: {{{event}}}, who: amf, do: restart}}");
    for (event, word, message) in [
        ("kind: limit, node: walkers", "limit", unset),
        ("kind: limit, limit: n2, node: walkers", "limit", impossible),
        (
            "kind: limit, limit: phone_rate, node: upf",
            "limit",
            impossible,
        ),
        (
            "kind: limit, limit: session_rate, node: upf",
            "limit",
            no_rates,
        ),
        ("kind: limit, limit: phone_rate", "limit", no_rates),
        ("kind: limit, limit: phones, peer: bus", "limit", impossible),
        (
            "kind: limit, limit: user_plane, node: amf",
            "limit",
            impossible,
        ),
        ("kind: limit, limit: n4, peer: amf", "limit", impossible),
        (
            "kind: limit, limit: downlink, name: SentAgain",
            "SentAgain",
            "nothing here is called SentAgain, expected one of Dropped, Free, Full, Returned",
        ),
        (
            "kind: limit, interface: n2",
            "n2",
            "a limit has no `interface`, use `limit` instead",
        ),
        (
            "kind: sent, limit: n2",
            "n2",
            "only `kind: limit` has a `limit`",
        ),
    ] {
        rejects(&[change, &step(event)], word, message);
    }
    // Without a name of a limit, this can also be about those of functions.
    let nothing = "nothing sets a limit here that could do anything, neither `limits` nor a step. \
                     At a function, messages only wait with \
                   `time` or `times`, and without `at_once: none`";
    for event in ["kind: limit", "kind: limit, node: amf, name: Full"] {
        rejects(&[&step(event)], "limit", nothing);
    }
    // What another step changes is no reason to wait for this.
    for event in ["limit: phones", "limit: downlink, node: east", "limit: n2"] {
        rejects(
            &[change, &step(&format!("kind: limit, {event}"))],
            "limit",
            unset,
        );
    }
    // Messages take no time there, or it is the queue for user packets.
    let wait = step("kind: limit, limit: function");
    let no_time =
        "messages never wait at a function without `time` or `times`, or with `at_once: none`";
    rejects(&[change, &wait], "limit", no_time);
    for change in [
        "who: ausf, at_once: 3",
        "who: upf, user_plane: {packets: 5}",
        // It takes away itself what the time needs.
        "who: smf, time: 200ms, at_once: none",
    ] {
        let change = format!("a: {{at: 2s, do: change_limits, {change}}}");
        rejects(&[&change, &wait], "limit", no_time);
    }
    parse(&[
        "a: {at: 2s, who: ausf, do: change_limits, time: 1ms}",
        &wait,
    ]);
    // Two steps can do it together.
    parse(&[
        "a: {at: 2s, who: smf, do: change_limits, time: 1ms, at_once: none}",
        "c: {at: 2s, who: smf, do: change_limits, at_once: 1}",
        &wait,
    ]);
    rejects(
        &[&step("kind: reported, node: west, name: Full")],
        "Full",
        "Full is about a limit, so wait for it with `kind: limit`",
    );

    let limits = "\nlimits: {cell: {uplink: 1Mbps}, links: {n3: {rate: 1Mbps}, n4: {delay: 1ms}}, \
                  functions: {smf: {at_once: 1, time: 1ms}}}\nradio:\n";
    let result = |event: &str| {
        let yaml = written(&[&step(event)]).replacen("\nradio:\n", limits, 1);
        Scenario::parse(&yaml).map_err(|problems| problems[0].message.clone())
    };
    for event in ["uplink", "n3", "function, node: smf"] {
        result(&format!("kind: limit, limit: {event}")).expect(event);
    }
    for event in ["downlink", "phones", "n4", "user_plane"] {
        let found = result(&format!("kind: limit, limit: {event}"));
        assert_eq!(found.expect_err(event), unset, "{event}");
    }
    let found = result("kind: limit, limit: function, node: amf");
    assert_eq!(found.expect_err("only the SMF"), no_time);
}

#[test]
fn a_rate_is_a_limit_too() {
    let step = |event: &str| format!("b: {{when: {{{event}}}, who: amf, do: restart}}");
    let events = [
        "kind: limit, limit: session_rate, name: Dropped",
        "kind: limit, limit: session_rate, node: upf",
        "kind: limit, limit: session_rate, node: walkers",
        "kind: limit, limit: phone_rate, node: west, peer: walkers",
        "kind: limit",
    ];
    for rate in [
        "slice: \"1\", session_rate: {uplink: 1Mbps}",
        "phone_rate: {uplink: 1Mbps}",
    ] {
        let change = format!("a: {{at: 2s, who: pcf, do: change_policy, {rate}}}");
        for event in events {
            parse(&[&change, &step(event)]);
        }
        rejects(
            &[&change, &step("kind: limit, limit: phone_rate, name: Full")],
            "Full",
            "nothing here is called Full, expected one of Dropped",
        );
        rejects(
            &[&change, &step("kind: reported, node: west, name: Dropped")],
            "Dropped",
            "Dropped is about a limit, so wait for it with `kind: limit`",
        );
    }
    let contracts = "\ncontracts: {basic: {phone_rate: {downlink: 1Mbps}}}\nradio:\n";
    for event in events {
        let yaml = written(&[&step(event)]).replacen("\nradio:\n", contracts, 1);
        Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{event}: {problems:?}"));
    }
}

#[test]
fn the_rate_of_a_slice_is_a_limit_if_a_contract_has_one() {
    let step = "b: {when: {kind: limit, limit: slice_rate, node: west}, who: amf, do: restart}";
    for (rate, unset) in [
        ("slice_rate: {\"1\": {downlink: 1Mbps}}", None),
        (
            "phone_rate: {downlink: 1Mbps}",
            Some("no contract here has a `slice_rate`"),
        ),
    ] {
        let contracts = format!("\ncontracts: {{basic: {{{rate}}}}}\nradio:\n");
        let yaml = written(&[step]).replacen("\nradio:\n", &contracts, 1);
        let message = Scenario::parse(&yaml).map_err(|problems| problems[0].message.clone());
        assert_eq!(message.err().as_deref(), unset);
    }
}

#[test]
fn the_rate_of_a_flow_is_a_limit_too() {
    let step = "b: {when: {kind: limit, limit: flow_rate, node: NODE}, who: amf, do: restart}";
    let rates =
        "guaranteed: {uplink: 1Mbps, downlink: 1Mbps}, highest: {uplink: 1Mbps, downlink: 1Mbps}";
    let own = format!("{{streams: [app], five_qi: 1, {rates}}}");
    let ordinary = "{streams: [app], five_qi: 9}";
    let traffic = "traffic: {app: {every: 1s, uplink: {packets: 1, octets: 90}}}";
    let unset = "no flow here has a rate of its own, neither in a contract nor in a step";
    for (flow, has_rate) in [(own.as_str(), true), (ordinary, false)] {
        for node in ["upf", "west, peer: walkers"] {
            let step = step.replace("NODE", node);
            let change =
                format!("a: {{at: 2s, who: pcf, do: change_policy, flows: {{call: {flow}}}}}");
            let of_step = written(&[&change, &step]);
            let of_contract = written(&[&step]).replacen(
                "\nradio:\n",
                &format!("\ncontracts: {{basic: {{flows: {{call: {flow}}}}}}}\nradio:\n"),
                1,
            );
            for yaml in [of_step, of_contract] {
                let yaml = yaml.replacen("  bus:\n", &format!("  bus:\n    {traffic}\n"), 1);
                let message =
                    Scenario::parse(&yaml).map_err(|problems| problems[0].message.clone());
                assert_eq!(
                    message.err().as_deref(),
                    (!has_rate).then_some(unset),
                    "{yaml}"
                );
            }
        }
    }
    // Then everybody keeps to the other rates too.
    let change = format!("a: {{at: 2s, who: pcf, do: change_policy, flows: {{call: {ordinary}}}}}");
    let yaml = written(&[
        &change,
        "b: {when: {kind: limit, limit: session_rate}, who: amf, do: restart}",
    ]);
    let yaml = yaml.replacen("  bus:\n", &format!("  bus:\n    {traffic}\n"), 1);
    Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
}

#[test]
fn a_contract_can_stop_phones() {
    let step = "b: {when: {kind: limit, limit: included_data, node: upf}, who: amf, do: restart}";
    for (then, stops) in [
        ("stop", true),
        ("{slow_down: {session_rate: {uplink: 1Mbps}}}", false),
    ] {
        let contracts =
            format!("\ncontracts: {{basic: {{data: {{included: 1MB, then: {then}}}}}}}\nradio:\n");
        let yaml = written(&[step]).replacen("\nradio:\n", &contracts, 1);
        let message = Scenario::parse(&yaml).map_err(|problems| problems[0].message.clone());
        let expected = "no contract here stops phones once their data is used up";
        assert_eq!(message.err().as_deref(), (!stops).then_some(expected));
    }
}

#[test]
fn each_direction_of_a_link_gets_full_for_itself() {
    let unset = "nothing sets this limit, neither `limits` nor a step";
    let step = |event: &str| format!("b: {{when: {{{event}}}, who: amf, do: restart}}");
    let one_way =
        "a: {at: 2s, who: {interface: n3, from: upf, to: west}, do: change_limits, rate: 1kbps}";
    for event in [
        "node: west",
        "node: west, peer: upf",
        "peer: upf",
        "peer: east",
        "node: upf, peer: east",
    ] {
        rejects(
            &[one_way, &step(&format!("kind: limit, limit: n3, {event}"))],
            "limit",
            unset,
        );
    }
    for event in [
        "limit: n3",
        "node: upf",
        "peer: west",
        "node: upf, peer: west",
    ] {
        parse(&[one_way, &step(&format!("kind: limit, {event}"))]);
    }
}

/// `serve` answers nobody while it checks a file. This takes minutes if the time grows with the square of the steps.
#[test]
fn many_steps_about_limits_are_checked_soon() {
    const STEPS: usize = 5_000;
    const WAITS: &str = "when: {kind: limit, name: Full}, optional: true, who: amf, do: restart";
    let steps = |step: &dyn Fn(usize) -> &'static str| {
        let steps = (0..STEPS).map(|number| format!("s{number}: {{{}}}", step(number)));
        let steps: Vec<_> = steps.collect();
        let steps: Vec<_> = steps.iter().map(String::as_str).collect();
        parse(&steps)
    };
    // One that sets something, before or after all that wait for it.
    for sets in [0, STEPS - 1] {
        steps(&|number| {
            if number == sets {
                "at: 1s, who: {interface: xn}, do: change_limits, rate: 1Mbps"
            } else {
                WAITS
            }
        });
    }
    for change in [
        "at: 1s, who: amf, do: change_limits, time: 1ms",
        "at: 1s, who: west, do: change_limits, delay: 1ms",
        "at: 1s, who: {interface: n3}, do: change_limits, delay: 1ms",
    ] {
        steps(&|number| {
            if number % 2 == 0 {
                change
            } else {
                "at: 1s, who: amf, do: change_limits, at_once: 1"
            }
        });
    }
}

#[test]
fn the_links_of_a_gnb_with_its_own_limits_can_get_full() {
    // Only `west` has a rate on N3 and Xn, and only `east` has none on N2.
    let result = |event: &str| {
        let step = format!("b: {{when: {{kind: limit, {event}}}, who: amf, do: restart}}");
        let yaml = written(&[&step]);
        let yaml = yaml.replacen(
            "\nradio:\n",
            "\nlimits: {links: {n2: {rate: 1Mbps}}}\nradio:\n",
            1,
        );
        let limits = |yaml: String, gnb: &str, links: &str| {
            let head = format!("\n  {gnb}:\n");
            assert!(yaml.contains(&head), "{yaml}");
            yaml.replacen(
                &head,
                &format!("{head}    limits: {{links: {{{links}}}}}\n"),
                1,
            )
        };
        let yaml = limits(yaml, "west", "n3: {rate: 1Mbps}, xn: {rate: 1Mbps}");
        let yaml = limits(yaml, "east", "n2: {rate: none}");
        Scenario::parse(&yaml).map_err(|problems| problems[0].message.clone())
    };
    for event in [
        "limit: n3",
        "limit: n3, node: west",
        "limit: n3, peer: west",
        "limit: n2, node: west",
        "limit: n2, node: amf",
        "limit: xn, node: west",
        "limit: xn, peer: east",
    ] {
        result(event).expect(event);
    }
    let unset = "nothing sets this limit, neither `limits` nor a step";
    for event in [
        "limit: n3, node: east",
        "limit: n3, peer: east",
        "limit: n2, node: east",
        "limit: xn, node: east",
    ] {
        assert_eq!(result(event).expect_err(event), unset, "{event}");
    }
}

/// A name can stand for all gNBs of a group, and one of them is enough.
#[test]
fn a_limit_of_any_gnb_of_a_group_can_get_full() {
    let masts = "\ngnb_groups: {masts: {count: 3, first_id: 000201/24, tracking_area: \"000001\", \
                 grid: {from: {x: 0, y: 900}, spacing: 300, columns: 3}LIMITS}}\ngnbs:";
    let result = |limits: &str, change: &str, event: &str| {
        let step = format!("b: {{when: {{kind: limit, {event}}}, who: amf, do: restart}}");
        let yaml = written(&[change, &step]);
        let yaml = yaml.replacen("\ngnbs:", &masts.replace("LIMITS", limits), 1);
        Scenario::parse(&yaml).map_err(|problems| problems[0].message.clone())
    };
    let own = ", limits: {cell: {downlink: 1Mbps}}";
    let cell = "a: {at: 2s, who: masts-2, do: change_limits, downlink: 1Mbps}";
    let link = "a: {at: 2s, who: {interface: n3, from: upf, to: masts-2}, do: change_limits, \
                rate: 1Mbps}";
    let other = "a: {at: 2s, who: smf, do: restart}";
    for (limits, change, event) in [
        (own, other, "limit: downlink, node: masts"),
        (own, other, "limit: downlink, node: masts-3"),
        ("", cell, "limit: downlink, node: masts"),
        ("", cell, "limit: downlink, node: masts-2"),
        ("", link, "limit: n3, peer: masts"),
    ] {
        result(limits, change, event).expect(event);
    }
    let unset = "nothing sets this limit, neither `limits` nor a step";
    for (limits, change, event) in [
        (own, other, "limit: downlink, node: west"),
        ("", cell, "limit: downlink, node: masts-1"),
        ("", link, "limit: n3, peer: masts-1"),
        ("", link, "limit: n3, node: masts"),
    ] {
        assert_eq!(result(limits, change, event).expect_err(event), unset);
    }
}

#[test]
fn rejects_steps_that_do_not_say_when() {
    let when = "when: {kind: sent}";
    for (keys, word, message) in [
        (
            "",
            "restart",
            "this step needs `at`, `after`, `with`, `each_after` or `when` to say when it begins",
        ),
        (
            "at: 1s, with: bus-starts, ",
            "bus-starts",
            "`at` and `with` exclude each other",
        ),
        (
            "after: bus-starts, with: bus-starts, ",
            "bus-starts",
            "`after` and `with` exclude each other",
        ),
        (
            "at: 1s, wait: 2s, ",
            "2s",
            "add this to `at` instead, because nothing else decides when it begins",
        ),
        (
            "at: 1s, within: 2s, ",
            "2s",
            "`within` only belongs to `when`",
        ),
        (
            "each_after: bus-starts, ",
            "bus-starts",
            "nobody who does this step does bus-starts too, so use `after` instead",
        ),
        (
            &format!("{when}, within: 0s, "),
            "0s",
            "`within` has to be more than zero",
        ),
        (
            "at: {from: 2s, to: 2s}, ",
            "{",
            "`from` has to be less than `to`",
        ),
        (
            "after: nothing, ",
            "nothing",
            "there is no step named nothing",
        ),
        ("after: a, ", "a,", "a step cannot wait for itself"),
        (
            "at: 30s, ",
            "30s",
            "this step never happens, because the run stops first",
        ),
        (
            "at: {from: 1s, to: 31s}, ",
            "{",
            "the run can stop before this step begins, so make the range shorter or stop later",
        ),
        (
            "after: walkers-arrive, wait: 19s, ",
            "walkers-arrive",
            "this step never happens, because the run stops first",
        ),
        (
            &format!("at: 29s, {when}, wait: 1s, "),
            "29s",
            "this step never happens, because the run stops first",
        ),
    ] {
        rejects(
            &[&format!("a: {{{keys}who: amf, do: restart}}")],
            word,
            message,
        );
    }
    // The last moment of a range is no part of it.
    step("at: {from: 1s, to: 30s}");
    // The end of `over` counts, and not when the last one began.
    step("after: walkers-arrive, wait: 18999ms");
}

#[test]
fn rejects_steps_that_wait_for_each_other() {
    rejects(
        &[
            "a: {after: c, who: amf, do: restart}",
            "b: {with: a, who: amf, do: restart}",
            "c: {after: b, who: amf, do: restart}",
            "d: {with: c, who: amf, do: restart}",
        ],
        "c,",
        "these steps wait for each other, so none begins: a, c, b",
    );
}

#[test]
fn rejects_waiting_for_a_step_that_goes_on() {
    let flood = "a: {at: 2s, who: bus-1, do: flood, every: 1s}";
    rejects(
        &[flood, "b: {after: a, who: amf, do: restart}"],
        "a,",
        "a goes on until the run ends, so give it `times` or use `with`",
    );
    parse(&[flood, "b: {with: a, who: amf, do: restart}"]);
    // Its last message is at 5s.
    let ends = "a: {at: 2s, who: bus-1, do: flood, every: 1s, times: 4}";
    parse(&[ends, "b: {after: a, wait: 24999ms, who: amf, do: restart}"]);
    rejects(
        &[ends, "b: {after: a, wait: 25s, who: amf, do: restart}"],
        "a,",
        "this step never happens, because the run stops first",
    );
}

#[test]
fn a_step_comes_after_the_one_that_it_names() {
    let scenario = parse(&[
        "a: {with: z, who: bus, do: open_session}",
        "b: {at: 2s, who: amf, do: restart}",
        // It never is at the same moment, so it keeps its place.
        "c: {after: z, wait: 1s, who: amf, do: restart}",
        "z: {at: 2s, who: bus, do: register}",
    ]);
    let mut order: Vec<_> = scenario
        .ranks()
        .into_iter()
        .zip(scenario.timeline.keys())
        .collect();
    order.sort();
    let order: Vec<_> = order.into_iter().map(|(_, name)| name.as_str()).collect();
    let own = ["bus-starts", "sensors-start", "walkers-arrive"];
    assert_eq!(order, ["b", own[0], "c", own[1], own[2], "z", "a"]);

    // A phone cannot open a session before it registers, so the order matters here as well.
    let early = &[
        "a: {at: 1s, who: bus, do: ping}",
        "b: {at: 1s, who: bus, do: open_session, session: 2}",
    ];
    let problems = Scenario::parse(&written(early)).expect_err("too early");
    assert_eq!(problems.len(), 1, "{problems:?}");
    parse(&["b: {with: bus-starts, who: bus, do: open_session, session: 2}"]);
}

#[test]
fn a_range_can_leave_the_order_open() {
    // Whether the phone is registered by then depends on the seed, or on the run.
    for start in ["at: {from: 0s, to: 2s}", "when: {kind: sent}"] {
        parse(&[&format!("b: {{{start}, who: bus, do: deregister}}")]);
    }
    let never = "b: {at: {from: 0s, to: 1s}, who: bus, do: deregister}";
    rejects(
        &[never],
        "deregister",
        "bus has no registration left that this step could end",
    );
}

#[test]
fn a_drawn_time_depends_only_on_the_seed_and_the_step() {
    let span = seconds(2, 9);
    let drawn = |seed, step: &str| span.draw("at", seed, step);
    assert_eq!(drawn(1, "a"), drawn(1, "a"));
    assert_ne!(drawn(1, "a"), drawn(2, "a"));
    assert_ne!(drawn(1, "a"), drawn(1, "b"));
    assert_ne!(drawn(1, "a"), span.draw("wait", 1, "a"));
    let all: Vec<_> = (0..200).map(|seed| drawn(seed, "a")).collect();
    assert!(all.iter().all(|time| (span.from..span.to).contains(time)));
    let early = all
        .iter()
        .filter(|time| **time < Duration::from_millis(5500))
        .count();
    assert!(
        (70..130).contains(&early),
        "{early} of 200 are in the first half"
    );
    assert_eq!(seconds(3, 3).draw("at", 1, "a"), Duration::from_secs(3));
}
