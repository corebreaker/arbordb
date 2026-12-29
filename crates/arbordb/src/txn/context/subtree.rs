//! The walks down the subtree of an a-node: what a removal of it takes, its copy, and what a user owns in a table.
//!
//! None of them calls itself for each directory that it goes down: nothing limits how deep directories are nested,
//! and a stack that overflows ends the process. Each keeps the a-nodes left to visit in a vector instead,
//! and takes them in the order that a recursion would: a directory before what it holds, its children in name order.
//!
//! Nor does any of them trust the directories to make a tree: each notes those that it goes down ([`Reached`]),
//! and fails with [`Corrupt`](crate::error::AdbError::Corrupt) where a corrupted one leads it down one of them again.

use std::mem::replace;

use super::{
    ctx::{missing_entry, Context},
    table::put_dir,
    Directory,
};
use crate::{
    engine::{EntryKind, Reached},
    error::AdbResult,
    AKey,
};

#[cfg(feature = "permissions")]
use super::Owned;

#[cfg(feature = "permissions")]
use crate::{acl::Rights, path::APath};

/// The a-nodes that a removal of a-node `akey` takes: `akey`, and its whole subtree when it is a directory.
/// None when it has no entry.
///
/// Under `permissions`, deleting a directory needs `Delete` on each a-node that it takes along:
/// it fails at the first one on which the principal does not hold it.
///
/// Nothing is removed meanwhile, and [`remove_all`] does it once the whole subtree is read:
/// a removal that fails on the way leaves every a-node where it was.
pub(super) fn deletable(ctx: &Context, akey: AKey) -> AdbResult<Vec<AKey>> {
    let authorize = cfg_select! {
        feature = "permissions" => |akey| ctx.check(akey, Rights::Delete),
        _ => |_| Ok(()),
    };

    collect(ctx, akey, authorize)
}

/// The a-nodes that a removal of a-node `akey` takes, as [`deletable`] lists them, whatever the principal may delete:
/// the caller must already be an authorized administrator.
#[cfg(feature = "permissions")]
pub(super) fn whole(ctx: &Context, akey: AKey) -> AdbResult<Vec<AKey>> {
    collect(ctx, akey, |_| Ok(()))
}

/// The a-nodes of the subtree of `akey` that have an entry, each directory before what it holds,
/// once `authorize` has allowed each of them, before any of its content is read.
fn collect(ctx: &Context, akey: AKey, authorize: impl Fn(AKey) -> AdbResult<()>) -> AdbResult<Vec<AKey>> {
    let mut subtree = Vec::new();
    let mut reached = Reached::default();

    let mut left = vec![akey];
    while let Some(akey) = left.pop() {
        authorize(akey)?;

        // Read borrowed, at once: a file yields no children, with no copy of its value.
        let Some(children) = ctx.cascade_children(akey)? else {
            continue;
        };

        subtree.push(akey);

        if !children.is_empty() {
            reached.enter(akey)?;
            left.extend(children.into_iter().rev());
        }
    }

    Ok(subtree)
}

/// Removes the a-nodes of `subtree`, as [`deletable`] lists them: what a directory holds before the directory.
/// The link to the first of them is left to the caller.
pub(super) fn remove_all(ctx: &mut Context, subtree: Vec<AKey>) -> AdbResult<()> {
    for akey in subtree.into_iter().rev() {
        ctx.remove_entry(akey)?;
    }

    Ok(())
}

/// Deep-copies a-node `akey` (a file's blob verbatim, a directory with its whole subtree) under
/// freshly generated keys, returning that of its copy, which goes in directory `parent`:
/// the link to it there is left to the caller.
///
/// Pushes each fresh key onto `written` once its a-node is written, so that a caller can take back a copy
/// that fails midway.
/// Under `entry-timestamps`, records through `ctx` its read of each a-node it reaches, once its principal may read it,
/// as an access of it (`Context::record_access`): of each one it read before a failure too.
pub(super) fn deep_copy(ctx: &mut Context, akey: AKey, parent: AKey, written: &mut Vec<AKey>) -> AdbResult<AKey> {
    let copy = AKey::generate();
    let mut reached = Reached::default();

    // Each a-node left to copy, with the key of its copy, and that of the directory which leads to this one already.
    let mut left = vec![(akey, copy, parent)];
    while let Some((akey, fresh, parent)) = left.pop() {
        #[cfg(feature = "permissions")]
        ctx.check(akey, Rights::Access)?;

        // A file too: one that several names led to would be copied as many times.
        reached.enter(akey)?;

        // The copy reads the a-node's content, the value of a file or the children of a directory: an access of it,
        // as a `load` of the file or an `ls` of the directory is, recorded as they record it, before the read.
        #[cfg(feature = "entry-timestamps")]
        ctx.record_access(akey);

        // `kind`, `dir_children` and `entry_in` read the write-back cache first,
        // so an a-node this transaction has already changed is copied in its current state, not the stale engine one:
        // a directory or a file edit it buffered, which it trusts as its own.
        // Each copy is a fresh a-node, whose seal waits for the commit.
        match ctx.kind(akey)?.ok_or_else(missing_entry)? {
            EntryKind::File => {
                let entry = ctx.entry_in(akey, parent)?.ok_or_else(missing_entry)?;

                ctx.put_entry(fresh, &entry)?;
            }
            EntryKind::Dir => {
                let mut dir = Directory {
                    parent:   ctx.recorded_parent(parent),
                    children: ctx.dir_children(akey)?,
                };

                // The last one first, so that the first one is the next to be copied.
                for child in dir.children.values_mut().rev() {
                    let copied = AKey::generate();
                    left.push((replace(child, copied), copied, fresh));
                }

                put_dir(ctx, fresh, dir)?;
            }
        }

        written.push(fresh);
    }

    Ok(copy)
}

/// The top-most a-nodes that `uid` owns in the table, in the order of their paths.
/// An owned directory is collected whole (and not descended into);
/// a non-owned directory is descended to find owned a-nodes.
#[cfg(feature = "permissions")]
pub(super) fn owned_by(ctx: &Context, uid: u32) -> AdbResult<Vec<Owned>> {
    let mut owned = Vec::new();

    let mut reached = Reached::default();
    reached.enter(AKey::ROOT)?;

    // The directories gone down, from the root to the last one, whose path is `path`,
    // each with the children left to look at in it.
    let mut path = APath::root();
    let mut open = vec![(AKey::ROOT, ctx.dir_children(AKey::ROOT)?.into_iter())];
    while let Some((dir, children)) = open.last_mut() {
        let Some((name, child)) = children.next() else {
            open.pop();
            path.push_name("..");

            continue;
        };

        if ctx.acl(child)?.map(|acl| acl.owner_uid()) == Some(uid) {
            owned.push(Owned {
                parent: *dir,
                path: path.child_name(&name),
                name,
            });
        } else if ctx.kind(child)? == Some(EntryKind::Dir) {
            reached.enter(child)?;
            open.push((child, ctx.dir_children(child)?.into_iter()));
            path.push_name(&name);
        }
    }

    Ok(owned)
}
