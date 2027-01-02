//! Messages for associations, sessions and reports.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, pfcp_oracle, rows, user_traffic};
use proptest::{collection::vec, prelude::*, sample::Index};
use rusty_core_codec::pfcp::*;
use rusty_core_types::collections::{BTreeMap, BTreeSet};

/// A list of numbers, sorted, with the groups around them.
fn ignored(received: &Received) -> String {
    let ignored = received.ignored.iter().map(|ignored| match ignored.within {
        Some(within) => format!("{within}/{}", ignored.element),
        None => ignored.element.to_string(),
    });
    ignored.collect::<Vec<_>>().join(" ")
}

#[test]
fn what_we_write_is_right() {
    for message in user_traffic::pfcp() {
        let octets = message.encode().unwrap();
        let received = pfcp_oracle::check(&octets).unwrap();
        assert_eq!(received.message, message);
        assert_eq!(ignored(&received), "");
        assert_eq!(pfcp_oracle::deviations(&octets), [""; 0], "{message:?}");
    }
}

/// Puts an element of one octet at the end of a group, which `path` leads to from the
/// start of the message or from the group that is being read. Only the first group of
/// a kind counts.
fn insert(octets: &[u8], path: &[u16], element: u16) -> Vec<u8> {
    let Some((next, path)) = path.split_first() else {
        return [octets, &element.to_be_bytes(), &[0, 1, 0xFF]].concat();
    };
    let mut start = 0;
    loop {
        let [a, b, c, d] = octets[start..start + 4].try_into().unwrap();
        let end = start + 4 + usize::from(u16::from_be_bytes([c, d]));
        if u16::from_be_bytes([a, b]) == *next {
            let group = insert(&octets[start + 4..end], path, element);
            let length = u16::try_from(group.len()).unwrap().to_be_bytes();
            return [&octets[..start], &[a, b], &length, &group, &octets[end..]].concat();
        }
        start = end;
    }
}

/// A message with these elements after its header.
fn with_elements(message: &[u8], elements: &[u8]) -> Vec<u8> {
    let header = if message[0] & 1 == 1 { 16 } else { 8 };
    let mut message = [&message[..header], elements].concat();
    let length = u16::try_from(message.len() - 4).unwrap();
    message[2..4].copy_from_slice(&length.to_be_bytes());
    message
}

/// So that the tests that use the samples miss no row of a table: any element that is
/// not in a sample is one that the decoder does not know there.
#[test]
fn samples_have_every_element() {
    let mut samples = BTreeMap::<u8, Vec<Vec<u8>>>::new();
    for message in user_traffic::pfcp() {
        let octets = message.encode().unwrap();
        samples.entry(octets[1]).or_default().push(octets);
    }
    for (message_type, samples) in samples {
        let paths = samples
            .iter()
            .flat_map(|sample| pfcp_oracle::elements(sample));
        let there: BTreeSet<_> = paths.map(|(path, _)| path).collect();
        for sample in &samples {
            let elements = pfcp_oracle::elements(sample).into_iter();
            let mut groups: BTreeSet<_> = elements.map(|(path, _)| path).collect();
            groups.retain(|path| {
                there
                    .iter()
                    .any(|other| other.len() > path.len() && other.starts_with(path))
            });
            groups.insert(Vec::new());
            let header = if sample[0] & 1 == 1 { 16 } else { 8 };
            for group in groups {
                for element in 1..=300 {
                    let place = [&group[..], &[element]].concat();
                    if there.contains(&place) {
                        continue;
                    }
                    let more = insert(&sample[header..], &group, element);
                    let received = Message::decode(&with_elements(sample, &more)).unwrap();
                    let within = group.last().copied();
                    let expected = [Ignored { element, within }];
                    assert_eq!(received.ignored, expected, "{message_type}: {place:?}");
                }
            }
        }
    }
}

#[test]
fn captured() {
    for [sender, message, expected] in rows(include_str!("fixtures/pfcp.tsv")) {
        let received = pfcp_oracle::check(&octets(message)).expect(message);
        assert_eq!(ignored(&received), expected, "{sender}: {received:?}");
    }
}

/// Sets of flags are as long as their figures, because some peers refuse any other
/// length (TS 29.244 §8.2.19, §8.2.25, §8.2.26, §8.2.41 and §8.2.58).
#[test]
fn flags_have_the_length_of_their_figure() {
    let lengths = [
        (37, &[3][..]),
        (43, &[2, 4, 6, 8]),
        (44, &[2]),
        (63, &[3]),
        (89, &[1, 3]),
    ];
    let mut seen = BTreeSet::new();
    for message in user_traffic::pfcp() {
        let message = message.encode().unwrap();
        let header = if message[0] & 1 == 1 { 16 } else { 8 };
        let mut groups = vec![take_apart(&message[header..])];
        while let Some(elements) = groups.pop() {
            for (element, content) in elements {
                match content {
                    Content::Group(elements) => groups.push(elements),
                    Content::Value(value) => {
                        let lengths = lengths.iter().find(|(other, _)| *other == element);
                        if let Some((_, lengths)) = lengths {
                            assert!(lengths.contains(&value.len()), "{element}: {value:02x?}");
                            seen.insert(element);
                        }
                    }
                }
            }
        }
    }
    assert_eq!(seen.len(), lengths.len());
}

/// The message with this content in every element of a type, or `None` if it has none.
fn with_content(message: &[u8], wanted: u16, content: &[u8]) -> Option<Vec<u8>> {
    fn replace(elements: &mut [(u16, Content)], wanted: u16, content: &[u8]) -> bool {
        let mut found = false;
        for (element, old) in elements {
            if let Content::Group(inner) = old {
                found |= replace(inner, wanted, content);
            } else if *element == wanted {
                *old = Content::Value(content.to_vec());
                found = true;
            }
        }
        found
    }
    let header = if message[0] & 1 == 1 { 16 } else { 8 };
    let mut elements = take_apart(&message[header..]);
    replace(&mut elements, wanted, content)
        .then(|| with_elements(message, &put_together(&elements)))
}

/// These need at least one flag (TS 29.244 §8.2.3, §8.2.13, §8.2.19, §8.2.21, §8.2.26,
/// §8.2.37, §8.2.40, §8.2.41, §8.2.44, §8.2.50, §8.2.56, §8.2.62, §8.2.68, §8.2.69 and
/// §8.2.70).
#[test]
fn elements_without_a_flag_are_refused() {
    let elements = [
        21, 31, 37, 39, 44, 57, 62, 63, 66, 73, 84, 93, 100, 101, 103,
    ];
    let mut seen = BTreeSet::new();
    for message in user_traffic::pfcp() {
        let message = message.encode().unwrap();
        for element in elements {
            let Some(changed) = with_content(&message, element, &[0; 32]) else {
                continue;
            };
            seen.insert(element);
            pfcp_oracle::check(&changed);
            match Message::decode(&changed) {
                Err(error) => {
                    let cause = Cause::MandatoryIeIncorrect;
                    assert_eq!(error.fault(), DecodeFault::Element { cause, element });
                }
                // An optional element that is wrong counts as absent.
                Ok(received) => {
                    let mut ignored = received.ignored.iter();
                    assert!(
                        ignored.any(|ignored| ignored.element == element),
                        "{element}"
                    );
                }
            }
        }
    }
    assert_eq!(seen.len(), elements.len());
}

/// Messages that the fuzz target found.
#[test]
fn findings_are_refused() {
    for [issue, message, element] in rows(include_str!("fixtures/pfcp-findings.tsv")) {
        let error = Message::decode(&octets(message)).unwrap_err();
        let (cause, element) = (Cause::MandatoryIeIncorrect, element.parse().unwrap());
        let fault = DecodeFault::Element { cause, element };
        assert_eq!(error.fault(), fault, "#{issue}");
    }
}

/// A flag that we do not have is one too: RADI of Measurement Information and START of
/// Usage Report Trigger (TS 29.244 §8.2.68 and §8.2.41).
#[test]
fn a_flag_that_we_do_not_have_is_enough() {
    for (element, content) in [(100, &[0b100][..]), (63, &[0b1_0000, 0, 0])] {
        let mut count = 0;
        for message in user_traffic::pfcp() {
            let message = message.encode().unwrap();
            let Some(message) = with_content(&message, element, content) else {
                continue;
            };
            let ignored = pfcp_oracle::check(&message).unwrap().ignored;
            assert_ne!(ignored, []);
            assert!(ignored.iter().all(|ignored| ignored.element == element));
            count += 1;
        }
        assert_ne!(count, 0, "{element}");
    }
}

/// A sender cannot hide with other elements that a rule lost its filter.
#[test]
fn every_ignored_element_is_listed() {
    let element = |id: u16, content: &[u8]| {
        let length = u16::try_from(content.len()).unwrap();
        [&id.to_be_bytes(), &length.to_be_bytes(), content].concat()
    };
    let mut elements: Vec<u8> = (1000..1100).flat_map(|id| element(id, &[0])).collect();
    elements.extend(octets(
        "003C0005 00C0000201 0039000D 02 0000000000000001 C0000201",
    ));
    let far = octets("006C0004 00000001 002C0002 0100");
    elements.extend(element(3, &far));
    // The filter for packets has a text that is not UTF-8.
    let detection = element(2, &octets("00140001 00 00170006 01000002FFFE"));
    let rule = octets("00380002 0001 001D0004 00000001");
    let forwarding = octets("006C0004 00000001");
    elements.extend(element(1, &[rule, detection, forwarding].concat()));

    let mut message = octets("2132 0000 0000000000000000 00000100");
    message.extend(elements);
    let length = u16::try_from(message.len() - 4).unwrap();
    message[2..4].copy_from_slice(&length.to_be_bytes());

    let received = pfcp_oracle::check(&message).unwrap();
    assert_eq!(received.ignored.len(), 101);
    let filter = Ignored {
        element: 23,
        within: Some(2),
    };
    assert_eq!(received.ignored.last(), Some(&filter));
}

/// Actions for multicast that we do not have count as actions (TS 29.244 §8.2.26).
#[test]
fn a_rule_has_one_action() {
    let message = |action: &str| {
        let far = format!("0003 000E 006C0004 00000001 002C0002 {action}");
        octets(&format!("2134 001E 0000000000000001 00000100 {far}"))
    };
    let received = pfcp_oracle::check(&message("0100")).unwrap();
    assert_eq!(ignored(&received), "");
    // A flag for redundant transmission is not an action, but we do not have it.
    let received = pfcp_oracle::check(&message("8100")).unwrap();
    assert_eq!(ignored(&received), "3/44");
    let (cause, element) = (Cause::MandatoryIeIncorrect, 44);
    for action in ["2100", "4100", "2000", "0300"] {
        let error = Message::decode(&message(action)).unwrap_err();
        assert_eq!(
            error.fault(),
            DecodeFault::Element { cause, element },
            "{action}"
        );
    }
}

/// The types of rules for future use mean a forwarding action rule (TS 29.244 §8.2.80).
#[test]
fn an_unknown_type_of_failed_rule_is_a_forwarding_rule() {
    let refusal = |kind| {
        let hex = "2135 0020 0000000000000001 00000100 0013 0001 49 0028 0002 006C 0072 0005";
        let mut refusal = octets(hex);
        refusal.extend([kind, 0, 0, 0, 7]);
        refusal
    };
    for kind in [1, 7, 31] {
        let received = pfcp_oracle::check(&refusal(kind)).unwrap();
        let Body::SessionModificationResponse(response) = received.message.body else {
            panic!("{received:?}")
        };
        assert_eq!(response.failed_rule, Some(FailedRuleId::Far(FarId(7))));
    }
    let (cause, element) = (Cause::MandatoryIeIncorrect, 114);
    for kind in [5, 6] {
        let error = Message::decode(&refusal(kind)).unwrap_err();
        assert_eq!(error.fault(), DecodeFault::Element { cause, element });
    }
}

/// A peer that does not say which element is wrong still says why it refuses.
#[test]
fn a_rejection_needs_no_explanation() {
    let rejection = octets("2137 0011 0000000000000001 00000100 0013 0001 42");
    let received = pfcp_oracle::check(&rejection).unwrap();
    let Body::SessionDeletionResponse(response) = &received.message.body else {
        panic!("{received:?}")
    };
    assert_eq!(response.cause, Cause::MandatoryIeMissing);
    let refused = received.message.encode();
    assert_eq!(refused, Err(EncodeError::Missing("offending_element")));
}

/// Faulty messages, the reason to refuse them, and the message that answers them.
#[test]
fn faults() {
    let element = |cause, element| DecodeFault::Element { cause, element };
    let node = NodeId::Ipv4([192, 0, 2, 1].into());
    let table = [
        ("", DecodeFault::TooShort, ""),
        ("20010000 000001", DecodeFault::TooShort, ""),
        // Version 2. The answer says that only version 1 is known, and has no answer.
        (
            "40010000 00000100",
            DecodeFault::Version(2),
            "200B0004 00000100",
        ),
        ("400B0004 00000100", DecodeFault::Version(2), ""),
        // Another message follows in the datagram.
        ("24010004 00000100", DecodeFault::Bundled, ""),
        // One octet more and one less than there are. Then an element that is cut off.
        ("20010005 00000100", DecodeFault::Length, ""),
        ("20010004 00000100 00", DecodeFault::Length, ""),
        (
            "20050008 00000100 003C0005",
            element(Cause::InvalidLength, 60),
            "2006 0012 00000100 003C0005 00C0000201 00130001 44",
        ),
        // A session has no name, and a heartbeat has that of one.
        ("20340004 00000100", DecodeFault::Session, ""),
        (
            "2101000C 0000000000000001 00000100",
            DecodeFault::Session,
            "",
        ),
        ("20630004 00000100", DecodeFault::Session, ""),
        (
            "2163000C 0000000000000001 00000100",
            DecodeFault::MessageType(99),
            "",
        ),
        ("20280004 00000100", DecodeFault::MessageType(40), ""),
        // A request to set up an association without the time that the sender started.
        (
            "2005000D 00000100 003C0005 00C0000202",
            element(Cause::MandatoryIeMissing, 96),
            "2006 0012 00000100 003C0005 00C0000201 00130001 42",
        ),
        // A peer in the local network of the operator, which the standard allows, but this
        // crate does not support (TS 29.244 §8.2.24 and §8.2.70).
        (
            "200C0022 00000100 003C0005 00C0000201 00650001 01 \
             0066000C 00670008 06 C0000202 0001 02",
            element(Cause::MandatoryIeIncorrect, 103),
            "200D 0018 00000100 003C0005 00C0000201 00130001 45 00280002 0067",
        ),
    ];
    for (hex, fault, answer) in table {
        let error = Message::decode(&octets(hex)).unwrap_err();
        assert_eq!(error.fault(), fault, "{hex}");
        let answered = error.answer(&node).map(|answer| answer.encode().unwrap());
        assert_eq!(answered.unwrap_or_default(), octets(answer), "{hex}");
        pfcp_oracle::check(&octets(hex));
    }
}

/// An empty group would ask to remove what is there, so it is neither read nor written.
/// Found by fuzzing.
#[test]
fn groups_without_content_are_left_out() {
    // New forwarding parameters with nothing but element 32,000 in them.
    let message = octets(
        "2134 0021 0000000000000001 00000100
         000A 0011 006C0004 00000001 000B0005 7D000001 00",
    );
    let received = pfcp_oracle::check(&message).unwrap();
    assert_eq!(ignored(&received), "11/32000");
    let Body::SessionModificationRequest(mut request) = received.message.body else {
        panic!("{received:?}")
    };
    assert_eq!(request.update_fars[0].forwarding, None);

    request.update_fars[0].forwarding = Some(UpdateForwardingParameters {
        destination: None,
        network: None,
        outer_header: None,
        transport_level_marking: None,
        flags: ModificationFlags::default(),
    });
    let octets = Message::session(Seid(1), 1, *request).encode().unwrap();
    let elements = pfcp_oracle::elements(&octets).into_iter();
    let paths: Vec<_> = elements.map(|(path, _)| path).collect();
    assert_eq!(paths, [vec![10], vec![10, 108]]);
}

#[test]
fn wrong_messages_are_not_written() {
    let samples = user_traffic::pfcp();
    let establishment = || {
        let mut samples = samples.iter().cloned();
        let request = samples.find_map(|message| match message.body {
            Body::SessionEstablishmentRequest(request) => Some(*request),
            _ => None,
        });
        request.unwrap()
    };
    let request = |change: fn(&mut SessionEstablishmentRequest)| {
        let mut request = establishment();
        change(&mut request);
        Message::session(Seid(0), 1, request)
    };
    let heartbeat = |change: fn(&mut Header)| {
        let mut samples = samples.iter().cloned();
        let heartbeat = samples.find(|message| matches!(message.body, Body::HeartbeatRequest(_)));
        let mut heartbeat = heartbeat.unwrap();
        change(&mut heartbeat.header);
        heartbeat
    };
    let table = [
        (
            heartbeat(|header| header.sequence = 1 << 24),
            EncodeError::Invalid("sequence"),
        ),
        (
            heartbeat(|header| header.session = Some(Seid(1))),
            EncodeError::Invalid("session"),
        ),
        (
            heartbeat(|header| header.priority = Some(1)),
            EncodeError::Invalid("priority"),
        ),
        (
            Message::node(1, establishment()),
            EncodeError::Missing("session"),
        ),
        // The receiver has not chosen a name yet.
        (
            Message::session(Seid(1), 1, establishment()),
            EncodeError::Invalid("session"),
        ),
        (
            request(|request| request.pdrs.clear()),
            EncodeError::Missing("pdrs"),
        ),
        (
            request(|request| {
                let rule = request.fars.iter_mut();
                for forwarding in rule.filter_map(|rule| rule.forwarding.as_mut()) {
                    forwarding.transport_level_marking = Some(Dscp(64));
                }
            }),
            EncodeError::Invalid("transport_level_marking"),
        ),
        (
            request(|request| {
                let rule = request.pdrs[0].clone();
                request.pdrs = vec![rule; 1000];
            }),
            EncodeError::TooLong,
        ),
    ];
    for (message, error) in table {
        assert_eq!(message.encode(), Err(error), "{:?}", message.header);
    }
}

/// A group that needs a list is not left out when the list is empty.
#[test]
fn reports_about_nothing_are_not_written() {
    let report = |kind, report: SessionReportRequest| {
        let request = SessionReportRequest { kind, ..report };
        Message::session(Seid(1), 1, request)
    };
    let nothing = || SessionReportRequest {
        kind: ReportType::default(),
        downlink_data: None,
        usage: Vec::new(),
        error_indication: None,
        more_reports: None,
        overload: None,
    };
    let table = [
        (
            report(
                ReportType::ERIR,
                SessionReportRequest {
                    error_indication: Some(ErrorIndicationReport {
                        tunnels: Vec::new(),
                    }),
                    ..nothing()
                },
            ),
            EncodeError::Missing("tunnels"),
        ),
        (
            report(
                ReportType::DLDR,
                SessionReportRequest {
                    downlink_data: Some(DownlinkDataReport {
                        pdrs: Vec::new(),
                        information: Vec::new(),
                    }),
                    ..nothing()
                },
            ),
            EncodeError::Missing("pdrs"),
        ),
    ];
    for (message, error) in table {
        assert_eq!(message.encode(), Err(error), "{message:?}");
    }
}

/// An element that is taken apart, so that the lengths stay right when it changes.
#[derive(Clone, Debug)]
enum Content {
    Value(Vec<u8>),
    Group(Vec<(u16, Content)>),
}

fn take_apart(octets: &[u8]) -> Vec<(u16, Content)> {
    let elements = oxirush_pfcp::framing::ies(octets).map(|element| {
        let element = element.unwrap();
        let content = if pfcp_oracle::GROUPS.contains(&element.ie_type) {
            Content::Group(take_apart(element.content()))
        } else {
            Content::Value(element.content().to_vec())
        };
        (element.ie_type, content)
    });
    elements.collect()
}

fn put_together(elements: &[(u16, Content)]) -> Vec<u8> {
    let octets = elements.iter().flat_map(|(element, content)| {
        let content = match content {
            Content::Value(octets) => octets.clone(),
            Content::Group(elements) => put_together(elements),
        };
        let length = u16::try_from(content.len()).unwrap();
        [&element.to_be_bytes()[..], &length.to_be_bytes(), &content].concat()
    });
    octets.collect()
}

/// A change of one element.
#[derive(Clone, Debug)]
enum Change {
    Remove,
    Repeat,
    MoveToEnd,
    Empty,
    Renumber(u16),
    Octet(Index, u8),
    Longer(u8),
    Shorter,
}

fn change() -> impl Strategy<Value = Change> {
    prop_oneof![
        3 => Just(Change::Remove),
        1 => Just(Change::Repeat),
        1 => Just(Change::MoveToEnd),
        1 => Just(Change::Empty),
        1 => (1..300_u16).prop_map(Change::Renumber),
        4 => (any::<Index>(), any::<u8>()).prop_map(|(place, octet)| Change::Octet(place, octet)),
        1 => any::<u8>().prop_map(Change::Longer),
        1 => Just(Change::Shorter),
    ]
}

/// Changes the element that the path leads to, or the last one on the path that is
/// there.
fn apply(elements: &mut Vec<(u16, Content)>, path: &[Index], change: &Change) {
    if elements.is_empty() {
        return;
    }
    let place = path[0].index(elements.len());
    if path.len() > 1
        && let Content::Group(inner) = &mut elements[place].1
    {
        return apply(inner, &path[1..], change);
    }
    let (element, content) = &mut elements[place];
    match (change, content) {
        (Change::Remove, _) => {
            elements.remove(place);
        }
        (Change::Repeat, _) => {
            let again = elements[place].clone();
            elements.push(again);
        }
        (Change::MoveToEnd, _) => {
            let element = elements.remove(place);
            elements.push(element);
        }
        (Change::Empty, content) => *content = Content::Value(Vec::new()),
        (Change::Renumber(number), _) => *element = *number,
        (Change::Octet(place, octet), Content::Value(value)) if !value.is_empty() => {
            let place = place.index(value.len());
            value[place] = *octet;
        }
        (Change::Longer(octet), Content::Value(value)) => value.push(*octet),
        (Change::Shorter, Content::Value(value)) => {
            value.pop();
        }
        (Change::Octet(..) | Change::Longer(_) | Change::Shorter, _) => {}
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// Changed messages are read as the other implementation reads them, or refused if
    /// it finds something wrong too. See `pfcp_oracle` for all that is checked.
    #[test]
    fn changed_messages(
        sample in any::<Index>(),
        changes in vec((vec(any::<Index>(), 1..=4), change()), 0..=3),
    ) {
        let samples = user_traffic::pfcp();
        let message = sample.get(&samples).encode().unwrap();
        let header = if message[0] & 1 == 1 { 16 } else { 8 };
        let mut elements = take_apart(&message[header..]);
        for (path, change) in &changes {
            apply(&mut elements, path, change);
        }
        pfcp_oracle::check(&with_elements(&message, &put_together(&elements)));
    }

    #[test]
    fn any_octets(octets in vec(any::<u8>(), 0..64)) {
        pfcp_oracle::check(&octets);
    }
}
