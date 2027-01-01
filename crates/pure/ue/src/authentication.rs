//! What the phone does with a challenge once its SIM has checked it
//! (TS 33.501 §6.1.3.1 and §6.1.3.2).

use alloc::{string::ToString, vec::Vec};
use core::array;

use rusty_core_codec::{
    eap::{self, KDF, Packet, Unreadable},
    nas::{AuthenticationFailure, GmmCause},
    sbi::Challenge,
};
use rusty_core_crypto::{
    EapKeys,
    key::{CkPrime, KAmf, KAusf, KSeaf, ResStar},
};
use rusty_core_types::{Plmn, ServingNetworkName, Supi, collections::BTreeSet};

use crate::{
    EapRefusal,
    sim_card::{Accepted, Refused, SimCard},
};

const FITS: &str = "names, identities and ABBA are much shorter than 65,535 octets";

/// The bit of the authentication management field that marks a challenge for a 5G
/// network (TS 33.501 §6.1.3.1, §6.1.3.2 and TS 33.102 Annex H).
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

/// Answers a challenge of 5G-AKA, or says why the phone does not accept it
/// (TS 24.501 §5.4.1.3.6).
pub(crate) fn answer(
    sim: &mut SimCard,
    supi: Supi,
    network: Plmn,
    challenge: &Challenge,
    abba: &[u8],
) -> Result<Answer, AuthenticationFailure> {
    let failure = |cause, auts| AuthenticationFailure { cause, auts };
    let Challenge { rand, autn } = challenge;
    let autn = Autn::new(*autn);
    let accepted = sim.check(rand, &autn).map_err(|refused| match refused {
        Refused::WrongCode => failure(GmmCause::MacFailure, None),
        Refused::WrongNumber { auts } => failure(GmmCause::SynchronizationFailure, Some(auts)),
    })?;
    if autn.amf[0] & SEPARATION_BIT == 0 {
        return Err(failure(GmmCause::Non5gAuthenticationUnacceptable, None));
    }
    let Accepted { res, ck, ik } = accepted;
    let network = ServingNetworkName::from(network).to_string();
    let k_ausf = KAusf::derive(&ck, &ik, &network, autn.hidden_sqn).expect(FITS);
    Ok(Answer {
        res_star: ResStar::derive(&ck, &ik, &network, rand, &res).expect(FITS),
        k_amf: k_amf(&k_ausf, supi, &network, abba),
    })
}

fn k_amf(k_ausf: &KAusf, supi: Supi, network: &str, abba: &[u8]) -> KAmf {
    let k_seaf = KSeaf::derive(k_ausf, network).expect(FITS);
    KAmf::derive(&k_seaf, &supi.without_prefix(), abba).expect(FITS)
}

/// What the phone does with a request of EAP.
pub(crate) enum EapReaction {
    /// The network is genuine. The phone answers, and has new keys.
    Accept { response: Packet, k_amf: KAmf },
    /// The phone refuses the request with this response.
    Refuse {
        response: Packet,
        reason: EapRefusal,
    },
    /// The phone only has to say something.
    Respond(Packet),
    /// This is not a request.
    Ignore,
}

/// Reads a request of EAP, and answers it as the peer of EAP-AKA' (TS 24.501 §5.4.1.2.2).
/// `offered` are the key derivation functions of the last genuine challenge of this
/// authentication, if there was one.
pub(crate) fn react(
    sim: &mut SimCard,
    supi: Supi,
    network: Plmn,
    request: &Packet,
    abba: &[u8],
    offered: &mut Option<Vec<u16>>,
) -> EapReaction {
    let id = request.identifier();
    let refuse = |response, reason| EapReaction::Refuse { response, reason };
    let not_accepted = || refuse(eap::authentication_reject(id), EapRefusal::NotAccepted);
    let unusable = || refuse(eap::client_error(id), EapRefusal::Unusable);
    let challenge = match eap::Message::read(request) {
        Ok(eap::Message::ChallengeRequest(challenge)) => challenge,
        Ok(eap::Message::NotificationRequest(_)) => {
            // The authentication has failed, and the next one starts anew.
            *offered = None;
            return EapReaction::Respond(eap::notification_response(id));
        }
        Err(Unreadable::OtherMethod) if request.is_request() => {
            return EapReaction::Respond(eap::nak(id));
        }
        Err(Unreadable::Malformed) if request.is_request() => return unusable(),
        Ok(_) | Err(_) => return EapReaction::Ignore,
    };
    // Another function counts as a wrong AUTN (RFC 5448 §3.2 and TS 24.501 §5.4.1.2.2.12). So does
    // another network (§5.4.1.2.2.4).
    let network = ServingNetworkName::from(network).to_string();
    if !starts_with_ours(&challenge.kdfs) || challenge.network != network.as_bytes() {
        return not_accepted();
    }
    // The network may not change its offer (RFC 5448 §3.2).
    if (offered.as_ref()).is_some_and(|before| *before != challenge.kdfs) {
        return unusable();
    }
    let autn = Autn::new(challenge.autn);
    let Accepted { res, ck, ik } = match sim.check(&challenge.rand, &autn) {
        Ok(accepted) => accepted,
        Err(Refused::WrongCode) => return not_accepted(),
        Err(Refused::WrongNumber { auts }) => {
            let response = eap::synchronization_failure(id, auts, &challenge.kdfs);
            *offered = Some(challenge.kdfs);
            return refuse(response, EapRefusal::WrongSequenceNumber);
        }
    };
    if autn.amf[0] & SEPARATION_BIT == 0 {
        return not_accepted();
    }
    let (ck, ik) = CkPrime::derive(&ck, &ik, &network, autn.hidden_sqn).expect(FITS);
    let EapKeys { k_aut, k_ausf } = EapKeys::derive(&ck, &ik, &supi.without_prefix());
    if !request.is_authentic(&k_aut) {
        return unusable();
    }
    *offered = Some(challenge.kdfs);
    EapReaction::Accept {
        response: eap::challenge_response(id, &res, &k_aut),
        k_amf: k_amf(&k_ausf, supi, &network, abba),
    }
}

/// Whether the network would like best the key derivation function that we have, and offers none
/// twice (RFC 5448 §3.2). If another one comes first, we could ask for ours there, but in 5G that
/// counts as a wrong AUTN (TS 24.501 §5.4.1.2.2.12).
fn starts_with_ours(kdfs: &[u16]) -> bool {
    let mut seen = BTreeSet::new();
    kdfs.first() == Some(&KDF) && kdfs.iter().all(|kdf| seen.insert(kdf))
}
