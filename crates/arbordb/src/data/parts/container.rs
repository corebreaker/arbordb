//! [`Parts`] - the parts of a container, and the [`Writer`] lent to each function that writes one of them.

use std::cell::RefCell;

use super::{state::State, Tell};
use crate::{
    access::{MemTree, Reader, Writer},
    codec::NodeEncoder,
    data::{AData, AFlatten, Scalar},
    error::AdbResult,
    path::VPath,
    value::Value,
    vnode::NodeKind,
};

/// The parts of a container one at least of which a function writes: the derive tells them one by one,
/// in the order of the `store` of the container, then has the container [written](Self::encode).
///
/// A function writes through it, at the path of its part from the container, which stands at the root:
/// nothing of what holds the container is there.
/// It is answered as it would be by a [`MemTree`] in which the `store` of the container builds it
/// (`tests/functions_of_fields.rs`).
///
/// Public only so that the code the derive generates can use it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub struct Parts<'t>(RefCell<State<'t>>);

impl<'t> Parts<'t> {
    /// An object that `enc` is to write next, no part of which has come.
    #[inline(always)]
    pub fn object(enc: &NodeEncoder) -> Self {
        Self(RefCell::new(State::new(enc.depth(), false)))
    }

    /// A list that `enc` is to write next, no part of which has come.
    #[inline(always)]
    pub fn list(enc: &NodeEncoder) -> Self {
        Self(RefCell::new(State::new(enc.depth(), true)))
    }

    /// Tells the tag of a variant, `tag`, at `name`.
    pub fn tag(&mut self, name: &'t str, tag: &'t &'t str) {
        self.0.get_mut().tell(name, tag);
    }

    /// Writes the container into `enc`, once each of its parts has come, and returns its offset.
    pub fn encode(&mut self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        self.0.get_mut().encode(enc)
    }

    /// What `access` makes of the tree, where it finds at `at` what it would in the whole container.
    fn on_tree<T>(&self, at: &VPath, access: impl FnOnce(&MemTree) -> AdbResult<T>) -> AdbResult<T> {
        access(self.0.borrow_mut().reach(at)?)
    }
}

// A function runs in a frame of its own: that of the container stays on the stack while its parts are written,
// however deep they go.
impl<'t> Tell<'t> for Parts<'t> {
    type Writer = Self;

    fn value<T: AData>(&mut self, name: &'t str, value: &'t T) {
        self.0.get_mut().tell(name, value);
    }

    #[inline(never)]
    fn write(&mut self, name: &'t str, store: impl FnOnce(&Self, &VPath) -> AdbResult<()>) {
        if let Some(at) = self.0.get_mut().begin(name) {
            let stored = store(self, &at);
            self.0.get_mut().end(stored);
        }
    }

    #[inline(never)]
    fn merge(&mut self, store: impl FnOnce(&Self, &VPath) -> AdbResult<()>) {
        if !self.0.get_mut().has_failed() {
            let stored = store(self, &VPath::root());
            self.0.get_mut().end(stored);
        }
    }
}

impl Reader for Parts<'_> {
    fn scalar_at(&self, at: &VPath) -> AdbResult<Option<Scalar>> {
        self.on_tree(at, |tree| tree.scalar_at(at))
    }

    fn kind_at(&self, at: &VPath) -> AdbResult<Option<NodeKind>> {
        self.on_tree(at, |tree| tree.kind_at(at))
    }

    fn len_at(&self, at: &VPath) -> AdbResult<usize> {
        self.on_tree(at, |tree| tree.len_at(at))
    }

    fn keys_at(&self, at: &VPath) -> AdbResult<Vec<String>> {
        self.on_tree(at, |tree| tree.keys_at(at))
    }

    fn exists_at(&self, at: &VPath) -> AdbResult<bool> {
        self.on_tree(at, |tree| tree.exists_at(at))
    }

    fn leaf_at(&self, at: &VPath) -> AdbResult<Scalar> {
        self.on_tree(at, |tree| tree.leaf_at(at))
    }

    fn value_at(&self, at: &VPath) -> AdbResult<Value> {
        self.on_tree(at, |tree| tree.value_at(at))
    }

    fn max_depth(&self) -> u32 {
        self.0.borrow().depth().left()
    }
}

impl Writer for Parts<'_> {
    fn put_scalar(&self, at: &VPath, scalar: Scalar) -> AdbResult<()> {
        self.0.borrow_mut().put_scalar(at, scalar)
    }

    fn ensure_container(&self, at: &VPath, list: bool) -> AdbResult<()> {
        // The `store` of a flattened type begins with the object, which is there already.
        if at.is_root() {
            let state = self.0.borrow();

            if !state.is_whole() && state.is_list() == list {
                return Ok(());
            }
        }

        self.on_tree(at, |tree| tree.ensure_container(at, list))
    }

    fn remove(&self, at: &VPath) -> AdbResult<bool> {
        self.on_tree(at, |tree| tree.remove(at))
    }
}

/// Writes `value`, a struct stored as an object, from the fields that it tells, and returns its offset.
///
/// The `encode_node` of a derived struct that holds a field which only a [`Writer`] takes makes this call alone.
/// Public only so that the code the derive generates can make it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub fn encode_parts<T: AFlatten>(value: &T, enc: &mut NodeEncoder) -> AdbResult<u32> {
    let mut parts = Parts::object(enc);
    value.tell_parts(&mut parts);

    parts.encode(enc)
}
