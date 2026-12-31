//! Reads what phones and the AMF say to each other, for a copy of N1 that needs no keys.

use rusty_core_codec::{
    eap,
    nas::{AuthenticationChallenge, Message, NasContainer, Pdu, ProtectedMessage, SecurityHeader},
};
use rusty_core_crypto::{Direction, NasAlgorithm, NasCount, key::NasMac};
use rusty_core_node::NodeId;
use rusty_core_types::collections::BTreeMap;

use crate::keys::Authentication;

/// What a message starts with that is not in a security envelope (TS 24.501 §9.1.1): the protocol,
/// which is mobility management, and no security header.
const PLAIN: [u8; 2] = [0x7E, 0];

/// How many keys of a phone to remember that no message was protected with yet. A phone that floods
/// the network gets new ones all the time and never uses them. One is enough unless messages
/// overtake each other.
const MAX_UNUSED: usize = 4;

/// Follows the keys of every phone and opens its messages.
///
/// It watches from outside and changes nothing. A message says neither its keys nor its whole
/// count, so this tries the ones that are possible until the code in the message is right.
#[derive(Clone)]
pub(crate) struct Decrypter {
    ciphering: NasAlgorithm,
    /// Keys of challenges that no phone has got yet, by RAND.
    challenges: BTreeMap<[u8; 16], Keys>,
    /// The keys of each phone, the latest last. Old ones stay, because a phone may go back to
    /// them after an authentication that fails, and one that misbehaves sends old messages again.
    phones: BTreeMap<NodeId, Vec<Keys>>,
}

/// What is in the copy instead of a message.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Copy {
    /// The same octets, because nothing in them is encrypted.
    Same,
    /// The message without its envelope and without encryption.
    Opened {
        octets: Vec<u8>,
        /// Whether something in it was encrypted. Never with the null algorithm.
        was_encrypted: bool,
        /// The type of its security header, as it was sent. It can be wrong.
        header: u8,
        /// The lowest eight bits of its count, which were in the envelope.
        sequence_number: u8,
    },
    /// The same octets, because no key of the phone fits.
    Unreadable,
}

#[derive(Clone)]
struct Keys {
    authentication: Authentication,
    /// Whether a message was protected with them.
    are_used: bool,
    /// How often the sequence number started again, as in the last message uplink and downlink.
    overflows: [u16; 2],
}

impl Copy {
    /// What somebody who reads the copy has to know about the message.
    pub(crate) fn comment(&self) -> Option<String> {
        match self {
            Self::Same => None,
            Self::Opened {
                octets: _,
                was_encrypted,
                header,
                sequence_number,
            } => {
                let what = if *was_encrypted { "decrypted, " } else { "" };
                Some(format!(
                    "{what}without its security header, which had type {header} and sequence \
                     number {sequence_number}"
                ))
            }
            Self::Unreadable => Some("as it was sent, because no key of the phone fits".to_owned()),
        }
    }
}

impl Decrypter {
    pub(crate) fn new(ciphering: NasAlgorithm) -> Self {
        Self {
            ciphering,
            challenges: BTreeMap::new(),
            phones: BTreeMap::new(),
        }
    }

    /// Learns the keys that a phone will have if it accepts a challenge.
    pub(crate) fn authentication(&mut self, authentication: &Authentication) {
        let keys = Keys {
            authentication: authentication.clone(),
            are_used: false,
            overflows: [0; 2],
        };
        self.challenges.insert(authentication.rand, keys);
    }

    /// All that can still matter, in the order in which they happened.
    pub(crate) fn authentications(&self) -> Vec<&Authentication> {
        let of_phones = self.phones.values().flatten();
        let all = of_phones.chain(self.challenges.values());
        let mut all: Vec<_> = all.map(|keys| &keys.authentication).collect();
        all.sort_by_key(|authentication| authentication.event);
        all
    }

    /// Opens a message between a phone and the AMF. It has to get all of them, in order.
    ///
    /// The code covers neither of the first two octets (TS 24.501 §4.4.3.3), so a fault can change
    /// the type of the header, and the code is still right. So this believes the code and what is
    /// inside, and not the type.
    pub(crate) fn open(&mut self, phone: NodeId, direction: Direction, octets: &[u8]) -> Copy {
        let sent = Pdu::decode(octets);
        let mut ciphered = octets.to_vec();
        if let Some(start) = ciphered.first_chunk_mut() {
            *start = [PLAIN[0], SecurityHeader::IntegrityCiphered as u8];
        }
        if let Ok(Pdu::Protected(message)) = Pdu::decode(&ciphered)
            && let Some((keys, count)) = self.keys(phone, direction, &message)
        {
            let decipher = |octets: &mut [u8]| match self.ciphering {
                NasAlgorithm::Null => {}
                NasAlgorithm::Aes => keys
                    .authentication
                    .k_nas_enc
                    .apply_nea2(count, direction, octets),
            };
            let claimed = match sent {
                Ok(Pdu::Protected(sent)) => Some(sent.header()),
                Ok(Pdu::Plain(_)) | Err(_) => None,
            };
            let payload = message.payload().to_vec();
            let mut deciphered = payload.clone();
            decipher(&mut deciphered);
            let says_ciphered = claimed.is_none_or(SecurityHeader::is_ciphered);
            let was_ciphered = match [&payload, &deciphered].map(|it| it.starts_with(&PLAIN)) {
                [true, false] => false,
                [false, true] => true,
                // Without encryption, both are the same. Else a phone protected something that is
                // no message.
                [true, true] | [false, false] => says_ciphered,
            };
            let mut inside = if was_ciphered { deciphered } else { payload };
            let had_container = !was_ciphered && {
                let container = container(&mut inside);
                container.map(decipher).is_some()
            };
            // The network can also challenge a phone that has keys.
            self.challenge(phone, &inside);
            let is_right = claimed.is_some_and(|header| header.is_ciphered() == was_ciphered);
            if is_right && !was_ciphered && !had_container {
                return Copy::Same;
            }
            return Copy::Opened {
                octets: inside,
                was_encrypted: self.ciphering != NasAlgorithm::Null
                    && (was_ciphered || had_container),
                header: octets[1] & 0x0F,
                sequence_number: message.sequence_number(),
            };
        }
        match sent {
            Ok(Pdu::Protected(_)) => Copy::Unreadable,
            Ok(Pdu::Plain(plain)) => {
                self.challenge(phone, plain);
                Copy::Same
            }
            Err(_) => Copy::Same,
        }
    }

    /// The keys and the count that a message was protected with, if the phone has them.
    fn keys(
        &mut self,
        phone: NodeId,
        direction: Direction,
        message: &ProtectedMessage<'_>,
    ) -> Option<(Keys, NasCount)> {
        let mut keys = self.phones.get_mut(&phone)?.iter_mut().rev();
        keys.find_map(|keys| {
            let count = keys.count(direction, message)?;
            Some((keys.clone(), count))
        })
    }

    /// Gives a phone the keys of the challenge that it gets, if the message is one.
    fn challenge(&mut self, phone: NodeId, message: &[u8]) {
        if let Ok(Message::AuthenticationRequest(request)) = Message::decode(message)
            && let Some(rand) = rand(&request.challenge)
            && let Some(keys) = self.challenges.remove(&rand)
        {
            let all = self.phones.entry(phone).or_default();
            all.push(keys);
            let mut unused = all.iter().rev().filter(|keys| !keys.are_used);
            let forgotten = unused.nth(MAX_UNUSED).map(|keys| keys.authentication.rand);
            all.retain(|keys| Some(keys.authentication.rand) != forgotten);
        }
    }
}

/// What tells a challenge from all others. `None` if this is not one, but something else that EAP
/// has to say.
fn rand(challenge: &AuthenticationChallenge) -> Option<[u8; 16]> {
    match challenge {
        AuthenticationChallenge::FiveGAka(challenge) => Some(challenge.rand),
        AuthenticationChallenge::Eap(packet) => match eap::Message::read(packet) {
            Ok(eap::Message::ChallengeRequest(challenge)) => Some(challenge.rand),
            _ => None,
        },
    }
}

impl Keys {
    /// The whole count of a message, if it was protected with these keys.
    fn count(&mut self, direction: Direction, message: &ProtectedMessage<'_>) -> Option<NasCount> {
        let last = &mut self.overflows[direction as usize];
        // Usually the number goes up. It starts again after 255, and a repeated message can be from
        // before that.
        let possible = [Some(*last), last.checked_add(1), last.checked_sub(1)];
        possible.into_iter().flatten().find_map(|overflow| {
            let count = NasCount::new(overflow, message.sequence_number());
            let code = self
                .authentication
                .k_nas_int
                .nia2(count, direction, message.covered());
            (code == NasMac::from_bytes(message.code())).then(|| {
                *last = overflow;
                self.are_used = true;
                count
            })
        })
    }
}

/// The encrypted part of a message that starts a connection. The network must know who sent it
/// before it can decipher anything, so the rest is not encrypted (TS 24.501 §4.4.6).
fn container(message: &mut [u8]) -> Option<&mut [u8]> {
    let Ok(Message::RegistrationRequest(request)) = Message::decode(message) else {
        return None;
    };
    let NasContainer(container) = request.container?;
    let mut parts = message.windows(container.len().max(1));
    let start = parts.position(|part| part == container)?;
    message.get_mut(start..start + container.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_core_codec::nas::{
        Algorithm, AuthenticationRequest, DeregistrationAccept, KeySet, MobileIdentity,
        RegistrationKind, RegistrationRequest, SecurityContext, SecurityModeCommand, Side,
        UeSecurityCapability,
    };
    use rusty_core_codec::sbi::Challenge;
    use rusty_core_crypto::key::{KAmf, KAusf, KNasEnc, KNasInt, KSeaf};
    use rusty_core_node::{EventId, NodeId};

    const RAND: [u8; 16] = [7; 16];

    fn phone() -> NodeId {
        NodeId::new(1, 0)
    }

    fn keys(challenge: [u8; 16], k_amf: &KAmf) -> Keys {
        Keys {
            authentication: Authentication {
                event: EventId::default(),
                supi: "imsi-999700000000001".parse().unwrap(),
                rand: challenge,
                k_ausf: KAusf::from_bytes([0; 32]),
                k_seaf: KSeaf::from_bytes([0; 32]),
                k_amf: k_amf.clone(),
                k_nas_enc: KNasEnc::derive(k_amf, NasAlgorithm::Aes),
                k_nas_int: KNasInt::derive(k_amf, NasAlgorithm::Aes),
            },
            are_used: false,
            overflows: [0; 2],
        }
    }

    fn challenge(rand: [u8; 16]) -> Message {
        let request = AuthenticationRequest {
            key_set: KeySet::native(0).unwrap(),
            abba: vec![0; 2],
            challenge: AuthenticationChallenge::FiveGAka(Challenge {
                rand,
                autn: [0; 16],
            }),
        };
        request.into()
    }

    /// A phone that got its first keys, and what both sides protect their messages with.
    fn connected() -> (Decrypter, [SecurityContext; 2]) {
        connected_with(NasAlgorithm::Aes)
    }

    fn connected_with(ciphering: NasAlgorithm) -> (Decrypter, [SecurityContext; 2]) {
        let k_amf = KAmf::from_bytes([1; 32]);
        let mut decrypter = Decrypter::new(ciphering);
        decrypter.challenges.insert(RAND, keys(RAND, &k_amf));
        let request = challenge(RAND).encode().unwrap();
        let copy = decrypter.open(phone(), Direction::Downlink, &request);
        assert_eq!(copy, Copy::Same);
        let sides = [Side::Phone, Side::Network];
        let sides = sides.map(|side| SecurityContext::new(side, &k_amf, ciphering));
        (decrypter, sides)
    }

    fn octets(copy: Copy) -> Vec<u8> {
        match copy {
            Copy::Opened { octets, .. } => octets,
            Copy::Same | Copy::Unreadable => panic!("{copy:?}"),
        }
    }

    #[test]
    fn a_count_may_start_again_and_an_old_message_may_come_again() {
        let (mut decrypter, [mut sender, _]) = connected();
        let message = Message::from(DeregistrationAccept);
        let plain = message.encode().unwrap();
        let sent: Vec<_> = (0..600)
            .map(|_| sender.protect(&message).unwrap())
            .collect();
        for octets in &sent {
            let copy = decrypter.open(phone(), Direction::Uplink, octets);
            let expected = Copy::Opened {
                octets: plain.clone(),
                was_encrypted: true,
                header: SecurityHeader::IntegrityCiphered as u8,
                sequence_number: octets[6],
            };
            assert_eq!(copy, expected);
        }
        // From before the number started again, and then the next one.
        let next = sender.protect(&message).unwrap();
        for again in [&sent[500], &next] {
            let copy = decrypter.open(phone(), Direction::Uplink, again);
            assert_eq!(super::tests::octets(copy), plain);
        }
    }

    #[test]
    fn new_keys_can_come_in_an_encrypted_message() {
        let (mut decrypter, [mut old, mut network]) = connected();
        let k_amf = KAmf::from_bytes([2; 32]);
        decrypter.challenges.insert([8; 16], keys([8; 16], &k_amf));
        let request = network.protect(&challenge([8; 16])).unwrap();
        decrypter.open(phone(), Direction::Downlink, &request);

        let mut new = SecurityContext::new(Side::Phone, &k_amf, NasAlgorithm::Aes);
        let message = Message::from(DeregistrationAccept);
        for sender in [&mut new, &mut old] {
            let sent = sender.protect(&message).unwrap();
            let copy = decrypter.open(phone(), Direction::Uplink, &sent);
            assert_eq!(octets(copy), message.encode().unwrap());
        }
    }

    #[test]
    fn keys_that_no_message_uses_are_forgotten() {
        let (mut decrypter, [mut old, _]) = connected();
        let sent = old.protect(&DeregistrationAccept.into()).unwrap();
        decrypter.open(phone(), Direction::Uplink, &sent);
        for number in 10..20 {
            let rand = [number; 16];
            let k_amf = KAmf::from_bytes([number; 32]);
            decrypter.challenges.insert(rand, keys(rand, &k_amf));
            let request = challenge(rand).encode().unwrap();
            decrypter.open(phone(), Direction::Downlink, &request);
        }
        let left: Vec<_> = decrypter.phones[&phone()]
            .iter()
            .map(|keys| keys.authentication.rand[0])
            .collect();
        assert_eq!(left, [RAND[0], 16, 17, 18, 19]);
    }

    #[test]
    fn the_part_of_a_request_that_is_encrypted_is_opened() {
        let (mut decrypter, [mut sender, _]) = connected();
        let request = RegistrationRequest {
            kind: RegistrationKind::Initial,
            follow_on: false,
            key_set: KeySet::native(0),
            identity: MobileIdentity::Guti("5g-guti-9997001004100000001".parse().unwrap()),
            security_capability: None,
            requested_slices: Some(vec!["1".parse().unwrap()]),
            reads_extended_refusals: false,
            sessions: None,
            container: None,
        };
        let sent = sender.protect_initial(request.clone()).unwrap();
        let copy = octets(decrypter.open(phone(), Direction::Uplink, &sent));

        let whole = Message::from(request.clone()).encode().unwrap();
        let container = Some(NasContainer(whole));
        let expected = RegistrationRequest {
            container,
            ..request.cleartext()
        };
        assert_eq!(Message::decode(&copy).unwrap(), expected.into());
    }

    /// The code does not cover the type, so a fault can change it alone.
    #[test]
    fn a_wrong_header_type_deceives_nobody() {
        deceive(NasAlgorithm::Aes);
        deceive(NasAlgorithm::Null);
    }

    fn deceive(ciphering: NasAlgorithm) {
        let (mut decrypter, [mut sender, mut network]) = connected_with(ciphering);
        let request = RegistrationRequest {
            kind: RegistrationKind::Initial,
            follow_on: false,
            key_set: KeySet::native(0),
            identity: MobileIdentity::Guti("5g-guti-9997001004100000001".parse().unwrap()),
            security_capability: None,
            requested_slices: None,
            reads_extended_refusals: false,
            sessions: None,
            container: None,
        };
        let command = SecurityModeCommand {
            ciphering: ciphering.into(),
            integrity: Algorithm::Aes,
            key_set: KeySet::native(0).unwrap(),
            replayed_capability: UeSecurityCapability::nr(0xA0, 0x20),
            resend_request: false,
            eap: None,
        };
        let messages = [
            (
                Direction::Uplink,
                DeregistrationAccept.into(),
                sender.protect(&DeregistrationAccept.into()),
            ),
            (
                Direction::Uplink,
                request.clone().into(),
                sender.protect_initial(request),
            ),
            (
                Direction::Downlink,
                command.clone().into(),
                network.protect(&command.into()),
            ),
        ];
        for (direction, message, sent) in messages {
            let sent = sent.unwrap();
            let was_encrypted = ciphering == NasAlgorithm::Aes && matches!(sent[1], 2 | 4);
            for header in (0..16).filter(|header| *header != sent[1]) {
                let mut changed = sent.clone();
                changed[1] = header;
                let copy = decrypter.open(phone(), direction, &changed);
                if copy == Copy::Same {
                    // Wireshark reads it as well as the right one.
                    assert!(matches!(header, 1 | 3) && !was_encrypted, "{header}");
                } else {
                    let expected = Copy::Opened {
                        octets: Message::encode(&message).unwrap(),
                        was_encrypted,
                        header,
                        sequence_number: sent[6],
                    };
                    assert_eq!(copy, expected, "{header}");
                    let comment = copy.comment().unwrap();
                    assert_eq!(comment.contains("decrypted"), was_encrypted, "{comment}");
                    let ending = format!("which had type {header} and sequence number {}", sent[6]);
                    assert!(comment.ends_with(&ending), "{comment}");
                }
            }
        }
    }

    #[test]
    fn what_no_key_fits_stays_as_it_is() {
        let (mut decrypter, [mut sender, _]) = connected();
        let mut sent = sender.protect(&DeregistrationAccept.into()).unwrap();
        let other = NodeId::new(2, 0);
        let copy = decrypter.open(other, Direction::Uplink, &sent);
        assert_eq!(copy, Copy::Unreadable);
        let copy = decrypter.open(phone(), Direction::Downlink, &sent);
        assert_eq!(copy, Copy::Unreadable);
        sent[7] ^= 1;
        let copy = decrypter.open(phone(), Direction::Uplink, &sent);
        assert_eq!(copy, Copy::Unreadable);
        assert_eq!(
            decrypter.open(phone(), Direction::Uplink, &[1, 2]),
            Copy::Same
        );
    }
}
