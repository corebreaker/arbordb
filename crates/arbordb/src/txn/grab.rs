//! The read surface shared by [`ReadTxn`](super::ReadTxn) and
//! [`WriteTxn`](super::WriteTxn).
//!
//! A read transaction reads a committed snapshot; a write transaction reads its
//! own **uncommitted** state — so a read-modify-write stays atomic within one
//! transaction, with no window for another commit to slip between the read and
//! the write. Both expose the *same* value/filesystem reads.
//!
//! The two differ only in a handful of **primitives** — how a path resolves, how a blob or a kind alone is fetched,
//! and how a principal is authorized.
//! A reader amortizes the first two through generation-keyed caches and otherwise borrows the engine's page in place.
//! A writer never uses the caches: each of its reads goes through an [`OwnState`](super::own_state::OwnState),
//! which opens its data table once for the span of the read and borrows the engine's pages in place too,
//! except for the entries the writer holds in its write-back cache. Those primitives are the [`Grab`] trait;
//! every actual read method is a free function written once against `&dyn Grab`,
//! and each transaction type exposes them as thin inherent wrappers.

use crate::{
    access::{ArchivedReader, Reader},
    codec::{decode, ArchivedDir, ArchivedValue, Depth},
    data::{AData, ARef, AValue, Scalar},
    engine::{entry_split, get_entry_kind, EntryBlob},
    entry::{Entry, EntryKind},
    error::{AdbError, AdbResult},
    index::{registry::IndexEntry, Pattern},
    path::{APath, IntoArborPath, IntoValuePath, VPath},
    value::Value,
    AKey,
};

use std::{collections::HashSet, sync::Arc};

#[cfg(feature = "permissions")]
use crate::{
    acl::{AclClass, Rights},
    inode::Acl,
};

#[cfg(feature = "entry-timestamps")]
use crate::inode::NodeTimestamps;

/// The transaction-specific primitives the shared read surface is built on.
///
/// A reader implements these over a committed snapshot (amortized by its caches);
/// a writer over its own uncommitted tables (never the caches),
/// through an [`OwnState`](super::own_state::OwnState) holding its data table open for one read.
/// The trait is object-safe on purpose, so every read method can be one generic-free free function over a `&dyn Grab`.
pub(crate) trait Grab {
    /// Resolves an access path to an a-node key. The table root always resolves (to
    /// [`AKey::ROOT`]) even before it is materialized; any other missing component
    /// is `None`.
    fn resolve(&self, path: &APath) -> AdbResult<Option<AKey>>;

    /// The entry blob for `akey`, or `None` if the a-node is absent,
    /// held for as long as the read that asked for it lasts: a reader lends the engine's page or its cached copy,
    /// a writer the engine's page or the entry it buffered.
    fn entry_blob(&self, akey: AKey) -> AdbResult<Option<EntryBlob<'_>>>;

    /// The filesystem kind of a-node `akey`, or `None` if it is absent, read from its entry's tag alone:
    /// the entry is not verified, and only its kind is handed back.
    /// Neither transaction takes the entry for it. A reader serves a kind its caches hold,
    /// on its own or as the tag of a cached copy, and reads any other in place, caching that kind alone;
    /// a writer reads the tag where its write-back cache holds the entry, or else in place too.
    fn entry_kind(&self, akey: AKey) -> AdbResult<Option<EntryKind>>;

    /// Where the root of each value of the database stands: a read goes as many steps below it
    /// as the application allows ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)).
    fn root_depth(&self) -> Depth;

    /// Looks up a registered index by name (empty registry ⇒ `None`).
    fn lookup_index(&self, index: &str) -> AdbResult<Option<IndexEntry>>;

    /// Scans `entry`'s index for the entities whose encoded columns start with
    /// `cols`, in ascending index order.
    fn scan_index(&self, entry: &IndexEntry, cols: &[u8]) -> AdbResult<Vec<AKey>>;

    /// The entities `pattern` matches at or under `root`, for subtree scoping.
    fn affected_under(&self, pattern: &Pattern, root: &APath) -> AdbResult<Vec<AKey>>;

    /// Checks the `needed` grade on `akey`. A no-op when enforcement is off.
    #[cfg(feature = "permissions")]
    fn authorize(&self, akey: AKey, needed: Rights) -> AdbResult<()>;

    /// Whether a read of `akey`'s content checks its integrity tag here: not on a handle with no key to check it with,
    /// nor on an entry a writer buffered or wrote straight through — its own state, trusted until the commit seals it —
    /// or verified earlier in its transaction, whose entry and ACL have not changed since.
    /// When it does not, [`verify`] is a no-op for `akey`,
    /// and a read that needs nothing but its kind reads its tag alone.
    ///
    /// [`verify`]: Self::verify
    #[cfg(feature = "permissions")]
    fn verifies(&self, akey: AKey) -> bool;

    /// Verifies `akey`'s integrity tag over `blob`. A no-op unless this handle holds
    /// the integrity key.
    #[cfg(feature = "permissions")]
    fn verify(&self, akey: AKey, blob: &[u8]) -> AdbResult<()>;

    /// Reads `akey`'s ACL, if it has one.
    #[cfg(feature = "permissions")]
    fn acl_of(&self, akey: AKey) -> AdbResult<Option<Acl>>;

    /// Resolves a group name to its id.
    #[cfg(feature = "permissions")]
    fn gid_of(&self, group: &str) -> AdbResult<Option<u32>>;

    /// The name of the user with id `uid`.
    #[cfg(feature = "permissions")]
    fn user_name(&self, uid: u32) -> AdbResult<Option<String>>;

    /// The name of the group with id `gid`.
    #[cfg(feature = "permissions")]
    fn group_name(&self, gid: u32) -> AdbResult<Option<String>>;

    /// Records a content read of `akey`, to be persisted with the access log.
    #[cfg(feature = "entry-timestamps")]
    fn record_access(&self, akey: AKey) {
        self.record_accesses(&[akey]);
    }

    /// Records a content read of each of `akeys`, all at one time, to be persisted with the access log:
    /// one reading of the clock, and one lock of the log, for the lot.
    #[cfg(feature = "entry-timestamps")]
    fn record_accesses(&self, akeys: &[AKey]);

    /// The recorded timestamps of `akey`, or `None` if it has none.
    #[cfg(feature = "entry-timestamps")]
    fn timestamps_of(&self, akey: AKey) -> AdbResult<Option<NodeTimestamps>>;
}

/// Loads a typed value from the file at `path`, or `None` if absent. Errors if
/// `path` names a directory.
pub(crate) fn load<T: AData>(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Option<T>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    #[cfg(feature = "entry-timestamps")]
    src.record_access(akey);

    let Some(blob) = src.entry_blob(akey)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.verify(akey, &blob)?;

    match get_entry_kind(&blob)? {
        EntryKind::File => {
            // Skip the one-byte entry tag; the value payload starts at offset 1.
            let reader = ArchivedReader::new(blob, 1, src.root_depth())?;

            Ok(Some(T::load(&reader, &VPath::root())?))
        }
        EntryKind::Dir => Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file"))),
    }
}

/// Loads a file stored at `path` into any [`serde::de::DeserializeOwned`] value,
/// reading the value blob directly over the zero-copy codec. `None` if absent;
/// errors if `path` names a directory.
#[cfg(feature = "serde")]
pub(crate) fn load_serde_value<T: serde::de::DeserializeOwned>(
    src: &dyn Grab,
    path: impl IntoArborPath,
) -> AdbResult<Option<T>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    #[cfg(feature = "entry-timestamps")]
    src.record_access(akey);

    let Some(blob) = src.entry_blob(akey)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.verify(akey, &blob)?;

    let (kind, payload) = entry_split(&blob)?;
    match kind {
        EntryKind::File => Ok(Some(crate::serde::from_blob(payload, src.root_depth())?)),
        EntryKind::Dir => Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file"))),
    }
}

/// Loads the whole dynamic [`Value`] stored in the file at `path`, or `None` if
/// there is nothing there. Errors if `path` names a directory.
pub(crate) fn load_value(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Option<Value>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    #[cfg(feature = "entry-timestamps")]
    src.record_access(akey);

    let Some(blob) = src.entry_blob(akey)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.verify(akey, &blob)?;

    let (kind, payload) = entry_split(&blob)?;
    match kind {
        EntryKind::File => Ok(Some(decode(payload, src.root_depth())?)),
        EntryKind::Dir => Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file"))),
    }
}

/// Opens a read accessor over the file at `path`, navigating its value blob
/// zero-copy. `None` if the file is absent; errors if `path` names a directory.
/// The accessor shares its own copy of the blob — the one the blob cache holds, or
/// else one taken here — so it may outlive the transaction.
pub(crate) fn fetch<A: ARef<'static>>(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Option<A>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    #[cfg(feature = "entry-timestamps")]
    src.record_access(akey);

    let Some(blob) = src.entry_blob(akey)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.verify(akey, &blob)?;

    match get_entry_kind(&blob)? {
        EntryKind::File => {
            let reader: Arc<dyn Reader> = Arc::new(ArchivedReader::new(blob.into_shared(), 1, src.root_depth())?);

            Ok(Some(A::open(reader, VPath::root())))
        }
        EntryKind::Dir => Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file"))),
    }
}

/// Reads the scalar at `at` inside the file at `path`, navigating the value blob
/// zero-copy. `None` if the file or the inner path is absent, or if the inner
/// path does not land on a scalar leaf.
pub(crate) fn get(src: &dyn Grab, path: impl IntoArborPath, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
    let path = path.into_arbor_path()?;

    // Read where it was written: a `?` would move it, which takes longer than to follow it down.
    let at = at.into_value_path();
    let at = match &at {
        Ok(at) => at,
        Err(_) => return at.map(|_| None),
    };

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    #[cfg(feature = "entry-timestamps")]
    src.record_access(akey);

    let Some(blob) = src.entry_blob(akey)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.verify(akey, &blob)?;

    let (kind, payload) = entry_split(&blob)?;
    if kind != EntryKind::File {
        return Ok(None);
    }

    let Some(node) = ArchivedValue::new(payload, src.root_depth())?.root().navigate(at)? else {
        return Ok(None);
    };

    node.scalar_if_leaf()
}

/// Reads a typed scalar at `at` inside the file at `path`.
pub(crate) fn get_as<V: AValue>(
    src: &dyn Grab,
    path: impl IntoArborPath,
    at: impl IntoValuePath,
) -> AdbResult<Option<V>> {
    match get(src, path, at)? {
        Some(scalar) => Ok(Some(V::from_scalar_owned(scalar)?)),
        None => Ok(None),
    }
}

/// The filesystem kind (file or directory) at `path`, or `None` if absent.
///
/// Under the `permissions` feature this is a full read of the target a-node, not a cheap stat:
/// it requires `Rights::Access` on the a-node *itself* (not merely the traversal right on its ancestors,
/// which `resolve` already checks) and verifies the a-node's own integrity tag.
/// So it can neither probe the existence or kind of an a-node the caller may not read, nor report a tampered kind tag —
/// matching the guarantees of `load`/`fetch`/`get`. Where no integrity tag is checked,
/// the kind is read from the entry's own tag alone.
pub(crate) fn kind(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Option<EntryKind>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    {
        src.authorize(akey, Rights::Access)?;

        // Checking the integrity tag reads the whole entry, as a read of its content does.
        if src.verifies(akey) {
            let Some(blob) = src.entry_blob(akey)? else {
                return Ok(None);
            };

            src.verify(akey, &blob)?;

            return Ok(Some(get_entry_kind(&blob)?));
        }
    }

    src.entry_kind(akey)
}

/// Whether a file or directory exists at `path`.
///
/// Shares `kind`'s access rules: under `permissions` this reports `Err` rather than
/// `Ok(false)` for an a-node the caller lacks `Rights::Access` on, so existence cannot
/// be probed past an ACL that denies access (same behavior as a `load` on it).
pub(crate) fn exists(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<bool> {
    Ok(kind(src, path)?.is_some())
}

/// Lists the direct children of the directory at `path`, as `(name, kind)` pairs
/// in name order. Errors if `path` names a file.
///
/// Each child's `EntryKind` is read from the tag of that child's own entry alone.
///
/// Scope note (`permissions`): the directory itself is ACL-checked (`Rights::Access`)
/// and integrity-verified, but each child's reported `EntryKind` is read from that
/// child's own entry *without* re-authorizing or verifying the child — a listing
/// deliberately avoids paying a full ACL + MAC check per entry. A child kind reported
/// here therefore does not carry the tamper/authorization guarantee that a direct
/// `load`/`fetch`/`get`/`kind` on that child does: those run the per-a-node checks and
/// will catch a tampered child entry this listing does not.
pub(crate) fn ls(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Vec<Entry>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Err(AdbError::ValueNotFound(path));
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    #[cfg(feature = "entry-timestamps")]
    src.record_access(akey);

    let Some(blob) = src.entry_blob(akey)? else {
        return Ok(Vec::new()); // the root directory, not yet materialized
    };

    #[cfg(feature = "permissions")]
    src.verify(akey, &blob)?;

    let (kind, payload) = entry_split(&blob)?;
    if kind != EntryKind::Dir {
        return Err(AdbError::CannotAccess(format!("'{path}' is a file, not a directory")));
    }

    let dir = ArchivedDir::new(payload)?;
    let mut out = Vec::with_capacity(dir.len());
    for (name, child) in dir.entries()? {
        let kind = src
            .entry_kind(child)?
            .ok_or_else(|| AdbError::Corrupt("a directory entry points at a missing a-node".into()))?;

        out.push(Entry::new(name.to_string(), kind));
    }

    Ok(out)
}

/// The created / modified / accessed timestamps of the a-node at `path`, or `None`
/// if the a-node is absent or has no recorded metadata yet.
#[cfg(feature = "entry-timestamps")]
pub(crate) fn times(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Option<NodeTimestamps>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    src.timestamps_of(akey)
}

/// The [`Rights`] the file or directory at `path` grants `class`. Errors with
/// [`ValueNotFound`](AdbError::ValueNotFound) if nothing exists at `path`.
#[cfg(feature = "permissions")]
pub(crate) fn get_acl(src: &dyn Grab, path: impl IntoArborPath, class: AclClass) -> AdbResult<Rights> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Err(AdbError::ValueNotFound(path));
    };

    let Some(acl) = src.acl_of(akey)? else {
        return Ok(Rights::None);
    };

    Ok(match class {
        AclClass::User => acl.owner_rights(),
        AclClass::Other => acl.other_rights(),
        AclClass::Group(name) => match src.gid_of(&name)? {
            Some(gid) => acl.group_rights(gid),
            None => Rights::None,
        },
    })
}

/// The name of the owner of the file or directory at `path`, or `None` if the
/// a-node is absent or has no ACL. Falls back to the numeric id if the owning user
/// is no longer in the store.
#[cfg(feature = "permissions")]
pub(crate) fn owner(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Option<String>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(None);
    };

    let Some(acl) = src.acl_of(akey)? else {
        return Ok(None);
    };

    let name = src
        .user_name(acl.owner_uid())?
        // no-coverage:start — removing a user removes what it owns, so every owner has a name
        .unwrap_or_else(|| acl.owner_uid().to_string());
    // no-coverage:stop

    Ok(Some(name))
}

/// The names of the groups the file or directory at `path` belongs to, sorted;
/// empty when the a-node is absent, has no ACL, or is in no group.
#[cfg(feature = "permissions")]
pub(crate) fn groups(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Vec<String>> {
    let path = path.into_arbor_path()?;

    let Some(akey) = src.resolve(&path)? else {
        return Ok(Vec::new());
    };

    let Some(acl) = src.acl_of(akey)? else {
        return Ok(Vec::new());
    };

    let mut names = Vec::new();
    for gid in acl.group_ids() {
        names.extend(src.group_name(gid)?);
    }
    names.sort();

    Ok(names)
}

/// Finds the entities an index points at, recomposing each as a `T`:
/// an exact or prefix match on `values`, in index order, over the whole table.
pub(crate) fn find<T: AData>(src: &dyn Grab, index: &str, values: &[Scalar]) -> AdbResult<Vec<T>> {
    execute_query(src, index, values, false, &APath::root())
}

/// Runs a built index query: a prefix scan (exact = full prefix), optional subtree
/// scoping, optional reversal, then recomposes each hit as a `T`.
pub(crate) fn execute_query<T: AData>(
    src: &dyn Grab,
    index: &str,
    prefix: &[Scalar],
    reverse: bool,
    root: &APath,
) -> AdbResult<Vec<T>> {
    let entry = src.lookup_index(index)?.ok_or_else(|| AdbError::IndexNotFound {
        index: index.to_string(),
    })?;

    let def = entry.def();
    if prefix.len() > def.columns().len() {
        return Err(AdbError::IndexArity {
            index:    index.to_string(),
            expected: def.columns().len(),
            got:      prefix.len(),
        });
    }

    // `encode_columns` zips with the columns, so a short `prefix` encodes only its
    // leading columns — exactly the byte prefix a prefix scan needs.
    let cols = def.encode_columns(prefix);
    let mut entities = src.scan_index(&entry, &cols)?;

    // Restrict to entities at or under `root` (a rooted view scopes here).
    if !root.is_empty() {
        let pattern = Pattern::parse(def.pattern())?;
        if pattern.depth() < root.len() {
            return Ok(Vec::new());
        }

        let under: HashSet<AKey> = src.affected_under(&pattern, root)?.into_iter().collect();
        entities.retain(|entity| under.contains(entity));
    }

    // The scan yields ascending index order; reverse the materialized hits for
    // descending order.
    if reverse {
        entities.reverse();
    }

    // Under `entry-timestamps`, the read of each file is an access of it, as a `load` is:
    // the query records them together, once it has read them all, or as many as it read before a failure.
    #[cfg(feature = "entry-timestamps")]
    let mut read = Vec::with_capacity(entities.len());

    // Each match is addressed by its stable key; recompose it from its own blob.
    let recompose = || -> AdbResult<Vec<T>> {
        let mut out = Vec::with_capacity(entities.len());
        for entity in entities {
            let Some(blob) = entity_file(src, entity)? else {
                continue;
            };

            #[cfg(feature = "entry-timestamps")]
            read.push(entity);

            let reader = ArchivedReader::new(blob, 1, src.root_depth())?;
            out.push(T::load(&reader, &VPath::root())?);
        }

        Ok(out)
    };

    let recomposed = recompose();

    #[cfg(feature = "entry-timestamps")]
    src.record_accesses(&read);

    recomposed
}

/// The verified entry of the file stored under `entity`, borrowed for the read,
/// or `None` when the entity is absent, is a directory (not a decodable value), or is one its principal may not read.
///
/// The query reads the value of a file alone: a directory that the pattern of the index matches
/// is skipped once its kind is read, as `kind` reads it, which is no access of it.
fn entity_file(src: &dyn Grab, entity: AKey) -> AdbResult<Option<EntryBlob<'_>>> {
    // An index query silently skips entities the principal may not read.
    #[cfg(feature = "permissions")]
    match src.authorize(entity, Rights::Access) {
        Ok(()) => {}
        Err(AdbError::PermissionDenied(_)) => return Ok(None),
        // no-coverage:start — short of a corrupted inode, a check fails with a denial alone
        Err(err) => return Err(err),
        // no-coverage:stop
    }

    // Index maintenance drops the entries of an entity with its a-node:
    // only an index out of step, which a check tells, leads to one that is gone.
    let Some(blob) = src.entry_blob(entity)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.verify(entity, &blob)?;

    match get_entry_kind(&blob)? {
        EntryKind::File => Ok(Some(blob)),
        EntryKind::Dir => Ok(None),
    }
}
