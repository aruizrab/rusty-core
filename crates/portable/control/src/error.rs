use std::fmt;

/// Why a call failed, with the numbers of gRPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Code {
    /// The request makes no sense, whatever the state of the core is.
    InvalidArgument = 3,
    /// There is no such thing.
    NotFound = 5,
    /// A [limit](crate::Limits) is reached.
    ResourceExhausted = 8,
    /// Not in the state in which the run is.
    FailedPrecondition = 9,
    /// Beyond what there is so far.
    OutOfRange = 11,
    /// This core cannot do that.
    Unimplemented = 12,
    /// A mistake in this program.
    Internal = 13,
}

/// Why a call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// The kind of problem, for programs.
    pub code: Code,
    /// The problem, for people.
    pub message: String,
}

/// The most octets of a message. gRPC sends it in a header, which clients expect to be short, and
/// it can repeat what somebody asked for.
const MAX_OCTETS: usize = 4000;

impl Error {
    /// With a message for people, which is cut if it is very long.
    #[must_use]
    pub fn new(code: Code, mut message: String) -> Self {
        if message.len() > MAX_OCTETS {
            message.truncate(message.floor_char_boundary(MAX_OCTETS));
            message.push_str("...");
        }
        Self { code, message }
    }

    pub(crate) fn invalid(message: String) -> Self {
        Self::new(Code::InvalidArgument, message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
