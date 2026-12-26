//! The check of an index against the data that it covers, and its repair.
//!
//! The data alone implies every row of an index: one for each entity that its pattern selects,
//! made of the values that its columns read there. Each mutation keeps the rows so (see [`maintenance`]),
//! but a defect of an earlier release may have left some out of step, or bytes of the file may have changed.
//!
//! A [`Comparison`] computes the entries of an index again, as its back-fill does, and looks for each among its rows.
//! It tells what it finds in an [`IndexReport`], and knows what brings the index in step:
//! the rows to take out, and the entries to put in.
//!
//! [`maintenance`]: super::maintenance

mod comparison;
mod report;

pub(crate) use self::comparison::Comparison;
pub use self::report::{IndexReport, SharedKey, StaleEntry};
