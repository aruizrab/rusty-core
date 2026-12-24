//! The key hierarchy from a subscriber's secret down to the keys of a session.
//!
//! 3GPP publishes no test data for TS 33.501 Annex A. The expected values were
//! computed from the text of its clauses with the `hmac` and `hashlib` modules
//! of Python, which share no code with this crate. Those of the first chain are
//! also the ones that another implementation, `oxirush-security` 0.5.0,
//! documents for the same inputs, except for the null algorithm.

use hex_literal::hex;
use rusty_core_crypto::key::{
    HresStar, K, KAmf, KAusf, KGnb, KNasEnc, KNasInt, KSeaf, Opc, ResStar,
};
use rusty_core_crypto::{InputTooLong, Milenage, NasAlgorithm};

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
