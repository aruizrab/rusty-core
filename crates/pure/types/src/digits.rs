use core::fmt;

/// Up to 15 decimal digits in which leading zeros count.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Digits {
    len: u8,
    value: u64,
}

impl Digits {
    pub(crate) fn new(digits: impl Iterator<Item = u8>) -> Option<Self> {
        let mut all = Self { len: 0, value: 0 };
        for digit in digits {
            if digit > 9 || all.len == 15 {
                return None;
            }
            all.len += 1;
            all.value = all.value * 10 + u64::from(digit);
        }
        Some(all)
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        // Anything below '0' wraps to a number above 9.
        Self::new(text.bytes().map(|b| b.wrapping_sub(b'0')))
    }

    /// The number that is this much higher, with as many digits.
    pub(crate) fn plus(self, number: u32) -> Option<Self> {
        let value = self.value + u64::from(number);
        (value < 10_u64.pow(u32::from(self.len))).then_some(Self { value, ..self })
    }

    pub(crate) const fn len(self) -> usize {
        self.len as usize
    }

    pub(crate) fn iter(self) -> impl Iterator<Item = u8> + Clone {
        (0..u32::from(self.len)).rev().map(move |place| {
            let digit = self.value / 10_u64.pow(place) % 10;
            u8::try_from(digit).unwrap_or_default()
        })
    }
}

impl fmt::Display for Digits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.iter().try_for_each(|digit| write!(f, "{digit}"))
    }
}

/// Defines an identifier that is a string of `$min` to `$max` digits.
macro_rules! digit_string {
    ($(#[$doc:meta])* $type:ident, $min:literal..=$max:literal, $expected:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $type(crate::digits::Digits);

        impl $type {
            const INVALID: crate::InvalidIdentifier =
                crate::InvalidIdentifier::new(stringify!($type), $expected);

            fn check(digits: Option<crate::digits::Digits>) -> Result<Self, crate::InvalidIdentifier> {
                match digits {
                    Some(digits) if ($min..=$max).contains(&digits.len()) => Ok(Self(digits)),
                    _ => Err(Self::INVALID),
                }
            }

            /// Creates the identifier from its digits, each from 0 to 9.
            ///
            /// # Errors
            ///
            /// If there are too few or too many digits, or one is above 9.
            pub fn from_digits(digits: impl IntoIterator<Item = u8>) -> Result<Self, crate::InvalidIdentifier> {
                Self::check(crate::digits::Digits::new(digits.into_iter()))
            }

            /// The digits, each from 0 to 9, first digit first.
            pub fn digits(self) -> impl Iterator<Item = u8> + Clone {
                self.0.iter()
            }
        }

        impl core::str::FromStr for $type {
            type Err = crate::InvalidIdentifier;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::check(crate::digits::Digits::parse(text))
            }
        }

        impl core::fmt::Display for $type {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                core::fmt::Display::fmt(&self.0, f)
            }
        }
    };
}
pub(crate) use digit_string;

/// Implements a `Debug` that shows the value.
macro_rules! debug_as_text {
    ($($type:ident),+) => {$(
        impl core::fmt::Debug for $type {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                write!(f, concat!(stringify!($type), "({})"), self)
            }
        }
    )+};
}
pub(crate) use debug_as_text;

/// Implements a `Debug` that hides the value.
macro_rules! debug_redacted {
    ($($type:ident),+) => {$(
        impl core::fmt::Debug for $type {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str(concat!(stringify!($type), "(<redacted>)"))
            }
        }
    )+};
}
pub(crate) use debug_redacted;
