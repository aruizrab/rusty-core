//! From a scenario file to the subscribers of the core.

use std::collections::BTreeMap;

use rusty_core_scenario::Scenario;
use rusty_core_setup::{SimKeys, subscribers};
use rusty_core_types::Supi;
use rusty_core_udm::{InvalidSlices, SequenceNumber, SubscribedSlices, Subscriber};

const EXAMPLE: &str = include_str!("../../../../scenarios/one-phone.yaml");
const SLICES: &str = r#"["1"]"#;
const VALID: &str = "imsi-999700000000001";
const WRONG: &str = "imsi-999700000000002";
const UNKNOWN: &str = "imsi-999700000000003";

/// The example with these slices and one phone for each kind of subscription.
fn scenario(slices: &str) -> Scenario {
    let phones = format!(
        "phones:
  wrong: {{supi: {WRONG}, gnb: gnb-1, subscription: wrong_key}}
  unknown: {{supi: {UNKNOWN}, gnb: gnb-1, subscription: unknown}}"
    );
    assert!(EXAMPLE.contains(SLICES) && EXAMPLE.contains("phones:"));
    let yaml = EXAMPLE
        .replacen(SLICES, slices, 1)
        .replacen("phones:", &phones, 1);
    Scenario::parse(&yaml).expect("a valid scenario")
}

fn supi(text: &str) -> Supi {
    text.parse().expect("a valid SUPI")
}

#[test]
fn the_core_knows_what_the_scenario_says() {
    let scenario = scenario(SLICES);
    let known = subscribers(&scenario).unwrap();

    let found: Vec<_> = known.keys().copied().collect();
    assert_eq!(found, [supi(VALID), supi(WRONG)]);

    let valid = &known[&supi(VALID)].authentication;
    let sim = SimKeys::derive(scenario.seed, supi(VALID));
    assert_eq!((&valid.k, &valid.opc), (&sim.k, &sim.opc));
    assert_eq!(valid.sqn, SequenceNumber::default());

    let wrong = &known[&supi(WRONG)].authentication;
    let sim = SimKeys::derive(scenario.seed, supi(WRONG));
    assert_ne!(wrong.k, sim.k);
    assert_eq!(wrong.opc, sim.opc);
}

#[test]
fn a_phone_may_use_every_slice_of_the_network() {
    let known = subscribers(&scenario("[3, 1, 2-0000AB]")).unwrap();
    let expected = SubscribedSlices::new(
        ["1".parse().unwrap()],
        ["2-0000AB".parse().unwrap(), "3".parse().unwrap()],
    );
    assert_eq!(known[&supi(VALID)].slices, expected.unwrap());
}

#[test]
fn a_group_can_be_limited_to_one_slice() {
    let yaml = include_str!("../../../../scenarios/two-groups.yaml");
    let known = subscribers(&Scenario::parse(yaml).unwrap()).unwrap();
    assert_eq!(known.len(), 50);
    for (phone, slice) in [("imsi-999700000000020", "1"), ("imsi-999700000001030", "3")] {
        let subscriber = &known[&supi(phone)];
        let slice = slice.parse().unwrap();
        let expected = SubscribedSlices::new([slice], []).unwrap();
        assert_eq!(subscriber.slices, expected);
        assert!(subscriber.data_networks.keys().eq([&slice]));
    }
}

#[test]
fn every_valid_scenario_has_slices_that_fit() {
    let slices = |count: usize| format!("{:?}", (1..=count).collect::<Vec<_>>());
    let largest = scenario(&slices(SubscribedSlices::MAX));
    assert!(subscribers(&largest).is_ok());

    let too_many = EXAMPLE.replacen(SLICES, &slices(SubscribedSlices::MAX + 1), 1);
    assert!(Scenario::parse(&too_many).is_err());

    // Only code can produce this.
    let mut edited = largest;
    edited.network.slices.clear();
    assert_eq!(subscribers(&edited), Err(InvalidSlices::NoDefault));
}

#[test]
fn a_snapshot_contains_the_subscribers() {
    let mut known = subscribers(&scenario(SLICES)).unwrap();
    let sqn = &mut known.get_mut(&supi(VALID)).unwrap().authentication.sqn;
    *sqn = sqn.next().unwrap();

    let saved = serde_json::to_string(&known).unwrap();
    let restored: BTreeMap<Supi, Subscriber> = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored, known);
}
