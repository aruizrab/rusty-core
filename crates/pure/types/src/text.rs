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

/// Implements Serde through `Display` and `FromStr`.
///
/// A format reports input of the wrong type, such as a number, by quoting it,
/// and does so without asking the visitor. That could be a permanent identity, so
/// an error is only passed on if it is known to be ours.
macro_rules! serde_as_text {
    ($($type:ty),+ $(,)?) => {$(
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

                let is_text = core::cell::Cell::new(false);
                from.deserialize_str(Visitor(&is_text)).map_err(|error| {
                    if is_text.get() {
                        error
                    } else {
                        serde::de::Error::custom(concat!("expected the text form of ", stringify!($type)))
                    }
                })
            }
        }
    )+};
}
pub(crate) use serde_as_text;
