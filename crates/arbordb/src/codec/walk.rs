//! The walk over a whole value, which reads each byte of its blob once.
//!
//! The encoder writes each vnode once, and records its offset once, in the container that holds it.
//! In a corrupted blob, several offsets may lead to one vnode, and several fields may share the bytes of their names:
//! ten lists, each of which holds the next one ten times over, would make ten billion vnodes
//! out of a few hundred bytes.
//! So a walk takes the bytes of each vnode that it reads out of those of the blob ([`Unread`]),
//! and fails with [`Corrupt`](crate::error::AdbError::Corrupt) once it would read some of them again:
//! what it makes of a value, and the time that it takes, keep to the size of its blob.

use std::{collections::BTreeMap, slice::Iter};

use super::{
    archived::ArchivedNode,
    bounds::Unread,
    layout::{Element, Field, CONTAINER_LEN},
    Reader,
};

use crate::{
    data::Scalar,
    error::{AdbError, AdbResult},
    value::Value,
    vnode::NodeKind,
};

/// The elements of a list, in order.
pub(crate) struct Elements<'a> {
    /// The list.
    list:  ArchivedNode<'a>,
    /// The entries of its table that are left.
    table: Iter<'a, Element>,
}

impl<'a> Iterator for Elements<'a> {
    type Item = AdbResult<ArchivedNode<'a>>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.table.next().map(|entry| self.list.child(entry))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.table.size_hint()
    }
}

impl ExactSizeIterator for Elements<'_> {}

/// The fields of an object, each its name and its vnode, in name order.
pub(crate) struct Fields<'a, 'u> {
    /// The object.
    object: ArchivedNode<'a>,
    /// The entries of its table that are left.
    table:  Iter<'a, Field>,
    /// The bytes that the walk may still read, out of which each name is taken.
    unread: &'u Unread,
}

impl<'a> Iterator for Fields<'a, '_> {
    type Item = AdbResult<(&'a str, ArchivedNode<'a>)>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.table.next().map(|entry| {
            let name = self.object.walk_name(entry, self.unread)?;

            Ok((name, self.object.child(entry)?))
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.table.size_hint()
    }
}

impl ExactSizeIterator for Fields<'_, '_> {}

/// The children of a container that a walk goes through, those that it has not read yet.
enum Children<'a, 'u> {
    /// Those of a list.
    Elements(Elements<'a>),
    /// Those of an object.
    Fields(Fields<'a, 'u>),
}

impl<'a> Iterator for Children<'a, '_> {
    type Item = AdbResult<ArchivedNode<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Elements(elements) => elements.next(),
            Self::Fields(fields) => fields.next().map(|field| field.map(|(_, child)| child)),
        }
    }
}

impl<'a> ArchivedNode<'a> {
    /// The scalar of this vnode, a leaf, on a walk that takes its bytes out of `unread`.
    pub(crate) fn scalar(&self, unread: &Unread) -> AdbResult<Scalar> {
        unread.take(1)?;

        let mut reader = Reader::new(self.body());
        let scalar = Scalar::decode(&mut reader);
        unread.spend(reader.position());

        scalar
    }

    /// Whether this vnode is a leaf that holds `scalar`, byte for byte, so that `-0.0` is not `0.0`, and a NaN is
    /// itself, on a walk that takes its bytes out of `unread`.
    /// The scalar is encoded into `scratch`, a buffer that the walk reuses from leaf to leaf.
    #[inline]
    pub(crate) fn holds_scalar(&self, scalar: &Scalar, unread: &Unread, scratch: &mut Vec<u8>) -> AdbResult<bool> {
        if self.kind()? != NodeKind::Leaf {
            return Ok(false);
        }

        scratch.clear();
        scalar.encode(scratch);

        // A scalar's encoding delimits itself:
        // the bytes after the tag start with that of the scalar only when they encode the same one.
        if !self.body().starts_with(scratch) {
            return Ok(false);
        }

        unread.take(1 + scratch.len())?;

        Ok(true)
    }

    /// The elements of this vnode, a list, on a walk that takes its bytes out of `unread`, not those of its elements.
    pub(crate) fn elements(self, unread: &Unread) -> AdbResult<Elements<'a>> {
        let table = self.table()?;
        unread.take(CONTAINER_LEN + size_of_val(table))?;

        Ok(Elements {
            list:  self,
            table: table.iter(),
        })
    }

    /// The fields of this vnode, an object, on a walk that takes its bytes out of `unread`,
    /// those of the names included, not those of its children.
    pub(crate) fn fields<'u>(self, unread: &'u Unread) -> AdbResult<Fields<'a, 'u>> {
        let table = self.table()?;
        unread.take(CONTAINER_LEN + size_of_val(table))?;

        Ok(Fields {
            object: self,
            table: table.iter(),
            unread,
        })
    }

    /// Materialises this vnode's subtree into an owned [`Value`].
    pub(crate) fn to_value(self) -> AdbResult<Value> {
        self.value(&Unread::new(self.blob_len()))
    }

    /// [`to_value`](Self::to_value), on a walk that takes the bytes that it reads out of `unread`.
    pub(crate) fn value(self, unread: &Unread) -> AdbResult<Value> {
        match self.kind()? {
            NodeKind::Leaf => self.scalar(unread).map(Value::Leaf),
            NodeKind::List => {
                let elements = self.elements(unread)?;

                let mut items = Vec::with_capacity(elements.len());
                for element in elements {
                    items.push(element?.value(unread)?);
                }

                Ok(Value::List(items))
            }
            NodeKind::Object => {
                let mut map = BTreeMap::new();
                for field in self.fields(unread)? {
                    let (name, child) = field?;
                    map.insert(name.to_string(), child.value(unread)?);
                }

                Ok(Value::Node(map))
            }
        }
    }

    /// Reads this vnode's subtree whole, for the failure of a walk over it: a sound one passes,
    /// even one that goes deeper than the database takes a value. It leaves the vnodes there, which no read reaches.
    ///
    /// It keeps the containers that it goes through in a list, rather than call itself at each step down:
    /// the read of a single field may run it, which takes no stack for the depth of the value.
    pub(crate) fn check(self) -> AdbResult<()> {
        let unread = Unread::new(self.blob_len());

        let mut open: Vec<Children<'_, '_>> = Vec::new();
        let mut node = self;
        loop {
            match node.kind()? {
                NodeKind::Leaf => drop(node.scalar(&unread)?),
                NodeKind::List => open.push(Children::Elements(node.elements(&unread)?)),
                NodeKind::Object => open.push(Children::Fields(node.fields(&unread)?)),
            }

            // The next vnode is the next child of the innermost container that has one left.
            node = loop {
                let Some(children) = open.last_mut() else {
                    return Ok(());
                };

                match children.next() {
                    Some(Err(AdbError::TooDeep {
                        ..
                    })) => {}
                    Some(child) => break child?,
                    None => drop(open.pop()),
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::codec::{encode, ArchivedValue, Depth, NodeEncoder};

    /// Asserts that each walk over the value of `blob` ends with an error, or that none does.
    #[track_caller]
    fn assert_walks(blob: &[u8], sound: bool) {
        let root = ArchivedValue::new(blob, Depth::default()).unwrap().root();

        for walked in [root.check(), root.to_value().map(drop)] {
            assert_eq!(walked.is_ok(), sound);
            assert_matches!(walked, Ok(()) | Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_walk_reads_no_vnode_twice() {
        // A list, then an object, each entry of which leads to the same text of a hundred bytes.
        for (times, sound) in [(1, true), (10, false)] {
            let names: Vec<String> = (0..times).map(|n| n.to_string()).collect();
            let text = |enc: &mut NodeEncoder| {
                enc.begin()?;
                enc.leaf(&Scalar::Str("x".repeat(100)))
            };

            let list = NodeEncoder::blob(Depth::default(), |enc| {
                let text = text(enc)?;

                Ok(enc.list(&vec![text; times]))
            });

            let object = NodeEncoder::blob(Depth::default(), |enc| {
                let text = text(enc)?;
                let fields: Vec<(&str, u32)> = names.iter().map(|name| (name.as_str(), text)).collect();

                Ok(enc.object(&fields))
            });

            assert_walks(&list.unwrap(), sound);
            assert_walks(&object.unwrap(), sound);
        }

        // A list that leads twice to a list, which leads twice to another one, and so on.
        let lists = NodeEncoder::blob(Depth::default(), |enc| {
            for _ in 0..100 {
                enc.begin()?;
            }

            let innermost = enc.leaf(&Scalar::Null)?;

            Ok((0..100).fold(innermost, |child, _| enc.list(&[child; 2])))
        });

        assert_walks(&lists.unwrap(), false);
    }

    /// The blob of a leaf in `depth` lists, one in the other, whatever the depth.
    fn lists(depth: usize) -> Vec<u8> {
        NodeEncoder::blob(Depth::unlimited(), |enc| {
            for _ in 0..depth {
                enc.begin()?;
            }

            let innermost = enc.leaf(&Scalar::Null)?;

            Ok((0..depth).fold(innermost, |child, _| enc.list(&[child])))
        })
        .unwrap()
        .to_vec()
    }

    #[test]
    fn a_check_leaves_the_vnodes_that_stand_too_deep_for_a_read() {
        let checked = |blob: &[u8], max| ArchivedValue::new(blob, Depth::root(max)).unwrap().root().check();

        // A sound value passes, though a walk that makes the whole of it is refused.
        let mut blob = lists(3);
        for max in [0, 1, 2] {
            let root = ArchivedValue::new(&blob, Depth::root(max)).unwrap().root();
            assert!(root.check().is_ok());
            assert_matches!(root.to_value(), Err(AdbError::TooDeep { max_depth }) if max_depth == max);
        }

        // The leaf, which stands first, past the header, holds a scalar of no type: no read goes there but at the
        // limit.
        blob[6] = 99;
        assert!(checked(&blob, 2).is_ok());
        assert_matches!(checked(&blob, 3), Err(AdbError::Corrupt(_)));

        // The names of the deepest objects are read, though their fields are not: here, all of them share their bytes.
        let shared = NodeEncoder::blob(Depth::default(), |enc| {
            enc.begin()?;
            enc.begin()?;
            let leaf = enc.leaf(&Scalar::Null)?;
            let object = enc.object(&[(&"x".repeat(1_000), leaf)]);

            Ok(enc.list(&[object; 10]))
        })
        .unwrap();
        assert_matches!(checked(&shared, 1), Err(AdbError::Corrupt(_)));
    }

    #[test]
    fn a_check_takes_no_more_stack_for_a_deeper_value() {
        // A walk that called itself at each step down would overflow the stack of the thread, whatever the build.
        let blob = lists(100_000);

        assert!(
            ArchivedValue::new(&blob, Depth::unlimited())
                .unwrap()
                .root()
                .check()
                .is_ok()
        );
    }

    #[test]
    fn a_walk_ends_with_a_vnode_that_cannot_be_read() {
        let value = Value::Node(BTreeMap::from([(
            String::from("list"),
            Value::List(vec![Value::Leaf(Scalar::Bool(true)), Value::new_empty_list()]),
        )]));

        let blob = encode(&value, Depth::default()).unwrap();
        assert_walks(&blob, true);

        // The leaf stands first, past the header: a vnode of no kind, a scalar of no type, a boolean that is neither.
        for (at, byte) in [(5, 9), (6, 99)] {
            let mut blob = blob.to_vec();
            blob[at] = byte;

            assert_walks(&blob, false);
        }
    }
}
