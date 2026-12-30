//! Examples from the specifications, rejected input and round trips.

use std::{
    collections::BTreeSet,
    fmt::{Debug, Display},
    format,
    hash::{BuildHasher, BuildHasherDefault, DefaultHasher},
    num::NonZeroU8,
    str::FromStr,
    string::{String, ToString},
    vec,
    vec::Vec,
};

use crate::{
    AmfId, AmfSet, ConcealedMsin, Dnn, GnbId, Guami, Guti, Imei, Imeisv, Imsi, InvalidIdentifier,
    Mcc, Mnc, Msin, PduSessionId, Plmn, ProtectionScheme, Qfi, RoutingIndicator, STmsi,
    SchemeOutput, Sd, ServiceArea, ServingNetworkName, Snssai, Suci, Supi, Tac, Tai, Teid, Tmsi,
};
use proptest::{collection::vec, option, prelude::*};
use serde::{Serialize, de::DeserializeOwned};

fn parse<T: FromStr<Err = InvalidIdentifier>>(text: &str) -> T {
    text.parse()
        .unwrap_or_else(|error| panic!("{text}: {error}"))
}

fn rejects<T: FromStr>(texts: &[&str]) {
    for text in texts {
        assert!(text.parse::<T>().is_err(), "accepted {text:?}");
    }
}

/// Checks text and Serde round trips, and that the text is the expected one.
fn round_trip<T>(value: &T, text: &str)
where
    T: Display + FromStr<Err = InvalidIdentifier> + PartialEq + Debug,
    T: Serialize + DeserializeOwned,
{
    assert_eq!(value.to_string(), text);
    assert_eq!(&parse::<T>(text), value);
    let json = serde_json::to_string(value).unwrap();
    assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), value);
}

#[test]
fn device_identities() {
    let pei: Imeisv = parse("imeisv-0099970000000105");
    round_trip(&pei, "imeisv-0099970000000105");
    assert_eq!(pei.imei(), parse::<Imei>("00999700000001"));
    assert_eq!(pei.software_version(), 5);
    assert!(Imeisv::new(pei.imei(), 100).is_err());
    rejects::<Imei>(&["0099970000000", "009997000000011", "0099970000000a"]);
    rejects::<Imeisv>(&[
        "0099970000000105",
        "imeisv-009997000000010",
        "imeisv-00999700000001050",
        "imeisv-00999700000001+5",
    ]);
    for shown in [format!("{pei:?}"), format!("{:?}", pei.imei())] {
        assert!(!shown.contains("99970"), "{shown}");
    }
}

#[test]
fn plmn() {
    // Examples of TS 29.571 §5.4.
    let two: Plmn = parse("262-01");
    assert_eq!(two.mcc, parse::<Mcc>("262"));
    assert_eq!(two.mnc, parse::<Mnc>("01"));
    assert!(parse::<Plmn>("302-720").mnc.digits().eq([7, 2, 0]));
    assert_ne!(two, parse("262-001"));
    rejects::<Plmn>(&[
        "",
        "26201",
        "26-01",
        "2620-01",
        "262-1",
        "262-0100",
        "262-01-",
        "-262-01",
        "262-+1",
        "262-0a",
        " 262-01",
        "२६२-०१",
    ]);
}

#[test]
fn serving_network_name() {
    // The example of TS 24.501 §9.12.1.
    let name = ServingNetworkName::from(parse::<Plmn>("234-15"));
    round_trip(&name, "5G:mnc015.mcc234.3gppnetwork.org");
    assert_eq!(name, parse::<Plmn>("234-015").into());
    let name = ServingNetworkName::from(parse::<Plmn>("302-720"));
    round_trip(&name, "5G:mnc720.mcc302.3gppnetwork.org");
    rejects::<ServingNetworkName>(&[
        "",
        "5G",
        "5G:mnc15.mcc234.3gppnetwork.org",
        "5G:mnc0015.mcc234.3gppnetwork.org",
        "5G:mnc015.mcc23.3gppnetwork.org",
        "5G:mcc234.mnc015.3gppnetwork.org",
        "5g:mnc015.mcc234.3gppnetwork.org",
        "5G:mnc015.mcc234.3gppnetwork.org:123456ABCDE",
        "mnc015.mcc234.3gppnetwork.org",
    ]);
}

#[test]
fn supi() {
    let supi: Supi = parse("imsi-001010000000001");
    assert_eq!(supi.without_prefix(), "001010000000001");
    let Supi::Imsi(imsi) = parse("imsi-234150999999999");
    // The example of TS 23.003 §2.2B.
    assert_eq!(imsi.msin(parse("234-15")), Some(parse("0999999999")));
    // The IMSI alone does not tell the length of the network code.
    assert_eq!(imsi.msin(parse("234-150")), Some(parse("999999999")));
    assert_eq!(imsi.msin(parse("234-16")), None);
    assert_eq!(parse::<Imsi>("23415").msin(parse("234-15")), None);
    assert_eq!(parse::<Imsi>("23415").msin(parse("234-150")), None);
    rejects::<Msin>(&["", "12345678901"]);
    rejects::<Supi>(&[
        "",
        "imsi-",
        "imsi-1234",
        "imsi-1234567890123456",
        "234150999999999",
        "imsi-23415099999999a",
        "IMSI-234150999999999",
        "nai-user@example.org",
    ]);
}

#[test]
fn counts_up_from_an_identity() {
    let supi: Supi = parse("imsi-001010000000009");
    assert_eq!(supi.plus(0), Some(supi));
    assert_eq!(supi.plus(1), Some(parse("imsi-001010000000010")));
    assert_eq!(supi.plus(u32::MAX), Some(parse("imsi-001014294967304")));
    let last: Supi = parse("imsi-99998");
    assert_eq!(last.plus(1), Some(parse("imsi-99999")));
    assert_eq!(last.plus(2), None);
}

#[test]
fn packed_msin() {
    // The scheme input of TS 33.501 §C.4.2.1.
    let msin: Msin = parse("001002086");
    assert_eq!(msin.to_packed(), [0x00, 0x01, 0x20, 0x80, 0xF6]);
    for wrong in [
        &[][..],
        &[0xFF],
        &[0x1F],
        &[0xF1, 0x21],
        &[0x21, 0xA3],
        &[0x21; 6],
    ] {
        assert!(Msin::from_packed(wrong).is_err(), "{wrong:X?}");
    }
}

#[test]
fn suci() {
    // The null scheme example of TS 23.003 §2.2B.
    let null: Suci = parse("suci-0-234-15-678-0-0-0999999999");
    assert_eq!(null.home(), parse("234-15"));
    assert_eq!(null.routing_indicator(), parse("678"));
    assert_eq!(null.supi(), Some(parse("imsi-234150999999999")));

    let hidden: Suci = parse("suci-0-234-15-0012-a-255-00ff");
    let SchemeOutput::Concealed(msin) = hidden.output() else {
        panic!("not concealed");
    };
    assert_eq!(msin.scheme().number(), 10);
    assert_eq!(msin.key_id().get(), 255);
    assert_eq!(msin.output(), [0x00, 0xFF]);
    assert_eq!(hidden.supi(), None);
    assert_ne!(parse::<RoutingIndicator>("012"), parse("12"));

    rejects::<Suci>(&[
        "",
        "suci-0-234-15-678-0-0-",
        "suci-0-234-15-678-0-1-0999999999", // The null scheme has no key.
        "suci-0-234-15-678-1-0-00FF",       // The others need one.
        "suci-0-234-15-678-1-0-0999999999", // Also if the output looks like an MSIN.
        "suci-0-234-15-678-1-007-00FF",
        "suci-0-234-15-678-1-256-00FF",
        "suci-0-234-15-678-1-1-",
        "suci-0-234-15-678-1-1-0FF",
        "suci-0-234-15-678-1-1-+F",
        "suci-0-234-15-678-1-1-é",
        "suci-0-234-15-678-10-1-00FF",
        "suci-0-234-15-678-1-1-00FF-",
        "suci-0-234-15-67890-0-0-0999999999",
        "suci-0-234-15--0-0-0999999999",
        "suci-0-234-150-678-0-0-0999999999", // 16 digits.
        "suci-1-example.org-678-0-0-user",
    ]);

    let key = NonZeroU8::MIN;
    assert!(ConcealedMsin::new(ProtectionScheme::NULL, key, vec![1]).is_err());
    assert!(ConcealedMsin::new(ProtectionScheme::PROFILE_A, key, vec![]).is_err());
    assert!(ProtectionScheme::new(16).is_err());
}

#[test]
fn guti() {
    let guti: Guti = parse("5g-guti-9997001004100000001");
    assert_eq!(guti.guami, parse("999-70-010041"));
    assert_eq!(guti.guami.amf, AmfId::new(1, 1, 1).unwrap());
    assert_eq!(guti.tmsi, Tmsi(1));
    assert_eq!(guti.s_tmsi(), parse("004100000001"));
    let short = STmsi::new(1023, 62, Tmsi(7)).unwrap();
    assert_eq!(
        (short.set(), short.pointer(), short.tmsi()),
        (1023, 62, Tmsi(7))
    );
    assert_eq!(short, parse("FFFE00000007"));

    let longer: Guti = parse("5g-guti-99907001004100000001");
    assert_eq!(longer.guami.plmn, parse("999-070"));

    assert!(AmfId::new(0, 1024, 0).is_err());
    assert!(AmfId::new(0, 0, 64).is_err());
    assert!(STmsi::new(1024, 0, Tmsi(0)).is_err());
    rejects::<Guti>(&[
        "",
        "5g-guti-",
        "5g-guti-999701004100000001",
        "5g-guti-999070001004100000001",
        "5g-guti-99970010041000000é",
        "5g-guti-é9997001004100000001",
        "9997001004100000001",
    ]);
    rejects::<STmsi>(&["", "00410000000", "0041000000010", "004é00000001"]);
    rejects::<Guami>(&["", "999-70", "010041", "999-70-01004", "999-70-01004G"]);
}

#[test]
fn amf_set() {
    let guami = |text| AmfSet::from(parse::<Guami>(text));
    let set = parse::<AmfSet>("999-70-01-001");
    assert_eq!(set.to_string(), "999-70-01-001");
    // The pointer does not count.
    assert_eq!(guami("999-70-010041"), set);
    assert_eq!(guami("999-70-010042"), set);
    assert_eq!(guami("999-70-FFFFC0"), parse("999-70-ff-3ff"));
    rejects::<AmfSet>(&[
        "",
        "999-70-01",
        "999-70-001",
        "999-70-01-1",
        "999-70-01-400",
        "999-70-1-001",
        "999-70-01-0001",
    ]);
}

/// The network of an area counts too.
#[test]
fn service_area() {
    let areas = || vec![parse::<Tai>("999-70-000001"), parse("999-70-000002")];
    let listed = parse("999-70-000002");
    let others = ["999-70-000003", "999-71-000002"].map(parse);
    assert!(ServiceArea::OnlyIn(areas()).allows(listed));
    assert!(!ServiceArea::NotIn(areas()).allows(listed));
    for other in others {
        assert!(!ServiceArea::OnlyIn(areas()).allows(other));
        assert!(ServiceArea::NotIn(areas()).allows(other));
    }
}

#[test]
fn tracking_area() {
    // The example of TS 29.571 §5.4.
    assert_eq!(parse::<Tac>("63F84B").get(), 0x63_F84B);
    assert_eq!(parse::<Tac>("63f84b").to_string(), "63F84B");
    assert!(parse::<Tac>("000000").is_reserved());
    assert!(parse::<Tac>("FFFFFE").is_reserved());
    assert!(!parse::<Tac>("FFFFFF").is_reserved());
    assert!(Tac::new(1 << 24).is_err());
    // Two octets are the 4G form.
    rejects::<Tac>(&["", "4305", "+3F84B", "0063F84B"]);
    rejects::<Tai>(&["", "000001", "999-70", "999-000001", "999-70-1"]);
}

#[test]
fn slice() {
    // Examples of TS 29.571 §5.4.
    let slice: Snssai = parse("255-19CDE0");
    assert_eq!((slice.sst(), slice.sd()), (255, Some(parse("19CDE0"))));
    assert_eq!(parse::<Sd>("19CDE0").get(), 0x19_CDE0);
    assert_eq!(parse::<Snssai>("29"), Snssai::new(29, None));
    // TS 23.003 §28.4.2: this value means that there is none.
    assert_eq!(parse::<Snssai>("1-FFFFFF"), parse("1"));
    assert!(Sd::new(1 << 24).is_err());
    rejects::<Snssai>(&["", "256", "0001", "+1", "1-", "-000001", "1-1", "1-000001-"]);
}

#[test]
fn session() {
    assert_eq!(parse::<PduSessionId>("15").get(), 15);
    rejects::<PduSessionId>(&["", "0", "16", "64", "a", "-1"]);
    assert_eq!(
        serde_json::to_string(&parse::<PduSessionId>("5")).unwrap(),
        "5"
    );
    assert!(serde_json::from_str::<PduSessionId>("0").is_err());
}

#[test]
fn user_plane() {
    round_trip(&Teid(0x2A), "0000002A");
    rejects::<Teid>(&["", "2A", "00000002A", "+000002A"]);

    round_trip(&parse::<Qfi>("63"), "63");
    rejects::<Qfi>(&["", "64", "a", "-1"]);
    assert_eq!(serde_json::to_string(&parse::<Qfi>("9")).unwrap(), "9");
    assert!(serde_json::from_str::<Qfi>("64").is_err());

    let label = "a".repeat(63);
    let longest = format!("{label}.{}", "b".repeat(35));
    for name in ["internet", "a.b-c.1", &longest] {
        round_trip(&parse::<Dnn>(name), name);
    }
    assert!(parse::<Dnn>("a.b-c.1").labels().eq(["a", "b-c", "1"]));
    let too_long = format!("{longest}b");
    let long_label = format!("{label}a");
    rejects::<Dnn>(&[
        "",
        ".",
        "a.",
        ".a",
        "a..b",
        "-a",
        "a-",
        "a_b",
        "é",
        "*",
        &too_long,
        &long_label,
    ]);

    // TS 23.003 §9.1: the case of letters has no meaning.
    let (lower, upper) = (parse::<Dnn>("internet"), parse::<Dnn>("Internet"));
    assert_eq!(lower, upper);
    assert_eq!(upper.to_string(), "Internet");
    assert_eq!(BTreeSet::from([lower.clone(), upper.clone()]).len(), 1);
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    assert_eq!(hasher.hash_one(&lower), hasher.hash_one(&upper));
}

#[test]
fn gnb() {
    // Examples of TS 29.571 §5.4, `GNbId`.
    round_trip(&GnbId::new(0x382A_3F47, 30).unwrap(), "382A3F47/30");
    round_trip(&GnbId::new(0x2A_3F47, 22).unwrap(), "2A3F47/22");
    let id: GnbId = parse("2A3F47/22");
    assert_eq!((id.value(), id.bits()), (0x2A_3F47, 22));
    assert!(GnbId::new(0, 21).is_err());
    assert!(GnbId::new(0, 33).is_err());
    assert!(GnbId::new(1 << 22, 22).is_err());
    rejects::<GnbId>(&["", "2A3F47", "02A3F47/22", "2A3F4/22", "7FFFFF/22", "0/255"]);
}

/// Checks that Serde errors do not contain the identity they reject.
fn check_error<T: DeserializeOwned + Debug>() {
    for input in [
        "\"imsi-234150999999999x\"",
        "234150999999999",
        "-234150999999999",
        "234150999999999.5",
        "[234150999999999]",
    ] {
        let error = serde_json::from_str::<T>(input).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("99999"), "{error}");
    }
}

#[test]
fn permanent_identities_are_hidden() {
    const SECRET: &str = "0999999999";
    let permanent: Supi = parse("imsi-234150999999999");
    let unprotected: Suci = parse("suci-0-234-15-678-0-0-0999999999");
    for text in [
        format!("{permanent:?}"),
        format!("{permanent:#?}"),
        format!("{:?}", parse::<Imsi>("234150999999999")),
        format!("{:?}", parse::<Msin>(SECRET)),
        format!("{unprotected:?}"),
        format!("{unprotected:#?}"),
    ] {
        assert!(!text.contains("99999"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
    }

    check_error::<Supi>();
    check_error::<Imsi>();
    check_error::<Msin>();
    check_error::<Suci>();
}

fn digits(size: std::ops::RangeInclusive<usize>) -> impl Strategy<Value = Vec<u8>> {
    vec(0..=9_u8, size)
}

prop_compose! {
    fn any_plmn()(mcc in digits(3..=3), mnc in digits(2..=3)) -> Plmn {
        Plmn { mcc: Mcc::from_digits(mcc).unwrap(), mnc: Mnc::from_digits(mnc).unwrap() }
    }
}

prop_compose! {
    fn any_guti()(
        plmn in any_plmn(), region: u8, set in 0..1024_u16, pointer in 0..64_u8, tmsi: u32,
    ) -> Guti {
        let amf = AmfId::new(region, set, pointer).unwrap();
        Guti { guami: Guami { plmn, amf }, tmsi: Tmsi(tmsi) }
    }
}

fn text(digits: &[u8]) -> String {
    digits.iter().map(ToString::to_string).collect()
}

proptest! {
    #[test]
    fn supi_round_trip(plmn in any_plmn(), msin in digits(1..=9)) {
        let msin = Msin::from_digits(msin).unwrap();
        let imsi = Imsi::new(plmn, msin).unwrap();
        prop_assert_eq!(imsi.msin(plmn), Some(msin));
        round_trip(&plmn, &format!("{}-{}", plmn.mcc, plmn.mnc));
        round_trip(&Supi::Imsi(imsi), &format!("imsi-{}{}{msin}", plmn.mcc, plmn.mnc));
    }

    #[test]
    fn packed_msin_round_trip(digits in digits(1..=10)) {
        let msin = Msin::from_digits(digits.iter().copied()).unwrap();
        let packed = msin.to_packed();
        prop_assert_eq!(packed.len(), digits.len().div_ceil(2));
        prop_assert_eq!(Msin::from_packed(&packed), Ok(msin));
    }

    #[test]
    fn digits_round_trip(digits in digits(5..=15)) {
        let imsi = Imsi::from_digits(digits.iter().copied()).unwrap();
        prop_assert!(imsi.digits().eq(digits.iter().copied()));
        round_trip(&imsi, &text(&digits));
    }

    #[test]
    fn null_suci_round_trip(plmn in any_plmn(), routing in digits(1..=4), msin in digits(1..=9)) {
        let output = SchemeOutput::Null(Msin::from_digits(msin.iter().copied()).unwrap());
        let suci = Suci::new(plmn, RoutingIndicator::from_digits(routing.iter().copied()).unwrap(), output).unwrap();
        round_trip(&suci, &format!("suci-0-{plmn}-{}-0-0-{}", text(&routing), text(&msin)));
    }

    #[test]
    fn concealed_suci_round_trip(
        plmn in any_plmn(), scheme in 1..=15_u8, key: NonZeroU8, output in vec(any::<u8>(), 1..60),
    ) {
        let hex = output.iter().fold(String::new(), |hex, b| format!("{hex}{b:02X}"));
        let msin = ConcealedMsin::new(ProtectionScheme::new(scheme).unwrap(), key, output).unwrap();
        let suci = Suci::new(plmn, parse("0"), SchemeOutput::Concealed(msin)).unwrap();
        round_trip(&suci, &format!("suci-0-{plmn}-0-{scheme:X}-{key}-{hex}"));
    }

    #[test]
    fn guti_round_trip(guti in any_guti()) {
        let Guti { guami, tmsi } = guti;
        let amf = guami.amf;
        let bits = u32::from(amf.region()) << 16 | u32::from(amf.set()) << 6 | u32::from(amf.pointer());
        round_trip(&amf, &format!("{bits:06X}"));
        round_trip(&guami, &format!("{}-{bits:06X}", guami.plmn));
        round_trip(&tmsi, &format!("{:08X}", tmsi.0));
        round_trip(&guti.s_tmsi(), &format!("{:04X}{tmsi}", bits & 0xFFFF));
        round_trip(&guti, &format!("5g-guti-{}{}{bits:06X}{tmsi}", guami.plmn.mcc, guami.plmn.mnc));
    }

    #[test]
    fn tai_round_trip(plmn in any_plmn(), tac in 0..1_u32 << 24) {
        round_trip(&Tai { plmn, tac: Tac::new(tac).unwrap() }, &format!("{plmn}-{tac:06X}"));
    }

    #[test]
    fn slice_round_trip(sst: u8, sd in option::of(0..0xFF_FFFF_u32)) {
        let expected = sd.map_or(sst.to_string(), |sd| format!("{sst}-{sd:06X}"));
        round_trip(&Snssai::new(sst, sd.map(|sd| Sd::new(sd).unwrap())), &expected);
    }

    #[test]
    fn session_round_trip(id in 1..=15_u8) {
        round_trip(&PduSessionId::new(id).unwrap(), &id.to_string());
    }

    #[test]
    fn gnb_round_trip(bits in 22..=32_u8, value: u32) {
        let id = GnbId::new(value >> (32 - bits), bits).unwrap();
        round_trip(&id, &id.to_string());
    }

    #[test]
    fn any_text_is_handled(text in "(imsi-|suci-0-|5g-guti-)?[0-9a-fé/-]{0,40}") {
        // None of these may panic, and what is accepted must survive a round trip.
        macro_rules! check {
            ($($type:ty),+) => {$(
                if let Ok(value) = text.parse::<$type>() {
                    prop_assert_eq!(value.to_string().parse(), Ok(value));
                }
            )+};
        }
        check!(Plmn, Supi, Suci, AmfId, AmfSet, Guami, Guti, STmsi, Tac, Tai, Snssai, PduSessionId, GnbId, Teid, Qfi, Dnn);
    }
}

#[test]
fn serde_errors_keep_their_cause() {
    // Input that fails before our parser sees it: only secret types hide why.
    let error = |input| serde_json::from_str::<Tac>(input).unwrap_err();
    assert!(error("\"0000").is_eof());
    assert!(error("\n?").is_syntax());
    assert_eq!(error("\n5").line(), 2);
    let hidden = serde_json::from_str::<Supi>("5").unwrap_err();
    assert!(
        hidden
            .to_string()
            .starts_with("cannot read the text form of Supi")
    );

    // Input that our parser rejects keeps its position for every type.
    let error = serde_json::from_str::<Supi>("\n\"imsi-1\"").unwrap_err();
    assert!(error.to_string().starts_with("invalid SUPI"));
    assert_eq!(error.line(), 2);
}

#[test]
fn a_format_that_quotes_without_asking_cannot_leak() {
    struct Quoting;

    impl<'de> serde::Deserializer<'de> for Quoting {
        type Error = serde::de::value::Error;

        fn deserialize_any<V: serde::de::Visitor<'de>>(
            self,
            _: V,
        ) -> Result<V::Value, Self::Error> {
            // As ciborium does for CBOR.
            Err(serde::de::Error::custom(
                "integer `234150999999999`, expected str",
            ))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf option unit
            unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
        }
    }

    fn check<T: DeserializeOwned + Debug>() {
        let error = T::deserialize(Quoting).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("99999"), "{error}");
    }
    check::<Supi>();
    check::<Imsi>();
    check::<Msin>();
    check::<Suci>();
}
