//! Signing the state cookies of SCTP (RFC 9260 §5.1.3).

use hmac::{Hmac, KeyInit, Mac as _};
use sha2::Sha256;

use crate::key::SctpCookieKey;

impl SctpCookieKey {
    /// Octets of a signature.
    pub const SIGNATURE_LEN: usize = 32;

    /// The HMAC-SHA-256 of a cookie's content.
    #[must_use]
    pub fn sign(&self, content: &[u8]) -> [u8; Self::SIGNATURE_LEN] {
        self.mac(content).finalize().into_bytes().into()
    }

    /// Whether [`sign`](Self::sign) made the signature for this content. Takes the same
    /// time wherever the two differ.
    #[must_use]
    pub fn verifies(&self, content: &[u8], signature: &[u8]) -> bool {
        self.mac(content).verify_slice(signature).is_ok()
    }

    fn mac(&self, content: &[u8]) -> Hmac<Sha256> {
        Hmac::<Sha256>::new_from_slice(self.as_bytes())
            .expect("HMAC takes keys of any length")
            .chain_update(content)
    }
}

#[cfg(test)]
mod tests {
    use hex_literal::hex;

    use super::*;

    /// Test case 1 of RFC 4231 §4.2. HMAC fills its key of 20 octets up with zeros, so
    /// ours of 32 octets gives the same result.
    #[test]
    fn the_signature_matches_a_published_value() {
        let mut key = [0; 32];
        key[..20].fill(0x0b);
        let expected = hex!("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
        assert_eq!(SctpCookieKey::from_bytes(key).sign(b"Hi There"), expected);
    }

    #[test]
    fn only_the_right_key_content_and_signature_match() {
        let key = SctpCookieKey::from_bytes([1; 32]);
        let signature = key.sign(b"content");
        assert!(key.verifies(b"content", &signature));
        assert!(!key.verifies(b"Content", &signature));
        assert!(!SctpCookieKey::from_bytes([2; 32]).verifies(b"content", &signature));
        assert!(!key.verifies(b"content", &signature[..31]));
        assert!(!key.verifies(b"content", &[]));
    }
}
