//! What a phone and the AUSF say to each other with EAP-AKA' (RFC 3748, RFC 4187 and
//! RFC 5448). The AMF carries it in NAS messages and does not read it.
//!
//! A full authentication and its errors are supported. Fast re-authentication, identities
//! inside of EAP, encrypted attributes and protected results are not: a 5G network does not
//! need them (TS 33.501 Annex F), and [`Message::read`] refuses their messages.

use alloc::vec::Vec;
use core::fmt;

use rusty_core_crypto::key::{KAut, Res};
use serde::{Deserialize, Serialize};

/// The longest packet that fits in a NAS message (TS 24.501 §9.11.2.2).
const MAX_LEN: usize = 1500;
/// Code, identifier and length (RFC 3748 §4).
const HEADER_LEN: usize = 4;

const REQUEST: u8 = 1;
const RESPONSE: u8 = 2;
const SUCCESS: u8 = 3;
const FAILURE: u8 = 4;

/// The type of a response that asks for another type (RFC 3748 §5.3.1).
const NAK: u8 = 3;
/// The type of EAP-AKA' (RFC 5448 §6.1).
const AKA_PRIME: u8 = 50;

// Subtypes (RFC 4187 §11).
const CHALLENGE: u8 = 1;
const AUTHENTICATION_REJECT: u8 = 2;
const SYNCHRONIZATION_FAILURE: u8 = 4;
const NOTIFICATION: u8 = 12;
const CLIENT_ERROR: u8 = 14;

// Attributes (RFC 4187 §11 and RFC 5448 §6.2).
const AT_RAND: u8 = 1;
const AT_AUTN: u8 = 2;
const AT_RES: u8 = 3;
const AT_AUTS: u8 = 4;
const AT_MAC: u8 = 11;
const AT_NOTIFICATION: u8 = 12;
const AT_CLIENT_ERROR_CODE: u8 = 22;
const AT_KDF_INPUT: u8 = 23;
const AT_KDF: u8 = 24;
/// Who does not know an attribute from this number on skips it (RFC 4187 §8.1).
const FIRST_SKIPPABLE: u8 = 128;

/// The only key derivation function (RFC 5448 §3.2).
pub const KDF: u16 = 1;
/// The notification that something went wrong before the phone was authenticated (RFC 4187
/// §10.19).
pub const GENERAL_FAILURE: u16 = 16_384;
/// The bit of a notification that says that it comes before the phone was authenticated. Only
/// then it has no code that protects it (RFC 4187 §6.1).
const BEFORE_AUTHENTICATION: u16 = 0x4000;
/// The bit of a notification that says that nothing went wrong.
const NO_FAILURE: u16 = 0x8000;
/// The phone cannot process a packet (RFC 4187 §10.20).
pub const UNABLE_TO_PROCESS: u16 = 0;

/// An EAP packet as it is sent, whose length is right. [`Message::read`] says what is in it.
///
/// `Debug` shows the octets, because they cross the radio in the clear and contain no key.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "Vec<u8>", try_from = "Vec<u8>")]
pub struct Packet(Vec<u8>);

/// These octets are not one EAP packet that fits in a NAS message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidPacket;

impl fmt::Display for InvalidPacket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an EAP packet of 4 to 1500 octets")
    }
}

impl core::error::Error for InvalidPacket {}

impl TryFrom<Vec<u8>> for Packet {
    type Error = InvalidPacket;

    fn try_from(octets: Vec<u8>) -> Result<Self, InvalidPacket> {
        match octets.first_chunk() {
            Some(&[_, _, high, low])
                if octets.len() <= MAX_LEN
                    && octets.len() == usize::from(u16::from_be_bytes([high, low])) =>
            {
                Ok(Self(octets))
            }
            _ => Err(InvalidPacket),
        }
    }
}

impl From<Packet> for Vec<u8> {
    fn from(packet: Packet) -> Self {
        packet.0
    }
}

impl fmt::Debug for Packet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Packet(")?;
        for octet in &self.0 {
            write!(f, "{octet:02x}")?;
        }
        f.write_str(")")
    }
}

impl Packet {
    /// The octets.
    #[must_use]
    pub fn octets(&self) -> &[u8] {
        &self.0
    }

    /// The code, the identifier and what follows the length.
    fn parts(&self) -> (u8, u8, &[u8]) {
        let parts = self.0.split_first_chunk::<HEADER_LEN>();
        let ([code, identifier, ..], content) = parts.expect("every packet has a header");
        (*code, *identifier, content)
    }

    /// Finds the response to a request.
    #[must_use]
    pub fn identifier(&self) -> u8 {
        let (_, identifier, _) = self.parts();
        identifier
    }

    /// Whether the network asks for a response with this.
    #[must_use]
    pub fn is_request(&self) -> bool {
        let (code, ..) = self.parts();
        code == REQUEST
    }

    /// Whether the phone answers `request` with this. Everything else is dropped unread
    /// (RFC 3748 §2.3 and §4.1).
    #[must_use]
    pub fn answers(&self, request: &Self) -> bool {
        self.is_response_to(request.identifier())
    }

    /// Like [`Packet::answers`], for the request with this number.
    #[must_use]
    pub fn is_response_to(&self, number: u8) -> bool {
        let (code, identifier, _) = self.parts();
        code == RESPONSE && identifier == number
    }

    /// Whether the code in `AT_MAC` was made with this key (RFC 4187 §10.15). `false` if there
    /// is none.
    #[must_use]
    pub fn is_authentic(&self, key: &KAut) -> bool {
        let Some((at, code)) = self.code() else {
            return false;
        };
        let mut covered = self.0.clone();
        let Some(zeroed) = covered.get_mut(at..at + KAut::CODE_LEN) else {
            return false;
        };
        zeroed.fill(0);
        key.verifies(&covered, &code)
    }

    /// The first code in `AT_MAC`, and where it is.
    fn code(&self) -> Option<(usize, [u8; KAut::CODE_LEN])> {
        let mut at = HEADER_LEN + 4;
        let attributes = Attributes::read(self.0.get(at..)?).ok()?;
        for (kind, value) in attributes.0 {
            if kind == AT_MAC {
                // Its kind, its length and two reserved octets come first.
                let code = value.get(2..)?.try_into().ok()?;
                return Some((at + 4, code));
            }
            at += 2 + value.len();
        }
        None
    }

    fn new(code: u8, identifier: u8, content: &[u8]) -> Self {
        let len = u16::try_from(HEADER_LEN + content.len()).expect("our packets are short");
        let mut octets = Vec::with_capacity(len.into());
        octets.extend([code, identifier]);
        octets.extend(len.to_be_bytes());
        octets.extend(content);
        Self(octets)
    }
}

/// What a packet says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// The home network challenges the phone (RFC 4187 §9.3).
    ChallengeRequest(ChallengeRequest),
    /// The phone answers, because the challenge is genuine (RFC 4187 §9.4).
    ChallengeResponse {
        /// RES, bound to nothing.
        res: Res,
        /// Empty, unless the phone also says which key derivation function it used.
        kdfs: Vec<u16>,
    },
    /// The phone does not believe that its home network made the challenge (RFC 4187 §9.5).
    AuthenticationReject,
    /// The sequence number of the challenge does not fit (RFC 4187 §9.6).
    SynchronizationFailure {
        /// Tells the home network where to go on.
        auts: [u8; 14],
        /// The key derivation functions of the challenge. Some phones leave them out.
        kdfs: Vec<u16>,
    },
    /// The phone cannot process a request (RFC 4187 §9.9).
    ClientError(u16),
    /// The home network says how it went (RFC 4187 §9.10). Only notifications of a failure
    /// before the phone was authenticated are supported.
    NotificationRequest(u16),
    /// The phone has read that (RFC 4187 §9.11).
    NotificationResponse,
    /// The phone wants to use EAP-AKA' and not what it was asked for (RFC 3748 §5.3.1).
    Nak,
    /// The phone is authenticated (RFC 3748 §4.2).
    Success,
    /// It is not (RFC 3748 §4.2).
    Failure,
}

/// What a phone has to answer. [`Packet::is_authentic`] checks the code that protects it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChallengeRequest {
    /// RAND.
    pub rand: [u8; 16],
    /// AUTN.
    pub autn: [u8; 16],
    /// The key derivation functions that the network offers, the preferred one first.
    pub kdfs: Vec<u16>,
    /// The network that the keys are bound to: for 5G the name of the serving network.
    pub network: Vec<u8>,
}

/// Why a packet cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// It is about another method than EAP-AKA'.
    OtherMethod,
    /// It is malformed, has too much or too little in it, or is of a kind that is not supported.
    Malformed,
}

impl ChallengeRequest {
    /// Writes the request with the code that protects it.
    ///
    /// # Panics
    ///
    /// If the name of the network has more than a thousand octets.
    #[must_use]
    pub fn packet(&self, identifier: u8, key: &KAut) -> Packet {
        let mut writer = Writer::new(CHALLENGE);
        writer.add(AT_RAND, 0, &self.rand);
        writer.add(AT_AUTN, 0, &self.autn);
        for kdf in &self.kdfs {
            writer.add(AT_KDF, *kdf, &[]);
        }
        let len = u16::try_from(self.network.len()).expect("a name is short");
        writer.add(AT_KDF_INPUT, len, &self.network);
        writer.protected(REQUEST, identifier, key)
    }
}

/// The phone answers a challenge (RFC 4187 §9.4). [`Message::ChallengeResponse`] is what is read
/// from it.
#[must_use]
pub fn challenge_response(identifier: u8, res: &Res, key: &KAut) -> Packet {
    let mut writer = Writer::new(CHALLENGE);
    // Its length is in bits.
    writer.add(AT_RES, RES_BITS, res.as_bytes());
    writer.protected(RESPONSE, identifier, key)
}

/// The length of RES with Milenage.
const RES_BITS: u16 = 64;

/// The phone does not accept a challenge.
#[must_use]
pub fn authentication_reject(identifier: u8) -> Packet {
    Writer::new(AUTHENTICATION_REJECT).packet(RESPONSE, identifier)
}

/// The phone says that the sequence number of a challenge does not fit.
#[must_use]
pub fn synchronization_failure(identifier: u8, auts: [u8; 14], kdfs: &[u16]) -> Packet {
    let mut writer = Writer::new(SYNCHRONIZATION_FAILURE);
    // The only attribute without anything before its value.
    let [first, second, rest @ ..] = auts;
    writer.add(AT_AUTS, u16::from_be_bytes([first, second]), &rest);
    for kdf in kdfs {
        writer.add(AT_KDF, *kdf, &[]);
    }
    writer.packet(RESPONSE, identifier)
}

/// The phone cannot process a request.
#[must_use]
pub fn client_error(identifier: u8) -> Packet {
    let mut writer = Writer::new(CLIENT_ERROR);
    writer.add(AT_CLIENT_ERROR_CODE, UNABLE_TO_PROCESS, &[]);
    writer.packet(RESPONSE, identifier)
}

/// The home network says that the authentication failed.
#[must_use]
pub fn failure_notification(identifier: u8) -> Packet {
    let mut writer = Writer::new(NOTIFICATION);
    writer.add(AT_NOTIFICATION, GENERAL_FAILURE, &[]);
    writer.packet(REQUEST, identifier)
}

/// The phone has read a notification.
#[must_use]
pub fn notification_response(identifier: u8) -> Packet {
    Writer::new(NOTIFICATION).packet(RESPONSE, identifier)
}

/// The phone wants to use EAP-AKA' instead.
#[must_use]
pub fn nak(identifier: u8) -> Packet {
    Packet::new(RESPONSE, identifier, &[NAK, AKA_PRIME])
}

/// The phone is authenticated.
#[must_use]
pub fn success(identifier: u8) -> Packet {
    Packet::new(SUCCESS, identifier, &[])
}

/// The phone is not authenticated.
#[must_use]
pub fn failure(identifier: u8) -> Packet {
    Packet::new(FAILURE, identifier, &[])
}

impl Message {
    /// Reads a packet. Does not check the code that protects it.
    ///
    /// # Errors
    ///
    /// If that is not possible.
    pub fn read(packet: &Packet) -> Result<Self, Unreadable> {
        let malformed = Unreadable::Malformed;
        let (code, _, content) = packet.parts();
        let is_request = match (code, content) {
            (SUCCESS, []) => return Ok(Self::Success),
            (FAILURE, []) => return Ok(Self::Failure),
            (RESPONSE, [NAK, ..]) => return Ok(Self::Nak),
            (REQUEST, _) => true,
            (RESPONSE, _) => false,
            _ => return Err(malformed),
        };
        let (kind, content) = content.split_first().ok_or(malformed)?;
        match *kind {
            AKA_PRIME => {}
            // Identities and notifications are for every method (RFC 3748 §5).
            0..=NAK => return Err(malformed),
            _ => return Err(Unreadable::OtherMethod),
        }
        let [subtype, _, _, attributes @ ..] = content else {
            return Err(malformed);
        };
        let mut attributes = Attributes::read(attributes)?;
        let message = match (is_request, *subtype) {
            (true, CHALLENGE) => {
                attributes.octets::<18>(AT_MAC)?;
                Self::ChallengeRequest(ChallengeRequest {
                    rand: attributes.after_reserved(AT_RAND)?,
                    autn: attributes.after_reserved(AT_AUTN)?,
                    kdfs: attributes.kdfs()?,
                    network: attributes.counted(AT_KDF_INPUT, 1)?.to_vec(),
                })
            }
            (false, CHALLENGE) => {
                attributes.octets::<18>(AT_MAC)?;
                let res = attributes.counted(AT_RES, 8)?;
                // Other lengths are possible, but not with Milenage.
                let res = res.try_into().map_err(|_| malformed)?;
                let res = Res::from_bytes(res);
                let kdfs = attributes.kdfs()?;
                Self::ChallengeResponse { res, kdfs }
            }
            (false, AUTHENTICATION_REJECT) => Self::AuthenticationReject,
            (false, SYNCHRONIZATION_FAILURE) => Self::SynchronizationFailure {
                auts: attributes.octets(AT_AUTS)?,
                kdfs: attributes.kdfs()?,
            },
            (false, CLIENT_ERROR) => Self::ClientError(attributes.number(AT_CLIENT_ERROR_CODE)?),
            (true, NOTIFICATION) => {
                let code = attributes.number(AT_NOTIFICATION)?;
                if code & (BEFORE_AUTHENTICATION | NO_FAILURE) != BEFORE_AUTHENTICATION {
                    return Err(malformed);
                }
                Self::NotificationRequest(code)
            }
            (false, NOTIFICATION) => Self::NotificationResponse,
            _ => return Err(malformed),
        };
        attributes.end()?;
        Ok(message)
    }
}

/// Whether these octets are a packet whose every attribute is one that is read here, so that it
/// names nobody.
pub(crate) fn is_supported(octets: &[u8]) -> bool {
    let Ok(packet) = Packet::try_from(octets.to_vec()) else {
        return false;
    };
    let has_only_known = match packet.0.get(HEADER_LEN + 4..) {
        Some(attributes) => Attributes::read(attributes)
            .is_ok_and(|all| all.0.iter().all(|(kind, _)| *kind < FIRST_SKIPPABLE)),
        None => true,
    };
    has_only_known && !matches!(Message::read(&packet), Err(_) | Ok(Message::Nak))
}

/// The attributes of a message that were not looked at yet: the kind of each, and what follows
/// its length.
struct Attributes<'a>(Vec<(u8, &'a [u8])>);

impl<'a> Attributes<'a> {
    fn read(mut octets: &'a [u8]) -> Result<Self, Unreadable> {
        let mut found = Vec::new();
        while let [kind, len, rest @ ..] = octets {
            // The length counts groups of four octets, with the kind and itself.
            let len = (usize::from(*len) * 4).checked_sub(2);
            let split = len.and_then(|len| rest.split_at_checked(len));
            let (value, rest) = split.ok_or(Unreadable::Malformed)?;
            found.push((*kind, value));
            octets = rest;
        }
        if !octets.is_empty() {
            return Err(Unreadable::Malformed);
        }
        Ok(Self(found))
    }

    fn take(&mut self, kind: u8) -> Option<&'a [u8]> {
        let at = self.0.iter().position(|(found, _)| *found == kind)?;
        Some(self.0.remove(at).1)
    }

    fn octets<const N: usize>(&mut self, kind: u8) -> Result<[u8; N], Unreadable> {
        let value = self.take(kind).and_then(|value| value.try_into().ok());
        value.ok_or(Unreadable::Malformed)
    }

    fn number(&mut self, kind: u8) -> Result<u16, Unreadable> {
        self.octets(kind).map(u16::from_be_bytes)
    }

    /// 16 octets after two that mean nothing.
    fn after_reserved(&mut self, kind: u8) -> Result<[u8; 16], Unreadable> {
        let value: [u8; 18] = self.octets(kind)?;
        let (_, value) = value.split_last_chunk().ok_or(Unreadable::Malformed)?;
        Ok(*value)
    }

    /// A value after its length, which is in parts of an octet. What fills it up is not looked
    /// at.
    fn counted(&mut self, kind: u8, parts: u16) -> Result<&'a [u8], Unreadable> {
        let malformed = Unreadable::Malformed;
        let value = self.take(kind).ok_or(malformed)?;
        let (len, value) = value.split_first_chunk().ok_or(malformed)?;
        let len = u16::from_be_bytes(*len);
        if len % parts != 0 {
            return Err(malformed);
        }
        let len = usize::from(len / parts);
        let is_filled_up = value.len() == len.next_multiple_of(4);
        value.get(..len).filter(|_| is_filled_up).ok_or(malformed)
    }

    fn kdfs(&mut self) -> Result<Vec<u16>, Unreadable> {
        let mut kdfs = Vec::new();
        while let Some(value) = self.take(AT_KDF) {
            let value = value.try_into().map_err(|_| Unreadable::Malformed)?;
            kdfs.push(u16::from_be_bytes(value));
        }
        Ok(kdfs)
    }

    /// Nothing may be left that has to be understood. An attribute that came twice is.
    fn end(self) -> Result<(), Unreadable> {
        if self.0.iter().any(|(kind, _)| *kind < FIRST_SKIPPABLE) {
            return Err(Unreadable::Malformed);
        }
        Ok(())
    }
}

/// Writes a message of EAP-AKA'.
struct Writer(Vec<u8>);

impl Writer {
    fn new(subtype: u8) -> Self {
        Self(Vec::from([AKA_PRIME, subtype, 0, 0]))
    }

    /// Adds an attribute with a number and what follows it, filled up to four octets.
    fn add(&mut self, kind: u8, number: u16, value: &[u8]) {
        let len = 1 + value.len().div_ceil(4);
        let len = u8::try_from(len).expect("an attribute has at most 1,020 octets");
        self.0.extend([kind, len]);
        self.0.extend(number.to_be_bytes());
        self.0.extend(value);
        // The type and the subtype take four octets too.
        self.0.resize(self.0.len().next_multiple_of(4), 0);
    }

    fn packet(self, code: u8, identifier: u8) -> Packet {
        Packet::new(code, identifier, &self.0)
    }

    /// Ends with the code that protects everything.
    fn protected(mut self, code: u8, identifier: u8, key: &KAut) -> Packet {
        self.add(AT_MAC, 0, &[0; KAut::CODE_LEN]);
        let mut packet = self.packet(code, identifier);
        let mac = key.code(&packet.0);
        let last = packet.0.last_chunk_mut();
        *last.expect("the code is the last attribute") = mac;
        packet
    }
}
