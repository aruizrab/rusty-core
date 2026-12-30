//! The key hierarchy from a subscriber's secret down to the keys of a session.
//!
//! 3GPP publishes no test data for TS 33.501 Annex A. The expected values were
//! computed from the text of its clauses with the `hmac` and `hashlib` modules
//! of Python, which share no code with this crate. Those of the first chain are
//! also the ones that another implementation, `oxirush-security` 0.5.0,
//! documents for the same inputs, except for the null algorithm, the keys of the
//! radio and the `K_AMF` after a registration update.

use hex_literal::hex;
use rusty_core_crypto::key::{
    HresStar, K, KAmf, KAusf, KGnb, KNasEnc, KNasInt, KRrcEnc, KRrcInt, KSeaf, KUpEnc, KUpInt,
    NextHop, Opc, ResStar,
};
use rusty_core_crypto::{InputTooLong, InvalidCell, Milenage, NasAlgorithm, TargetCell};

struct Chain<'a> {
    k: [u8; 16],
    opc: [u8; 16],
    rand: [u8; 16],
    sqn: [u8; 6],
    serving_network: &'a str,
    supi: &'a str,
    abba: &'a [u8],
    uplink_nas_count: u32,
    k_ausf: [u8; 32],
    res_star: [u8; 16],
    hres_star: [u8; 16],
    k_seaf: [u8; 32],
    k_amf: [u8; 32],
    k_nas_enc_null: [u8; 16],
    k_nas_enc_aes: [u8; 16],
    k_nas_int_null: [u8; 16],
    k_nas_int_aes: [u8; 16],
    k_gnb: [u8; 32],
}

fn check(chain: &Chain) -> Result<(), InputTooLong> {
    let (rand, name) = (&chain.rand, chain.serving_network);
    let subscriber = Milenage::new(&K::from_bytes(chain.k), &Opc::from_bytes(chain.opc));
    let (ck, ik) = (subscriber.f3(rand), subscriber.f4(rand));
    let sqn_xor_ak = subscriber.f5(rand).mask(chain.sqn);

    let k_ausf = KAusf::derive(&ck, &ik, name, sqn_xor_ak)?;
    assert_eq!(k_ausf.as_bytes(), &chain.k_ausf);
    let res_star = ResStar::derive(&ck, &ik, name, rand, &subscriber.f2(rand))?;
    assert_eq!(res_star.as_bytes(), &chain.res_star);
    assert_eq!(
        HresStar::derive(rand, &res_star).as_bytes(),
        &chain.hres_star
    );

    let k_seaf = KSeaf::derive(&k_ausf, name)?;
    assert_eq!(k_seaf.as_bytes(), &chain.k_seaf);
    let k_amf = KAmf::derive(&k_seaf, chain.supi, chain.abba)?;
    assert_eq!(k_amf.as_bytes(), &chain.k_amf);

    let enc = |algorithm| *KNasEnc::derive(&k_amf, algorithm).as_bytes();
    let int = |algorithm| *KNasInt::derive(&k_amf, algorithm).as_bytes();
    assert_eq!(enc(NasAlgorithm::Null), chain.k_nas_enc_null);
    assert_eq!(enc(NasAlgorithm::Aes), chain.k_nas_enc_aes);
    assert_eq!(int(NasAlgorithm::Null), chain.k_nas_int_null);
    assert_eq!(int(NasAlgorithm::Aes), chain.k_nas_int_aes);
    for (algorithm, expected) in [
        (NasAlgorithm::Null, chain.k_nas_enc_null),
        (NasAlgorithm::Aes, chain.k_nas_enc_aes),
    ] {
        let (enc, int) = k_amf.nas_keys(algorithm);
        assert_eq!(enc.as_bytes(), &expected);
        assert_eq!(int.as_bytes(), &chain.k_nas_int_aes);
    }
    assert_eq!(
        KGnb::derive(&k_amf, chain.uplink_nas_count).as_bytes(),
        &chain.k_gnb
    );
    Ok(())
}

/// The subscriber of set 1 of TS 35.208.
#[test]
fn derives_the_keys_of_a_phone_in_a_public_network() -> Result<(), InputTooLong> {
    check(&Chain {
        k: hex!("465b5ce8b199b49faa5f0a2ee238a6bc"),
        opc: hex!("cd63cb71954a9f4e48a5994e37a02baf"),
        rand: hex!("23553cbe9637a89d218ae64dae47bf35"),
        sqn: hex!("ff9bb4d0b607"),
        serving_network: "5G:mnc093.mcc208.3gppnetwork.org",
        supi: "208930000000001",
        abba: &hex!("0000"),
        uplink_nas_count: 0,
        k_ausf: hex!("f2e35260f85194d4f891504d02111e56689ac23dd393bee3abbcc5bfbc013ef9"),
        res_star: hex!("5cc9527f4d21c43bee83a15443acf1c4"),
        hres_star: hex!("6970075e3c8245fdc2073003cf166279"),
        k_seaf: hex!("cfddde483bd1318a412e98870f556410905be4fb7500abed93ee16af71bbb3fa"),
        k_amf: hex!("9d63b519775a92ca861ca6a50d848fa8ebf160ea7b73735a85b33737e73c55b4"),
        k_nas_enc_null: hex!("3ec4a8539ef7eca2d99cb2e94040e0dd"),
        k_nas_enc_aes: hex!("f47ae570afde775373d1b313d2176f54"),
        k_nas_int_null: hex!("a98b443e4aa2cbd55447ad5ce063c1b0"),
        k_nas_int_aes: hex!("28ddb5356880149b9fee22f2367522a4"),
        k_gnb: hex!("c18166e13cfde1dea842c708f6e0b3372b6896664df4e865c0c78bd270852005"),
    })
}

/// The subscriber of set 3 of TS 35.208, in a private network with an NAI as
/// identity, a longer ABBA and a NAS count that shows the order of its octets.
#[test]
fn derives_the_keys_with_other_input_lengths() -> Result<(), InputTooLong> {
    check(&Chain {
        k: hex!("fec86ba6eb707ed08905757b1bb44b8f"),
        opc: hex!("1006020f0a478bf6b699f15c062e42b3"),
        rand: hex!("9f7c8d021accf4db213ccff0c7f71a6a"),
        sqn: hex!("9d0277595ffc"),
        serving_network: "5G:mnc015.mcc234.3gppnetwork.org:123456ABCDE",
        supi: "user@example.com",
        abba: &hex!("000102"),
        uplink_nas_count: 0x0001_0203,
        k_ausf: hex!("de1afb4c8ea32ea011c53de195360588efde65166005f85240386e8cce5998e8"),
        res_star: hex!("5e34d2305dfba9f421141ab4339d7588"),
        hres_star: hex!("7d00dde5a88f8a33b1b051ace7b374e7"),
        k_seaf: hex!("f0a74eaa735e8b519ad8ce2428e64f2a70266ccf899deb4d719f45eb1432d63f"),
        k_amf: hex!("d583757723a737367b085dddf9b53241c935dcd211912a11507fd92c06d7fe46"),
        k_nas_enc_null: hex!("6b52fe214f76781d9f16014fd79fe3c3"),
        k_nas_enc_aes: hex!("a4f9663f96d3667bc008d0d930d401c9"),
        k_nas_int_null: hex!("eabd9c6c30933b9725cdc0f38f939851"),
        k_nas_int_aes: hex!("2f55f0bdb1ecf8b0ed75646d3c3ca158"),
        k_gnb: hex!("03f31bad52421c0d5c6b8646a3e44921bac4b24d5e6cef2f64b577dbacb269b6"),
    })
}

struct Move {
    k_amf: [u8; 32],
    k_gnb: [u8; 32],
    pci: u16,
    arfcn: u32,
    count: u32,
    next_hops: [[u8; 32]; 2],
    /// From `K_gNB`, and from the second NH.
    targets: [[u8; 32]; 2],
    k_amf_after_handover: [u8; 32],
    k_amf_after_update: [u8; 32],
    /// `K_RRCenc`, `K_RRCint`, `K_UPenc` and `K_UPint` for the null algorithm, then for AES.
    radio: [[[u8; 16]; 4]; 2],
}

fn check_move(expected: &Move) -> Result<(), InvalidCell> {
    let k_amf = KAmf::from_bytes(expected.k_amf);
    let k_gnb = KGnb::from_bytes(expected.k_gnb);
    let first = NextHop::first(&k_amf, &k_gnb);
    let second = first.next(&k_amf);
    assert_eq!([*first.as_bytes(), *second.as_bytes()], expected.next_hops);

    let cell = TargetCell::new(expected.pci, expected.arfcn)?;
    let targets = [k_gnb.for_target(cell), second.for_target(cell)];
    assert_eq!(targets.map(|key| *key.as_bytes()), expected.targets);

    let count = expected.count;
    assert_eq!(
        k_amf.for_handover(count).as_bytes(),
        &expected.k_amf_after_handover
    );
    assert_eq!(
        k_amf.for_registration_update(count).as_bytes(),
        &expected.k_amf_after_update
    );

    let radio = [NasAlgorithm::Null, NasAlgorithm::Aes].map(|algorithm| {
        [
            *KRrcEnc::derive(&k_gnb, algorithm).as_bytes(),
            *KRrcInt::derive(&k_gnb, algorithm).as_bytes(),
            *KUpEnc::derive(&k_gnb, algorithm).as_bytes(),
            *KUpInt::derive(&k_gnb, algorithm).as_bytes(),
        ]
    });
    assert_eq!(radio, expected.radio);
    Ok(())
}

/// Expected values from Python's `hmac`.
#[test]
fn derives_keys_for_second_gnbs() {
    let first = KGnb::from_bytes([0xAB; 32]);
    let expected = [
        (
            0,
            hex!("9da4cedaeb319a8d80a016c764863579b34e6b36bc4b12b932ca2b3af37941fa"),
        ),
        (
            0x1234,
            hex!("6247a9d0bcb162764bb29187d59bda7be0df07d979cb986888e16cfabc701b64"),
        ),
    ];
    for (counter, key) in expected {
        assert_eq!(first.for_second_gnb(counter).as_bytes(), &key);
    }
}

/// Continues the first chain above.
#[test]
fn derives_the_keys_of_a_phone_that_moves() -> Result<(), InvalidCell> {
    check_move(&Move {
        k_amf: hex!("9d63b519775a92ca861ca6a50d848fa8ebf160ea7b73735a85b33737e73c55b4"),
        k_gnb: hex!("c18166e13cfde1dea842c708f6e0b3372b6896664df4e865c0c78bd270852005"),
        pci: 501,
        arfcn: 632_628,
        count: 5,
        next_hops: [
            hex!("383c6b76bf2a99aa2ca4c5136d4122a2b942301f0b9e07439786939cd30c4a4b"),
            hex!("ab2e99ac759e44b2f31665b1593ac74dcf175b095956668d00a838a3f6505fb8"),
        ],
        targets: [
            hex!("58c111d9277e1e1aeeba2f9893fde7b5e855f42759ca5e46647004852d59b744"),
            hex!("563d8aba7015f1ad77af632104b023d51c1cd410ef2ff46886aa2e02887e71d1"),
        ],
        k_amf_after_handover: hex!(
            "ae5e2cb9cda5b1687556e9c3d889d0edb0aa4e7317d409e0315dac5597ad438a"
        ),
        k_amf_after_update: hex!(
            "6b3e59e4d6f2530ec4c9c0d0a0e9f00aaa619adae803ce3c5aec795d8002dfea"
        ),
        radio: [
            [
                hex!("e0497b2de839b5b53128f46764da12bc"),
                hex!("c36663aab801203edc9e683e34f2957c"),
                hex!("d3fe8337c9a7b9b7dd6f8f93dd0b1a38"),
                hex!("6aeb887376428ca263c2789640fe5bee"),
            ],
            [
                hex!("8fd17d4a751120acee47eca4925f0028"),
                hex!("463732fac9e82cf8dd8978b47904b324"),
                hex!("8d0b897c0f65b6a5a5d64bdab5d355e4"),
                hex!("035fe30088d68b622245325e0f68bb9e"),
            ],
        ],
    })
}

/// Continues the second chain, with numbers that show the order of their octets.
#[test]
fn derives_the_keys_for_a_cell_with_other_octets() -> Result<(), InvalidCell> {
    check_move(&Move {
        k_amf: hex!("d583757723a737367b085dddf9b53241c935dcd211912a11507fd92c06d7fe46"),
        k_gnb: hex!("03f31bad52421c0d5c6b8646a3e44921bac4b24d5e6cef2f64b577dbacb269b6"),
        pci: 0x0102,
        arfcn: 0x0003_0405,
        count: 0x0405_0607,
        next_hops: [
            hex!("8e4f2f60d65739794da3ce4ece1a659356d899f4efd08af034c15e8047db8805"),
            hex!("66dfe0609e10079776b91c1c9921bb214c931b67c3df1b50a0a0b99726ff6549"),
        ],
        targets: [
            hex!("4b18fe89dff580a033a9f2e44c59b755b074fcfc88c157244648732f385428d8"),
            hex!("bf977b0728d682472ff5a7a6cfacc57232431f996baad75cce06a40894d123bb"),
        ],
        k_amf_after_handover: hex!(
            "fc296ead5f0eea36a07f9323f8880024576b7ed830f1aacc787925bdf5bb5657"
        ),
        k_amf_after_update: hex!(
            "bc05aaee41bd40ada367231d49a339252bc206f59768c363bc3e24cb9e4046d8"
        ),
        radio: [
            [
                hex!("d30f8d0744c6ce9d8e37b936b722b0ee"),
                hex!("384a81343213f0b6787458c155a7f6c2"),
                hex!("8cb1b315ddb08fb655976de800504b9b"),
                hex!("09f5fac71cd30186684af7f46a8978a9"),
            ],
            [
                hex!("7b5b360fada8451858d19e3a9c0563e4"),
                hex!("fd19966cff7fe1721a52a069d5c5a296"),
                hex!("4f674482f4727dbdec34429740895011"),
                hex!("a6dc582e0c16431cf0083dafe3b4d368"),
            ],
        ],
    })
}

#[test]
fn a_cell_has_numbers_that_exist() {
    assert!(TargetCell::new(1007, 3_279_165).is_ok());
    assert_eq!(TargetCell::new(1008, 0), Err(InvalidCell));
    assert_eq!(TargetCell::new(0, 3_279_166), Err(InvalidCell));
}
