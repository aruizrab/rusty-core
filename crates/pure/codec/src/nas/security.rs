//! What two sides share once a phone is authenticated, and how it protects their
//! messages (TS 24.501 §4.4).

use alloc::vec::Vec;
use core::fmt;

use rusty_core_crypto::{
    Direction, NasAlgorithm, NasCount,
    key::{KAmf, KNasEnc, KNasInt, NasMac},
};
use serde::{Deserialize, Serialize};

use super::{
    Algorithm, DecodeError, DeregistrationRequest, EncodeError, Message, NasContainer, Pdu,
    ProtectedMessage, RegistrationRequest, SecurityHeader, ServiceRequest, envelope,
};

/// Which end of the connection a [`SecurityContext`] belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    /// The phone, which sends uplink.
    Phone,
    /// The AMF, which sends downlink.
    Network,
}

impl Side {
    const fn sends(self) -> Direction {
        match self {
            Self::Phone => Direction::Uplink,
            Self::Network => Direction::Downlink,
        }
    }

    const fn receives(self) -> Direction {
        match self {
            Self::Phone => Direction::Downlink,
            Self::Network => Direction::Uplink,
        }
    }
}

/// One side's keys and message counters for 3GPP access, a 5G NAS security context.
///
/// Integrity is always protected with 128-NIA2. Encryption is 128-NEA2, or NEA0,
/// which leaves messages readable. The other algorithms are not implemented.
///
/// The phone learns the choice of encryption from the Security Mode Command, which
/// is not ciphered. It reads the command, makes a context and lets that check it. The
/// check uses 128-NIA2 whatever the command names, so the phone still has to refuse a
/// command that names another algorithm for integrity:
///
/// ```
/// use rusty_core_codec::nas::{
///     Algorithm, KeySet, Message, Pdu, SecurityContext, SecurityModeCommand, Side,
///     UeSecurityCapability,
/// };
/// use rusty_core_crypto::{NasAlgorithm, key::KAmf};
///
/// let k_amf = KAmf::from_bytes([1; 32]);
/// let command = Message::from(SecurityModeCommand {
///     ciphering: NasAlgorithm::Aes.into(),
///     integrity: Algorithm::Aes,
///     key_set: KeySet::native(0).unwrap(),
///     replayed_capability: UeSecurityCapability::nr(0xA0, 0x20),
///     resend_request: false,
///     eap: None,
/// });
/// let mut network = SecurityContext::new(Side::Network, &k_amf, NasAlgorithm::Aes);
/// let octets = network.protect(&command)?;
///
/// let Pdu::Protected(envelope) = Pdu::decode(&octets)? else { panic!() };
/// let Message::SecurityModeCommand(claimed) = Message::decode(envelope.payload())? else {
///     panic!()
/// };
/// let ciphering = claimed.ciphering.try_into()?;
/// let mut phone = SecurityContext::new(Side::Phone, &k_amf, ciphering);
/// assert_eq!(phone.open(&octets)?, command);
/// // A second copy is refused.
/// assert!(phone.open(&octets).is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// It serializes with its keys, so that a snapshot is complete. Never put it in an
/// event or an API response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityContext {
    side: Side,
    ciphering: NasAlgorithm,
    #[serde(with = "rusty_core_crypto::key::exposed")]
    k_nas_enc: KNasEnc,
    #[serde(with = "rusty_core_crypto::key::exposed")]
    k_nas_int: KNasInt,
    /// For the next message to send.
    next_sent: Counter,
    /// The lowest that a received message may have.
    next_received: Counter,
}

impl SecurityContext {
    /// How many counts are left when [`needs_new_keys`](Self::needs_new_keys) begins to ask
    /// for new keys. Our choice.
    pub const RENEW_AT: u32 = 1024;

    /// How many of the last messages that this side sent [`open_own`](Self::open_own) can read. A message has only the
    /// last eight bits of its count (TS 24.501 §4.4.3.1).
    pub const OWN: usize = 256;

    /// Derives the keys and starts both counters at zero.
    ///
    /// Do this once for each `K_AMF`, right after the authentication that made it.
    /// Starting to count again with the same keys would reveal what is encrypted
    /// (TS 33.501 §6.4.5). So a phone keeps its context when a Security Mode Command
    /// arrives again.
    #[must_use]
    pub fn new(side: Side, k_amf: &KAmf, ciphering: NasAlgorithm) -> Self {
        let (k_nas_enc, k_nas_int) = k_amf.nas_keys(ciphering, NasAlgorithm::Aes);
        Self {
            side,
            ciphering,
            k_nas_enc,
            k_nas_int,
            next_sent: Counter::default(),
            next_received: Counter::default(),
        }
    }

    /// Encodes and protects a message, in the way that its type requires.
    ///
    /// The message that starts a connection needs [`protect_initial`](Self::protect_initial)
    /// instead.
    ///
    /// Call it again to send a message again, because each transmission needs a
    /// count of its own (TS 24.501 §4.4.3.1).
    ///
    /// # Errors
    ///
    /// If the message cannot be sent. No count is used up then.
    pub fn protect(&mut self, message: &Message) -> Result<Vec<u8>, ProtectError> {
        let payload = message.encode().map_err(ProtectError::Encode)?;
        self.protect_encoded(required_header(message), payload)
    }

    /// Protects octets that need not be a message. A phone that misbehaves can do that,
    /// because it has the keys, and the network has to cope with it.
    ///
    /// # Errors
    ///
    /// If every count is used up.
    pub fn protect_anything(
        &mut self,
        header: SecurityHeader,
        octets: Vec<u8>,
    ) -> Result<Vec<u8>, ProtectError> {
        self.protect_encoded(header, octets)
    }

    fn protect_encoded(
        &mut self,
        header: SecurityHeader,
        mut payload: Vec<u8>,
    ) -> Result<Vec<u8>, ProtectError> {
        let count = self.next_sent.current().ok_or(ProtectError::CountsUsedUp)?;
        if header.is_ciphered() {
            self.apply_cipher(count, self.side.sends(), &mut payload);
        }
        Ok(self.seal(header, count, &payload))
    }

    /// Protects the message that starts a connection, by a phone that still has keys
    /// (TS 24.501 §4.4.6).
    ///
    /// The network has to read who sent it before it knows the keys. So the message is
    /// not ciphered, and leaves out what may not be said in the clear. If there is such
    /// a thing, the whole message is inside the container, which is ciphered.
    ///
    /// # Errors
    ///
    /// If the message cannot be sent. No count is used up then.
    pub fn protect_initial(
        &mut self,
        message: impl Into<InitialMessage>,
    ) -> Result<Vec<u8>, ProtectError> {
        let count = self.next_sent.current().ok_or(ProtectError::CountsUsedUp)?;
        let readable = match message.into() {
            InitialMessage::Registration(request) => {
                let mut readable = request.cleartext();
                if readable != request {
                    let whole = Message::from(request).encode();
                    let mut whole = whole.map_err(ProtectError::Encode)?;
                    // The key stream is as long as the request (§4.4.3.4).
                    self.apply_cipher(count, self.side.sends(), &mut whole);
                    readable.container = Some(NasContainer(whole));
                }
                Message::from(readable)
            }
            // Everything in it may be said in the clear (§4.4.6).
            InitialMessage::Deregistration(request) => request.into(),
            InitialMessage::Service(request) => {
                let mut readable = request.cleartext();
                if readable != request {
                    let whole = Message::from(request).encode();
                    let mut whole = whole.map_err(ProtectError::Encode)?;
                    self.apply_cipher(count, self.side.sends(), &mut whole);
                    readable.container = Some(NasContainer(whole));
                }
                readable.into()
            }
        };
        let payload = readable.encode().map_err(ProtectError::Encode)?;
        Ok(self.seal(SecurityHeader::Integrity, count, &payload))
    }

    /// Adds the code and the envelope, and uses up the count. The code covers the
    /// message as it is sent, so ciphering comes first (§4.4.4.1).
    fn seal(&mut self, header: SecurityHeader, count: NasCount, payload: &[u8]) -> Vec<u8> {
        self.next_sent = self.next_sent.next();
        let direction = self.side.sends();
        envelope::protect(header, count.sequence_number(), payload, |covered| {
            *self.k_nas_int.nia2(count, direction, covered).as_bytes()
        })
    }

    /// Reads one of the last 256 messages that this side sent itself, for when it hears that one did not
    /// arrive. Returns its count too. To send it again, [`protect`](Self::protect) it again.
    ///
    /// # Errors
    ///
    /// If it is not such a message.
    pub fn open_own(&self, octets: &[u8]) -> Result<(NasCount, Message), OpenError> {
        let Ok(Pdu::Protected(message)) = Pdu::decode(octets) else {
            return Err(OpenError::NotProtected);
        };
        let count = self.next_sent.latest_before(message.sequence_number());
        let count = count.ok_or(OpenError::NotAuthentic)?;
        let direction = self.side.sends();
        self.check(count, direction, &message)?;
        let decoded = self.read(count, direction, &message)?;
        Ok((count, decoded))
    }

    /// Checks, deciphers and decodes what arrived.
    ///
    /// Use it for everything that arrives once messages are protected, because it
    /// also refuses a message without protection (TS 24.501 §4.4.4.2 and §4.4.4.3).
    /// Any error means that the message must be discarded. Only an authentic one
    /// that cannot be decoded has an [`answer`](OpenError::answer).
    ///
    /// An authentic message uses up its count even if it is refused for another reason
    /// (§4.4.3.3). The code does not cover the header type, so someone who changes that
    /// on the way makes the message lost, as if they had dropped it.
    ///
    /// # Errors
    ///
    /// If the message is not authentic, was accepted before, or cannot be decoded.
    pub fn open(&mut self, octets: &[u8]) -> Result<Message, OpenError> {
        let (count, message) = self.verify(octets)?;
        self.read(count, self.side.receives(), &message)
    }

    /// Deciphers and decodes an authentic message.
    fn read(
        &self,
        count: NasCount,
        direction: Direction,
        message: &ProtectedMessage<'_>,
    ) -> Result<Message, OpenError> {
        let mut payload = message.payload().to_vec();
        if message.header().is_ciphered() {
            self.apply_cipher(count, direction, &mut payload);
        }
        let decoded = Message::decode(&payload).map_err(OpenError::Decode)?;
        // The code does not cover the header type.
        if required_header(&decoded) != message.header() {
            return Err(OpenError::WrongProtection);
        }
        Ok(decoded)
    }

    /// Checks the message that starts a connection, and returns the whole message that
    /// the phone made (TS 24.501 §4.4.6).
    ///
    /// After an error, the network can still read the message with [`Pdu::decode`] and
    /// authenticate the phone (§4.4.4.3). A message that is not authentic changes
    /// nothing here.
    ///
    /// # Errors
    ///
    /// If the message is not authentic, was accepted before, cannot be decoded, or is
    /// not protected like [`protect_initial`](Self::protect_initial) does it.
    pub fn open_initial(&mut self, octets: &[u8]) -> Result<InitialMessage, OpenError> {
        let (count, message) = self.verify(octets)?;
        // The code does not cover the header type.
        if message.header() != SecurityHeader::Integrity {
            return Err(OpenError::WrongProtection);
        }
        match Message::decode(message.payload()).map_err(OpenError::Decode)? {
            Message::RegistrationRequest(mut request) => {
                let Some(NasContainer(mut whole)) = request.container.take() else {
                    return Ok(request.into());
                };
                self.apply_cipher(count, self.side.receives(), &mut whole);
                match Message::decode(&whole).map_err(OpenError::Decode)? {
                    Message::RegistrationRequest(request) => Ok(request.into()),
                    _ => Err(OpenError::WrongProtection),
                }
            }
            Message::DeregistrationRequest(request) => Ok(request.into()),
            Message::ServiceRequest(mut request) => {
                let Some(NasContainer(mut whole)) = request.container.take() else {
                    return Ok(request.into());
                };
                self.apply_cipher(count, self.side.receives(), &mut whole);
                match Message::decode(&whole).map_err(OpenError::Decode)? {
                    Message::ServiceRequest(request) => Ok(request.into()),
                    _ => Err(OpenError::WrongProtection),
                }
            }
            _ => Err(OpenError::WrongProtection),
        }
    }

    /// Takes a message apart if it is authentic and new, and uses up its count.
    fn verify<'a>(
        &mut self,
        octets: &'a [u8],
    ) -> Result<(NasCount, ProtectedMessage<'a>), OpenError> {
        let Ok(Pdu::Protected(message)) = Pdu::decode(octets) else {
            return Err(OpenError::NotProtected);
        };
        let counter = self.next_received.estimate(message.sequence_number());
        let count = counter.current().ok_or(OpenError::NotAuthentic)?;
        self.check(count, self.side.receives(), &message)?;
        self.next_received = counter.next();
        Ok((count, message))
    }

    /// Checks the code of a message.
    fn check(
        &self,
        count: NasCount,
        direction: Direction,
        message: &ProtectedMessage<'_>,
    ) -> Result<(), OpenError> {
        let expected = self.k_nas_int.nia2(count, direction, message.covered());
        // Compares in constant time.
        if NasMac::from_bytes(message.code()) == expected {
            Ok(())
        } else {
            Err(OpenError::NotAuthentic)
        }
    }

    /// Whether this is a copy of a message that was accepted before, one of the last 256.
    ///
    /// This changes nothing. A copy is never accepted again (TS 24.501 §4.4.3.2), but the receiver
    /// can tell it from a message that someone forged.
    #[must_use]
    pub fn has_accepted(&self, octets: &[u8]) -> bool {
        let Ok(Pdu::Protected(message)) = Pdu::decode(octets) else {
            return false;
        };
        let count = self.next_received.latest(message.sequence_number());
        count.is_some_and(|count| self.check(count, self.side.receives(), &message).is_ok())
    }

    /// The count of the latest message that was accepted, or `None` before the first.
    ///
    /// `K_gNB` is derived from it, right after the Security Mode Complete or a request
    /// that [`open_initial`](Self::open_initial) accepted (TS 33.501 §6.8.1.2.2).
    #[must_use]
    pub fn last_received(&self) -> Option<NasCount> {
        self.next_received.previous()
    }

    /// The count of the last message that this side protected, if it protected one with these keys.
    /// The phone derives `K_gNB` from it, right after it sent one of the messages that
    /// [`last_received`](Self::last_received) names.
    #[must_use]
    pub fn last_sent(&self) -> Option<NasCount> {
        self.next_sent.previous()
    }

    /// Whether one of the counters gets close to its end. The network should then
    /// authenticate the phone again, because new keys start to count at zero
    /// (TS 24.501 §4.4.3.5).
    ///
    /// How close is our choice, see [`RENEW_AT`](Self::RENEW_AT). An authentication in which
    /// messages are lost and repeated needs far fewer. The sender has to keep other
    /// messages from using them up, see [`sends_left`](Self::sends_left).
    #[must_use]
    pub fn needs_new_keys(&self) -> bool {
        const LIMIT: u32 = Counter::END - SecurityContext::RENEW_AT;
        self.next_sent.0 >= LIMIT || self.next_received.0 >= LIMIT
    }

    /// How many messages this side can still protect with these keys.
    #[must_use]
    pub const fn sends_left(&self) -> u32 {
        Counter::END.saturating_sub(self.next_sent.0)
    }

    /// Encrypts or decrypts, which is one operation.
    fn apply_cipher(&self, count: NasCount, direction: Direction, data: &mut [u8]) {
        match self.ciphering {
            NasAlgorithm::Null => {}
            NasAlgorithm::Aes => self.k_nas_enc.apply_nea2(count, direction, data),
        }
    }
}

/// How a message has to be protected on a connection that is secured, whatever the
/// algorithms are (TS 24.501 §4.4.5, §5.4.2.2 and §5.4.2.3).
///
/// It names every message, so that a new one gets its protection by a decision.
const fn required_header(message: &Message) -> SecurityHeader {
    match message {
        Message::SecurityModeCommand(_) => SecurityHeader::IntegrityNewContext,
        Message::SecurityModeComplete(_) => SecurityHeader::IntegrityCipheredNewContext,
        Message::RegistrationRequest(_)
        | Message::RegistrationAccept(_)
        | Message::RegistrationComplete(_)
        | Message::RegistrationReject(_)
        | Message::DeregistrationRequest(_)
        | Message::DeregistrationAccept(_)
        | Message::NetworkDeregistrationRequest(_)
        | Message::NetworkDeregistrationAccept(_)
        | Message::AuthenticationRequest(_)
        | Message::AuthenticationResponse(_)
        | Message::AuthenticationReject(_)
        | Message::AuthenticationFailure(_)
        | Message::IdentityRequest(_)
        | Message::IdentityResponse(_)
        | Message::SecurityModeReject(_)
        | Message::ServiceRequest(_)
        | Message::ServiceAccept(_)
        | Message::ServiceReject(_)
        | Message::GmmStatus(_)
        | Message::UlNasTransport(_)
        | Message::DlNasTransport(_)
        | Message::ConfigurationUpdateCommand(_)
        | Message::ConfigurationUpdateComplete(_) => SecurityHeader::IntegrityCiphered,
    }
}

/// A message with which a phone can start a connection (TS 24.501 §4.4.6). The control
/// plane service request is not implemented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InitialMessage {
    /// It wants to register.
    Registration(RegistrationRequest),
    /// It wants to leave.
    Deregistration(DeregistrationRequest),
    /// It is registered, and wants to use the network again.
    Service(ServiceRequest),
}

impl From<ServiceRequest> for InitialMessage {
    fn from(request: ServiceRequest) -> Self {
        Self::Service(request)
    }
}

impl From<RegistrationRequest> for InitialMessage {
    fn from(request: RegistrationRequest) -> Self {
        Self::Registration(request)
    }
}

impl From<DeregistrationRequest> for InitialMessage {
    fn from(request: DeregistrationRequest) -> Self {
        Self::Deregistration(request)
    }
}

/// A NAS COUNT that was not used yet. One past the largest means that none is left,
/// because starting again at zero needs new keys (TS 24.501 §4.4.3.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Counter(u32);

impl Counter {
    /// One past the largest count, which has 24 bits (TS 24.501 §4.4.3.1).
    const END: u32 = 1 << 24;

    /// The count, or `None` if they are used up.
    fn current(self) -> Option<NasCount> {
        let [0, high, low, sequence_number] = self.0.to_be_bytes() else {
            return None;
        };
        let overflow = u16::from_be_bytes([high, low]);
        Some(NasCount::new(overflow, sequence_number))
    }

    /// The count before this one, or `None` at the start.
    fn previous(self) -> Option<NasCount> {
        self.0
            .checked_sub(1)
            .and_then(|count| Self(count).current())
    }

    const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// The last count before this one that has this sequence number.
    fn latest_before(self, sequence_number: u8) -> Option<NasCount> {
        let last = self.0.checked_sub(1)?;
        let [.., latest] = last.to_be_bytes();
        let behind = latest.wrapping_sub(sequence_number);
        Self(last.checked_sub(behind.into())?).current()
    }

    /// The first count from this one on that has the sequence number of a message.
    ///
    /// A message that arrives again so gets a higher count than it was sent with,
    /// and its code is wrong (TS 24.501 §4.4.3.1 and §4.4.3.2).
    fn estimate(self, sequence_number: u8) -> Self {
        let [.., expected] = self.0.to_be_bytes();
        let ahead = sequence_number.wrapping_sub(expected);
        Self(self.0.saturating_add(ahead.into()))
    }

    /// The last count before this one that has the sequence number of a message, if there is one.
    fn latest(self, sequence_number: u8) -> Option<NasCount> {
        let last = self.0.checked_sub(1)?;
        let [.., last_number] = last.to_be_bytes();
        let behind = last_number.wrapping_sub(sequence_number);
        Self(last.checked_sub(behind.into())?).current()
    }
}

/// The algorithm is not implemented (TS 24.501 §9.11.3.34).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotImplemented(pub Algorithm);

impl fmt::Display for NotImplemented {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "security algorithm {} is not implemented", self.0 as u8)
    }
}

impl core::error::Error for NotImplemented {}

impl TryFrom<Algorithm> for NasAlgorithm {
    type Error = NotImplemented;

    fn try_from(algorithm: Algorithm) -> Result<Self, NotImplemented> {
        match algorithm {
            Algorithm::Null => Ok(Self::Null),
            Algorithm::Aes => Ok(Self::Aes),
            _ => Err(NotImplemented(algorithm)),
        }
    }
}

impl From<NasAlgorithm> for Algorithm {
    fn from(algorithm: NasAlgorithm) -> Self {
        match algorithm {
            NasAlgorithm::Null => Self::Null,
            NasAlgorithm::Aes => Self::Aes,
        }
    }
}

/// Why a message was not protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum ProtectError {
    /// It cannot be encoded.
    Encode(EncodeError),
    /// Every count was used. The phone has to authenticate again
    /// (TS 24.501 §4.4.3.5).
    CountsUsedUp,
}

impl fmt::Display for ProtectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Encode(_) => "NAS message cannot be encoded",
            Self::CountsUsedUp => "no NAS COUNT is left for these keys",
        })
    }
}

impl core::error::Error for ProtectError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Encode(error) => Some(error),
            Self::CountsUsedUp => None,
        }
    }
}

/// Why a message was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum OpenError {
    /// It has no protection, or an envelope that cannot be read.
    NotProtected,
    /// Its code is wrong for the lowest count that it could have. It was forged,
    /// changed, made with other keys, or accepted before.
    NotAuthentic,
    /// It is authentic, but not protected in the way that its type requires. This
    /// includes something else in the place of a message that starts a connection.
    WrongProtection,
    /// It is authentic, but cannot be decoded.
    Decode(DecodeError),
}

impl OpenError {
    /// The status message to answer with, if there is a cause to report. A message
    /// whose code is missing or wrong never gets one.
    #[must_use]
    pub fn answer(self) -> Option<Message> {
        match self {
            Self::Decode(error) => error.answer(),
            Self::NotProtected | Self::NotAuthentic | Self::WrongProtection => None,
        }
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotProtected => "NAS message is not protected",
            Self::NotAuthentic => "NAS message is not authentic, or was accepted before",
            Self::WrongProtection => "NAS message has the wrong kind of protection",
            Self::Decode(_) => "authentic NAS message cannot be decoded",
        })
    }
}

impl core::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Decode(error) => Some(error),
            Self::NotProtected | Self::NotAuthentic | Self::WrongProtection => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::RegistrationComplete;
    use super::*;

    const LAST: u32 = 0x00FF_FFFF;

    /// Two sides that have exchanged this many messages in each direction.
    fn pair(count: u32) -> (SecurityContext, SecurityContext) {
        let side = |side| {
            let k_amf = KAmf::from_bytes([1; 32]);
            let mut context = SecurityContext::new(side, &k_amf, NasAlgorithm::Aes);
            context.next_sent = Counter(count);
            context.next_received = Counter(count);
            context
        };
        (side(Side::Phone), side(Side::Network))
    }

    #[test]
    fn counts_go_on_when_the_sequence_number_wraps() {
        let (mut phone, mut network) = pair(0xFE);
        let message = RegistrationComplete.into();
        for sequence_number in [0xFE, 0xFF, 0, 1] {
            let octets = phone.protect(&message).unwrap();
            assert_eq!(octets[6], sequence_number);
            assert_eq!(network.open(&octets), Ok(message.clone()));
        }
        assert_eq!(network.next_received, Counter(0x102));
        assert_eq!(network.last_received(), Some(NasCount::new(1, 1)));
        assert_eq!(pair(0).1.last_received(), None);
    }

    #[test]
    fn counts_are_never_used_twice() {
        let (mut phone, mut network) = pair(LAST);
        let message = RegistrationComplete.into();
        let last = phone.protect(&message).unwrap();
        assert_eq!(network.open(&last), Ok(message.clone()));

        for _ in 0..2 {
            assert_eq!(phone.protect(&message), Err(ProtectError::CountsUsedUp));
        }
        assert_eq!(network.open(&last), Err(OpenError::NotAuthentic));
        // What a sender would make that starts again at zero with the same keys.
        let (mut again, _) = pair(0);
        let first = again.protect(&message).unwrap();
        assert_eq!(network.open(&first), Err(OpenError::NotAuthentic));
    }

    #[test]
    fn either_counter_can_ask_for_new_keys() {
        const FEW_LEFT: u32 = LAST + 1 - 1024;
        assert!(!pair(FEW_LEFT - 2).0.needs_new_keys());
        let message = RegistrationComplete.into();
        for protects_first in [true, false] {
            let (mut phone, mut network) = pair(FEW_LEFT - 1);
            assert!(!phone.needs_new_keys());
            if protects_first {
                phone.protect(&message).unwrap();
            } else {
                phone.open(&network.protect(&message).unwrap()).unwrap();
            }
            assert!(phone.needs_new_keys());
        }
    }

    #[test]
    fn tells_how_many_messages_can_still_be_sent() {
        let (mut phone, mut network) = pair(LAST - 1);
        assert_eq!(phone.sends_left(), 2);
        let message = RegistrationComplete.into();
        for left in [1, 0] {
            phone.protect(&message).unwrap();
            assert_eq!(phone.sends_left(), left);
        }
        assert_eq!(phone.protect(&message), Err(ProtectError::CountsUsedUp));
        // What arrives uses up none.
        assert_eq!(network.sends_left(), 2);
        phone = pair(LAST - 1).0;
        network.open(&phone.protect(&message).unwrap()).unwrap();
        assert_eq!(network.sends_left(), 2);
    }

    #[test]
    fn the_estimate_is_the_next_count_with_the_sequence_number() {
        for (next, sequence_number, estimate) in [
            (0, 0, 0),
            (0, 0xFF, 0xFF),
            (0x0100, 0xFF, 0x01FF),
            (0x01FF, 0xFF, 0x01FF),
            (0x01FF, 0xFE, 0x02FE),
            (LAST, 0xFF, LAST),
        ] {
            assert_eq!(Counter(next).estimate(sequence_number), Counter(estimate));
        }
        assert_eq!(Counter(LAST).estimate(0).current(), None);
        // Not a state that this code gets into, but one that can be loaded.
        assert_eq!(Counter(u32::MAX).estimate(0).current(), None);
        assert_eq!(Counter(u32::MAX).next().current(), None);
    }
}
