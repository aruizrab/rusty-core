//! A scripted gNB sets up its connection with the AMF.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_amf::{Amf, Config, Event, Gnb, Message as Sent, PERIODIC_UPDATE, Rest};
use rusty_core_codec::ngap::{
    Cause, CauseMisc, CauseProtocol, Criticality, EncodeError, ErrorIndication, Fault, GlobalGnbId,
    IeDiagnostics, IeError, Message, NgSetupFailure, NgSetupRequest, NgSetupResponse, PagingDrx,
    PlmnSupport, SupportedTa, TimeToWait,
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{GnbId, Snssai, Tac};

const AMF: NodeId = NodeId::new(1, 0);
const GNB: NodeId = NodeId::new(2, 0);

fn slices() -> Vec<Snssai> {
    vec!["1".parse().unwrap(), "2-00ABCD".parse().unwrap()]
}

fn config() -> Config {
    Config {
        rest: Rest::No,
        name: "amf-1".try_into().unwrap(),
        guami: "999-70-010041".parse().unwrap(),
        slices: slices(),
        gnbs: None,
        limits: None,
        back_off: None,
        ask_gnbs: None,
        ciphering: NasAlgorithm::Aes,
        periodic_update: PERIODIC_UPDATE,
        ausf: NodeId::new(3, 0),
        udm: NodeId::new(4, 0),
        nssf: None,
        eir: None,
        nsacf: None,
        pcf: None,
        smfs: [].into(),
    }
}

fn gnb() -> GlobalGnbId {
    GlobalGnbId {
        plmn: "999-70".parse().unwrap(),
        gnb: GnbId::new(1, 24).unwrap(),
    }
}

/// A setup request of a gNB that broadcasts one network in each area.
fn request(plmns: &[&str]) -> NgSetupRequest {
    let areas = plmns.iter().zip(1..).map(|(plmn, tac)| SupportedTa {
        tac: Tac::new(tac).unwrap(),
        plmns: vec![PlmnSupport {
            plmn: plmn.parse().unwrap(),
            slices: slices(),
        }],
    });
    NgSetupRequest {
        gnb: gnb(),
        name: Some("gnb-1".try_into().unwrap()),
        tracking_areas: areas.collect(),
        default_paging_drx: Some(PagingDrx::V128),
    }
}

fn encoded(message: impl Into<Message>) -> Vec<u8> {
    message.into().encode().unwrap()
}

/// What the AMF sent to the gNB, and what it reported.
#[derive(Default)]
struct Log {
    sent: Vec<Message>,
    reported: Vec<Event>,
}

impl Observer<Amf> for Log {
    fn event(&mut self, event: &RunEvent<'_, Sent, rusty_core_amf::Timer, Event>) {
        match event.kind {
            EventKind::Sent { to: GNB, message } if event.node == AMF => {
                let Sent::N2(octets) = message.with_keys() else {
                    panic!("not N2 but {message:?}");
                };
                let received = Message::decode(octets).unwrap();
                assert_eq!(received.ignored, None);
                self.sent.push(received.message);
            }
            EventKind::Reported(report) => self.reported.push(report.clone()),
            _ => {}
        }
    }
}

struct Network(Sim<Amf>);

impl Network {
    fn new() -> Self {
        Self::with(config())
    }

    fn with(config: Config) -> Self {
        let mut sim = Sim::new(1);
        sim.insert(AMF, Amf::new(config).unwrap(), Time::ZERO)
            .unwrap();
        Self(sim)
    }

    /// The gNB sends these octets.
    fn send(&mut self, octets: Vec<u8>) -> Log {
        let mut log = Log::default();
        self.0.send(GNB, AMF, Sent::N2(octets), &mut log);
        self.0.run_until(Time::ZERO, &mut log);
        log
    }

    fn gnb(&self) -> Option<&Gnb> {
        self.0.node(AMF).unwrap().gnb(GNB)
    }
}

fn accepted() -> NgSetupResponse {
    NgSetupResponse {
        name: "amf-1".try_into().unwrap(),
        served_guamis: vec![rusty_core_codec::ngap::ServedGuami {
            guami: "999-70-010041".parse().unwrap(),
            backup_amf: None,
        }],
        relative_capacity: Some(255),
        plmns: vec![PlmnSupport {
            plmn: "999-70".parse().unwrap(),
            slices: slices(),
        }],
        diagnostics: None,
    }
}

fn unknown_plmn() -> Cause {
    Cause::Misc(CauseMisc::UnknownPlmnOrSnpn)
}

#[test]
fn accepts_a_gnb_that_broadcasts_its_network() {
    let mut network = Network::new();
    let log = network.send(encoded(request(&["001-01", "999-70"])));

    assert_eq!(log.sent, [accepted().into()]);
    assert_eq!(log.reported, [Event::GnbAccepted(gnb())]);
    let known = Gnb {
        plmn: gnb().plmn,
        id: gnb().gnb,
        // The first area is only in another network.
        tracking_areas: [(Tac::new(2).unwrap(), slices().into_iter().collect())].into(),
    };
    assert_eq!(network.gnb(), Some(&known));
}

#[test]
fn refuses_a_gnb_that_broadcasts_other_networks() {
    let mut network = Network::new();
    // 999-070 differs from 999-70. The identity of the gNB itself does match,
    // but no phone could use that network there.
    let log = network.send(encoded(request(&["001-01", "999-070"])));

    let failure = NgSetupFailure {
        cause: Some(unknown_plmn()),
        time_to_wait: None,
        diagnostics: None,
    };
    assert_eq!(log.sent, [failure.into()]);
    let cause = unknown_plmn();
    assert_eq!(log.reported, [Event::GnbRefused { gnb: gnb(), cause }]);
    assert_eq!(network.gnb(), None);
}

fn refusal(cause: Cause, time_to_wait: Option<TimeToWait>) -> Message {
    let failure = NgSetupFailure {
        cause: Some(cause),
        time_to_wait,
        diagnostics: None,
    };
    failure.into()
}

#[test]
fn accepts_only_gnbs_on_its_list() {
    let mut config = config();
    config.gnbs = Some([gnb().gnb].into());
    let log = Network::with(config.clone()).send(encoded(request(&["999-70"])));
    assert_eq!(log.sent, [accepted().into()]);

    // Another number, another size of the same number, and the same gNB of another network.
    for (plmn, id) in [
        ("999-70", "000002/24"),
        ("999-70", "0000001/28"),
        ("001-01", "000001/24"),
    ] {
        let mut request = request(&["999-70"]);
        request.gnb.plmn = plmn.parse().unwrap();
        request.gnb.gnb = id.parse().unwrap();
        let mut network = Network::with(config.clone());
        let log = network.send(encoded(request.clone()));
        let cause = Cause::Misc(CauseMisc::OmIntervention);
        assert_eq!(log.sent, [refusal(cause, None)]);
        let gnb = request.gnb;
        assert_eq!(log.reported, [Event::GnbRefused { gnb, cause }]);
        assert_eq!(network.gnb(), None);
    }
}

#[test]
fn an_identity_belongs_to_the_first_connection_until_it_is_lost() {
    let mut network = Network::new();
    let other = NodeId::new(2, 1);
    let mut lost = Log::default();
    let setup = Sent::N2(encoded(request(&["999-70"])));
    network.0.send(other, AMF, setup, &mut lost);

    let log = network.send(encoded(request(&["999-70"])));
    let cause = Cause::Protocol(CauseProtocol::MessageNotCompatibleWithReceiverState);
    let wait = Some(TimeToWait::Seconds10);
    assert_eq!(log.sent, [refusal(cause, wait)]);
    assert_eq!(network.gnb(), None);
    assert!(network.0.node(AMF).unwrap().gnb(other).is_some());

    network.0.send(other, AMF, Sent::N2Lost, &mut lost);
    let log = network.send(encoded(request(&["999-70"])));
    assert_eq!(log.sent, [accepted().into()]);
}

#[test]
fn a_new_setup_replaces_the_last_one() {
    let mut network = Network::new();
    network.send(encoded(request(&["999-70"])));

    let mut renumbered = request(&["999-70"]);
    renumbered.gnb.gnb = GnbId::new(2, 24).unwrap();
    network.send(encoded(renumbered.clone()));
    assert_eq!(network.gnb().unwrap().id, renumbered.gnb.gnb);

    network.send(encoded(request(&["001-01"])));
    assert_eq!(network.gnb(), None);
}

/// A setup request in which the name of the gNB became an unknown element 999.
/// The two highest bits of `criticality` are 00 for "reject" and 10 for "notify".
fn with_unknown_element(plmn: &str, criticality: u8) -> Vec<u8> {
    let mut octets = encoded(request(&[plmn]));
    let name = [0x00, 82, 0x40];
    let at = octets.windows(3).position(|part| part == name).unwrap();
    octets[at..at + 3].copy_from_slice(&[0x03, 0xE7, criticality]);
    octets
}

#[test]
fn a_setup_that_does_not_decode_also_erases_the_last_one() {
    let mut network = Network::new();
    network.send(encoded(request(&["999-70"])));
    // Octets that are no setup request at all change nothing.
    network.send(vec![0xFF; 8]);
    assert!(network.gnb().is_some());

    let log = network.send(with_unknown_element("999-70", 0x00));
    let [Message::NgSetupFailure(failure)] = &log.sent[..] else {
        panic!("unexpected answer {:?}", log.sent);
    };
    let expected = Cause::Protocol(CauseProtocol::AbstractSyntaxErrorReject);
    assert_eq!(failure.cause, Some(expected));
    assert_eq!(network.gnb(), None);
}

#[test]
fn does_not_accept_a_gnb_that_it_cannot_answer() {
    // Only a saved state that was changed can hold such a configuration.
    let mut saved = serde_json::to_value(Amf::new(config()).unwrap()).unwrap();
    saved["config"]["slices"] = serde_json::json!([]);
    let mut network = Network(Sim::new(1));
    let amf = serde_json::from_value(saved).unwrap();
    network.0.insert(AMF, amf, Time::ZERO).unwrap();

    let log = network.send(encoded(request(&["999-70"])));
    assert_eq!(log.sent, []);
    assert!(matches!(log.reported[..], [Event::NotSent(_)]));
    assert_eq!(network.gnb(), None);
}

#[test]
fn answers_tell_what_was_not_understood() {
    let expected = [IeDiagnostics {
        criticality: Criticality::Notify,
        id: 999,
        error: IeError::NotUnderstood,
    }];
    for plmn in ["999-70", "001-01"] {
        let log = Network::new().send(with_unknown_element(plmn, 0x80));
        let diagnostics = match &log.sent[..] {
            [Message::NgSetupResponse(message)] => &message.diagnostics,
            [Message::NgSetupFailure(message)] => &message.diagnostics,
            other => panic!("unexpected answer {other:?}"),
        };
        let diagnostics = diagnostics.as_ref().unwrap();
        assert_eq!(diagnostics.elements, expected);
        assert_eq!(diagnostics.procedure_code, None);
        assert_eq!(diagnostics.triggering_message, None);
    }
}

#[test]
fn answers_octets_that_are_no_message() {
    let mut network = Network::new();
    let log = network.send(vec![0xFF; 8]);

    let [Message::ErrorIndication(ErrorIndication { cause, .. })] = &log.sent[..] else {
        panic!("unexpected answer {:?}", log.sent);
    };
    let expected = Cause::Protocol(CauseProtocol::TransferSyntaxError);
    assert_eq!(*cause, Some(expected));
    assert!(
        matches!(&log.reported[..], [Event::Unreadable(error)] if error.fault() == Fault::Malformed)
    );
    assert_eq!(network.gnb(), None);
}

#[test]
fn drops_messages_that_it_does_not_handle() {
    let mut network = Network::new();
    network.send(encoded(request(&["999-70"])));
    let indication = ErrorIndication {
        amf_ue_id: None,
        ran_ue_id: None,
        cause: Some(unknown_plmn()),
        diagnostics: None,
        s_tmsi: None,
    };
    let reported = Event::ReportedByGnb {
        gnb: GNB,
        cause: indication.cause,
    };
    // Answering an Error Indication could go on forever. A wrong answer gets no answer
    // (TS 38.413 §10.4).
    for (octets, expected) in [
        (encoded(indication), reported),
        (encoded(accepted()), Event::Ignored),
    ] {
        let log = network.send(octets);
        assert_eq!(log.sent, []);
        assert_eq!(log.reported, [expected]);
    }
    assert!(network.gnb().is_some());
}

#[test]
fn state_survives_saving() {
    let mut network = Network::new();
    network.send(encoded(request(&["999-70"])));
    let amf = network.0.node(AMF).unwrap();

    let saved = serde_json::to_string(amf).unwrap();
    assert_eq!(serde_json::from_str::<Amf>(&saved).unwrap(), *amf);
}

#[test]
fn needs_a_slice_to_serve() {
    let config = Config {
        slices: Vec::new(),
        ..config()
    };
    assert!(matches!(Amf::new(config), Err(EncodeError::Invalid(_))));
}

/// TS 24.008 §10.5.7.4a.
#[test]
fn phones_can_be_told_only_some_times() {
    let with = |periodic_update| {
        Amf::new(Config {
            periodic_update,
            ..config()
        })
    };
    let seconds = Duration::from_secs;
    for time in [seconds(2), seconds(30), PERIODIC_UPDATE] {
        assert!(with(time).is_ok(), "{time:?}");
    }
    for time in [seconds(0), seconds(3), Duration::from_millis(2500)] {
        assert!(
            matches!(with(time), Err(EncodeError::Invalid(_))),
            "{time:?}"
        );
    }
}

#[test]
fn debug_shows_no_octets() {
    assert_eq!(format!("{:?}", Sent::N2(vec![0xAB; 3])), "N2(3 octets)");
}
