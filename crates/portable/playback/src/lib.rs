//! Pauses, steps, saves and forks a simulated run.
//!
//! [`Playback`] owns one run. It has no thread and no clock: whoever calls
//! [`Playback::advance`] decides when the run goes on and how far, and can do so in small
//! slices to stay responsive. [`Pace`] says how far that is if the run should keep up with a
//! clock. None of this changes what happens in the run.
//!
//! [`Playback::change`] adds phones and steps while the run stands still. That does change
//! what happens, so it is recorded with its [`Place`].
//!
//! # Saving
//!
//! A [`Snapshot`] is a place in a run, and not the state of its nodes. [`Restoring`] runs the
//! scenario again up to that place, with what was added on the way, and then compares the state with a hash. So a snapshot from a
//! stranger can do no more than a scenario from a stranger, and whoever watches from the start can
//! record a restored run completely. `docs/adr/0017-snapshots.md` has the reasons.
//!
//! A [`Playback`] can also be cloned, which copies the state at once and takes as much memory again.
//!
//! A snapshot has the seed of its scenario, from which all test keys follow. Treat it as you
//! would treat the scenario.

mod budget;
mod pace;
mod playback;
mod snapshot;
mod state;

pub use budget::{Budget, Meter, advance_within};
pub use pace::{Pace, Speed};
pub use playback::{ChangeError, Place, Playback, Progress, Recorded, Rest, StartError, Until};
pub use snapshot::{RestoreError, Restoring, SaveError, Snapshot};
