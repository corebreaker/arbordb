//! [`MemTree`] — a value in memory, read and written through [`Reader`] and [`Writer`].
//!
//! `AData::store` drives one to assemble a value, vnode by vnode, in a [`Tree`]; the transaction then
//! encodes the finished value into one blob. Interior mutability (`RefCell`) lets
//! the `Writer` methods take `&self`, matching the shared-cursor shape.
//! It is public for the tests of a type whose `AData` is written by hand, which it spares a database.
//!
//! A write to a new tree adds to the value under construction, or fails and changes nothing.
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
//!
//! A write to a tree made from a [`Value`] takes the place of the vnode that it finds, which no write placed,
//! as through the cursor of a file ([`MutCursor`](super::MutCursor)): so a test sees what a `store` leaves
//! of a value already there. Were such a write refused, the right `store` of a map would fail,
//! since it first clears the map that it finds.

use std::cell::{Cell, RefCell};

use super::{
    tree::{Tree, Vnode},
    Reader,
    Writer,
};
use crate::{
    codec::{Depth, NodeEncoder},
    data::Scalar,
    error::{AdbError, AdbResult},
    path::VPath,
    value::Value,
    vnode::NodeKind,
};

/// A value in memory, to read and write through [`Reader`] and [`Writer`], with no database.
///
/// It is for the tests of a type whose [`AData`](crate::data::AData) is written by hand:
/// they see what its `store` writes, and what its `load` makes of a value built by hand.
///
/// ```
/// use std::collections::BTreeMap;
///
/// use arbordb::{
///     access::{MemTree, Reader, Writer},
///     data::{Map, MapMut, Scalar},
///     path::VPath,
///     AData,
///     AdbResult,
///     Value,
/// };
///
/// use geometry::Size;
///
/// # mod geometry {
/// #     #[derive(Debug, PartialEq)]
/// #     pub struct Size {
/// #         pub width:  u32,
/// #         pub height: u32,
/// #     }
/// # }
/// #
/// /// A frame, whose `Size` another crate defines, stored as an object that holds its two dimensions.
/// #[derive(Debug, PartialEq)]
/// struct Frame(Size);
///
/// impl AData for Frame {
///     type Mut<'t> = MapMut<'t, u32>;
///     type Ref<'t> = Map<'t, u32>;
///
///     fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
///         writer.ensure_container(at, false)?;
///         self.0.width.store(writer, &at.child_name("width"))?;
///         self.0.height.store(writer, &at.child_name("height"))
///     }
///
///     fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
///         let width = u32::load(reader, &at.child_name("width"))?;
///         let height = u32::load(reader, &at.child_name("height"))?;
///
///         Ok(Self(Size { width, height }))
///     }
/// }
///
/// # fn main() -> AdbResult<()> {
/// let frame = Frame(Size { width: 640, height: 480 });
/// let stored = Value::Node(BTreeMap::from([
///     (String::from("width"), Value::Leaf(Scalar::U32(640))),
///     (String::from("height"), Value::Leaf(Scalar::U32(480))),
/// ]));
///
/// // What `store` writes.
/// let tree = MemTree::new();
/// frame.store(&tree, &VPath::root())?;
/// assert_eq!(tree.into_value(), stored);
///
/// // What `load` makes of a value built by hand.
/// let tree = MemTree::from(stored);
/// assert_eq!(Frame::load(&tree, &VPath::root())?, frame);
/// # Ok(())
/// # }
/// ```
///
/// What a write does with a vnode that it finds in its place depends on how the tree was made:
///
/// - A [new](Self::new) tree builds a value, as [`WriteTxn::store`](crate::txn::WriteTxn::store) does: the write fails,
///   rather than replace what an earlier one placed.
/// - A tree made from a [`Value`] edits it, as a mutable accessor from [`fetch_mut`](crate::txn::WriteTxn::fetch_mut)
///   does: the write takes the place of what it finds. So a test sees what a `store` leaves of a value already there.
///
/// Either way, a container of the kind that the write asks for is kept, with what it holds.
///
/// To test an accessor, [open](crate::data::AMut::open) it on a tree made from a value, behind an `Arc`.
/// Clippy reports that `Arc` (`arc_with_non_send_sync`), since a tree serves one thread at a time:
/// allow it in the test.
pub struct MemTree {
    /// The value; `RefCell` lets the `Writer` methods take `&self`.
    tree: RefCell<Tree>,
    /// What a write does with a vnode that it finds in its place.
    rule: Cell<Rule>,
}

/// What a write does with a vnode that it finds in its place.
/// A container of the kind that the write asks for is kept, but for the placeholder of [`Start`](Self::Start).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// The value is under construction, and no write has placed a vnode yet: the root is a placeholder,
    /// the empty object that a new tree starts from, which a first write at the root replaces whatever its kind.
    Start,
    /// The value is under construction: an earlier write placed the vnode, and the write is refused.
    Build,
    /// The value was there first: the write takes the place of the vnode, with all that it holds.
    Edit,
}

impl MemTree {
    /// A tree to build a value in: an empty object, which the first write may replace by a vnode of any kind.
    pub fn new() -> Self {
        Self::rooted_at(Depth::default())
    }

    /// A [new](Self::new) tree whose root stands at `depth`: that of the root of a value,
    /// or further down, for a part of one.
    pub(crate) fn rooted_at(depth: Depth) -> Self {
        Self {
            tree: RefCell::new(Tree::new(depth)),
            rule: Cell::new(Rule::Start),
        }
    }

    /// A tree whose root, at `depth`, is a container that an earlier write placed: a list when `list`,
    /// otherwise an object.
    pub(crate) fn of_container(depth: Depth, list: bool) -> Self {
        Self {
            tree: RefCell::new(Tree::of_container(depth, list)),
            rule: Cell::new(Rule::Build),
        }
    }

    /// The same tree, under the limit that an application may set to its database
    /// ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)):
    /// a vnode more than `max_depth` steps below the root is neither read nor written ([`TooDeep`](AdbError::TooDeep)).
    /// Unless set, it is 128, as that of a database is.
    pub fn with_max_depth(self, max_depth: u32) -> Self {
        Self {
            tree: RefCell::new(self.tree.into_inner().with_max_depth(max_depth)),
            ..self
        }
    }

    /// The value that the tree holds: the whole of it, with the vnodes past the limit, if any.
    pub fn into_value(self) -> Value {
        self.into_tree().into_value()
    }

    /// A copy of the value that the tree holds, as [`into_value`](Self::into_value) gives it,
    /// for a look at it between two writes.
    pub fn to_value(&self) -> Value {
        self.tree.borrow().to_value()
    }

    /// The tree that holds the value.
    pub(crate) fn into_tree(self) -> Tree {
        self.tree.into_inner()
    }

    /// Whether the object at the root has a field named `name`.
    pub(crate) fn holds(&self, name: &str) -> bool {
        self.tree.borrow().holds(name)
    }

    /// Whether `at` leads through a container that the one at the root holds.
    pub(crate) fn leads_below(&self, at: &VPath) -> bool {
        self.tree.borrow().leads_below(at)
    }

    /// What `edit` makes of the tree, each write of which takes the place of the vnode that it finds.
    pub(crate) fn editing<T>(&self, edit: impl FnOnce(&Self) -> T) -> T {
        let rule = self.rule.replace(Rule::Edit);
        let made = edit(self);
        self.rule.set(rule);

        made
    }

    /// How many vnodes the container at the root holds.
    pub(crate) fn len(&self) -> usize {
        self.tree.borrow().len()
    }

    /// The vnodes that the tree holds.
    pub(crate) fn tree(&mut self) -> &Tree {
        self.tree.get_mut()
    }

    /// Emits the value into `enc`, and returns the offset of its root.
    pub(crate) fn encode(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        self.tree.borrow().encode(enc)
    }

    /// Places `vnode`, which holds nothing, at `at`, by the rule of the tree for the vnode there, if any.
    /// A container of the kind of `vnode` is kept, with what it holds.
    fn place(&self, at: &VPath, vnode: Vnode) -> AdbResult<()> {
        let mut tree = self.tree.borrow_mut();
        let rule = self.rule.get();
        let reached = tree.reach(at);

        if rule != Rule::Start
            && let Some(found) = reached.found()
        {
            tree.check_reach(at)?;

            let wanted = vnode.kind();
            if found == wanted && wanted != NodeKind::Leaf {
                return Ok(());
            }

            if rule == Rule::Build {
                return Err(refusal(at, wanted, found));
            }
        }

        tree.put(at, reached, vnode)?;

        if rule == Rule::Start {
            self.rule.set(Rule::Build);
        }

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

impl Default for MemTree {
    /// A [new](MemTree::new) tree.
    fn default() -> Self {
        Self::new()
    }
}

impl From<Value> for MemTree {
    /// A tree that holds the whole of `value`, for writes to edit: each takes the place of the vnode that it finds.
    ///
    /// It holds the vnodes past the limit too, which a `load` then refuses, as it does in a database.
    /// The code that goes down `value` calls itself at each step, as does that of [`into_value`](MemTree::into_value)
    /// and of [`to_value`](MemTree::to_value), and a stack that overflows ends the process:
    /// the depths that [`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth) gives for each size of stack
    /// hold here too.
    fn from(value: Value) -> Self {
        Self {
            tree: RefCell::new(Tree::of(value, Depth::default())),
            rule: Cell::new(Rule::Edit),
        }
    }
}

impl Reader for MemTree {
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

impl Writer for MemTree {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.place(at, Vnode::Leaf(scalar))
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        self.place(at, Vnode::container(list))
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        let mut tree = self.tree.borrow_mut();
        tree.check_reach(at)?;

        // Removing the root leaves a `Null` leaf in its place, a placeholder again that the next write replaces.
        if at.is_root() && self.rule.get() == Rule::Build {
            self.rule.set(Rule::Start);
        }

        Ok(tree.remove(at))
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, sync::Arc};

    use super::*;
    use crate::{
        access::{
            edits::{assert_remembers, each_edit, far_down, innermost, reads, told, Edit},
            ArchivedReader,
        },
        codec::{encode, Layout},
    };

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }

    /// Builds `{ n: 5, xs: [1] }` through the writer methods.
    fn built() -> MemTree {
        let w = MemTree::new();
        w.put_scalar(&vp("n"), Scalar::I64(5)).unwrap();
        w.ensure_container(&vp("xs"), true).unwrap();
        w.put_scalar(&vp("xs[0]"), Scalar::I64(1)).unwrap();

        w
    }

    #[test]
    fn a_new_tree_reads_back_what_was_built_in_it() {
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
    fn a_tree_made_from_a_value_reads_it_as_a_stored_one_is_read_and_holds_the_whole_of_it() {
        for steps in [0, 15, 30] {
            let (value, paths, _) = each_edit(steps);
            let blob = encode(&value, Layout::NEWEST, Depth::default()).unwrap().to_vec();

            // Under a limit that the value stays within, then under each one that stops a read on the way down.
            for max in [128].into_iter().chain(0..steps as u32 + 3) {
                let stored = ArchivedReader::new(blob.as_slice(), 0, Depth::root(max)).unwrap();
                let tree = MemTree::from(value.clone()).with_max_depth(max);

                for at in &paths {
                    assert_eq!(reads(&tree, at), reads(&stored, at), "at '{at}', within {max} steps");
                }

                assert_eq!(tree.max_depth(), max);
                assert_eq!(tree.to_value(), value);
                assert_eq!(tree.into_value(), value);
            }
        }
    }

    #[test]
    fn a_vnode_is_read_whole_whatever_the_names_of_its_fields() {
        // Each names a field, though the text of a path reads it as a step, as no name, as two of them, or as an index.
        let names = [".", "..", "", "a/b", "c[0]"];
        let fields = Value::Node(names.map(|name| (String::from(name), Value::new_empty_list())).into());
        let value = Value::Node([(String::from(".."), fields.clone())].into());

        let blob = encode(&value, Layout::NEWEST, Depth::default()).unwrap().to_vec();
        let stored = ArchivedReader::new(blob.as_slice(), 0, Depth::default()).unwrap();
        let tree = MemTree::from(value.clone());

        for reader in [&stored as &dyn Reader, &tree] {
            assert_eq!(reader.value_at(&VPath::root()).unwrap(), value);
            assert_eq!(reader.value_at(&VPath::root().child_key("..")).unwrap(), fields);
        }
    }

    #[test]
    fn a_tree_writes_and_removes_no_vnode_past_its_limit_whatever_stands_there() {
        let (value, _, edits) = each_edit(0);
        let limited = |max| MemTree::from(value.clone()).with_max_depth(max);

        for (max, edit) in (0..=3).flat_map(|max| edits.iter().map(move |edit| (max, edit))) {
            let tree = limited(max);

            let (made, past) = match edit {
                Edit::Scalar(at, scalar) => {
                    let made = tree.put_scalar(at, scalar.clone());

                    (made.map(|()| false), at.len() > max as usize)
                }
                Edit::Container(at, list) => {
                    let made = tree.ensure_container(at, *list);

                    (made.map(|()| false), at.len() > max as usize)
                }
                // Where nothing stands, there is nothing to remove: the removal fails where a read there does.
                Edit::Removal(at) => (tree.remove(at), limited(max).exists_at(at).is_err()),
                // No write of its own: each takes several.
                Edit::Vnode(..) | Edit::Room(..) => continue,
            };

            let mut expected = value.clone();
            if past {
                assert_matches!(made, Err(AdbError::TooDeep { max_depth }) if max_depth == max, "{edit:?}");
            } else {
                assert_eq!(told(made), told(edit.on(&mut expected)), "{edit:?}, within {max} steps");
            }

            assert_eq!(tree.into_value(), expected, "{edit:?}, within {max} steps");
        }

        // So it goes in a tree under construction whose limit came after its writes: no refusal names what they placed.
        let w = built().with_max_depth(0);
        for refused in [
            w.put_scalar(&vp("n"), Scalar::I64(0)),
            w.ensure_container(&vp("xs"), true),
            w.ensure_container(&vp("xs"), false),
            w.remove(&vp("n")).map(drop),
        ] {
            assert_matches!(
                refused,
                Err(AdbError::TooDeep {
                    max_depth: 0,
                })
            );
        }

        assert_eq!(w.into_value(), built().into_value());
    }

    #[test]
    fn each_read_and_each_write_has_the_paths_remember_where_the_vnodes_stand() {
        let built = MemTree::new();
        built.ensure_container(&VPath::root(), true).unwrap();
        built.ensure_container(&innermost(), true).unwrap();

        for w in [built, MemTree::from(far_down())] {
            let list = innermost();
            w.put_scalar(&list.child_index(0), Scalar::I64(1)).unwrap();
            assert!(list.remembers());

            assert_remembers(&w);

            // A removal follows the path of the container alone, through the one above it.
            let list = innermost();
            assert!(w.remove(&list.child_index(0)).unwrap());
            assert!(list.parent().unwrap().remembers());
        }
    }

    #[test]
    fn the_first_write_replaces_the_root_a_new_tree_starts_from_whatever_its_kind() {
        // A scalar or a list stored as the whole value takes the place of the empty object that the tree starts from.
        let scalar = MemTree::new();
        scalar.put_scalar(&VPath::root(), Scalar::I64(1)).unwrap();
        assert_eq!(scalar.into_value(), Value::Leaf(Scalar::I64(1)));

        let list = MemTree::new();
        list.ensure_container(&VPath::root(), true).unwrap();
        list.put_scalar(&vp("[0]"), Scalar::I64(1)).unwrap();
        assert_eq!(list.into_value(), Value::List(vec![Value::Leaf(Scalar::I64(1))]));

        // A write that is refused places nothing: the next one is the first.
        let refused = MemTree::new();
        assert!(refused.put_scalar(&vp("[0]"), Scalar::I64(1)).is_err());
        refused.ensure_container(&VPath::root(), true).unwrap();
        assert_eq!(refused.into_value(), Value::new_empty_list());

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
        let root = MemTree::new();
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
        let root = MemTree::new();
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
    // single-threaded `MemTree` purely to exercise the forwarding impls in one place.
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
        let part = || MemTree::rooted_at(Depth::root(5).below(2));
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
