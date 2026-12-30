//! [`InView`]: what a rooted view is given to read, as it hands it to its transaction.

use crate::{
    error::AdbResult,
    path::{APath, IntoLocation, Location},
};

/// What a view is given to read, as its transaction takes it: a path relative to the root of the view,
/// or a key or a link, which leads to what stands at that root, or below it, alone (see [`Location::within`]).
///
/// The read turns it into a [`Location`] itself, where it needs it, rather than be handed one:
/// each move of a location takes a read in the caches some hundredths more of its time.
pub(super) struct InView<'v, L> {
    /// What the view is given.
    location: L,
    /// The root of the view.
    root:     &'v APath,
}

impl<'v, L: IntoLocation> InView<'v, L> {
    /// `location` as the view of root `root` takes it.
    pub(super) fn new(location: L, root: &'v APath) -> Self {
        Self {
            location,
            root,
        }
    }
}

impl<L: IntoLocation> IntoLocation for InView<'_, L> {
    fn into_location(self) -> AdbResult<Location> {
        match self.location.into_location() {
            Ok(ref location) => Ok(location.within(self.root)),
            Err(error) => Err(error),
        }
    }
}
