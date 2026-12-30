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
//! A reader amortizes the first two through generation-keyed caches and otherwise borrows the engine's page in place:
//! each of its reads goes through a [`SnapshotTable`](super::snapshot::SnapshotTable), that of its table.
//! A writer never uses the caches: each of its reads goes through an [`OwnState`](super::own_state::OwnState),
//! which opens its data table once for the span of the read and borrows the engine's pages in place too,
//! except for the entries the writer holds in its write-back cache. Those primitives are the [`Grab`] trait;
//! every actual read method is a free function written once against `&dyn Grab`,
//! and each transaction type exposes them as thin inherent wrappers.
//! An index query runs on them too (see the `query` module).
//!
//! A read takes the path of its a-node, or its key ([`Location`]). A path is walked down from the root.
//! A key leads straight to the entry of its a-node, but where the read must know where that one stands:
//! through a view, which finds what stands in it alone, and for a principal that some directory may be closed to.
//! The directories that lead to the a-node are then found from its entry ([`way_down`]).
//!
//! A link ([`FKey`]) tells the table of its a-node too, and [`follow`] reads it there:
//! in the table of the transaction, or in another one, which its snapshot reads (see the `snapshot` module).

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::{
    access::{ArchivedReader, Reader},
    codec::{decode, ArchivedDir, ArchivedValue, Depth},
    data::{AData, ARef, AValue, Scalar},
    engine::{entry_head, Directories, EntryBlob, Format},
    entry::{Entry, EntryKind},
    error::{AdbError, AdbResult},
    index::{registry::IndexEntry, scan::RowVisitor, Names, Pattern, Span},
    path::{APath, At, IntoArborPath, IntoLocation, IntoValuePath, Location, VPath},
    value::Value,
    AKey,
    FKey,
};

#[cfg(feature = "permissions")]
use crate::{
    acl::{AclClass, Rights},
    engine::get_entry_kind,
    inode::Acl,
    perm::Principal,
};

#[cfg(feature = "entry-timestamps")]
use crate::inode::NodeTimestamps;

/// The transaction-specific primitives the shared read surface is built on.
///
/// A [`SnapshotTable`](super::snapshot::SnapshotTable) implements these for a reader, over a committed snapshot
/// (amortized by the caches of its table), and an [`OwnState`](super::own_state::OwnState) for a writer,
/// over its own uncommitted tables (never the caches), holding its data table open for one read.
/// The trait is object-safe on purpose, so every read method can be one generic-free free function over a `&dyn Grab`.
pub(crate) trait Grab: Directories {
    /// The identifier of the table that the transaction reads, by which a link to one of its values tells it.
    fn table_id(&self) -> &str;

    /// The name that this table has in the version of the database that the transaction reads,
    /// or `None` where that version holds no such table: what the failure of a link that leads to nothing tells.
    fn table_name(&self) -> AdbResult<Option<String>>;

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

    /// The on-disk format of the database, which finds the directories that lead to an a-node known by its key.
    fn format(&self) -> &'static dyn Format;

    /// Where the root of each value of the database stands: a read goes as many steps below it
    /// as the application allows ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)).
    fn root_depth(&self) -> Depth;

    /// Looks up a registered index by name (empty registry ⇒ `None`).
    fn lookup_index(&self, index: &str) -> AdbResult<Option<IndexEntry>>;

    /// Hands `visit` the key and the value of each of `rows`, in ascending order of their index,
    /// or in the reverse one where it goes `backward`, until `visit` breaks off, or fails.
    fn scan_index(&self, rows: &Span, backward: bool, visit: &mut RowVisitor<'_>) -> AdbResult<()>;

    /// The names that lead to each entity of `wanted` that `pattern` matches at or under `scope`,
    /// for an index whose rows do not hold them.
    fn names_of(&self, pattern: &Pattern, scope: &APath, wanted: HashSet<AKey>) -> AdbResult<HashMap<AKey, Names>>;

    /// The principal that the transaction reads as.
    #[cfg(feature = "permissions")]
    fn principal(&self) -> &Principal;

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

impl dyn Grab + '_ {
    /// Whether the transaction reads what the rights of its principal let it read alone:
    /// never in a build with no permission system (see `Principal::is_bound_by_rights`).
    ///
    /// It is no method of the trait: such a build answers as it compiles,
    /// where a query would make a call for each row that it goes through.
    #[inline]
    pub(super) fn is_bound_by_rights(&self) -> bool {
        cfg_select! {
            feature = "permissions" => self.principal().is_bound_by_rights(),
            _ => false,
        }
    }
}

/// The a-node at `location`, or `None` where nothing is there.
///
/// Its principal may go down to it: the caller checks the right that its read needs on the a-node itself.
#[inline]
fn locate(src: &dyn Grab, location: &Location) -> AdbResult<Option<AKey>> {
    match location.at() {
        At::Path(path) => src.resolve(path),
        At::Key {
            akey,
            view,
        } => locate_key(src, akey, view),
    }
}

/// The a-node `akey`, or `None` where none of that key stands at `view`, the root of a view, or below it.
///
/// A key that leads straight to an entry may lead to none, which the read of that entry finds out.
fn locate_key(src: &dyn Grab, akey: AKey, view: &APath) -> AdbResult<Option<AKey>> {
    if view.is_root() && !src.is_bound_by_rights() {
        return Ok(Some(akey));
    }

    Ok(way_down(src, akey, view)?.map(|_| akey))
}

/// The directories that lead from the root of a view, at `view`, down to the a-node `akey`: that root first,
/// and none for the root itself. `None` where no a-node of that key stands at that root, or below it.
///
/// Its principal may go down each directory from the root of the table to there, as down those of a path:
/// it fails with [`PermissionDenied`](AdbError::PermissionDenied) otherwise.
/// Through a view whose root is closed to it, it fails so for the key of any other a-node, wherever that one stands,
/// as it does for any path below that root: the answer never tells whether a closed directory holds the a-node.
///
/// On a protected database, whoever reads, the entries that tell the way there are verified,
/// that of the a-node included, even where they lead out of the view:
/// one that was altered outside the library is never told as nothing.
fn way_down(src: &dyn Grab, akey: AKey, view: &APath) -> AdbResult<Option<Vec<AKey>>> {
    let Some(root) = src.resolve(view)? else {
        return Ok(None);
    };

    if akey == root {
        return Ok(Some(Vec::new()));
    }

    #[cfg(feature = "permissions")]
    go_down(src, root)?;

    // Nothing holds the root of the table, which stands in the view of the whole table alone.
    if akey == AKey::ROOT {
        return Ok(None);
    }

    let Some(mut way) = src.format().way_to(src, akey)? else {
        return Ok(None);
    };

    let depth = way.iter().position(|dir| *dir == root);

    #[cfg(feature = "permissions")]
    if src.principal().is_of_protected() {
        for &dir in &way {
            match depth {
                Some(_) => go_down(src, dir)?,
                None => verify_entry(src, dir)?,
            }
        }

        verify_entry(src, akey)?;
    }

    Ok(depth.map(|depth| way.split_off(depth)))
}

/// Checks that the principal may go down directory `dir`, and verifies its entry, as the walk down a path does.
#[cfg(feature = "permissions")]
fn go_down(src: &dyn Grab, dir: AKey) -> AdbResult<()> {
    src.authorize(dir, Rights::Access)?;

    verify_entry(src, dir)
}

/// Verifies the entry of a-node `akey`, unless the transaction has nothing to verify it with, or trusts it already.
#[cfg(feature = "permissions")]
fn verify_entry(src: &dyn Grab, akey: AKey) -> AdbResult<()> {
    if src.verifies(akey)
        && let Some(entry) = src.entry_blob(akey)?
    {
        src.verify(akey, &entry)?;
    }

    Ok(())
}

/// Hands `read` the entry of the a-node at `location`, with what its head tells, for a read of its content:
/// its kind, and where its payload starts. `None` where nothing is there.
///
/// Its principal may read it, the read is recorded as an access of it, and its integrity is verified.
/// It hands the entry over rather than return it, since each move of one takes longer
/// than to go down a small value: a `get` in the caches would take a tenth more of its time.
fn content<'s, R>(
    src: &'s dyn Grab,
    location: &Location,
    read: impl FnOnce(EntryBlob<'s>, EntryKind, usize) -> AdbResult<Option<R>>,
) -> AdbResult<Option<R>> {
    let Some(akey) = locate(src, location)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    let Some(entry) = src.entry_blob(akey)? else {
        return Ok(None);
    };

    #[cfg(feature = "entry-timestamps")]
    src.record_access(akey);

    #[cfg(feature = "permissions")]
    src.verify(akey, &entry)?;

    let (kind, start) = entry_head(&entry)?;

    read(entry, kind, start)
}

/// Hands `read` the entry of the file at `location`, with where its value starts there, as [`content`] does.
/// `None` where nothing is there; errors for a directory.
fn file<'s, R>(
    src: &'s dyn Grab,
    location: impl IntoLocation,
    read: impl FnOnce(EntryBlob<'s>, usize) -> AdbResult<R>,
) -> AdbResult<Option<R>> {
    let location = location.into_location()?;

    content(src, &location, |entry, kind, start| match kind {
        EntryKind::File => read(entry, start).map(Some),
        EntryKind::Dir => Err(not_a_file(&location)),
    })
}

/// The refusal of a read that needs a file, where a directory stands at `location`.
#[cold]
fn not_a_file(location: &Location) -> AdbError {
    AdbError::CannotAccess(format!("'{location}' is a directory, not a file"))
}

/// Loads a typed value from the file at `location`, or `None` if absent. Errors if
/// `location` names a directory.
pub(crate) fn load<T: AData>(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Option<T>> {
    file(src, location, |entry, start| {
        let reader = ArchivedReader::new(entry, start, src.root_depth())?;

        T::load(&reader, &VPath::root())
    })
}

/// Loads a file stored at `location` into any [`serde::de::DeserializeOwned`] value,
/// reading the value blob directly over the zero-copy codec. `None` if absent;
/// errors if `location` names a directory.
#[cfg(feature = "serde")]
pub(crate) fn load_serde_value<T: serde::de::DeserializeOwned>(
    src: &dyn Grab,
    location: impl IntoLocation,
) -> AdbResult<Option<T>> {
    file(src, location, |entry, start| {
        crate::serde::from_blob(&entry[start..], src.root_depth())
    })
}

/// Loads the whole dynamic [`Value`] stored in the file at `location`, or `None` if
/// there is nothing there. Errors if `location` names a directory.
pub(crate) fn load_value(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Option<Value>> {
    file(src, location, |entry, start| decode(&entry[start..], src.root_depth()))
}

/// Loads the value that `link` leads to, in the table that it tells, which `src` reads.
///
/// It is the `load` of a file by its key: its principal may go down to it, and read it,
/// and the read is an access of it. It fails where nothing has the key there.
pub(crate) fn follow<T: AData>(src: &dyn Grab, link: &FKey<T>) -> AdbResult<T> {
    match load(src, link.key())? {
        Some(value) => Ok(value),
        None => Err(link.not_found(src.table_name()?)),
    }
}

/// Opens a read accessor over the file at `location`, navigating its value blob
/// zero-copy. `None` if the file is absent; errors if `location` names a directory.
/// The accessor shares its own copy of the blob — the one the blob cache holds, or
/// else one taken here — so it may outlive the transaction.
pub(crate) fn fetch<A: ARef<'static>>(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Option<A>> {
    file(src, location, |entry, start| {
        let reader: Arc<dyn Reader> = Arc::new(ArchivedReader::new(entry.into_shared(), start, src.root_depth())?);

        Ok(A::open(reader, VPath::root()))
    })
}

/// Reads the scalar at `at` inside the file at `location`, navigating the value blob
/// zero-copy. `None` if the file or the inner path is absent, or if the inner
/// path does not land on a scalar leaf.
pub(crate) fn get(src: &dyn Grab, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
    // Both are read where they were written: a `?` would move them, which takes longer than to follow them down.
    let location = location.into_location();
    let location = match &location {
        Ok(location) => location,
        Err(_) => return location.map(|_| None),
    };

    let at = at.into_value_path();
    let at = match &at {
        Ok(at) => at,
        Err(_) => return at.map(|_| None),
    };

    content(src, location, |entry, kind, start| {
        if kind != EntryKind::File {
            return Ok(None);
        }

        let value = ArchivedValue::new(&entry[start..], src.root_depth())?;

        match value.root().navigate(at)? {
            Some(node) => node.scalar_if_leaf(),
            None => Ok(None),
        }
    })
}

/// Reads a typed scalar at `at` inside the file at `location`.
pub(crate) fn get_as<V: AValue>(
    src: &dyn Grab,
    location: impl IntoLocation,
    at: impl IntoValuePath,
) -> AdbResult<Option<V>> {
    match get(src, location, at)? {
        Some(scalar) => Ok(Some(V::from_scalar_owned(scalar)?)),
        None => Ok(None),
    }
}

/// The key of the a-node at `path`, or `None` where nothing is there.
///
/// It requires `Rights::Access` on the a-node, as [`kind`] does, and records no access of it:
/// it reads the directories that lead there, and nothing of the a-node.
pub(crate) fn key_of(src: &dyn Grab, path: impl IntoArborPath) -> AdbResult<Option<AKey>> {
    let Some(akey) = src.resolve(&path.into_arbor_path()?)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    Ok(Some(akey))
}

/// The path of the a-node `akey` from the root of a view, at `view`, or `None` where none of that key stands there,
/// or below.
///
/// Its principal may go down that path, and must have `Rights::Access` on the a-node, as for [`key_of`].
/// It records no access: it reads the names in the directories, and nothing of the a-node.
pub(crate) fn path_of(src: &dyn Grab, akey: AKey, view: &APath) -> AdbResult<Option<APath>> {
    let Some(way) = way_down(src, akey, view)? else {
        return Ok(None);
    };

    #[cfg(feature = "permissions")]
    src.authorize(akey, Rights::Access)?;

    // Each directory holds the next one, and the last one the a-node.
    let mut path = APath::root();
    for (at, &dir) in way.iter().enumerate() {
        let held = way.get(at + 1).copied().unwrap_or(akey);
        let name = src
            .name_in(dir, held)?
            .ok_or_else(|| AdbError::Corrupt(format!("the directory {dir} does not hold the a-node {held}")))?;

        path.push_held_name(&name)?;
    }

    Ok(Some(path))
}

/// The filesystem kind (file or directory) at `location`, or `None` if absent.
///
/// Under the `permissions` feature this is a full read of the target a-node, not a cheap stat:
/// it requires `Rights::Access` on the a-node *itself* (not merely the traversal right on its ancestors,
/// which `resolve` already checks) and verifies the a-node's own integrity tag.
/// So it can neither probe the existence or kind of an a-node the caller may not read, nor report a tampered kind tag —
/// matching the guarantees of `load`/`fetch`/`get`. Where no integrity tag is checked,
/// the kind is read from the entry's own tag alone.
pub(crate) fn kind(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Option<EntryKind>> {
    match locate(src, &location.into_location()?)? {
        Some(akey) => kind_of(src, akey),
        None => Ok(None),
    }
}

/// The kind of the a-node `akey`, to which the principal may go down, checked as [`kind`] tells.
/// `None` where nothing has the key.
#[inline]
fn kind_of(src: &dyn Grab, akey: AKey) -> AdbResult<Option<EntryKind>> {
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

/// The link to the value of the file at `location`, or `None` where nothing is there.
/// Errors if `location` names a directory, which holds no value.
///
/// It tells the kind of the a-node from its value alone, and checks it as [`kind`] does:
/// whoever takes a link to a value may read it. It records no access, since it reads nothing of the value.
pub(crate) fn link<T>(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Option<FKey<T>>> {
    let location = location.into_location()?;
    let Some(akey) = locate(src, &location)? else {
        return Ok(None);
    };

    match kind_of(src, akey)? {
        Some(EntryKind::File) => FKey::recorded(src.table_id(), akey).map(Some),
        Some(EntryKind::Dir) => Err(not_a_file(&location)),
        None => Ok(None),
    }
}

/// Whether a file or directory exists at `location`.
///
/// Shares `kind`'s access rules: under `permissions` this reports `Err` rather than
/// `Ok(false)` for an a-node the caller lacks `Rights::Access` on, so existence cannot
/// be probed past an ACL that denies access (same behavior as a `load` on it).
pub(crate) fn exists(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<bool> {
    Ok(kind(src, location)?.is_some())
}

/// Lists the direct children of the directory at `location`, each with its kind and its key,
/// in name order. Errors if `location` names a file.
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
pub(crate) fn ls(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Vec<Entry>> {
    let location = location.into_location()?;

    let children = content(src, &location, |entry, kind, start| {
        if kind != EntryKind::Dir {
            return Err(AdbError::CannotAccess(format!(
                "'{location}' is a file, not a directory"
            )));
        }

        let dir = ArchivedDir::new(&entry[start..])?;
        let mut children = Vec::with_capacity(dir.len());
        for (name, child) in dir.entries()? {
            let kind = src
                .entry_kind(child)?
                .ok_or_else(|| AdbError::Corrupt("a directory entry points at a missing a-node".into()))?;

            children.push(Entry::new(name.to_string(), kind, child));
        }

        Ok(Some(children))
    })?;

    match children {
        Some(children) => Ok(children),
        None if location.is_root() => Ok(Vec::new()), // the root directory, not yet materialized
        None => Err(location.not_found()),
    }
}

/// The created / modified / accessed timestamps of the a-node at `location`, or `None`
/// if the a-node is absent or has no recorded metadata yet.
#[cfg(feature = "entry-timestamps")]
pub(crate) fn times(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Option<NodeTimestamps>> {
    let Some(akey) = locate(src, &location.into_location()?)? else {
        return Ok(None);
    };

    src.timestamps_of(akey)
}

/// The [`Rights`] the file or directory at `location` grants `class`. Errors with
/// [`ValueNotFound`](AdbError::ValueNotFound) or [`KeyNotFound`](AdbError::KeyNotFound) if nothing exists there.
#[cfg(feature = "permissions")]
pub(crate) fn get_acl(src: &dyn Grab, location: impl IntoLocation, class: AclClass) -> AdbResult<Rights> {
    let location = location.into_location()?;

    let Some(akey) = locate(src, &location)? else {
        return Err(location.not_found());
    };

    let Some(acl) = src.acl_of(akey)? else {
        // An a-node may have no ACL, as the root, which may have no entry either. A key may lead to no a-node.
        if !location.is_root() && src.entry_kind(akey)?.is_none() {
            return Err(location.not_found());
        }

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

/// The name of the owner of the file or directory at `location`, or `None` if the
/// a-node is absent or has no ACL. Falls back to the numeric id if the owning user
/// is no longer in the store.
#[cfg(feature = "permissions")]
pub(crate) fn owner(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Option<String>> {
    let Some(akey) = locate(src, &location.into_location()?)? else {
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

/// The names of the groups the file or directory at `location` belongs to, sorted;
/// empty when the a-node is absent, has no ACL, or is in no group.
#[cfg(feature = "permissions")]
pub(crate) fn groups(src: &dyn Grab, location: impl IntoLocation) -> AdbResult<Vec<String>> {
    let Some(akey) = locate(src, &location.into_location()?)? else {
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
