//! Which SCTP to use, as ADR 7 decided.

use std::fmt;
use std::io;
use std::path::Path;

use crate::Settings;
use crate::kernel::Listener;
use crate::user_space::{self, RawSocket};

/// Which SCTP the settings ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Choice {
    /// Whichever works.
    #[default]
    Auto,
    /// Only our own.
    UserSpace,
    /// Only that of the kernel.
    Kernel,
}

/// A kind of SCTP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Our own, over raw sockets.
    UserSpace,
    /// That of the Linux kernel.
    Kernel,
}

/// Why this kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The settings ask for it.
    Asked,
    /// The module of the kernel is loaded.
    ModuleLoaded,
    /// The module is not loaded, and raw sockets are allowed.
    NoModule,
    /// Raw sockets do not work, for the reason given.
    NoRawSocket(String),
    /// The module has appeared while our own SCTP was in use.
    ModuleAppeared,
    /// It works again.
    Recovered,
}

/// Neither kind works, or not the one that was asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unavailable {
    /// What is wrong with our own. None if it was not tried.
    pub user_space: Option<Problem>,
    /// What is wrong with that of the kernel. None if it was not tried.
    pub kernel: Option<Problem>,
    /// Whether the kernel has its module loaded.
    pub has_module: bool,
}

/// An error of the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    kind: io::ErrorKind,
    text: String,
}

/// What opens the sockets.
pub(crate) enum Opened {
    UserSpace(Vec<RawSocket>),
    Kernel(Listener),
}

/// Whether the kernel has SCTP at the moment, for all containers of the machine.
pub(crate) fn has_module() -> bool {
    Path::new("/proc/net/sctp").exists()
}

/// Opens the first kind that works.
pub(crate) fn open(settings: &Settings) -> Result<(Opened, Reason), Unavailable> {
    let user_space = || user_space::open(&settings.addresses).map(Opened::UserSpace);
    let kernel = || Listener::open(settings).map(Opened::Kernel);
    let mut problems = Unavailable::default();
    if settings.choice == Choice::Kernel || settings.choice == Choice::Auto && has_module() {
        let reason = match settings.choice {
            Choice::Auto => Reason::ModuleLoaded,
            _ => Reason::Asked,
        };
        return kernel().map(|opened| (opened, reason)).map_err(|error| {
            problems.kernel = Some(error.into());
            problems.has_module = has_module();
            problems
        });
    }
    let error = match user_space() {
        Ok(opened) if settings.choice == Choice::Auto => return Ok((opened, Reason::NoModule)),
        Ok(opened) => return Ok((opened, Reason::Asked)),
        Err(error) => error,
    };
    let reason = Reason::NoRawSocket(error.to_string());
    problems.user_space = Some(error.into());
    if settings.choice == Choice::UserSpace {
        return Err(problems);
    }
    // Last, because it can load the module, and that would end the associations of any
    // other program on this machine that has its own SCTP.
    kernel().map(|opened| (opened, reason)).map_err(|error| {
        problems.kernel = Some(error.into());
        problems.has_module = has_module();
        problems
    })
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        Self {
            kind: error.kind(),
            text: error.to_string(),
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UserSpace => "our own SCTP in user space",
            Self::Kernel => "the SCTP of the kernel",
        })
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asked => f.write_str("the settings ask for it"),
            Self::ModuleLoaded => f.write_str(
                "its module is loaded, and it would end the associations of any other SCTP",
            ),
            Self::NoModule => {
                f.write_str("the kernel has no SCTP loaded, and raw sockets are allowed")
            }
            Self::NoRawSocket(error) => {
                write!(f, "our own cannot open a raw socket: {error}")
            }
            Self::ModuleAppeared => f.write_str(
                "its module was loaded and ends the associations of our own SCTP. All \
                 associations are closed, and radios have to connect again",
            ),
            Self::Recovered => f.write_str("it works again"),
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SCTP does not work, so no radio from outside can connect.")?;
        if let Some(problem) = &self.user_space {
            write!(f, " Our own SCTP over raw sockets: {}.", problem.text)?;
        }
        if let Some(problem) = &self.kernel {
            write!(f, " The SCTP of the kernel: {}.", problem.text)?;
        }
        let refused = |problem: &Option<Problem>, kind| {
            problem.as_ref().is_some_and(|problem| problem.kind == kind)
        };
        if refused(&self.kernel, io::ErrorKind::AddrInUse) {
            return f.write_str(" Stop the program that has the port, or choose another port.");
        }
        let mut remedies = Vec::new();
        if refused(&self.user_space, io::ErrorKind::PermissionDenied) {
            remedies.push(
                "allow the capability NET_RAW, which a normal user also needs on the program \
                 file: setcap cap_net_raw+p",
            );
        }
        if self.kernel.is_some() && !self.has_module {
            remedies.push("load the kernel module on this machine: modprobe sctp");
        }
        if !remedies.is_empty() {
            write!(f, " To solve it, {}.", remedies.join(", or "))?;
        }
        Ok(())
    }
}

impl std::error::Error for Unavailable {}
