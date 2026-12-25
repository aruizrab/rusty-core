use alloc::vec::Vec;
use core::net::IpAddr;

use super::{tlvs, write_tlv};

/// A parameter of INIT and INIT ACK (RFC 9260 §3.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parameter<'a> {
    /// What it says.
    pub kind: ParameterKind<'a>,
    /// The parameter as it was sent, without padding.
    pub whole: &'a [u8],
}

/// What a parameter says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterKind<'a> {
    /// An address of the sender.
    Address(IpAddr),
    /// What the receiver has to send back in COOKIE ECHO.
    Cookie(&'a [u8]),
    /// A host name. Nobody may send one (RFC 9260 §3.3.2.1.4).
    HostName,
    /// One that this implementation knows and has no use for.
    Ignored,
    /// One that it does not know, or that has the wrong length.
    Unknown {
        /// Whether to tell the sender.
        report: bool,
        /// Whether to go on with the parameters after it.
        proceed: bool,
    },
}

const IPV4: u16 = 5;
const IPV6: u16 = 6;
const COOKIE: u16 = 7;
const UNRECOGNIZED: u16 = 8;
const COOKIE_PRESERVATIVE: u16 = 9;
const HOST_NAME: u16 = 11;
const SUPPORTED_ADDRESS_TYPES: u16 = 12;

impl<'a> Parameter<'a> {
    /// The parameters in their order, up to the first one that is cut off or that asks to
    /// stop there.
    pub fn list(octets: &'a [u8]) -> impl Iterator<Item = Self> {
        let mut stopped = false;
        tlvs(octets).map_while(move |tlv| {
            if stopped {
                return None;
            }
            let number = u16::from_be_bytes(tlv.head);
            let kind = match number {
                IPV4 => tlv
                    .value
                    .try_into()
                    .ok()
                    .map(|octets: [u8; 4]| octets.into()),
                IPV6 => tlv
                    .value
                    .try_into()
                    .ok()
                    .map(|octets: [u8; 16]| octets.into()),
                _ => None,
            };
            let kind = kind.map(ParameterKind::Address);
            let kind = kind.unwrap_or(match number {
                COOKIE => ParameterKind::Cookie(tlv.value),
                HOST_NAME => ParameterKind::HostName,
                UNRECOGNIZED | COOKIE_PRESERVATIVE | SUPPORTED_ADDRESS_TYPES => {
                    ParameterKind::Ignored
                }
                // The two highest bits say what to do (RFC 9260 §3.2.1).
                _ => ParameterKind::Unknown {
                    report: number & 0x4000 != 0,
                    proceed: number & 0x8000 != 0,
                },
            });
            stopped = matches!(kind, ParameterKind::Unknown { proceed: false, .. });
            Some(Self {
                kind,
                whole: tlv.whole,
            })
        })
    }

    /// Adds an address to a list of parameters.
    pub fn write_address(out: &mut Vec<u8>, address: IpAddr) {
        let kind = if address.is_ipv4() { IPV4 } else { IPV6 };
        write_tlv(out, kind.to_be_bytes(), |out| match address {
            IpAddr::V4(address) => out.extend(address.octets()),
            IpAddr::V6(address) => out.extend(address.octets()),
        });
    }

    /// Adds a cookie to a list of parameters.
    pub(crate) fn write_cookie(out: &mut Vec<u8>, cookie: &[u8]) {
        write_tlv(out, COOKIE.to_be_bytes(), |out| out.extend(cookie));
    }

    /// Adds the report that a parameter is unknown to a list of parameters.
    pub(crate) fn write_unrecognized(out: &mut Vec<u8>, parameter: &[u8]) {
        write_tlv(out, UNRECOGNIZED.to_be_bytes(), |out| out.extend(parameter));
    }
}

/// The error causes of ABORT and ERROR (RFC 9260 §3.3.10).
pub mod cause {
    use alloc::vec::Vec;
    use core::net::IpAddr;

    use super::{Parameter, tlvs, write_tlv};

    /// Numbers of the causes that this implementation sends or reads.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[repr(u16)]
    pub(crate) enum Code {
        InvalidStream = 1,
        MissingParameter = 2,
        StaleCookie = 3,
        OutOfResource = 4,
        UnresolvableAddress = 5,
        UnrecognizedChunk = 6,
        InvalidParameter = 7,
        UnrecognizedParameters = 8,
        NoUserData = 9,
        CookieWhileShuttingDown = 10,
        RestartWithNewAddresses = 11,
        UserAbort = 12,
        ProtocolViolation = 13,
    }

    /// The number of each cause in a list, and what it says.
    pub fn list(octets: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
        tlvs(octets).map(|tlv| (u16::from_be_bytes(tlv.head), tlv.value))
    }

    /// A list with one cause.
    pub(crate) fn one(code: Code, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_tlv(&mut out, (code as u16).to_be_bytes(), |out| {
            out.extend(value);
        });
        out
    }

    /// RFC 9260 §3.3.10.2, for a missing cookie.
    pub(crate) fn missing_cookie() -> Vec<u8> {
        let [high, low] = super::COOKIE.to_be_bytes();
        one(Code::MissingParameter, &[0, 0, 0, 1, high, low])
    }

    /// RFC 9260 §3.3.10.11.
    pub(crate) fn new_addresses(addresses: &[IpAddr]) -> Vec<u8> {
        let mut list = Vec::new();
        for &address in addresses {
            Parameter::write_address(&mut list, address);
        }
        one(Code::RestartWithNewAddresses, &list)
    }
}
