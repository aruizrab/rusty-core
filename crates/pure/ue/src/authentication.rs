//! What the phone does with a challenge once its SIM has checked it
//! (TS 33.501 §6.1.3.2).

use alloc::string::ToString;
use core::array;

use rusty_core_codec::nas::{AuthenticationFailure, AuthenticationRequest, GmmCause};
use rusty_core_crypto::key::{KAmf, KAusf, KSeaf, ResStar};
use rusty_core_types::{Plmn, ServingNetworkName, Supi};

use crate::sim_card::{Accepted, Refused, SimCard};

/// The bit of the authentication management field that marks a challenge for a 5G
/// network (TS 33.501 §6.1.3.2 and TS 33.102 Annex H).
const SEPARATION_BIT: u8 = 0x80;

/// AUTN, taken apart (TS 33.102 §6.3.2).
pub(crate) struct Autn {
    /// The sequence number, which only someone with the key can read.
    pub(crate) hidden_sqn: [u8; 6],
    /// The authentication management field.
    pub(crate) amf: [u8; 2],
    /// Proves that the home network made the challenge.
    pub(crate) code: [u8; 8],
}

impl Autn {
    fn new(octets: [u8; 16]) -> Self {
        Self {
            hidden_sqn: array::from_fn(|i| octets[i]),
            amf: array::from_fn(|i| octets[6 + i]),
            code: array::from_fn(|i| octets[8 + i]),
        }
    }
}

/// What follows from a challenge of the genuine network.
pub(crate) struct Answer {
    pub(crate) res_star: ResStar,
    pub(crate) k_amf: KAmf,
}

/// Answers a challenge, or says why the phone does not accept it
/// (TS 24.501 §5.4.1.3.6).
pub(crate) fn answer(
    sim: &mut SimCard,
    supi: Supi,
    network: Plmn,
    request: &AuthenticationRequest,
) -> Result<Answer, AuthenticationFailure> {
    let failure = |cause, auts| AuthenticationFailure { cause, auts };
    let autn = Autn::new(request.autn);
    let accepted = sim
        .check(&request.rand, &autn)
        .map_err(|refused| match refused {
            Refused::WrongCode => failure(GmmCause::MacFailure, None),
            Refused::WrongNumber { auts } => failure(GmmCause::SynchronizationFailure, Some(auts)),
        })?;
    if autn.amf[0] & SEPARATION_BIT == 0 {
        return Err(failure(GmmCause::Non5gAuthenticationUnacceptable, None));
    }
    Ok(derive(&accepted, supi, network, request, &autn))
}

fn derive(
    accepted: &Accepted,
    supi: Supi,
    network: Plmn,
    request: &AuthenticationRequest,
    autn: &Autn,
) -> Answer {
    const FITS: &str = "names, identities and ABBA are much shorter than 65,535 octets";
    let Accepted { res, ck, ik } = accepted;
    let network = ServingNetworkName::from(network).to_string();
    let k_ausf = KAusf::derive(ck, ik, &network, autn.hidden_sqn).expect(FITS);
    let k_seaf = KSeaf::derive(&k_ausf, &network).expect(FITS);
    Answer {
        res_star: ResStar::derive(ck, ik, &network, &request.rand, res).expect(FITS),
        k_amf: KAmf::derive(&k_seaf, &supi.without_prefix(), &request.abba).expect(FITS),
    }
}
