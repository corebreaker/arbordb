//! A [`Writer`] that builds a value in memory, used by `store`.
//!
//! `AData::store` drives this to assemble a value, vnode by vnode, in a [`Tree`]; the transaction then
//! encodes the finished value into one blob. Interior mutability (`RefCell`) lets
//! the `Writer` methods take `&self`, matching the shared-cursor shape.
//!
//! A write adds to the value under construction, or fails and changes nothing.
//! One that the value has no room for — through a leaf or a container of the other kind, or past the end of a list —
//! fails with `UnexpectedNode` or `IndexOutOfRange`, as through a mutable accessor,
//! and one deeper than the database takes a value, with `TooDeep`.
//! So does one that would replace a vnode that an earlier write placed, which the value would then lose:
//! a scalar or a container of the other kind, stored at the object of a struct by a field flattened into it, say,
//! or a second scalar at a leaf (`NodeWrittenTwice`), written by a field that a flattened type shadows,
//! one written by hand: the derive refuses to compile a field that a derived struct flattened beside it shadows.
//! A container of the wanted kind is kept instead, so that the fields of a flattened struct merge into its parent's.
//! Removing a vnode lets the next write place another one there, as an enum does before it stores its variant.
//! An enum at an element of a list puts a `Null` leaf there instead, which shifts no element after it:
//! where an earlier write placed the element, that leaf is refused, as any second write at a vnode is.
//! So is the `Null` leaf with which a list or a map clears a container of its kind that holds more than it stores,
//! where an earlier write placed that container: the store fails, rather than drop what that write put in it.

use super::{
    tree::{Tree, Vnode},
    Reader,
    Writer,
};
use crate::{
    codec::{Depth, NodeEncoder},
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
    path::VPath,
};

use std::cell::{Cell, RefCell};

/// A value being assembled in memory, or a part of one.
pub(crate) struct MemWriter {
    /// The value under construction; `RefCell` lets the `Writer` methods take `&self`.
    tree:    RefCell<Tree>,
    /// Whether a write has placed a vnode yet. Until one has, the root is a placeholder,
    /// the empty object a fresh builder starts from, which a first write at the root replaces whatever its kind.
    started: Cell<bool>,
}

impl MemWriter {
    /// A fresh builder rooted at an empty object, which stands at `depth`:
    /// that of the root of the value, or further down, for a part of it.
    pub(crate) fn new(depth: Depth) -> Self {
        Self {
            tree:    RefCell::new(Tree::new(depth)),
            started: Cell::new(false),
        }
    }

    /// Consumes the builder, yielding the assembled value.
    pub(crate) fn into_tree(self) -> Tree {
        self.tree.into_inner()
    }

    /// The assembled value, as a [`Value`](crate::Value), for a test to compare it with one.
    #[cfg(test)]
    pub(crate) fn into_value(self) -> crate::Value {
        self.into_tree().into_value()
    }

    /// Emits the assembled value into `enc`, and returns the offset of its root.
    pub(crate) fn encode(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        self.tree.borrow().encode(enc)
    }

    /// Places `vnode`, which holds nothing, at `at`, where no earlier write placed one.
    /// A container of the kind of `vnode` is kept, with what other writes put in it.
    /// A leaf, or a container of the other kind, is not replaced: the value would lose what an earlier write stored.
    fn place(&self, at: &VPath, vnode: Vnode) -> AdbResult<()> {
        let mut tree = self.tree.borrow_mut();
        let reached = tree.reach(at);

        if self.started.get()
            && let Some(found) = reached.found()
        {
            let wanted = vnode.kind();

            return if found == wanted && wanted != NodeKind::Leaf {
                Ok(())
            } else {
                Err(refusal(at, wanted, found))
            };
        }

        tree.put(at, reached, vnode)?;
        self.started.set(true);

        Ok(())
    }
}

/// The refusal of a write of a vnode of the kind `expected` at `at`, where an earlier write placed a vnode
/// of the kind `found`: a scalar at a leaf is written twice, any other write would replace the vnode.
fn refusal(at: &VPath, expected: NodeKind, found: NodeKind) -> AdbError {
    if expected == NodeKind::Leaf && found == NodeKind::Leaf {
        return AdbError::NodeWrittenTwice(at.clone());
    }

    AdbError::UnexpectedNode {
        path:     at.clone(),
        expected: expected.as_str(),
        found:    found.as_str(),
    }
}

impl Reader for MemWriter {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.tree.borrow().scalar_at(at)
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.tree.borrow().kind_at(at)
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.tree.borrow().len_at(at)
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.tree.borrow().keys_at(at)
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        self.tree.borrow().exists_at(at)
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        self.tree.borrow().leaf_at(at)
    }

    fn max_depth(&self) -> u32 {
        self.tree.borrow().max_depth()
    }
}

impl Writer for MemWriter {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.place(at, Vnode::Leaf(scalar))
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        self.place(at, Vnode::container(list))
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        // Removing the root leaves a `Null` leaf in its place, a placeholder again that the next write replaces.
        if at.is_root() {
            self.started.set(false);
        }

        Ok(self.tree.borrow_mut().remove(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::edits::{assert_remembers, innermost},
        value::Value,
    };

    use std::{assert_matches, sync::Arc};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }

    /// Builds `{ n: 5, xs: [1] }` through the writer methods.
    fn built() -> MemWriter {
        let w = MemWriter::new(Depth::default());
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

        // A read that needs a vnode of a given kind tells which one stands there, or that none does.
        assert_eq!(w.leaf_at(&vp("n")).unwrap(), Scalar::I64(5));
        for (refused, refusal) in [
            (
                w.len_at(&vp("n")).map(drop),
                "unexpected vnode at 'n': expected list, found leaf",
            ),
            (
                w.keys_at(&vp("n")).map(drop),
                "unexpected vnode at 'n': expected object, found leaf",
            ),
            (
                w.leaf_at(&vp("xs")).map(drop),
                "unexpected vnode at 'xs': expected leaf, found list",
            ),
            (w.len_at(&vp("missing")).map(drop), "path not found: missing"),
            (w.keys_at(&vp("missing")).map(drop), "path not found: missing"),
            (w.leaf_at(&vp("missing")).map(drop), "path not found: missing"),
        ] {
            assert_eq!(refused.unwrap_err().to_string(), refusal);
        }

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
    fn each_read_and_each_write_has_the_paths_remember_where_the_vnodes_stand() {
        let w = MemWriter::new(Depth::default());
        w.ensure_container(&VPath::root(), true).unwrap();
        w.ensure_container(&innermost(), true).unwrap();

        let list = innermost();
        w.put_scalar(&list.child_index(0), Scalar::I64(1)).unwrap();
        assert!(list.remembers());

        assert_remembers(&w);

        // A removal follows the path of the container alone, through the one above it.
        let list = innermost();
        assert!(w.remove(&list.child_index(0)).unwrap());
        assert!(list.parent().unwrap().remembers());
    }

    #[test]
    fn the_first_write_replaces_the_root_a_fresh_builder_starts_from_whatever_its_kind() {
        // A scalar or a list stored as the whole value takes the place of the empty object the builder starts from.
        let scalar = MemWriter::new(Depth::default());
        scalar.put_scalar(&VPath::root(), Scalar::I64(1)).unwrap();
        assert_eq!(scalar.into_value(), Value::Leaf(Scalar::I64(1)));

        let list = MemWriter::new(Depth::default());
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
    fn a_write_never_replaces_a_leaf_an_earlier_write_placed() {
        let w = built();

        // A second scalar at a leaf, at the root or inside it, is a write twice at one vnode;
        // a container there would replace the leaf. Both are refused, naming the leaf, rather than dropping it.
        let root = MemWriter::new(Depth::default());
        root.put_scalar(&VPath::root(), Scalar::I64(1)).unwrap();

        let refusals = [
            (
                w.put_scalar(&vp("n"), Scalar::I64(0)),
                "vnode 'n' is written twice: a value stores one vnode at each path",
            ),
            (
                w.put_scalar(&vp("xs[0]"), Scalar::I64(0)),
                "vnode 'xs[0]' is written twice: a value stores one vnode at each path",
            ),
            (
                w.ensure_container(&vp("n"), false),
                "unexpected vnode at 'n': expected object, found leaf",
            ),
            (
                w.ensure_container(&vp("xs[0]"), true),
                "unexpected vnode at 'xs[0]': expected list, found leaf",
            ),
            (
                root.put_scalar(&VPath::root(), Scalar::I64(2)),
                "vnode '' is written twice: a value stores one vnode at each path",
            ),
            (
                root.ensure_container(&VPath::root(), false),
                "unexpected vnode at '': expected object, found leaf",
            ),
        ];

        for (result, refusal) in refusals {
            assert_eq!(result.unwrap_err().to_string(), refusal);
        }

        assert_matches!(w.put_scalar(&vp("n"), Scalar::I64(0)), Err(AdbError::NodeWrittenTwice(at)) if at == vp("n"));
        assert_eq!(w.into_value(), built().into_value());
        assert_eq!(root.into_value(), Value::Leaf(Scalar::I64(1)));
    }

    #[test]
    fn a_removed_vnode_leaves_room_for_another_write() {
        // Removed, a leaf no longer stands in the way of the next write there, whatever its kind.
        let w = built();
        assert!(w.remove(&vp("n")).unwrap());
        w.put_scalar(&vp("n"), Scalar::I64(6)).unwrap();
        assert!(w.remove(&vp("n")).unwrap());
        w.ensure_container(&vp("n"), true).unwrap();
        assert_eq!(w.kind_at(&vp("n")).unwrap(), Some(NodeKind::List));

        // Removing the root leaves a placeholder that the next write replaces, as an untagged unit variant does.
        let root = MemWriter::new(Depth::default());
        root.put_scalar(&VPath::root(), Scalar::I64(1)).unwrap();
        assert!(root.remove(&VPath::root()).unwrap());
        root.put_scalar(&VPath::root(), Scalar::Null).unwrap();
        assert_eq!(root.into_value(), Value::Leaf(Scalar::Null));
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
                .try_set_value(&at, Value::Leaf(Scalar::Null), Depth::default())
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
        assert_eq!(boxed.leaf_at(&vp("m")).unwrap(), Scalar::I64(7));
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
        assert_eq!(arced.leaf_at(&vp("z")).unwrap(), Scalar::I64(1));
        assert_eq!(arced.len_at(&vp("zs")).unwrap(), 0);
        assert!(!arced.keys_at(&VPath::root()).unwrap().is_empty());
        assert!(arced.exists_at(&vp("z")).unwrap());
        assert!(arced.remove(&vp("z")).unwrap());

        // A `Box`/`Arc` of a bare `dyn Reader` forwards the read methods too.
        let boxed_reader: Box<dyn Reader> = Box::new(built());
        assert_eq!(boxed_reader.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(boxed_reader.kind_at(&vp("n")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(boxed_reader.leaf_at(&vp("n")).unwrap(), Scalar::I64(5));
        assert_eq!(boxed_reader.len_at(&vp("xs")).unwrap(), 1);
        assert_eq!(boxed_reader.keys_at(&VPath::root()).unwrap().len(), 2);
        assert!(boxed_reader.exists_at(&vp("n")).unwrap());

        let arced_reader: Arc<dyn Reader> = Arc::new(built());
        assert_eq!(arced_reader.scalar_at(&vp("n")).unwrap(), Some(Scalar::I64(5)));
        assert_eq!(arced_reader.kind_at(&vp("n")).unwrap(), Some(NodeKind::Leaf));
        assert_eq!(arced_reader.leaf_at(&vp("n")).unwrap(), Scalar::I64(5));
        assert_eq!(arced_reader.len_at(&vp("xs")).unwrap(), 1);
        assert_eq!(arced_reader.keys_at(&VPath::root()).unwrap().len(), 2);
        assert!(arced_reader.exists_at(&vp("n")).unwrap());

        // Each passes on how much further down the vnodes may go, rather than what a reader answers by default:
        // here, from two steps below the root of a value which goes five steps down.
        let part = || MemWriter::new(Depth::root(5).below(2));
        let boxed: Box<dyn Writer> = Box::new(part());
        let arced: Arc<dyn Writer> = Arc::new(part());
        let boxed_reader: Box<dyn Reader> = Box::new(part());
        let arced_reader: Arc<dyn Reader> = Arc::new(part());

        let told = [
            boxed.max_depth(),
            arced.max_depth(),
            boxed_reader.max_depth(),
            arced_reader.max_depth(),
        ];

        assert_eq!(told, [3; 4]);
    }
}
