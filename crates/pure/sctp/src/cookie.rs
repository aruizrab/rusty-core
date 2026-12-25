//! The state cookie, with which a peer keeps what we would have to remember
//! (RFC 9260 §5.1.3).

use alloc::vec::Vec;
use core::net::IpAddr;
use core::time::Duration;

use rusty_core_crypto::key::{SctpCookieKey, exposed};
use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::event::Ctx;

/// How long to sign with one key. RFC 9260 §5.1.3 suggests an hour.
const KEY_LIFETIME: Duration = Duration::from_hours(1);

/// The keys that sign cookies.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Signer {
    #[serde(with = "exposed")]
    current: SctpCookieKey,
    /// Signed the cookies that peers may still have.
    #[serde(with = "exposed")]
    previous: SctpCookieKey,
    since: Time,
}

/// Everything that an association starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cookie {
    pub(crate) created: Time,
    pub(crate) local_tag: u32,
    pub(crate) peer_tag: u32,
    pub(crate) local_first: u32,
    pub(crate) peer_first: u32,
    pub(crate) peer_window: u32,
    /// Streams that we can use.
    pub(crate) outbound_streams: u16,
    pub(crate) peer_port: u16,
    /// The tie-tag of the association that existed when this was made. RFC 9260 §5.2.2 has
    /// two of 32 bits, which are of no use apart.
    pub(crate) tie_tag: Option<u64>,
    /// The addresses of the peer. INIT came from the first.
    pub(crate) addresses: Vec<IpAddr>,
}

impl Signer {
    pub(crate) fn new(rng: &mut dyn rand_core::Rng) -> Self {
        Self {
            current: new_key(rng),
            previous: new_key(rng),
            since: Time::ZERO,
        }
    }

    /// Makes the octets that a peer has to return.
    pub(crate) fn seal(&mut self, cookie: &Cookie, ctx: &mut Ctx<'_>) -> Vec<u8> {
        if ctx.now.since(self.since) >= KEY_LIFETIME {
            let next = new_key(ctx.rng);
            self.previous = core::mem::replace(&mut self.current, next);
            self.since = ctx.now;
        }
        let mut octets = cookie.encode();
        octets.extend(self.current.sign(&octets));
        octets
    }

    /// Reads a cookie, if this endpoint made it.
    pub(crate) fn open(&self, octets: &[u8]) -> Option<Cookie> {
        let (content, signature) = octets.split_last_chunk::<{ SctpCookieKey::SIGNATURE_LEN }>()?;
        let mut keys = [&self.current, &self.previous].into_iter();
        if !keys.any(|key| key.verifies(content, signature)) {
            return None;
        }
        Cookie::decode(content)
    }
}

fn new_key(rng: &mut dyn rand_core::Rng) -> SctpCookieKey {
    let mut octets = [0; SctpCookieKey::LEN];
    rng.fill_bytes(&mut octets);
    SctpCookieKey::from_bytes(octets)
}

impl Cookie {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend(self.created.as_nanos().to_be_bytes());
        out.extend(self.local_tag.to_be_bytes());
        out.extend(self.peer_tag.to_be_bytes());
        out.extend(self.local_first.to_be_bytes());
        out.extend(self.peer_first.to_be_bytes());
        out.extend(self.peer_window.to_be_bytes());
        out.extend(self.outbound_streams.to_be_bytes());
        out.extend(self.peer_port.to_be_bytes());
        // Zero stands for none (RFC 9260 §5.2.2).
        out.extend(self.tie_tag.unwrap_or(0).to_be_bytes());
        for address in &self.addresses {
            match address {
                IpAddr::V4(address) => {
                    out.push(4);
                    out.extend(address.octets());
                }
                IpAddr::V6(address) => {
                    out.push(6);
                    out.extend(address.octets());
                }
            }
        }
        out
    }

    fn decode(octets: &[u8]) -> Option<Self> {
        let mut rest = octets;
        let created = Time::from_nanos(u64::from_be_bytes(take(&mut rest)?));
        let [local_tag, peer_tag, local_first, peer_first, peer_window] = [
            u32::from_be_bytes(take(&mut rest)?),
            u32::from_be_bytes(take(&mut rest)?),
            u32::from_be_bytes(take(&mut rest)?),
            u32::from_be_bytes(take(&mut rest)?),
            u32::from_be_bytes(take(&mut rest)?),
        ];
        let outbound_streams = u16::from_be_bytes(take(&mut rest)?);
        let peer_port = u16::from_be_bytes(take(&mut rest)?);
        let tie_tag = u64::from_be_bytes(take(&mut rest)?);
        let mut addresses = Vec::new();
        while let Some([family]) = take(&mut rest) {
            addresses.push(if family == 4 {
                IpAddr::from(take::<4>(&mut rest)?)
            } else {
                IpAddr::from(take::<16>(&mut rest)?)
            });
        }
        Some(Self {
            created,
            local_tag,
            peer_tag,
            local_first,
            peer_first,
            peer_window,
            outbound_streams,
            peer_port,
            tie_tag: (tie_tag != 0).then_some(tie_tag),
            addresses,
        })
    }
}

fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    let (first, others) = rest.split_first_chunk()?;
    *rest = others;
    Some(*first)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use rand_chacha::ChaCha8Rng;
    use rand_core::SeedableRng;

    use super::*;

    fn cookie() -> Cookie {
        Cookie {
            created: Time::from_nanos(1),
            local_tag: 2,
            peer_tag: 3,
            local_first: 4,
            peer_first: 5,
            peer_window: 6,
            outbound_streams: 7,
            peer_port: 8,
            tie_tag: Some(9),
            addresses: vec!["192.0.2.1".parse().unwrap(), "2001:db8::1".parse().unwrap()],
        }
    }

    #[test]
    fn a_cookie_survives_the_way_there_and_back() {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        let mut signer = Signer::new(&mut rng);
        let mut ctx = Ctx {
            now: Time::ZERO,
            rng: &mut rng,
            actions: &mut Vec::new(),
        };
        let octets = signer.seal(&cookie(), &mut ctx);
        assert_eq!(signer.open(&octets), Some(cookie()));

        for i in 0..octets.len() {
            let mut changed = octets.clone();
            changed[i] ^= 1;
            assert_eq!(signer.open(&changed), None, "octet {i}");
            assert_eq!(signer.open(&octets[..i]), None, "octet {i}");
        }
        assert_eq!(Signer::new(&mut rng).open(&octets), None);
    }

    #[test]
    fn a_key_signs_for_an_hour_and_is_known_for_another() {
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        let mut signer = Signer::new(&mut rng);
        let mut seal = |signer: &mut Signer, hours| {
            let mut ctx = Ctx {
                now: Time::ZERO.after(Duration::from_hours(hours)),
                rng: &mut rng,
                actions: &mut Vec::new(),
            };
            signer.seal(&cookie(), &mut ctx)
        };
        let first = seal(&mut signer, 0);
        assert_eq!(seal(&mut signer, 0), first);
        let second = seal(&mut signer, 1);
        assert_ne!(second, first);
        assert!(signer.open(&first).is_some());
        seal(&mut signer, 2);
        assert!(signer.open(&first).is_none());
        assert!(signer.open(&second).is_some());
    }
}
