//! [`Reached`] — the directories that a walk down a table has gone down.

use crate::{
    error::{AdbError, AdbResult},
    AKey,
};

use std::collections::HashSet;

/// The directories that a walk down a table has gone down, each of which is to be reached once.
///
/// A directory holds the keys of its children, and one name of one directory leads to each a-node of a sound table.
/// In a corrupted one, a name may lead back to a directory above it, or to one that another name leads to already:
/// the walk would then never end, or take a time that no number of a-nodes accounts for,
/// as down ten directories, each of which holds the next one under ten names.
#[derive(Default)]
pub(crate) struct Reached {
    /// Their keys.
    akeys: HashSet<AKey>,
}

impl Reached {
    /// Notes that the walk goes down `akey`, or fails with [`Corrupt`](AdbError::Corrupt) where it has already.
    pub(crate) fn enter(&mut self, akey: AKey) -> AdbResult<()> {
        if !self.akeys.insert(akey) {
            return Err(AdbError::Corrupt(format!("several names lead to the a-node {akey}")));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::assert_matches;

    #[test]
    fn a_walk_goes_down_a_directory_once() {
        let [first, second] = [AKey::generate(), AKey::generate()];

        let mut reached = Reached::default();
        reached.enter(first).unwrap();
        reached.enter(second).unwrap();

        let refused = reached.enter(first);
        assert_matches!(refused, Err(AdbError::Corrupt(_)));
    }
}
