//! Why the program did not do what somebody wanted, and the exit code that says whether trying
//! again can help.

use std::process::ExitCode;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) kind: Kind,
    pub(crate) message: String,
}

/// These are also the exit codes. `docs/command-line.md` has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Something was in the way, such as a full disk. Trying again can help.
    Hindered = 1,
    /// The command is wrong, or the scenario that it names. Nothing was run.
    Wrong = 2,
    /// It was run, and did not end as it should. It would end like this again.
    Ran = 3,
}

impl Failure {
    pub(crate) fn wrong(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            kind: Kind::Wrong,
            message,
        }
    }

    pub(crate) fn ran(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            kind: Kind::Ran,
            message,
        }
    }

    pub(crate) fn code(&self) -> ExitCode {
        ExitCode::from(self.kind as u8)
    }
}

/// Most of what goes wrong elsewhere comes from the system.
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            kind: Kind::Hindered,
            message,
        }
    }
}
