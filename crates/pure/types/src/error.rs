use core::fmt;

/// A value that is not a valid identifier.
///
/// It says what was expected and never what was received, which could be a
/// permanent identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidIdentifier {
    name: &'static str,
    expected: &'static str,
}

impl InvalidIdentifier {
    pub(crate) const fn new(name: &'static str, expected: &'static str) -> Self {
        Self { name, expected }
    }
}

impl fmt::Display for InvalidIdentifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid {}: expected {}", self.name, self.expected)
    }
}

impl core::error::Error for InvalidIdentifier {}
