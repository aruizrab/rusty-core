//! Helpers for text forms.

/// Reads exactly `digits` hexadecimal digits, at most 8.
pub(crate) fn hex(text: &str, digits: usize) -> Option<u32> {
    // `from_str_radix` alone would accept a sign.
    let valid = text.len() == digits && text.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| u32::from_str_radix(text, 16).ok()).flatten()
}

/// Reads a decimal number of one to three digits that fits in a byte.
pub(crate) fn byte(text: &str) -> Option<u8> {
    let valid = matches!(text.len(), 1..=3) && text.bytes().all(|b| b.is_ascii_digit());
    valid.then(|| text.parse().ok()).flatten()
}

/// Writes octets as hexadecimal digits.
pub(crate) fn write_hex(f: &mut core::fmt::Formatter<'_>, octets: &[u8]) -> core::fmt::Result {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    // Every write takes longer than to find its digits, so there are few.
    octets.chunks(32).try_for_each(|octets| {
        let mut text = [0; 64];
        let (pairs, _) = text.as_chunks_mut();
        for (pair, octet) in pairs.iter_mut().zip(octets) {
            *pair = [octet >> 4, octet & 0xF].map(|digit| DIGITS[usize::from(digit)]);
        }
        let text = str::from_utf8(&text[..2 * octets.len()]);
        f.write_str(text.expect("digits are ASCII"))
    })
}

/// Implements Serde through `Display` and `FromStr`. Types after `secret:` hold
/// permanent identities.
///
/// Formats quote input of the wrong type, such as a number, in their errors. For a
/// secret type, every error that is not from our own parser is therefore replaced.
/// That also hides the cause of a failed read. What a format or a containing type
/// adds outside this function, such as an excerpt of a file, is beyond our control.
macro_rules! serde_as_text {
    (secret: $($type:ty),+) => { $crate::text::serde_as_text!(@ true, $($type),+); };
    ($($type:ty),+) => { $crate::text::serde_as_text!(@ false, $($type),+); };
    (@ $secret:literal, $($type:ty),+) => {$(
        impl serde::Serialize for $type {
            fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
                to.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $type {
            fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
                struct Visitor<'a>(&'a core::cell::Cell<bool>);

                impl serde::de::Visitor<'_> for Visitor<'_> {
                    type Value = $type;

                    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                        f.write_str(concat!("the text form of ", stringify!($type)))
                    }

                    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<$type, E> {
                        self.0.set(true);
                        text.parse().map_err(E::custom)
                    }
                }

                let ours = core::cell::Cell::new(false);
                from.deserialize_str(Visitor(&ours)).map_err(|error| {
                    if $secret && !ours.get() {
                        serde::de::Error::custom(concat!("cannot read the text form of ", stringify!($type)))
                    } else {
                        error
                    }
                })
            }
        }
    )+};
}
pub(crate) use serde_as_text;
