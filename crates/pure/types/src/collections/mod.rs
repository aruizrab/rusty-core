//! Ordered maps and sets, for the whole project instead of those in `alloc`.
//!
//! They have the same names, so only the line that imports them differs. [`BTreeMap`] says why they exist.

pub mod btree_map;
pub mod btree_set;

pub use btree_map::BTreeMap;
pub use btree_set::BTreeSet;
