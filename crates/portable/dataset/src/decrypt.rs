//! Reads what phones and the AMF say to each other, for a copy of N1 that needs no keys.

use std::collections::BTreeMap;

use rusty_core_codec::nas::{Message, NasContainer, Pdu, ProtectedMessage, SecurityHeader};
use rusty_core_crypto::{
    Direction, NasAlgorithm, NasCount,
    key::{KNasEnc, KNasInt, NasMac},
};
use rusty_core_node::NodeId;

use crate::keys::Authentication;

/// Follows the keys of every phone and opens its messages.
///
/// It watches from outside and changes nothing. A message says neither its keys nor its whole
/// count, so this tries the ones that are possible until the code in the message is right.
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
        /// How it was protected.
        header: SecurityHeader,
        /// The lowest eight bits of its count, which were in the envelope.
        sequence_number: u8,
    },
    /// The same octets, because no key of the phone fits.
    Unreadable,
}

struct Keys {
    encryption: KNasEnc,
    integrity: KNasInt,
    /// How often the sequence number started again, as in the last message uplink and downlink.
    overflows: [u16; 2],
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
            encryption: authentication.k_nas_enc.clone(),
            integrity: authentication.k_nas_int.clone(),
            overflows: [0; 2],
        };
        self.challenges.insert(authentication.rand, keys);
    }

    /// Opens a message between a phone and the AMF. It has to get all of them, in order.
    pub(crate) fn open(&mut self, phone: NodeId, direction: Direction, octets: &[u8]) -> Copy {
        let message = match Pdu::decode(octets) {
            Ok(Pdu::Protected(message)) => message,
            Ok(Pdu::Plain(plain)) => {
                self.challenge(phone, plain);
                return Copy::Same;
            }
            Err(_) => return Copy::Same,
        };
        let keys = self.phones.get_mut(&phone).into_iter().flatten().rev();
        let found = keys.into_iter().find_map(|keys| {
            let count = keys.count(direction, &message)?;
            Some((&*keys, count))
        });
        let Some((keys, count)) = found else {
            return Copy::Unreadable;
        };
        let decipher = |octets: &mut [u8]| match self.ciphering {
            NasAlgorithm::Null => {}
            NasAlgorithm::Aes => keys.encryption.apply_nea2(count, direction, octets),
        };
        let mut payload = message.payload().to_vec();
        if message.header().is_ciphered() {
            decipher(&mut payload);
            // The network can also challenge a phone that has keys.
            self.challenge(phone, &payload);
        } else if let Some(container) = container(&mut payload) {
            decipher(container);
        } else {
            return Copy::Same;
        }
        Copy::Opened {
            octets: payload,
            header: message.header(),
            sequence_number: message.sequence_number(),
        }
    }

    /// Gives a phone the keys of the challenge that it gets, if the message is one.
    fn challenge(&mut self, phone: NodeId, message: &[u8]) {
        if let Ok(Message::AuthenticationRequest(request)) = Message::decode(message)
            && let Some(keys) = self.challenges.remove(&request.rand)
        {
            self.phones.entry(phone).or_default().push(keys);
        }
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
            let code = self.integrity.nia2(count, direction, message.covered());
            (code == NasMac::from_bytes(message.code())).then(|| {
                *last = overflow;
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
        AuthenticationRequest, DeregistrationAccept, KeySet, MobileIdentity, RegistrationKind,
        RegistrationRequest, SecurityContext, Side,
    };
    use rusty_core_crypto::key::KAmf;
    use rusty_core_node::NodeId;

    const RAND: [u8; 16] = [7; 16];

    fn phone() -> NodeId {
        NodeId::new(1, 0)
    }

    fn keys(k_amf: &KAmf) -> Keys {
        Keys {
            encryption: KNasEnc::derive(k_amf, NasAlgorithm::Aes),
            integrity: KNasInt::derive(k_amf, NasAlgorithm::Aes),
            overflows: [0; 2],
        }
    }

    fn challenge(rand: [u8; 16]) -> Message {
        let request = AuthenticationRequest {
            key_set: KeySet::native(0).unwrap(),
            abba: vec![0; 2],
            rand,
            autn: [0; 16],
        };
        request.into()
    }

    /// A phone that got its first keys, and what both sides protect their messages with.
    fn connected() -> (Decrypter, [SecurityContext; 2]) {
        let k_amf = KAmf::from_bytes([1; 32]);
        let mut decrypter = Decrypter::new(NasAlgorithm::Aes);
        decrypter.challenges.insert(RAND, keys(&k_amf));
        let request = challenge(RAND).encode().unwrap();
        let copy = decrypter.open(phone(), Direction::Downlink, &request);
        assert_eq!(copy, Copy::Same);
        let sides = [Side::Phone, Side::Network];
        let sides = sides.map(|side| SecurityContext::new(side, &k_amf, NasAlgorithm::Aes));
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
                header: SecurityHeader::IntegrityCiphered,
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
        decrypter.challenges.insert([8; 16], keys(&k_amf));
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

    /// No phone sends such a request yet, because none asks for slices.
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
