//! The walk over a whole value, which reads each byte of its blob once.
//!
//! The encoder writes each vnode once, and records its offset once, in the container that holds it.
//! In a corrupted blob, several offsets may lead to one vnode, and several fields may share the bytes of their names:
//! ten lists, each of which holds the next one ten times over, would make ten billion vnodes
//! out of a few hundred bytes.
//! So a walk takes the bytes of each vnode that it reads out of those of the blob ([`Unread`]),
//! and fails with [`Corrupt`](crate::error::AdbError::Corrupt) once it would read some of them again:
//! what it makes of a value, and the time that it takes, keep to the size of its blob.

use super::{
    archived::ArchivedNode,
    bounds::Unread,
    layout::{Element, Field, CONTAINER_LEN},
    Reader,
};

use crate::{data::Scalar, error::AdbResult, value::Value, vnode::NodeKind};

use std::{collections::BTreeMap, slice::Iter};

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
        self.table.next().map(|entry| self.list.element(entry))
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

            Ok((name, self.object.field(entry)?))
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.table.size_hint()
    }
}

impl ExactSizeIterator for Fields<'_, '_> {}

impl<'a> ArchivedNode<'a> {
    /// The scalar of this vnode, a leaf, on a walk that takes its bytes out of `unread`.
    pub(crate) fn scalar(&self, unread: &Unread) -> AdbResult<Scalar> {
        unread.take(1)?;

        let mut reader = Reader::new(self.body());
        let scalar = Scalar::decode(&mut reader);
        unread.spend(reader.position());

        scalar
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

    /// [`to_value`](Self::to_value), on a walk that may still read `unread`.
    fn value(self, unread: &Unread) -> AdbResult<Value> {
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

    /// Reads this vnode's subtree whole, for the failure of a walk over it: a sound one passes.
    pub(crate) fn check(self) -> AdbResult<()> {
        self.check_in(&Unread::new(self.blob_len()))
    }

    /// [`check`](Self::check), on a walk that may still read `unread`.
    fn check_in(self, unread: &Unread) -> AdbResult<()> {
        match self.kind()? {
            NodeKind::Leaf => {
                self.scalar(unread)?;
            }
            NodeKind::List => {
                for element in self.elements(unread)? {
                    element?.check_in(unread)?;
                }
            }
            NodeKind::Object => {
                for field in self.fields(unread)? {
                    let (_, child) = field?;
                    child.check_in(unread)?;
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::{encode, ArchivedValue, NodeEncoder},
        error::AdbError,
    };

    use std::assert_matches;

    /// Asserts that each walk over the value of `blob` ends with an error, or that none does.
    #[track_caller]
    fn assert_walks(blob: &[u8], sound: bool) {
        let root = ArchivedValue::new(blob).unwrap().root();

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

            let list = NodeEncoder::blob(|enc| {
                let text = text(enc)?;

                Ok(enc.list(&vec![text; times]))
            });

            let object = NodeEncoder::blob(|enc| {
                let text = text(enc)?;
                let fields: Vec<(&str, u32)> = names.iter().map(|name| (name.as_str(), text)).collect();

                Ok(enc.object(&fields))
            });

            assert_walks(&list.unwrap(), sound);
            assert_walks(&object.unwrap(), sound);
        }

        // A list that leads twice to a list, which leads twice to another one, and so on.
        let lists = NodeEncoder::blob(|enc| {
            for _ in 0..100 {
                enc.begin()?;
            }

            let innermost = enc.leaf(&Scalar::Null)?;

            Ok((0..100).fold(innermost, |child, _| enc.list(&[child; 2])))
        });

        assert_walks(&lists.unwrap(), false);
    }

    #[test]
    fn a_walk_ends_with_a_vnode_that_cannot_be_read() {
        let value = Value::Node(BTreeMap::from([(
            String::from("list"),
            Value::List(vec![Value::Leaf(Scalar::Bool(true)), Value::new_empty_list()]),
        )]));

        let blob = encode(&value).unwrap();
        assert_walks(&blob, true);

        // The leaf stands first, past the header: a vnode of no kind, a scalar of no type, a boolean that is neither.
        for (at, byte) in [(5, 9), (6, 99)] {
            let mut blob = blob.clone();
            blob[at] = byte;

            assert_walks(&blob, false);
        }
    }
}
