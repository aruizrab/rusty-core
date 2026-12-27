use alloc::string::ToString;
use core::array;

use rusty_core_codec::sbi::{
    Challenge, Resynchronization,
    nudm::{EapVector, HomeVector, Vector},
};
use rusty_core_crypto::{
    InputTooLong, Milenage,
    key::{CkPrime, KAusf, Mac, ResStar},
};
use rusty_core_types::ServingNetworkName;

use crate::{Authentication, Method, SequenceNumber};

/// The authentication management field. Only its first bit is set, the separation
/// bit, without which a phone refuses the challenge of a 5G network (TS 33.501
/// §6.1.3.1, §6.1.3.2 and TS 33.102 Annex H).
const AMF: [u8; 2] = [0x80, 0x00];

/// Makes the vector for the method of the subscriber (TS 33.501 §6.1.3.1 and §6.1.3.2, step 1
/// of both).
///
/// `sqn` is the number to use, not the one stored in `subscriber`.
pub(crate) fn make(
    subscriber: &Authentication,
    sqn: SequenceNumber,
    rand: [u8; 16],
    network: ServingNetworkName,
) -> Result<Vector, InputTooLong> {
    let milenage = Milenage::new(&subscriber.k, &subscriber.opc);
    let sqn = sqn.to_bytes();
    let hidden_sqn = milenage.f5(&rand).mask(sqn);
    let mac = milenage.f1(&rand, sqn, AMF);

    let mut autn = [0; 16];
    autn[..6].copy_from_slice(&hidden_sqn);
    autn[6..8].copy_from_slice(&AMF);
    autn[8..].copy_from_slice(mac.as_bytes());

    let (ck, ik) = (milenage.f3(&rand), milenage.f4(&rand));
    let xres = milenage.f2(&rand);
    let challenge = Challenge { rand, autn };
    let network = network.to_string();
    Ok(match subscriber.method {
        Method::FiveGAka => Vector::FiveGAka(HomeVector {
            challenge,
            xres_star: ResStar::derive(&ck, &ik, &network, &rand, &xres)?,
            k_ausf: KAusf::derive(&ck, &ik, &network, hidden_sqn)?,
        }),
        Method::EapAkaPrime => {
            let (ck_prime, ik_prime) = CkPrime::derive(&ck, &ik, &network, hidden_sqn)?;
            Vector::EapAkaPrime(EapVector {
                challenge,
                xres,
                ck_prime,
                ik_prime,
            })
        }
    })
}

/// Takes the place of the authentication management field in AUTS (TS 33.102 §6.3.3).
const RESYNC_AMF: [u8; 2] = [0, 0];

/// The number for the last challenge, in the sense that the next one fits the phone
/// (TS 33.102 §6.3.5).
///
/// It stays as it is if it fits already, or if the request is not from the phone.
/// Otherwise it becomes the highest number that the phone accepted.
pub(crate) fn resynchronize(
    subscriber: &Authentication,
    request: &Resynchronization,
) -> SequenceNumber {
    let Resynchronization { rand, auts } = request;
    let hidden = array::from_fn(|i| auts[i]);
    let code = array::from_fn(|i| auts[6 + i]);
    let milenage = Milenage::new(&subscriber.k, &subscriber.opc);
    let of_phone = milenage.f5_star(rand).mask(hidden);
    let highest = SequenceNumber::from_bytes(of_phone);
    let fits = (subscriber.sqn.next()).is_some_and(|next| next.follows(highest));
    // Compares in constant time.
    if fits || milenage.f1_star(rand, of_phone, RESYNC_AMF) != Mac::from_bytes(code) {
        subscriber.sqn
    } else {
        highest
    }
}

#[cfg(test)]
mod tests {
    use hex_literal::hex;
    use rusty_core_crypto::key::{K, Opc};
    use rusty_core_types::Plmn;

    use super::*;

    fn subscriber(method: Method) -> Authentication {
        Authentication {
            method,
            k: K::from_bytes(hex!("465b5ce8b199b49faa5f0a2ee238a6bc")),
            opc: Opc::from_bytes(hex!("cd63cb71954a9f4e48a5994e37a02baf")),
            sqn: SequenceNumber::default(),
        }
    }

    /// The subscriber of set 1 of TS 35.208. The keys are those of the first chain
    /// in `tests/hierarchy.rs` of the crypto crate. MAC-A was computed with the
    /// `openssl` command, because the published one is for another AMF.
    #[test]
    fn makes_the_vector_of_a_known_subscriber() {
        let sqn = SequenceNumber::try_from(0xff9b_b4d0_b607).unwrap();
        let rand = hex!("23553cbe9637a89d218ae64dae47bf35");
        let network: Plmn = "208-93".parse().unwrap();
        let subscriber = subscriber(Method::FiveGAka);
        let vector = make(&subscriber, sqn, rand, network.into()).unwrap();
        let Vector::FiveGAka(vector) = vector else {
            panic!("{vector:?}");
        };

        assert_eq!(vector.challenge.rand, rand);
        assert_eq!(
            vector.challenge.autn,
            hex!("55f328b43577 8000 59bcea576837152b")
        );
        assert_eq!(
            vector.xres_star.as_bytes(),
            &hex!("5cc9527f4d21c43bee83a15443acf1c4")
        );
        assert_eq!(
            vector.k_ausf.as_bytes(),
            &hex!("f2e35260f85194d4f891504d02111e56689ac23dd393bee3abbcc5bfbc013ef9")
        );
    }

    /// The same subscriber and challenge. XRES is published in the same set, and CK' and IK'
    /// were computed with the `hmac` module of Python.
    #[test]
    fn makes_the_vector_for_eap_of_the_same_subscriber() {
        let sqn = SequenceNumber::try_from(0xff9b_b4d0_b607).unwrap();
        let rand = hex!("23553cbe9637a89d218ae64dae47bf35");
        let network: Plmn = "208-93".parse().unwrap();
        let subscriber = subscriber(Method::EapAkaPrime);
        let vector = make(&subscriber, sqn, rand, network.into()).unwrap();
        let Vector::EapAkaPrime(vector) = vector else {
            panic!("{vector:?}");
        };
        assert_eq!(vector.challenge.rand, rand);
        assert_eq!(
            vector.challenge.autn,
            hex!("55f328b43577 8000 59bcea576837152b")
        );
        assert_eq!(vector.xres.as_bytes(), &hex!("a54211d5e3ba50bf"));
        assert_eq!(
            vector.ck_prime.as_bytes(),
            &hex!("bac43fbbc49f8759ae359e5239cdd537")
        );
        assert_eq!(
            vector.ik_prime.as_bytes(),
            &hex!("bce820331285d5d92abfe25f72315e6e")
        );
    }
}
