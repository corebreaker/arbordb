//! A [`Writer`] that builds a value in memory, used by `store`.
//!
//! `AData::store` drives this to assemble an owned [`Value`]; the transaction then
//! encodes the finished value into one blob. Interior mutability (`RefCell`) lets
//! the `Writer` methods take `&self`, matching the shared-cursor shape.
//!
//! A write adds to the value under construction, or fails and changes nothing.
//! One that the value has no room for — through a leaf or a container of the other kind, or past the end of a list —
//! fails with `UnexpectedNode` or `IndexOutOfRange`, as through a mutable accessor.
//! So does one that would replace a container that an earlier write placed, with what other writes put in it:
//! a scalar or a container of the other kind, stored at the object of a struct by a field flattened into it, say.
//! A container of the wanted kind is kept instead, so that the fields of a flattened struct merge into its parent's.

use super::{Reader, Writer};
use crate::{
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::VPath,
    value::Value,
};

use std::cell::{Cell, RefCell};

/// A value being assembled in memory.
pub(crate) struct MemWriter {
    /// The value under construction; `RefCell` lets the `Writer` methods take `&self`.
    value:   RefCell<Value>,
    /// Whether a write has placed a vnode yet. Until one has, the root is a placeholder,
    /// the empty object a fresh builder starts from, which a first write at the root replaces whatever its kind.
    started: Cell<bool>,
}

impl MemWriter {
    /// A fresh builder rooted at an empty object.
    pub(crate) fn new() -> Self {
        Self {
            value:   RefCell::new(Value::new_empty_node()),
            started: Cell::new(false),
        }
    }

    /// Consumes the builder, yielding the assembled value.
    pub(crate) fn into_value(self) -> Value {
        self.value.into_inner()
    }

    /// The kind of the container that an earlier write placed at `at` in `value`, if one did:
    /// it holds what other writes put in it, which a write of another kind there would drop.
    fn placed_container(&self, value: &Value, at: &VPath) -> Option<NodeKind> {
        if !self.started.get() {
            return None;
        }

        match value.subtree(at)? {
            Value::Leaf(_) => None,
            container => Some(container.node_kind()),
        }
    }
}

/// The refusal of a write of a vnode of the kind `expected` at `at`, where an earlier write placed a container
/// of the kind `found`.
fn refusal(at: &VPath, expected: NodeKind, found: NodeKind) -> AdbError {
    AdbError::UnexpectedNode {
        path:     at.clone(),
        expected: expected.as_str(),
        found:    found.as_str(),
    }
}

impl Reader for MemWriter {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        Ok(self.value.borrow().subtree(at).and_then(|node| node.leaf().cloned()))
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        Ok(self.value.borrow().subtree(at).map(Value::node_kind))
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        match self.value.borrow().subtree(at) {
            Some(Value::List(list)) => Ok(list.len()),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not a list"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        }
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        match self.value.borrow().subtree(at) {
            Some(Value::Node(map)) => Ok(map.keys().cloned().collect()),
            Some(_) => Err(AdbError::CannotAccess(format!("'{at}' is not an object"))),
            None => Err(AdbError::PathNotFound(at.clone())),
        }
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.value.borrow().subtree(at).is_some())
    }
}

impl Writer for MemWriter {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        let mut value = self.value.borrow_mut();

        // A container that an earlier write placed holds what other writes put in it: a scalar does not replace it.
        if let Some(found) = self.placed_container(&value, at) {
            return Err(refusal(at, NodeKind::Leaf, found));
        }

        value.try_set_value(at, Value::Leaf(scalar))?;
        self.started.set(true);

        Ok(())
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        let wanted = if list { NodeKind::List } else { NodeKind::Object };
        let mut value = self.value.borrow_mut();

        match self.placed_container(&value, at) {
            // A container of the wanted kind is kept, with what earlier writes put in it.
            Some(found) if found == wanted => {}
            // One of the other kind holds what other writes put in it: it is not replaced.
            Some(found) => return Err(refusal(at, wanted, found)),
            // Nothing yet, a leaf, or the placeholder root: an empty container takes its place.
            None => {
                let empty = if list {
                    Value::new_empty_list()
                } else {
                    Value::new_empty_node()
                };

                value.try_set_value(at, empty)?;
            }
        }

        self.started.set(true);

        Ok(())
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        Ok(self.value.borrow_mut().remove_value(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }

    /// Builds `{ n: 5, xs: [1] }` through the writer methods.
    fn built() -> MemWriter {
        let w = MemWriter::new();
        w.put_scalar(&vp("n"), Scalar::I64(5)).unwrap();
        w.ensure_container(&vp("xs"), true).unwrap();
        w.put_scalar(&vp("xs[0]"), Scalar::I64(1)).unwrap();

        w
    }

    #[test]
    fn mem_writer_reads_back_what_it_built() {
        let w = built();

        assert_eq!(w.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(w.kind_at(&vp("n")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(w.kind_at(&VPath::root()).unwrap(), Some(NodeKind::Object));
        assert_eq!(w.len_at(&vp("xs")).unwrap(), 1);
        assert_eq!(
            w.keys_at(&VPath::root()).unwrap(),
            vec![String::from("n"), String::from("xs")]
        );
        assert!(w.exists_at(&vp("n")).unwrap());
        assert!(!w.exists_at(&vp("missing")).unwrap());

        // A leaf has no scalar-less container; a container has no scalar.
        assert!(w.scalar_at(&vp("xs")).unwrap().is_none());

        // Error branches: length of a non-list, keys of a non-object, and both absent.
        assert!(w.len_at(&vp("n")).is_err());
        assert!(w.len_at(&vp("missing")).is_err());
        assert!(w.keys_at(&vp("n")).is_err());
        assert!(w.keys_at(&vp("missing")).is_err());

        // `ensure_container` is a no-op when the right kind already sits there.
        w.ensure_container(&vp("xs"), true).unwrap();
        w.ensure_container(&vp("obj"), false).unwrap();
        w.ensure_container(&vp("obj"), false).unwrap();
        assert_eq!(w.kind_at(&vp("obj")).unwrap(), Some(NodeKind::Object));

        assert!(w.remove(&vp("n")).unwrap());
        assert!(!w.exists_at(&vp("n")).unwrap());

        assert_eq!(built().into_value().get_value("n"), Some(Value::Leaf(Scalar::I64(5))));
    }

    #[test]
    fn the_first_write_replaces_the_root_a_fresh_builder_starts_from_whatever_its_kind() {
        // A scalar or a list stored as the whole value takes the place of the empty object the builder starts from.
        let scalar = MemWriter::new();
        scalar.put_scalar(&VPath::root(), Scalar::I64(1)).unwrap();
        assert_eq!(scalar.into_value(), Value::Leaf(Scalar::I64(1)));

        let list = MemWriter::new();
        list.ensure_container(&VPath::root(), true).unwrap();
        list.put_scalar(&vp("[0]"), Scalar::I64(1)).unwrap();
        assert_eq!(list.into_value(), Value::List(vec![Value::Leaf(Scalar::I64(1))]));

        // An enum's store removes its vnode first: at the root, whatever the root held, the next write takes its place.
        let variant = built();
        assert!(variant.remove(&VPath::root()).unwrap());
        variant.ensure_container(&VPath::root(), false).unwrap();
        variant.put_scalar(&vp("Unit"), Scalar::Null).unwrap();
        assert_eq!(variant.into_value().keys().collect::<Vec<_>>(), ["Unit"]);
    }

    #[test]
    fn a_write_never_replaces_a_container_an_earlier_write_placed() {
        let w = built();

        // A scalar, or a container of the other kind, where a container stands — the root or one inside it —
        // is refused, naming the container, rather than dropping what earlier writes put in it.
        let refusals = [
            (
                w.put_scalar(&VPath::root(), Scalar::I64(0)),
                "unexpected vnode at '': expected leaf, found object",
            ),
            (
                w.put_scalar(&vp("xs"), Scalar::I64(0)),
                "unexpected vnode at 'xs': expected leaf, found list",
            ),
            (
                w.ensure_container(&VPath::root(), true),
                "unexpected vnode at '': expected list, found object",
            ),
            (
                w.ensure_container(&vp("xs"), false),
                "unexpected vnode at 'xs': expected object, found list",
            ),
        ];

        for (result, refusal) in refusals {
            assert_eq!(result.unwrap_err().to_string(), refusal);
        }

        // A container of the wanted kind is kept, with what is in it.
        w.ensure_container(&VPath::root(), false).unwrap();
        w.ensure_container(&vp("xs"), true).unwrap();

        assert_eq!(w.into_value(), built().into_value());
    }

    #[test]
    fn a_write_the_value_has_no_room_for_is_refused_as_try_set_value_refuses_it() {
        let w = built();

        // Through a leaf or a container of the other kind, or past the end of a list: every write is refused,
        // rather than dropped.
        for path in ["n/x", "n[0]", "xs/k", "xs[0]/k", "xs[2]", "fresh[1]"] {
            let at = vp(path);
            let refusal = built()
                .into_value()
                .try_set_value(&at, Value::Leaf(Scalar::Null))
                .unwrap_err()
                .to_string();

            assert_eq!(
                w.put_scalar(&at, Scalar::I64(0)).unwrap_err().to_string(),
                refusal,
                "a scalar at '{path}'"
            );
            assert_eq!(
                w.ensure_container(&at, true).unwrap_err().to_string(),
                refusal,
                "a list at '{path}'"
            );
            assert_eq!(
                w.ensure_container(&at, false).unwrap_err().to_string(),
                refusal,
                "an object at '{path}'"
            );
        }

        assert_eq!(w.into_value(), built().into_value());
    }

    // The production `Arc<dyn Writer>` wraps a `Send + Sync` cursor; here it wraps a
    // single-threaded `MemWriter` purely to exercise the forwarding impls in one place.
    #[allow(clippy::arc_with_non_send_sync)]
    #[test]
    fn boxed_and_arced_handles_forward_every_method() {
        // A `Box<dyn Writer>` forwards the Reader and Writer methods to the inner value.
        let boxed: Box<dyn Writer> = Box::new(built());
        boxed.put_scalar(&vp("m"), Scalar::I64(7)).unwrap();
        boxed.ensure_container(&vp("ys"), false).unwrap();
        assert_eq!(boxed.scalar_at(&vp("m")).unwrap(), Some(Scalar::I64(7)));
        assert_eq!(boxed.kind_at(&vp("m")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(boxed.len_at(&vp("xs")).unwrap(), 1);
        assert!(!boxed.keys_at(&VPath::root()).unwrap().is_empty());
        assert!(boxed.exists_at(&vp("m")).unwrap());
        assert!(boxed.remove(&vp("m")).unwrap());

        // An `Arc<dyn Writer>` forwards the same way (the accessor's shared shape).
        let arced: Arc<dyn Writer> = Arc::new(built());
        arced.put_scalar(&vp("z"), Scalar::I64(1)).unwrap();
        arced.ensure_container(&vp("zs"), true).unwrap();
        assert_eq!(arced.scalar_at(&vp("z")).unwrap(), Some(Scalar::I64(1)));
        assert_eq!(arced.kind_at(&vp("z")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(arced.len_at(&vp("zs")).unwrap(), 0);
        assert!(!arced.keys_at(&VPath::root()).unwrap().is_empty());
        assert!(arced.exists_at(&vp("z")).unwrap());
        assert!(arced.remove(&vp("z")).unwrap());

        // A `Box`/`Arc` of a bare `dyn Reader` forwards the read methods too.
        let boxed_reader: Box<dyn Reader> = Box::new(built());
        assert_eq!(boxed_reader.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(boxed_reader.kind_at(&vp("n")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(boxed_reader.len_at(&vp("xs")).unwrap(), 1);
        assert_eq!(boxed_reader.keys_at(&VPath::root()).unwrap().len(), 2);
        assert!(boxed_reader.exists_at(&vp("n")).unwrap());

        let arced_reader: Arc<dyn Reader> = Arc::new(built());
        assert_eq!(arced_reader.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(arced_reader.kind_at(&vp("n")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(arced_reader.len_at(&vp("xs")).unwrap(), 1);
        assert_eq!(arced_reader.keys_at(&VPath::root()).unwrap().len(), 2);
        assert!(arced_reader.exists_at(&vp("n")).unwrap());
    }
}
