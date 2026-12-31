//! [`Needs`] — what the scalars of a value ask of a release that reads the file, beyond ArborDb 1.0.0.

use std::{
    ops::BitOrAssign,
    sync::atomic::{AtomicU8, Ordering},
};

/// The features that a database must require for the scalars that a value holds, a set of those below:
/// ArborDb 1.0.0 would find a scalar of an unknown type there, and take a sound value for a damaged one.
///
/// Whatever writes a scalar in a value tells what it needs, up to the transaction, whose commit records it:
/// the bytes would tell it only once walked whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Needs(u8);

impl Needs {
    /// `foreign-keys`, for a link to another value ([`FKey`](crate::FKey)).
    pub(crate) const FOREIGN_KEYS: Self = Self(1);
    /// Nothing that ArborDb 1.0.0 lacks.
    pub(crate) const NONE: Self = Self(0);
    /// `standard-scalars`, for a duration, a time or an address of the standard library.
    pub(crate) const STANDARD_SCALARS: Self = Self(1 << 1);

    /// Whether `feature` is one of them.
    pub(crate) fn include(self, feature: Self) -> bool {
        self.0 & feature.0 != 0
    }
}

impl BitOrAssign for Needs {
    fn bitor_assign(&mut self, others: Self) {
        self.0 |= others.0;
    }
}

/// The [`Needs`] of the values that a transaction has stored so far, whichever thread stored each of them.
#[derive(Debug, Default)]
pub(crate) struct NotedNeeds(AtomicU8);

impl NotedNeeds {
    /// Adds `needs` to them.
    pub(crate) fn note(&self, needs: Needs) {
        // Most values have none, and leave them as they are.
        if needs != Needs::NONE {
            self.0.fetch_or(needs.0, Ordering::Relaxed);
        }
    }

    /// All of them, once the transaction stores no other value.
    pub(crate) fn into_inner(self) -> Needs {
        Needs(self.0.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transaction_keeps_the_needs_of_each_value_that_it_stores() {
        let (links, standard) = (Needs::FOREIGN_KEYS, Needs::STANDARD_SCALARS);

        for (stored, includes) in [
            (&[][..], [false, false]),
            (&[Needs::NONE], [false, false]),
            (&[links, Needs::NONE], [true, false]),
            (&[standard, standard], [false, true]),
            (&[links, standard], [true, true]),
        ] {
            let (noted, mut held) = (NotedNeeds::default(), Needs::default());
            for needs in stored {
                noted.note(*needs);
                held |= *needs;
            }

            let noted = noted.into_inner();
            assert_eq!(noted, held);
            assert_eq!([links, standard].map(|feature| noted.include(feature)), includes);
        }
    }
}
