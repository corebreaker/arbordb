//! [`Names`] — the names that lead to an entity of an index, as its row holds them.

use smallvec::SmallVec;

use crate::error::{AdbError, AdbResult};

/// The byte that ends each name, which no text in UTF-8 holds.
const END: u8 = 0xFF;

/// The names that the wildcards of a [`Pattern`](super::Pattern) take on the way to one of its entities, in order.
/// The pattern holds the other names of the path, so that the two tell the whole of it
/// ([`Pattern::path`](super::Pattern::path)).
///
/// They are one string of bytes, that of each name followed by [`END`].
/// So the names that lead to a directory begin those that lead to each entity below it, and those of no other.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Names {
    /// The names, each followed by its end.
    bytes: SmallVec<u8, 24>,
}

impl Names {
    /// Adds `name`, which the next wildcard takes.
    pub(super) fn push(&mut self, name: &str) {
        self.bytes.extend(name.as_bytes());
        self.bytes.push(END);
    }

    /// These names, then `name`.
    pub(super) fn then(&self, name: &str) -> Self {
        let mut names = self.clone();
        names.push(name);

        names
    }

    /// The bytes that hold them.
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Reads the next of the names that `left` holds, and leaves those after it there.
/// It fails with [`Corrupt`](AdbError::Corrupt) where `left` holds no whole name, or none in UTF-8.
pub(super) fn next_name<'n>(left: &mut &'n [u8]) -> AdbResult<&'n str> {
    let end = left
        .iter()
        .position(|&byte| byte == END)
        .ok_or_else(|| AdbError::Corrupt("an index row lacks a name of its entity".into()))?;

    let name = std::str::from_utf8(&left[..end])
        .map_err(|_| AdbError::Corrupt("invalid utf-8 in a name of an index row".into()))?;

    *left = &left[end + 1..];

    Ok(name)
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    #[test]
    fn the_names_of_a_directory_begin_those_of_what_it_holds_alone() {
        let ann = Names::default().then("ann");
        assert_eq!(ann.as_bytes(), b"ann\xFF");

        let below = ann.then("a name longer than what the names hold in place");
        assert!(below.as_bytes().starts_with(ann.as_bytes()));

        // A name that begins with another one leads elsewhere.
        assert!(!Names::default().then("anna").as_bytes().starts_with(ann.as_bytes()));
        assert!(!Names::default().then("an").as_bytes().starts_with(ann.as_bytes()));
    }

    #[test]
    fn names_read_back_in_order_until_none_is_left() {
        // A name may be empty, or hold what separates two names in the text of a path.
        let taken = ["ann", "", "a/b", "é"];
        let names = taken.iter().fold(Names::default(), |names, name| names.then(name));

        let mut left = names.as_bytes();
        for name in taken {
            assert_eq!(next_name(&mut left).unwrap(), name);
        }

        assert!(left.is_empty());
        assert_matches!(next_name(&mut left), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_name_that_is_cut_short_or_holds_no_text_is_corrupt() {
        for bytes in [&b"ann"[..], b"\xE9\xFF", b"a\xFEb\xFF"] {
            assert_matches!(next_name(&mut { bytes }), Err(AdbError::Corrupt(_)), "{bytes:?}");
        }
    }
}
