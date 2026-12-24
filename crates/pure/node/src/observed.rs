use core::fmt;

/// Lets a message be shown and stored without its keys.
///
/// Snapshots have to contain keys, so messages serialize them. Whatever keeps or
/// shows what happens in a run must not. See [`Observed`].
pub trait HideKeys {
    /// A copy in which every key is replaced by zeros. The rest stays as it is.
    ///
    /// If it cannot tell where a key is, it hides everything that could be one.
    /// Take the message apart without `..` or `_`, so that a new field or variant
    /// does not compile until somebody has decided about it. That covers only the
    /// types that are taken apart. A key added deeper inside a type that is kept
    /// whole, such as an error, still compiles, so whoever adds one has to look for
    /// the messages that carry that type.
    #[must_use]
    fn without_keys(&self) -> Self;
}

/// A message as an [`Observer`](crate::Observer) gets it.
///
/// It does not serialize, and `Debug` leaves the keys out, so a key can only get
/// into an output through [`Observed::with_keys`]. Nothing is copied before a
/// reader asks for it.
///
/// ```compile_fail,E0277
/// fn store<M: rusty_core_node::HideKeys>(message: rusty_core_node::Observed<'_, M>) {
///     fn write(_: impl serde::Serialize) {}
///     write(message);
/// }
/// ```
///
/// ```
/// fn store<M: rusty_core_node::HideKeys + serde::Serialize>(
///     message: rusty_core_node::Observed<'_, M>,
/// ) {
///     fn write(_: impl serde::Serialize) {}
///     write(message.without_keys());
/// }
/// ```
#[derive(PartialEq, Eq)]
pub struct Observed<'a, M>(&'a M);

impl<'a, M: HideKeys> Observed<'a, M> {
    /// Wraps a message. Only runtimes need this.
    #[must_use]
    pub const fn new(message: &'a M) -> Self {
        Self(message)
    }

    /// The message with zeros in place of its keys. This is what to store and
    /// show.
    #[must_use]
    pub fn without_keys(self) -> M {
        self.0.without_keys()
    }

    /// The message as it was sent, keys included.
    ///
    /// Only for an export of keys that the user asked for, and for tests.
    #[must_use]
    pub const fn with_keys(self) -> &'a M {
        self.0
    }
}

// Derived implementations would ask for the same of `M`.
impl<M> Clone for Observed<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for Observed<'_, M> {}

impl<M: HideKeys + fmt::Debug> fmt::Debug for Observed<'_, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.without_keys().fmt(f)
    }
}
