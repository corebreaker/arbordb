//! Making room for an element in a list, before another one: [`make_room`].
//!
//! No write of a [`Writer`] moves the elements of a list but a removal, which has those after it take one place less.
//! So an operation that inserts an element, as [`SetMut::insert`](crate::data::SetMut::insert),
//! has its writer make room for it, then stores it there, all in one write ([`in_one_write`](super::in_one_write)).
//!
//! The cursor of `WriteTxn::fetch_mut` makes that room in the draft of its file's entry, by an errand
//! (see [`store`](mod@super::store)): the elements move there all at once, whatever they hold.
//! Any other writer makes none: each element is then copied one place further through it, vnode by vnode,
//! the last one first.
//! Either way, an element moves with all that it holds:
//! were it loaded, then stored, it would lose the fields that its type does not know.

use std::sync::Arc;

use super::{
    store::{send, Errand},
    Writer,
};
use crate::{data::Scalar, error::AdbResult, path::VPath, vnode::NodeKind};

/// Has the element at `index` of the list at `list`, and those after it, take one place further, through `writer`,
/// and returns the path of the place that they leave, where a `Null` leaf stands for another element to replace.
/// Where `index` is that of the end of the list, nothing moves, and nothing stands there yet.
///
/// It is part of an operation that [`in_one_write`](super::in_one_write) makes one write:
/// a cursor with no draft open copies the elements, each vnode in a write of its own.
pub(crate) fn make_room(writer: &Arc<dyn Writer + '_>, list: &VPath, index: usize) -> AdbResult<VPath> {
    let place = list.child_index(index as u64);
    let len = writer.len_at(list)?;

    if !send(writer, Errand::MakeRoom(place.clone()))? {
        for held in (index..len).rev() {
            let from = list.child_index(held as u64);
            copy(writer, &from, &list.child_index(held as u64 + 1))?;

            // Its place is for the element before it, or for the new one: a struct stored there would keep its fields.
            writer.put_scalar(&from, Scalar::Null)?;
        }
    }

    Ok(place)
}

/// Copies the vnode at `from`, with all that it holds, to `to`, where a leaf stands, or nothing, through `writer`.
///
/// It calls itself at each step down, no deeper than `writer` reads a value.
fn copy(writer: &Arc<dyn Writer + '_>, from: &VPath, to: &VPath) -> AdbResult<()> {
    match writer.kind_at(from)? {
        Some(NodeKind::List) => {
            writer.ensure_container(to, true)?;

            (0..writer.len_at(from)? as u64)
                .try_for_each(|index| copy(writer, &from.child_index(index), &to.child_index(index)))
        }
        Some(NodeKind::Object) => {
            writer.ensure_container(to, false)?;

            (writer.keys_at(from)?.iter()).try_for_each(|name| copy(writer, &from.child_key(name), &to.child_key(name)))
        }
        // A leaf, or nothing, which the read refuses.
        _ => writer.put_scalar(to, writer.leaf_at(from)?),
    }
}
