use std::{collections::HashMap, sync::Arc};

use smol_str::SmolStr;

use super::{
    ctx::{missing_entry, Context},
    subtree::{deep_copy, deletable, remove_all},
    Directory,
};

use crate::{
    codec::{decode, encode, put_leaf, ArchivedValue, Depth, Layout},
    data::Scalar,
    engine::{entry_split, file_entry, with_payload, EntryKind},
    error::{AdbError, AdbResult},
    path::{APath, TreeState, VPath},
    value::Value,
    AKey,
};

#[cfg(feature = "permissions")]
use crate::{acl::Rights, inode::Acl, perm};

/// Stores the pre-encoded `value_blob` as a file at `path` (a non-root path),
/// creating parents and replacing whatever was there.
/// Every store ends here, whatever its value was encoded from: a [`Value`], a typed value or a Serde one.
pub(in crate::txn) fn store_blob_into(ctx: &mut Context, path: &APath, value_blob: &[u8]) -> AdbResult<()> {
    let (parent_path, name) = path.split_last().expect("a non-root path has a parent and a name");
    let parent = ensure_dir(ctx, &parent_path)?;

    #[cfg(feature = "permissions")]
    ctx.check(parent, Rights::Access)?;

    let akey = match ctx.child(parent, name)? {
        Some(node) => {
            if ctx.kind(node)? == Some(EntryKind::File) {
                #[cfg(feature = "permissions")]
                ctx.check(node, Rights::Modify)?;

                node
            } else {
                // Replacing a directory with a file deletes the directory's
                // subtree, so it must be deletable, and linking the new file
                // modifies the parent.
                let replaced = deletable(ctx, node)?;

                #[cfg(feature = "permissions")]
                ctx.check(parent, Rights::Modify)?;

                remove_all(ctx, replaced)?;
                let fresh = AKey::generate();
                link_child(ctx, parent, name, fresh)?;
                fresh
            }
        }
        None => {
            #[cfg(feature = "permissions")]
            ctx.check(parent, Rights::Modify)?;

            let fresh = AKey::generate();
            link_child(ctx, parent, name, fresh)?;
            fresh
        }
    };

    let entry = file_entry(ctx.recorded_parent(parent), value_blob);
    ctx.put_entry(akey, entry.as_slice())?;

    Ok(())
}

/// Resolves `path` and reads its (verified) entry — the walk-the-tree path shared by
/// [`resolve_target`] both as its default and as the fallback when a stale hint no
/// longer names a live a-node. `None` if no a-node with an entry is at `path`.
/// Errors if `path` names a directory that the write-back cache holds, which has no entry to read yet.
fn resolve_and_read(ctx: &Context, path: &APath) -> AdbResult<Option<(AKey, Vec<u8>)>> {
    let Some(akey) = ctx.resolve(path)? else {
        return Ok(None);
    };

    if let Some(entry) = ctx.read_verified(akey)? {
        return Ok(Some((akey, entry)));
    }

    match ctx.kind(akey)? {
        Some(EntryKind::Dir) => Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file"))),
        // no-coverage:start — a resolved a-node has an entry, unless the write-back cache holds it as a directory
        _ => Ok(None),
        // no-coverage:stop
    }
}

/// Resolves the target file for a scalar write, honouring a caller's key `hint`
/// where that is sound: its key and its (verified) entry, or `None` if no a-node with an entry is at `path`.
/// Errors if `path` names a directory the write-back cache holds (one in the engine is the caller's to refuse).
///
/// The `hint` is an a-node key a mutable accessor resolved for `path`, paired with the
/// transaction's resolution epoch at that moment. It is trusted only while that epoch is unchanged:
/// a path resolves through `name → child` links alone, so an unchanged epoch means `path` still resolves to the hinted
/// a-node and the directory tree need not be re-walked. An interleaved `mv`/`rm`/`store` bumps
/// the epoch — since an `AKey` is stable across renames a moved a-node stays live, but
/// `path` no longer resolves to it — so the hint is dropped and the path re-resolved
/// afresh (finding nothing if `path` is now gone), never silently patching an
/// a-node the hint's identity was relinked to elsewhere.
///
/// Under `permissions`, the accessor resolved `path` as every read of the transaction does,
/// checking `Access` on each directory it traversed and the integrity of each one it read out of the engine,
/// so a hint stands for those checks too: an ACL change bumps the epoch as well,
/// since it may deny one of those traversals, and a dropped hint resolves the path afresh through
/// [`Context::resolve`], which runs them again. The target itself is still verified and checked for `Modify`
/// by the write.
pub(super) fn resolve_target(
    ctx: &Context,
    path: &APath,
    hint: Option<(AKey, u64)>,
) -> AdbResult<Option<(AKey, Vec<u8>)>> {
    if let Some((key, epoch)) = hint
        && epoch == ctx.resolution_epoch()
        && let Some(entry) = ctx.read_verified(key)?
    {
        return Ok(Some((key, entry)));
    }

    resolve_and_read(ctx, path)
}

/// Sets the scalar at `at` inside the file at `path`. When the new scalar keeps the
/// current leaf's byte width the blob is patched in place — no decode, no
/// re-encode; otherwise the value is decoded, updated, and re-encoded.
///
/// Only a mutable accessor writes this way, and it never creates its file:
/// once none is at `path`, the write fails with [`AdbError::ValueNotFound`].
/// A value with no room for the scalar at `at` — a leaf or a container of the other kind on the way to it,
/// or a list too short to reach it — refuses it with [`AdbError::UnexpectedNode`] or [`AdbError::IndexOutOfRange`]
/// (see [`Value::try_set_value`]), rather than be written back unchanged. Either way, nothing is written.
///
/// `depth` is where the root of the value stands: a scalar deeper than the database takes a value is refused as well.
///
/// `hint` is an a-node key the caller already resolved for `path` (a mutable accessor
/// that just walked it), paired with the transaction's resolution epoch at that
/// moment, passed on to [`resolve_target`] to skip re-walking the directory tree while
/// that epoch is unchanged.
pub(in crate::txn) fn put_scalar_into(
    ctx: &mut Context,
    path: &APath,
    hint: Option<(AKey, u64)>,
    at: &VPath,
    scalar: &Scalar,
    depth: Depth,
) -> AdbResult<()> {
    let Some((akey, mut entry)) = resolve_target(ctx, path, hint)? else {
        return Err(AdbError::ValueNotFound(path.clone()));
    };

    // An existing file: edit its blob and buffer the result (written and sealed once at
    // commit through `put_file_edit`), so a burst of edits to one value coalesces into
    // a single re-encode and — under `permissions` — a single signature.
    #[cfg(feature = "permissions")]
    ctx.check(akey, Rights::Modify)?;

    set_scalar_in(&mut entry, path, at, scalar, ctx.value_layout(), depth)?;

    ctx.put_file_edit(akey, entry)
}

/// Sets `scalar` at `at` in `entry`, the entry of the file at `path`, the root of whose value stands at `depth`:
/// patched in place when it keeps the byte width of the leaf there — no decode, no re-encode —,
/// otherwise decoded, set, and re-encoded, in the layout `layout`.
/// A value with no room for the scalar at `at` refuses it, as [`Value::try_set_value`] does,
/// and the entry of a directory with [`AdbError::CannotAccess`]: either way, `entry` is left as it was.
fn set_scalar_in(
    entry: &mut Vec<u8>,
    path: &APath,
    at: &VPath,
    scalar: &Scalar,
    layout: Layout,
    depth: Depth,
) -> AdbResult<()> {
    // Fast path: a leaf that keeps its width is patched in place — every other
    // offset in the blob stays valid, so nothing is re-encoded.
    if patch_scalar(entry, at, scalar, depth)? {
        return Ok(());
    }

    // Slow path: decode the (untouched) blob, edit the value, re-encode.
    let (kind, payload) = entry_split(entry)?;
    let mut value = match kind {
        EntryKind::File => decode(payload, depth)?,
        EntryKind::Dir => {
            return Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file")));
        }
    };

    value.try_set_value(at, Value::Leaf(scalar.clone()), depth)?;
    *entry = with_payload(entry, &encode(&value, layout, depth)?)?;

    Ok(())
}

/// Writes `edited`, the entry of the file at `path` as the writes of a value stored into it in memory left it,
/// in place of `original`, the entry they were made on: so they make one write of the file
/// (see [`Draft`](crate::txn::Draft)).
///
/// Only the cursor of a mutable accessor writes this way, for `access::store`, or for an operation of several writes,
/// and it never creates its file: once none is at `path`, the write fails with [`AdbError::ValueNotFound`].
/// Nor does it write over a change that the transaction made to the file while the value was stored into it,
/// which it would drop: the write is refused with [`AdbError::CannotAccess`] when the file holds `original` no more.
/// Either way, nothing is written.
///
/// It reads the file as a scalar write does, verified unless the transaction wrote it, and checks the same right,
/// in the same order, but compares the entry with `original` where it lives, uncopied.
///
/// `hint` is the a-node key the accessor resolved for `path`, as for [`put_scalar_into`].
pub(in crate::txn) fn put_edited_file_into(
    ctx: &mut Context,
    path: &APath,
    hint: Option<(AKey, u64)>,
    original: &Arc<Vec<u8>>,
    edited: Vec<u8>,
) -> AdbResult<()> {
    // The hinted a-node while the epoch is unchanged, as for a scalar write; otherwise `path`, walked afresh.
    let akey = match hint {
        Some((akey, epoch)) if epoch == ctx.resolution_epoch() => Some(akey),
        _ => ctx.resolve(path)?,
    };

    let Some(akey) = akey else {
        return Err(AdbError::ValueNotFound(path.clone()));
    };

    let unchanged = ctx.holds_entry(akey, original)?;

    #[cfg(feature = "permissions")]
    ctx.check(akey, Rights::Modify)?;

    if !unchanged {
        return Err(AdbError::CannotAccess(format!(
            "'{path}' changed while a value was stored into it"
        )));
    }

    ctx.put_file_edit(akey, edited)
}

/// Patches `entry` in place when its file's leaf at `at` keeps its encoded width
/// under `scalar`, overwriting just that leaf's bytes and returning `true`. Returns
/// `false`, leaving `entry` untouched, when the fast path does not apply (a
/// directory, an absent or non-leaf path, or a width change) — the caller then
/// re-encodes.
pub(in crate::txn) fn patch_scalar(entry: &mut [u8], at: &VPath, scalar: &Scalar, depth: Depth) -> AdbResult<bool> {
    let Some(patch) = Patch::new(entry, at, scalar, depth, None)? else {
        return Ok(false);
    };

    patch.apply(entry);

    Ok(true)
}

/// A leaf that takes the place of another one of the same width, in the entry of a file:
/// every vnode of the value stays where it stands.
pub(in crate::txn) struct Patch {
    /// Where the leaf starts in the entry.
    start: usize,
    /// The bytes of the one that takes its place.
    leaf:  Vec<u8>,
}

impl Patch {
    /// The one that has the leaf at `at` in `entry`, the entry of a file, hold `scalar`.
    /// `None` where the fast path does not apply: a directory, an absent or non-leaf path, or another width.
    ///
    /// It is written in the layout of the leaf there, which an earlier release may have written.
    ///
    /// `tree` tells the value from any other, for the paths of many writes to remember where its vnodes stand
    /// (see [`ArchivedNode::navigate_in`](crate::codec::ArchivedNode::navigate_in)).
    pub(in crate::txn) fn new(
        entry: &[u8],
        at: &VPath,
        scalar: &Scalar,
        depth: Depth,
        tree: Option<TreeState<'_>>,
    ) -> AdbResult<Option<Self>> {
        let (kind, payload) = entry_split(entry)?;
        if kind != EntryKind::File {
            return Ok(None);
        }

        let Some(span) = ArchivedValue::new(payload, depth)?.leaf_span(at, tree)? else {
            return Ok(None);
        };

        let mut leaf = Vec::with_capacity(span.len);
        put_leaf(&mut leaf, span.layout, scalar);

        // The span is relative to the payload; the entry prefixes it with its head, so shift past that one.
        Ok((leaf.len() == span.len).then_some(Self {
            start: entry.len() - payload.len() + span.start,
            leaf,
        }))
    }

    /// Writes it in `entry`, or in a copy of it.
    pub(in crate::txn) fn apply(&self, entry: &mut [u8]) {
        entry[self.start..][..self.leaf.len()].copy_from_slice(&self.leaf);
    }
}

/// Removes the a-node at `path` (a non-root path) and its subtree. Returns whether
/// anything was removed.
pub(in crate::txn) fn rm_into(ctx: &mut Context, path: &APath) -> AdbResult<bool> {
    let (parent_path, name) = path.split_last().expect("a non-root path has a parent and a name");

    let Some(parent) = ctx.resolve(&parent_path)? else {
        return Ok(false);
    };

    #[cfg(feature = "permissions")]
    ctx.check(parent, Rights::Access)?;

    // A borrowed child lookup — `None` (nothing to remove) when `parent` is absent,
    // a file, or has no such child, so `rm` stays idempotent on a missing path.
    let Some(akey) = ctx.child(parent, name)? else {
        return Ok(false);
    };

    // Deleting an a-node needs `Delete` on it (and, for a directory, on every
    // descendant removed with it). Holding it also authorizes unlinking the
    // name from the parent.
    let removed = deletable(ctx, akey)?;

    remove_all(ctx, removed)?;
    unlink_child(ctx, parent, name)?;

    Ok(true)
}

/// Relinks the a-node at `src` to `dst`, keeping its identity.
///
/// Where the format of the database has the entry of an a-node record the directory that holds it,
/// a move to another directory writes that of the a-node again.
pub(in crate::txn) fn mv_into(ctx: &mut Context, src: &APath, dst: &APath) -> AdbResult<()> {
    let (src_parent_path, src_name) = src.split_last().expect("a non-root path has a parent and a name");
    let (dst_parent_path, dst_name) = dst.split_last().expect("a non-root path has a parent and a name");

    let Some(src_parent) = ctx.resolve(&src_parent_path)? else {
        return Err(AdbError::ValueNotFound(src.clone()));
    };

    #[cfg(feature = "permissions")]
    ctx.check(src_parent, Rights::Access)?;

    let Some(akey) = ctx.child(src_parent, src_name)? else {
        return Err(AdbError::ValueNotFound(src.clone()));
    };

    // A move relinks the source elsewhere: it leaves its old name (a delete on
    // the source, which also authorizes unlinking it from its parent) and
    // appears under a new one (a modify of the destination parent).
    #[cfg(feature = "permissions")]
    ctx.check(akey, Rights::Delete)?;

    // The entry to write again is read, and so verified, before anything changes:
    // the move of one that was altered outside the library is refused, and leaves every a-node where it was.
    let is_rewritten = src_parent_path != dst_parent_path && ctx.recorded_parent(src_parent).is_some();
    if is_rewritten {
        ctx.kind(akey)?.ok_or_else(missing_entry)?;
    }

    let dst_parent = ensure_dir(ctx, &dst_parent_path)?;

    #[cfg(feature = "permissions")]
    ctx.check(dst_parent, Rights::Modify)?;

    if let Some(existing) = ctx.child(dst_parent, dst_name)? {
        let replaced = deletable(ctx, existing)?;

        remove_all(ctx, replaced)?;
    }

    link_child(ctx, dst_parent, dst_name, akey)?;
    unlink_child(ctx, src_parent, src_name)?;

    if is_rewritten {
        ctx.put_in_parent(akey, dst_parent)?;
    }

    Ok(())
}

/// Deep-copies the subtree at `src` to `dst` under fresh identities.
///
/// Under `entry-timestamps`, records through `ctx` its read of each a-node of `src`, as an access of it,
/// as [`deep_copy`] does.
pub(in crate::txn) fn cp_into(ctx: &mut Context, src: &APath, dst: &APath) -> AdbResult<()> {
    let (dst_parent_path, dst_name) = dst.split_last().expect("a non-root path has a parent and a name");

    let Some(src_akey) = ctx.resolve(src)? else {
        return Err(AdbError::ValueNotFound(src.clone()));
    };

    let dst_parent = ensure_dir(ctx, &dst_parent_path)?;

    #[cfg(feature = "permissions")]
    ctx.check(dst_parent, Rights::Modify)?;

    let replaced = match ctx.child(dst_parent, dst_name)? {
        Some(existing) => deletable(ctx, existing)?,
        None => Vec::new(),
    };

    // The copy checks `Access` on, and verifies, each a-node as it reaches it, so it may fail midway:
    // it runs before the destination is deleted, which a failed copy then leaves as it was,
    // and takes back the a-nodes it wrote, which nothing links yet.
    let mut written = Vec::new();
    let copy = match deep_copy(ctx, src_akey, dst_parent, &mut written) {
        Ok(copy) => copy,
        Err(error) => {
            // The copy's error says why the call failed: a removal that fails in turn (an engine failure)
            // neither replaces it nor stops the removal of the other a-nodes.
            for akey in written {
                let _ = ctx.remove_entry(akey);
            }

            return Err(error);
        }
    };

    remove_all(ctx, replaced)?;
    link_child(ctx, dst_parent, dst_name, copy)?;

    Ok(())
}

/// Writes `dir` as directory `akey` — buffered into the write-back cache
/// when buffering is on, otherwise encoded and written to the engine at once.
pub(super) fn put_dir(ctx: &mut Context, akey: AKey, dir: Directory) -> AdbResult<()> {
    if ctx.buffering() {
        // A buffered directory's blob — and, under `permissions`, its integrity seal —
        // is written once at the commit-time flush. Stamp a fresh directory's ACL
        // eagerly, though, so an access check later in this same transaction sees it.
        #[cfg(feature = "permissions")]
        ctx.stamp_new_dir_acl(akey)?;

        ctx.buffer_dir(akey, dir);

        return Ok(());
    }

    ctx.put_entry(akey, &dir.entry())
}

/// Creates directory `akey`, which holds nothing yet, in directory `parent`: the link to it is left to the caller.
fn create_dir(ctx: &mut Context, akey: AKey, parent: AKey) -> AdbResult<()> {
    let dir = Directory::empty(ctx.recorded_parent(parent));

    put_dir(ctx, akey, dir)
}

/// Flushes the write-back cache: encodes each buffered directory and writes
/// both the directories and the edited files as one batch through [`Context::put_entries`] —
/// which, under `permissions`, seals the whole batch at once, across threads with `parallel`.
/// This is the O(N) tail of a bulk load and the once-per-value tail of a burst of edits,
/// run at commit (or when index maintenance forces the engine current mid-transaction).
pub(in crate::txn) fn flush_buffered(
    ctx: &mut Context,
    dirs: HashMap<AKey, Directory>,
    files: HashMap<AKey, Arc<Vec<u8>>>,
) -> AdbResult<()> {
    let dirs: Vec<(AKey, Vec<u8>)> = dirs.into_iter().map(|(akey, dir)| (akey, dir.entry())).collect();

    // A buffered file entry is already the full tagged blob; write (and seal) it as is.
    let entries: Vec<(AKey, &[u8])> = dirs
        .iter()
        .map(|(akey, entry)| (*akey, entry.as_slice()))
        .chain(files.iter().map(|(akey, entry)| (*akey, entry.as_slice())))
        .collect();

    ctx.put_entries(&entries)
}

/// Adds (or replaces) a `name → child` link in directory `parent`. When buffering,
/// the parent as the cache holds it is mutated in place (O(1)); otherwise the whole
/// directory is read, edited, and rewritten.
pub(in crate::txn) fn link_child(ctx: &mut Context, parent: AKey, name: &str, child: AKey) -> AdbResult<()> {
    // A relink repoints which a-node a path resolves to, so bump the resolution epoch
    // that invalidates a mutable cursor's stale key hint (see `resolve_target`).
    ctx.bump_resolution();

    if ctx.buffering() {
        return ctx.dir_link(parent, name, child);
    }

    let mut dir = ctx.dir_to_link(parent)?;
    dir.children.insert(SmolStr::from(name), child);

    put_dir(ctx, parent, dir)
}

/// Removes the `name` link from directory `parent` (in place when buffering).
pub(in crate::txn) fn unlink_child(ctx: &mut Context, parent: AKey, name: &str) -> AdbResult<()> {
    // A relink repoints which a-node a path resolves to, so bump the resolution epoch
    // that invalidates a mutable cursor's stale key hint (see `resolve_target`).
    ctx.bump_resolution();

    if ctx.buffering() {
        return ctx.dir_unlink(parent, name);
    }

    let mut dir = ctx.dir_to_link(parent)?;
    dir.children.remove(name);

    put_dir(ctx, parent, dir)
}

/// Ensures the root directory exists. It is its own parent, since no other directory holds it.
pub(in crate::txn) fn ensure_root(ctx: &mut Context) -> AdbResult<()> {
    // A bare presence probe — the root's contents are read (and verified) by the
    // directory walk that follows, so materializing its blob here would be wasted.
    if !ctx.has_entry(AKey::ROOT)? {
        create_dir(ctx, AKey::ROOT, AKey::ROOT)?;
    }

    Ok(())
}

/// Ensures every directory along `path` exists, returning the deepest one's key.
pub(in crate::txn) fn ensure_dir(ctx: &mut Context, path: &APath) -> AdbResult<AKey> {
    ensure_root(ctx)?;

    let mut akey = AKey::ROOT;
    for name in path.names() {
        #[cfg(feature = "permissions")]
        ctx.check(akey, Rights::Access)?;

        match ctx.child(akey, name.as_str())? {
            Some(child) => {
                if ctx.kind(child)? != Some(EntryKind::Dir) {
                    return Err(AdbError::CannotAccess(format!("'{name}' is a file, not a directory")));
                }

                akey = child;
            }
            None => {
                #[cfg(feature = "permissions")]
                ctx.check(akey, Rights::Modify)?;

                let child = AKey::generate();
                create_dir(ctx, child, akey)?;
                link_child(ctx, akey, name.as_str(), child)?;
                akey = child;
            }
        }
    }

    Ok(akey)
}

/// Changes the owner of the a-node at `path` to `new_uid`.
#[cfg(feature = "permissions")]
pub(in crate::txn) fn chown_into(ctx: &mut Context, path: &APath, new_uid: u32) -> AdbResult<()> {
    let akey = ctx
        .resolve(path)?
        .ok_or_else(|| AdbError::ValueNotFound(path.clone()))?;
    if akey == AKey::ROOT {
        return Err(AdbError::PermissionDenied(String::from(
            "the root ACL cannot be changed",
        )));
    }

    // Verify the target before its ACL changes: the value MAC binds the ACL, so
    // re-sealing afterwards must not launder a blob altered outside the library.
    ctx.read_verified(akey)?;

    let mut acl = ctx
        .acl(akey)?
        .ok_or_else(|| AdbError::CannotAccess(String::from("this a-node has no ACL")))?;

    perm::access::authorize_chown(ctx.principal(), &acl)?;
    acl.set_owner_uid(new_uid);

    ctx.write_acl(akey, acl)?;
    ctx.reseal_integrity(akey)
}

/// Mutates the ACL of the a-node at `path` through `apply`, then re-seals its
/// integrity tags. Requires `Modify` on the a-node; the root ACL is immutable.
/// This is the one path behind `set_acl` / `add_group` / `del_group`.
#[cfg(feature = "permissions")]
pub(in crate::txn) fn set_acl_into(ctx: &mut Context, path: &APath, apply: impl FnOnce(&mut Acl)) -> AdbResult<()> {
    let akey = ctx
        .resolve(path)?
        .ok_or_else(|| AdbError::ValueNotFound(path.clone()))?;
    if akey == AKey::ROOT {
        return Err(AdbError::PermissionDenied(String::from(
            "the root ACL cannot be changed",
        )));
    }

    // Verify the target before its ACL changes: the value MAC binds the ACL, so
    // re-sealing afterwards must not launder a blob altered outside the library.
    ctx.read_verified(akey)?;

    let mut acl = ctx
        .acl(akey)?
        .ok_or_else(|| AdbError::CannotAccess(String::from("this a-node has no ACL")))?;

    perm::access::authorize(ctx.principal(), akey, Some(&acl), Rights::Modify)?;
    apply(&mut acl);

    ctx.write_acl(akey, acl)?;
    ctx.reseal_integrity(akey)
}
