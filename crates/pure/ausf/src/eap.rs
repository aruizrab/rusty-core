//! The home network's side of EAP-AKA' (RFC 4187, RFC 5448 and TS 33.501 §6.1.3.1), without
//! the messages around it.

use alloc::{string::ToString, vec::Vec};

use rusty_core_codec::{
    eap::{self, ChallengeRequest, KDF, Message, Packet},
    sbi::{Resynchronization, nudm::EapVector},
};
use rusty_core_crypto::{
    EapKeys,
    key::{KAusf, KAut, Res, exposed},
};
use rusty_core_types::{ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

/// A conversation with a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Conversation {
    /// The number of the last request.
    identifier: u8,
    stage: Stage,
    /// Whether the sequence number was corrected. Once has to be enough.
    is_corrected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    /// The phone has a challenge.
    Challenged {
        rand: [u8; 16],
        /// The right answer.
        #[serde(with = "exposed")]
        xres: Res,
        /// Protects the answer.
        #[serde(with = "exposed")]
        k_aut: KAut,
    },
    /// The UDM was asked for a challenge with another sequence number.
    Correcting,
    /// The phone was told that it is not authenticated, and has to say that it read that.
    Failed,
}

/// What follows from the response of a phone.
pub(crate) enum Verdict {
    /// The phone is genuine.
    Success,
    /// The authentication ends here.
    Failure,
    /// The phone gets another request, after which the authentication ends.
    Notify(Packet),
    /// The phone needs a challenge with another sequence number.
    Correct(Resynchronization),
    /// This is not the answer to the last request, such as a copy of an older one. The one that
    /// counts can still come.
    Discard,
}

impl Conversation {
    /// Starts with a challenge. Its request is the first of the conversation, with this number.
    pub(crate) fn start(
        identifier: u8,
        vector: EapVector,
        network: ServingNetworkName,
        supi: Supi,
    ) -> (Self, Packet, KAusf) {
        let mut conversation = Self {
            identifier,
            stage: Stage::Failed,
            is_corrected: false,
        };
        let (packet, k_ausf) = conversation.challenge(vector, network, supi);
        (conversation, packet, k_ausf)
    }

    /// Goes on with the challenge that [`Verdict::Correct`] asked for.
    pub(crate) fn go_on(
        &mut self,
        vector: EapVector,
        network: ServingNetworkName,
        supi: Supi,
    ) -> (Packet, KAusf) {
        // Each request has another number than the one before (RFC 3748 §4.1).
        self.identifier = self.identifier.wrapping_add(1);
        self.challenge(vector, network, supi)
    }

    /// TS 33.501 §6.1.3.1, step 3, and TS 24.501 §5.4.1.2.2.2.
    fn challenge(
        &mut self,
        vector: EapVector,
        network: ServingNetworkName,
        supi: Supi,
    ) -> (Packet, KAusf) {
        let EapVector {
            challenge,
            xres,
            ck_prime,
            ik_prime,
        } = vector;
        let EapKeys { k_aut, k_ausf } =
            EapKeys::derive(&ck_prime, &ik_prime, &supi.without_prefix());
        let request = ChallengeRequest {
            rand: challenge.rand,
            autn: challenge.autn,
            kdfs: Vec::from([KDF]),
            network: network.to_string().into_bytes(),
        };
        let packet = request.packet(self.identifier, &k_aut);
        self.stage = Stage::Challenged {
            rand: challenge.rand,
            xres,
            k_aut,
        };
        (packet, k_ausf)
    }

    /// Whether the phone was already told that it is not authenticated.
    pub(crate) const fn has_failed(&self) -> bool {
        matches!(self.stage, Stage::Failed)
    }

    pub(crate) fn success(&self) -> Packet {
        eap::success(self.identifier)
    }

    pub(crate) fn failure(&self) -> Packet {
        eap::failure(self.identifier)
    }

    /// Reads a response.
    pub(crate) fn judge(&mut self, packet: &Packet) -> Verdict {
        // RFC 3748 §4.1.
        if !packet.is_response_to(self.identifier) {
            return Verdict::Discard;
        }
        let (rand, xres, k_aut) = match &self.stage {
            Stage::Challenged { rand, xres, k_aut } => (rand, xres, k_aut),
            // The last request has its answer, and the next one was not sent yet.
            Stage::Correcting => return Verdict::Discard,
            // Whatever the phone says to a notification, this comes next (RFC 4187 §6.1).
            Stage::Failed => return Verdict::Failure,
        };
        match Message::read(packet).ok() {
            // Both compare in constant time.
            Some(Message::ChallengeResponse { res, kdfs })
                if packet.is_authentic(k_aut) && res == *xres && fits_offer(&kdfs) =>
            {
                Verdict::Success
            }
            // The only two answers after which a failure may come right away (RFC 4187 §6.3.3).
            Some(Message::AuthenticationReject | Message::ClientError(_)) => Verdict::Failure,
            Some(Message::SynchronizationFailure { auts, kdfs })
                if fits_offer(&kdfs) && !self.is_corrected =>
            {
                let rand = *rand;
                self.stage = Stage::Correcting;
                self.is_corrected = true;
                Verdict::Correct(Resynchronization { rand, auts })
            }
            // A wrong answer, or none at all (RFC 4187 §6.3.2).
            _ => {
                self.stage = Stage::Failed;
                self.identifier = self.identifier.wrapping_add(1);
                Verdict::Notify(eap::failure_notification(self.identifier))
            }
        }
    }
}

/// Whether a phone says that it was offered what we offered, so that nobody can change that on
/// the way (RFC 5448 §3.2).
///
/// A phone has to say so with a wrong sequence number, and not when it answers the challenge.
/// UERANSIM does it the other way round. Both are safe as long as we offer only one function,
/// because then there is no weaker one that somebody could make a phone choose.
fn fits_offer(kdfs: &[u16]) -> bool {
    kdfs.is_empty() || kdfs == [KDF]
}
