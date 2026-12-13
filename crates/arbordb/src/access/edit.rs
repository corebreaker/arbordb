//! A [`Writer`] that edits a value in memory as the cursor of `WriteTxn::fetch_mut` edits a stored one.
//!
//! [`store`](super::store()) stores a value through it into the value of a file, decoded,
//! before the cursor puts the edited value in place of the file's, in one write.
//! So each of its writes changes the value as the same write through the cursor would change the file's,
//! and each of its reads answers as the cursor would answer it then:
//! a value stored through it is the value stored write by write through the cursor.
//!
//! It refuses no write for the vnode it would replace, unlike the builder that `store` drives ([`MemWriter`]):
//! a scalar replaces a leaf or a container, a container of the other kind replaces the vnode there,
//! and one of the wanted kind is kept, with what it holds, as the cursor does.
//! A write the value has no room for — through a leaf or a container of the other kind, or past the end of a list —
//! fails with `UnexpectedNode` or `IndexOutOfRange`, and changes nothing, as through the cursor.
//!
//! [`MemWriter`]: super::MemWriter

use super::{
    mem::{keys_in, len_in},
    Reader,
    Writer,
};
use crate::{data::Scalar, error::AdbResult, path::VPath, value::Value, vnode::NodeKind};

use std::cell::RefCell;

/// A value edited in memory, write by write, as a cursor edits a stored one.
pub(super) struct EditWriter {
    /// The value being edited; `RefCell` lets the `Writer` methods take `&self`.
    value: RefCell<Value>,
}

impl EditWriter {
    /// An editor of `value`.
    pub(super) fn new(value: Value) -> Self {
        Self {
            value: RefCell::new(value),
        }
    }

    /// Consumes the editor, yielding the edited value.
    pub(super) fn into_value(self) -> Value {
        self.value.into_inner()
    }
}

impl Reader for EditWriter {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        Ok(self.value.borrow().subtree(at).and_then(|node| node.leaf().cloned()))
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        Ok(self.value.borrow().subtree(at).map(Value::node_kind))
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        len_in(&self.value.borrow(), at)
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        keys_in(&self.value.borrow(), at)
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.value.borrow().subtree(at).is_some())
    }
}

impl Writer for EditWriter {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.value.borrow_mut().try_set_value(at, Value::Leaf(scalar))
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        let wanted = if list { NodeKind::List } else { NodeKind::Object };
        let mut value = self.value.borrow_mut();

        // A container of the wanted kind already in place is kept, with what it holds.
        if value.subtree(at).is_some_and(|node| node.node_kind() == wanted) {
            return Ok(());
        }

        let empty = if list {
            Value::new_empty_list()
        } else {
            Value::new_empty_node()
        };

        value.try_set_value(at, empty)
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.value.borrow_mut().remove_value(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        data::{AIdentifiable, AMut},
        ArborDb,
    };

    use std::{collections::BTreeMap, sync::Arc};

    /// A mutable accessor that holds the cursor `fetch_mut` opened, for a test to write through it directly.
    struct Raw<'t> {
        /// The cursor.
        cursor: Arc<dyn Writer + 't>,
        /// The path the accessor was opened at, the root of the value.
        base:   VPath,
    }

    impl AIdentifiable for Raw<'_> {
        fn path(&self) -> &VPath {
            &self.base
        }
    }

    impl<'t> AMut<'t> for Raw<'t> {
        fn open(cursor: Arc<dyn Writer + 't>, base: VPath) -> Self {
            Self {
                cursor,
                base,
            }
        }
    }

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }

    fn leaf(n: i64) -> Value {
        Value::Leaf(Scalar::I64(n))
    }

    /// `{ n: 5, obj: { a: 1 }, xs: [1, [2, 3]] }`.
    fn sample() -> Value {
        Value::Node(BTreeMap::from([
            (String::from("n"), leaf(5)),
            (
                String::from("obj"),
                Value::Node(BTreeMap::from([(String::from("a"), leaf(1))])),
            ),
            (
                String::from("xs"),
                Value::List(vec![leaf(1), Value::List(vec![leaf(2), leaf(3)])]),
            ),
        ]))
    }

    /// One write through a writer, and what it answered.
    type Write = fn(&dyn Writer) -> AdbResult<String>;

    /// Writes of every kind: each that a value has room for, each that it has none for, each that changes nothing.
    const WRITES: [Write; 14] = [
        |w| w.put_scalar(&vp("n"), Scalar::I64(6)).map(|()| String::new()),
        |w| w.put_scalar(&vp("obj"), Scalar::I64(7)).map(|()| String::new()),
        |w| w.put_scalar(&vp("xs[2]"), Scalar::I64(8)).map(|()| String::new()),
        |w| w.put_scalar(&vp("n/x"), Scalar::I64(9)).map(|()| String::new()),
        |w| w.put_scalar(&vp("xs[5]"), Scalar::I64(9)).map(|()| String::new()),
        |w| w.ensure_container(&vp("obj"), false).map(|()| String::new()),
        |w| w.ensure_container(&vp("xs[1]"), false).map(|()| String::new()),
        |w| w.ensure_container(&vp("fresh/deep"), true).map(|()| String::new()),
        |w| w.ensure_container(&vp("obj/a/b"), true).map(|()| String::new()),
        |w| w.remove(&vp("xs[0]")).map(|removed| removed.to_string()),
        |w| w.remove(&vp("missing")).map(|removed| removed.to_string()),
        |w| w.keys_at(&VPath::root()).map(|keys| keys.join(",")),
        |w| w.len_at(&vp("xs")).map(|len| len.to_string()),
        |w| w.remove(&VPath::root()).map(|removed| removed.to_string()),
    ];

    #[test]
    fn an_editor_changes_a_value_write_by_write_as_a_cursor_changes_a_stored_one() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();
        w.store_value("v", &sample()).unwrap();

        let raw: Raw<'_> = w.fetch_mut("v").unwrap().unwrap();
        let cursor = &*raw.cursor;
        let editor = EditWriter::new(sample());

        // Each write answers through the editor as through the cursor, and leaves the same value.
        for (step, write) in WRITES.iter().enumerate() {
            let answers = (
                write(cursor).map_err(|e| e.to_string()),
                write(&editor).map_err(|e| e.to_string()),
            );
            assert_eq!(answers.0, answers.1, "write {step}");

            let edited = editor.value.borrow().clone();
            assert_eq!(w.load_value("v").unwrap(), Some(edited), "write {step}");
        }

        assert_eq!(editor.into_value(), Value::Leaf(Scalar::Null));
    }
}
