//! Which build of Rusty Core this is.

/// The version, and with it the commit that was built: `0.2.0+0123456789ab`. It ends with
/// `.modified` if the source was changed after that commit. Without Git, only the version is known.
///
/// Everything after the `+` is for people, and does not make a version newer (Semantic
/// Versioning 2.0.0, item 10).
pub const VERSION: &str = env!("RUSTY_CORE_VERSION");

/// The whole number of the commit, if it is known.
pub(crate) const COMMIT: Option<&str> = option_env!("RUSTY_CORE_COMMIT");
