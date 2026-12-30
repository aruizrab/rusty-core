//! Why the program did not do what somebody wanted, and the exit code that says whether trying
//! again can help.

use std::io::ErrorKind;
use std::process::ExitCode;

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// It was run, and did not end as it should. It would end like this again, unless it was only out
    /// of real time.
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

    /// Of what the system or a file did not allow.
    pub(crate) fn of(kind: ErrorKind, message: String) -> Self {
        // The names in the command or the file have to change. Elsewhere, somebody may do something.
        let is_wrong = matches!(
            kind,
            ErrorKind::AlreadyExists
                | ErrorKind::NotADirectory
                | ErrorKind::IsADirectory
                | ErrorKind::InvalidFilename
                | ErrorKind::InvalidInput
                | ErrorKind::InvalidData
        );
        if is_wrong {
            Self::wrong(message)
        } else {
            message.into()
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
