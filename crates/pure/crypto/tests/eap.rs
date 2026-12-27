//! The keys of EAP-AKA', compared with the published values of RFC 5448, Appendix C. RFC 9048
//! has the same ones in its Appendix D.

use hex_literal::hex;
use rusty_core_crypto::key::{Ck, CkPrime, Ik, K, KAut, Opc};
use rusty_core_crypto::{EapKeys, Milenage};

const IDENTITY: &str = "0555444333222111";

struct Case {
    network: &'static str,
    ck: [u8; 16],
    ik: [u8; 16],
    /// The first six octets of AUTN.
    sqn_xor_ak: [u8; 6],
    ck_prime: [u8; 16],
    ik_prime: [u8; 16],
    k_aut: [u8; 32],
    /// The first half of the EMSK.
    k_ausf: [u8; 32],
}

/// The answer of the SIM in cases 1 and 2.
const CK: [u8; 16] = hex!("5349fbe098649f948f5d2e973a81c00f");
const IK: [u8; 16] = hex!("9744871ad32bf9bbd1dd5ce54e3e2e5a");

const CASES: [Case; 4] = [
    Case {
        network: "WLAN",
        ck: CK,
        ik: IK,
        sqn_xor_ak: hex!("bb52e91c747a"),
        ck_prime: hex!("0093962d0dd84aa5684b045c9edffa04"),
        ik_prime: hex!("ccfc230ca74fcc96c0a5d61164f5a76c"),
        k_aut: hex!("0842ea722ff6835bfa2032499fc3ec23c2f0e388b4f07543ffc677f1696d71ea"),
        k_ausf: hex!("f861703cd775590e16c7679ea3874ada866311de290764d760cf76df647ea01c"),
    },
    Case {
        network: "HRPD",
        ck: CK,
        ik: IK,
        sqn_xor_ak: hex!("bb52e91c747a"),
        ck_prime: hex!("3820f0277fa5f77732b1fb1d90c1a0da"),
        ik_prime: hex!("db94a0ab557ef6c9ab48619ca05b9a9f"),
        k_aut: hex!("5b4acaef62c6ebb8882b2f3d534c4b35277337a00184f20ff25d224c04be2afd"),
        k_ausf: hex!("c891d5f20f148a1007553e2dea555c9cb672e9675f4a66b4bafa027379f93aee"),
    },
    Case {
        network: "WLAN",
        ck: [0xc0; 16],
        ik: [0xb0; 16],
        sqn_xor_ak: [0xa0; 6],
        ck_prime: hex!("cd4c8e5c68f57dd1d7d7dfd0c538e577"),
        ik_prime: hex!("3ece6b705dbbf7dfc459a11280c65524"),
        k_aut: hex!("c40700e7722483ae3dc7139eb0b88bb558cb3081eccd057f9207d1286ee7dd53"),
        k_ausf: hex!("724de00bdb9e568187be3fe746114557d5018779537ee37f4d3c6c738cb97b9d"),
    },
    Case {
        network: "HRPD",
        ck: [0xc0; 16],
        ik: [0xb0; 16],
        sqn_xor_ak: [0xa0; 6],
        ck_prime: hex!("8310a71ce6f754889613da8f64d5fb46"),
        ik_prime: hex!("5adf14360ae838192db23f6fcb7f8c76"),
        k_aut: hex!("3e1d2aa4e677025cfd862a4be18361a13a645765571463df833a9759e8099879"),
        k_ausf: hex!("7fb56813838adafa99d140c2f198f6dacebfb6afee444961105402b508c7f363"),
    },
];

#[test]
fn the_keys_match_the_published_values() {
    for case in CASES {
        let (ck, ik) = (Ck::from_bytes(case.ck), Ik::from_bytes(case.ik));
        let (ck, ik) = CkPrime::derive(&ck, &ik, case.network, case.sqn_xor_ak).unwrap();
        assert_eq!(ck.as_bytes(), &case.ck_prime);
        assert_eq!(ik.as_bytes(), &case.ik_prime);
        let keys = EapKeys::derive(&ck, &ik, IDENTITY);
        assert_eq!(keys.k_aut.as_bytes(), &case.k_aut);
        assert_eq!(keys.k_ausf.as_bytes(), &case.k_ausf);
    }
}

/// Cases 1 and 2 use the subscriber of set 19 of TS 35.208, so the whole way from the
/// permanent key can be checked.
#[test]
fn the_sim_gives_the_published_answer() {
    let k = K::from_bytes(hex!("5122250214c33e723a5dd523fc145fc0"));
    let opc = Opc::from_bytes(hex!("981d464c7c52eb6e5036234984ad0bcf"));
    let sim = Milenage::new(&k, &opc);
    let rand = hex!("81e92b6c0ee0e12ebceba8d92a99dfa5");
    assert_eq!(sim.f2(&rand).as_bytes(), &hex!("28d7b0f2a2ec3de5"));
    assert_eq!(sim.f3(&rand).as_bytes(), &CK);
    assert_eq!(sim.f4(&rand).as_bytes(), &IK);
    let sqn = hex!("16f3b3f70fc2");
    assert_eq!(sim.f5(&rand).mask(sqn), hex!("bb52e91c747a"));
    let code = hex!("2a5c23d15ee351d5");
    assert_eq!(sim.f1(&rand, sqn, hex!("c3ab")).as_bytes(), &code);
}

/// The value was computed with the `hmac` module of Python.
#[test]
fn a_code_fits_only_its_message_and_key() {
    let key = KAut::from_bytes(CASES[0].k_aut);
    let code = key.code(b"message");
    assert_eq!(code, hex!("449fa643e22476bf5558dab99ac5e12f"));
    assert!(key.verifies(b"message", &code));
    assert!(!key.verifies(b"Message", &code));
    assert!(!KAut::from_bytes(CASES[1].k_aut).verifies(b"message", &code));
    for at in 0..code.len() {
        let mut wrong = code;
        wrong[at] ^= 1;
        assert!(!key.verifies(b"message", &wrong), "octet {at}");
    }
}
