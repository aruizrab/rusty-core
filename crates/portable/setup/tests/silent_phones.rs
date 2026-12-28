//! Phones without a connection say from time to time that they are still there, through the whole
//! core (TS 24.501 §5.3.7).

use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_ue as ue;

/// A phone that sleeps nearly all the time. The core waits for it for five minutes, and gives it
/// up after five more.
const SLEEPY: &str = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
  periodic_update: 1min
gnbs:
  gnb-1:
    id: 000001/24
    tracking_area: "000001"
    inactivity_timer: 1s
phones:
  phone-1:
    supi: imsi-999700000000001
    gnb: gnb-1
timeline:
  joins: {at: 1s, who: phone-1, do: register}
capture: {interfaces: []}
stop: {at: 20min}
"#;

/// When the phone updated its registration, and when it was given up.
#[derive(Default)]
struct Log {
    updated: Vec<Duration>,
    given_up: Vec<Duration>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let at = event.time.since(Time::ZERO);
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::RegistrationUpdated)) => {
                self.updated.push(at);
            }
            EventKind::Reported(Event::Amf(amf::Event::Deregistered { departure, .. })) => {
                assert_eq!(*departure, amf::Departure::Silent);
                self.given_up.push(at);
            }
            _ => {}
        }
    }
}

fn run(yaml: &str) -> Log {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    log
}

#[test]
fn a_sleeping_phone_stays_registered() {
    let log = run(SLEEPY);
    // Each time it is let go after a second.
    assert_eq!(log.updated.len(), 19);
    assert_eq!(log.given_up, []);
}

#[test]
fn a_phone_that_is_out_of_reach_is_given_up() {
    let fault = "timeline:\n  tunnel: {at: 3min, who: {interface: radio}, do: drop}\n";
    let log = run(&SLEEPY.replace("timeline:\n", fault));
    assert_eq!(log.updated.len(), 2);
    let [at] = log.given_up[..] else {
        panic!("not given up once: {:?}", log.given_up);
    };
    let last = log.updated[1];
    let expected = last + Duration::from_mins(10)..last + Duration::from_secs(605);
    assert!(expected.contains(&at), "{at:?}");
}
