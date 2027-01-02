//! The opaque write transaction: serialized mutation of one table.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
    OnceLock,
};

use redb::WriteTransaction;

use super::{
    context::{table, Context, Journal},
    draft::Draft,
    grab::{self, Grab},
    own_state::OwnState,
    query::QueryTxn,
    rooted::RootedWrite,
    snapshot::{SnapshotState, SnapshotTable},
    IndexQuery,
};

use crate::{
    access::{MutCursor, Writer},
    codec::{encode, ArchivedNode, ArchivedValue, Depth, Layout, ValueBlob},
    data::{AData, AMut, ARef, AValue, Needs, NotedNeeds, Scalar},
    db::DbInner,
    durability::Durability,
    engine::{entry_split, EngineResult, Entry, EntryBlob, EntryKind, Format, INDEX_TABLE, META_TABLE},
    error::{AdbError, AdbResult},
    index::{
        maintenance,
        registry::{self, IndexEntry},
        IndexJournal,
    },
    path::{APath, At, IntoArborPath, IntoLocation, IntoValuePath, VPath},
    tables::Target,
    value::Value,
    AKey,
    FKey,
};

use super::context::WriteBuffer;

#[cfg(feature = "entry-timestamps")]
use crate::{
    inode::{self, NodeTimestamps, INODES_TABLE},
    time::timestamp_now,
};

#[cfg(feature = "permissions")]
use crate::{
    acl::{AclClass, Rights},
    engine::data_def,
    perm::{self, Principal},
    tables::TableRef,
};

#[cfg(feature = "permissions")]
use super::context::CheckMemo;

/// Deletes every value owned by `uid` in `table`, within `txn`, bypassing ACL
/// checks (the caller must already be an authorized administrator). Used by user
/// removal so that no value is left orphaned.
///
/// It keeps the indexes of the table in step, as [`WriteTxn::rm`] does: the entries of every entity on the line
/// of each a-node it reaps go out before it goes, and those of the entities still there afterwards go back in,
/// so that no index keeps an entry of a value it removed, nor a unique one the values of such a value taken.
#[cfg(feature = "permissions")]
pub(crate) fn reap_owned_in(
    txn: &WriteTransaction,
    inner: &DbInner,
    table: TableRef<'_>,
    uid: u32,
    principal: &Principal,
) -> AdbResult<()> {
    // An index-free database (the common case) skips the registry read entirely.
    let indexes = if inner.has_any_index() {
        let meta = txn.open_table(META_TABLE).engine()?;

        registry::for_table(&meta, table.id)?
    } else {
        Vec::new()
    };

    let mut data = txn.open_table(data_def(table.id)).engine()?;
    let mut inodes = txn.open_table(INODES_TABLE).engine()?;
    // Reaping writes straight through the engine (buffering off), so each unlink lands at once,
    // and every directory it changes is sealed once, at the end.
    let dirs = WriteBuffer::new(false);
    let checks = CheckMemo::default();
    let mut ctx = Context::new(&mut data, &mut inodes, table, inner.format(), principal, &dirs, &checks);

    let owned = ctx.owned_by(uid)?;

    if indexes.is_empty() {
        ctx.reap(&owned)?;
    } else {
        let mut index = txn.open_table(INDEX_TABLE).engine()?;

        for value in &owned {
            maintenance::delete(ctx.data(), &mut index, &indexes, &value.path, None)?;
        }

        ctx.reap(&owned)?;

        // A removal lands no value: what goes back in is what each entity above a reaped a-node held before,
        // which requires nothing that the database does not record already.
        for value in &owned {
            maintenance::insert(ctx.data(), &mut index, &indexes, &value.path, None)?;
        }
    }

    ctx.seal_unsealed()
}

/// A write transaction over one table. Changes become durable on [`commit`](WriteTxn::commit).
/// It keeps its database open for as long as it lives, as a [`ReadTxn`](super::ReadTxn) does.
///
/// It reads its own uncommitted state, and navigates it the way a read transaction does:
/// each read borrows the entries it walks through in place, for its span alone, and copies none of them —
/// only [`fetch`](Self::fetch), whose accessor outlives the read, takes a copy of the one it opens.
/// By a [link](FKey) to a value of another table, it reads the latest version of the database,
/// which no other transaction changes before this one ends.
///
/// Every mutation keeps the table's indexes in sync.
/// A unique index refuses one that would give an entity a key another entity holds:
/// it fails with [`AdbError::UniqueViolation`], and writes nothing — the transaction reads as before it, and goes on.
/// A `store`, a `mkdir`, a `cp` or a `mv` is one mutation, and so is each operation of a mutable accessor,
/// and so is a value stored through its writer with [`access::store`](crate::access::store()):
/// see [`fetch_mut`](Self::fetch_mut).
pub struct WriteTxn {
    /// The underlying engine write transaction.
    txn:    WriteTransaction,
    /// The table this transaction writes, which its commit creates where the database has none of its name.
    target: Target,
    /// The database-wide shared state (for the generation bump on commit).
    inner:  Arc<DbInner>,

    /// The latest version of the database, begun for the first read of this transaction by a link to another table:
    /// it writes its own table alone, and keeps every other writer out, so that the version stays the latest one
    /// for as long as it lives.
    committed: OnceLock<Box<SnapshotState>>,

    /// The write-back cache of dirty directories, flushed (and, under `permissions`,
    /// sealed) at commit. Buffering is on only for an index-free database (so index
    /// maintenance always reads current state); it turns a bulk load under one parent
    /// into O(N) — and, under `permissions`, signs each touched directory once at
    /// commit instead of on every child link.
    dirs: WriteBuffer,

    /// This transaction's durability level, applied to the engine commit. Defaults
    /// to [`Durability::Immediate`]; set it with [`with_durability`](Self::with_durability).
    durability: Durability,

    /// Whether this transaction wrote a unique-index entry keeping its `Null`
    /// distinct, so its commit must record that the database requires the
    /// `unique-nulls-distinct` feature.
    keeps_null_distinct: AtomicBool,

    /// What the scalars of the values that this transaction stored need, a link ([`FKey`]) or an address, say,
    /// so its commit must record the features that the database requires for them.
    /// Noted once a write has succeeded ([`note_needs`](Self::note_needs)): one that was refused stored none.
    needs: NotedNeeds,

    /// How many mutations this transaction has begun, one that failed included (see [`mutations`](Self::mutations)).
    mutations: AtomicU64,

    /// The identity performing the writes; drives ACL enforcement.
    #[cfg(feature = "permissions")]
    principal: Arc<Principal>,

    /// The checks this transaction has passed — the a-nodes whose integrity it verified,
    /// and the strongest grade its principal was granted on each a-node — remembered for its whole life
    /// and shared by every mutation and every read of it, so that each a-node is verified once,
    /// however many operations walk through it (see [`CheckMemo`]).
    #[cfg(feature = "permissions")]
    checks: CheckMemo,
}

impl WriteTxn {
    pub(crate) fn new(
        txn: WriteTransaction,
        target: Target,
        inner: Arc<DbInner>,
        #[cfg(feature = "permissions")] principal: Arc<Principal>,
    ) -> Self {
        // Buffer directory writes only when no index needs the engine kept current.
        let dirs = WriteBuffer::new(!inner.has_any_index());

        Self {
            txn,
            target,
            inner,
            committed: OnceLock::new(),
            dirs,
            durability: Durability::Immediate,
            keeps_null_distinct: AtomicBool::new(false),
            needs: NotedNeeds::default(),
            mutations: AtomicU64::new(0),
            #[cfg(feature = "permissions")]
            principal,
            #[cfg(feature = "permissions")]
            checks: CheckMemo::default(),
        }
    }

    /// Sets this transaction's [`Durability`], returned for chaining:
    /// `table.write()?.with_durability(Durability::None)`. The default is
    /// [`Durability::Immediate`] (full crash-durability); relaxing it trades the
    /// crash-survival of the most recent commits for a faster [`commit`](Self::commit).
    pub fn with_durability(mut self, durability: Durability) -> Self {
        self.durability = durability;

        self
    }

    /// Opens this transaction's own uncommitted state for one read (see [`OwnState`]).
    pub(crate) fn own_state(&self) -> AdbResult<OwnState<'_>> {
        OwnState::open(self)
    }

    /// Has `read` go to what `location` tells, in the table that holds it (see [`in_table_of`](Self::in_table_of)).
    #[inline]
    pub(crate) fn read_at<R>(
        &self,
        location: impl IntoLocation,
        read: impl FnOnce(&dyn Grab, At<'_>) -> AdbResult<R>,
    ) -> AdbResult<R> {
        match location.into_location() {
            Ok(ref location) => self.in_table_of(location.at(), read),
            Err(error) => Err(error),
        }
    }

    /// Has `read` go to what `at` tells, in the table that holds it: its own one, in its uncommitted state,
    /// or another one, where a link leads there, in the latest version of the database.
    /// Where that one has no such table, `read` finds nothing in its own.
    fn in_table_of<R>(&self, at: At<'_>, read: impl FnOnce(&dyn Grab, At<'_>) -> AdbResult<R>) -> AdbResult<R> {
        if let Some(id) = at.other_table(self.target.id()) {
            let committed = self.committed()?;

            if let Some(linked) = committed.linked(id)? {
                return read(&SnapshotTable::new(committed, &linked), at);
            }
        }

        // A `?` would move the state before it is read, and a `kind` would take 8 ns more.
        self.own_state().and_then(|own| read(&own, at))
    }

    /// The path of what `location` tells from the root of a view, at `view`, as [`path_of`](Self::path_of) gives it.
    pub(super) fn path_in(&self, view: &APath, location: impl IntoLocation) -> AdbResult<Option<APath>> {
        grab::path_of(&self.own_state()?, location.into_location()?.at(), view)
    }

    /// The latest version of the database, begun by the first call (see [`committed`](Self::committed)).
    pub(super) fn committed(&self) -> AdbResult<&SnapshotState> {
        if let Some(committed) = self.committed.get() {
            return Ok(committed);
        }

        let committed = SnapshotState::new(
            self.inner.begin_read()?,
            Arc::clone(&self.inner),
            #[cfg(feature = "permissions")]
            Arc::clone(&self.principal),
        );

        // On a race another thread may have begun it first: whichever won is kept.
        Ok(self.committed.get_or_init(|| Box::new(committed)))
    }

    /// The underlying engine write transaction.
    pub(super) fn txn(&self) -> &WriteTransaction {
        &self.txn
    }

    /// The table this transaction writes.
    pub(super) fn target(&self) -> &Target {
        &self.target
    }

    /// The on-disk format of the database.
    pub(super) fn format(&self) -> &'static dyn Format {
        self.inner.format()
    }

    /// Where the root of each value of the database stands: a read or a write goes as many steps below it
    /// as the application allows ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)).
    pub(crate) fn root_depth(&self) -> Depth {
        self.inner.root_depth()
    }

    /// The version of the layout that the format of the database has each value written in.
    pub(crate) fn value_layout(&self) -> Layout {
        self.format().value_layout()
    }

    /// The write-back cache of the directories and files this transaction changed.
    pub(super) fn dirs(&self) -> &WriteBuffer {
        &self.dirs
    }

    /// The identity performing the writes.
    #[cfg(feature = "permissions")]
    pub(super) fn principal(&self) -> &Principal {
        &self.principal
    }

    /// The checks this transaction has passed, remembered for its whole life.
    #[cfg(feature = "permissions")]
    pub(super) fn checks(&self) -> &CheckMemo {
        &self.checks
    }

    /// Records a content read of each of `akeys` as an access of it, all at one time, for the commit to persist them:
    /// one reading of the clock, and one lock of the database-wide log, for the lot; neither for no a-node.
    #[cfg(feature = "entry-timestamps")]
    pub(super) fn record_accesses(&self, akeys: &[AKey]) {
        if akeys.is_empty() {
            return;
        }

        // A writer deposits directly into the database-wide log; `commit` persists it in this same transaction.
        self.inner.deposit_accesses(self.target.id(), akeys, timestamp_now());
    }

    /// Resolves `path` and reads the resolved a-node's kind over one opening of this transaction's own state —
    /// the buffer-aware walk plus a kind probe from the entry's tag alone —
    /// so `fetch_mut` opens the data table once rather than twice.
    ///
    /// The walk is the one every read of the transaction takes: under `permissions`, it checks `Access` on each
    /// directory it traverses and the integrity of each one it reads out of the engine, so that the key it finds may
    /// stand for those checks as the hint of the reads and the writes through the cursor
    /// (see [`read_value_at`](Self::read_value_at) and [`put_scalar_into`](super::context::table::put_scalar_into)).
    fn resolve_with_kind(&self, path: &APath) -> AdbResult<(Option<AKey>, Option<EntryKind>)> {
        let state = self.own_state()?;

        let Some(akey) = state.resolve(path)? else {
            return Ok((None, None));
        };

        Ok((Some(akey), state.entry_kind(akey)?))
    }

    /// Stores a typed value as a file at `path`, creating parent directories as
    /// needed and replacing whatever was there. The value is decomposed into an
    /// in-memory tree, then encoded to one blob.
    /// One nested deeper than the database takes a value — 128 steps, unless the application sets another limit
    /// ([`ArborDbBuilder::max_depth`](crate::ArborDbBuilder::max_depth)) — is refused ([`AdbError::TooDeep`]),
    /// and nothing is written.
    pub fn store<T: AData>(&self, path: impl IntoArborPath, value: &T) -> AdbResult<()> {
        // Encode straight into the value blob through the typed direct encoder,
        // bypassing the intermediate `Value` tree and its second walk.
        let path = path.into_arbor_path()?;
        let blob = crate::data::encode_data(value, self.value_layout(), self.root_depth())?;

        self.store_blob_at(&path, &blob)
    }

    /// Stores any [`serde::Serialize`] value as a file at `path`, encoding it
    /// **straight into the value blob** — no intermediate [`Value`] tree. It is stored
    /// natively (indexable and navigable by `VPath`, exactly like a value built through
    /// [`store`](Self::store)), and no deeper. Read it back with
    /// [`ReadTxn::load_serde_value`](crate::txn::ReadTxn::load_serde_value).
    #[cfg(feature = "serde")]
    pub fn store_serde_value<T: serde::Serialize + ?Sized>(
        &self,
        path: impl IntoArborPath,
        value: &T,
    ) -> AdbResult<()> {
        let path = path.into_arbor_path()?;
        let blob = crate::serde::to_blob(value, self.value_layout(), self.root_depth())?;

        self.store_blob_at(&path, &blob)
    }

    /// Stores a dynamic [`Value`] as a file at `path`, creating parent directories
    /// as needed. Replaces whatever was there: a file overwrite keeps the a-node's
    /// identity; a directory is removed with its whole subtree first.
    /// One nested too deep is refused, as [`store`](Self::store) refuses it.
    pub fn store_value(&self, path: impl IntoArborPath, value: &Value) -> AdbResult<()> {
        self.store_value_at(&path.into_arbor_path()?, value)
    }

    /// Stores `value` as a file at an already-parsed access path.
    pub(crate) fn store_value_at(&self, path: &APath, value: &Value) -> AdbResult<()> {
        self.store_blob_at(path, &encode(value, self.value_layout(), self.root_depth())?)
    }

    /// Stores an already-encoded value blob at an already-parsed access path — the
    /// shared tail of every store: a dynamic one, and those of the typed direct encoder ([`store`](Self::store))
    /// and of Serde, both of which skip the intermediate [`Value`].
    pub(crate) fn store_blob_at(&self, path: &APath, value_blob: &ValueBlob) -> AdbResult<()> {
        if path.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot store a file at the root")));
        }

        self.reindex_around(std::slice::from_ref(path), Some(path), |ctx| {
            table::store_blob_into(ctx, path, value_blob)
        })?;

        self.note_needs(value_blob.needs());

        Ok(())
    }

    /// Notes what the scalars that a write may have stored need, once it has succeeded:
    /// the commit records that the database requires it.
    /// Each write that puts a scalar in a value ends here. A copy does not:
    /// a scalar that it copies was stored before, by this transaction or by one that recorded what it needs.
    ///
    /// Nothing takes a note back: that of a link which is replaced, or removed, before the commit is recorded
    /// for nothing. ArborDb 1.0.0 then refuses a file that it could read, and nothing else tells the difference.
    fn note_needs(&self, needs: Needs) {
        self.needs.note(needs);
    }

    /// Sets the scalar at `at` inside the file at `path`. When the new scalar encodes
    /// to the same width as the one already there, the blob is patched in place — no
    /// decode, no re-encode — otherwise the value is decoded, updated, and re-encoded.
    /// Registered indexes are maintained across either path.
    ///
    /// It never creates the file: once none is at `path`, it fails with [`AdbError::ValueNotFound`].
    /// A value with no room for the scalar at `at` refuses it, and nothing is written:
    /// the write fails with [`AdbError::UnexpectedNode`] or [`AdbError::IndexOutOfRange`].
    ///
    /// `hint` is an a-node key the caller already resolved for `path`, paired with the
    /// transaction's resolution epoch at that moment — a mutable accessor from
    /// [`fetch_mut`](Self::fetch_mut) supplies one so the common in-place patch skips
    /// re-walking the directory tree; it is trusted only while that epoch is unchanged,
    /// so an interleaved relink of `path`, or an ACL change, drops it (see [`table::put_scalar_into`]).
    pub(crate) fn put_scalar_at(
        &self,
        path: &APath,
        hint: Option<(AKey, u64)>,
        at: &VPath,
        scalar: Scalar,
    ) -> AdbResult<()> {
        let depth = self.root_depth();

        self.reindex_around(std::slice::from_ref(path), Some(path), |ctx| {
            table::put_scalar_into(ctx, path, hint, at, &scalar, depth)
        })?;

        self.note_needs(scalar.needs());

        Ok(())
    }

    /// Takes a [`Draft`] of the entry of the file at `path`, for `access::store` to store a value into it
    /// through a mutable accessor, in memory, before [`put_draft_at`](Self::put_draft_at) writes it.
    /// Fails with [`AdbError::ValueNotFound`] once no file is at `path`, and errors if `path` names a directory.
    ///
    /// It finds the file as a read through the accessor does, given the accessor's `hint`
    /// (see [`read_value_at`](Self::read_value_at)), but records no access of it: the copy is taken for a write.
    /// Under `permissions`, the principal must be allowed to change the file, as the write that follows must,
    /// which allows it to read the file as well.
    pub(crate) fn open_draft_at(&self, path: &APath, hint: Option<(AKey, u64)>) -> AdbResult<Draft> {
        let state = self.own_state()?;
        let akey = self.locate_accessor_target(&state, path, hint)?;

        // `Modify` alone, which holds `Access`: one decode of the inode, kept for the verification of the entry.
        #[cfg(feature = "permissions")]
        state.authorize(akey, Rights::Modify)?;

        Self::accessor_entry(&state, path, akey, |entry| Ok(self.draft_of(entry)))
    }

    /// The [`Draft`] of `entry`, the entry of a file.
    fn draft_of(&self, entry: EntryBlob<'_>) -> Draft {
        Draft::new(entry.into_edit(), self.value_layout(), self.root_depth())
    }

    /// Takes a [`Draft`] as [`open_draft_at`](Self::open_draft_at) does, for an operation of a mutable accessor
    /// that looks in the value for what to write, and may find nothing.
    /// Under `permissions`, the principal must be allowed to read the file,
    /// and [`put_draft_at`](Self::put_draft_at) refuses the write, if there is one, where it may not change it.
    pub(crate) fn open_draft_to_search_at(&self, path: &APath, hint: Option<(AKey, u64)>) -> AdbResult<Draft> {
        let state = self.own_state()?;
        let akey = self.accessor_target(&state, path, hint)?;

        Self::accessor_entry(&state, path, akey, |entry| Ok(self.draft_of(entry)))
    }

    /// Takes a [`Draft`] as [`open_draft_at`](Self::open_draft_at) does, for an operation of a mutable accessor
    /// that reads the value, and writes nothing: it takes none, and answers `None`,
    /// where the entry holds more than `most` bytes.
    /// It stands for the reads that go to the draft: it checks the file, and records an access of it,
    /// as [`read_value_at`](Self::read_value_at) does.
    pub(crate) fn open_draft_to_read_at(
        &self,
        path: &APath,
        hint: Option<(AKey, u64)>,
        most: usize,
    ) -> AdbResult<Option<Draft>> {
        let state = self.own_state()?;
        let akey = self.accessor_target(&state, path, hint)?;

        Self::accessor_entry(&state, path, akey, |entry| {
            if entry.len() > most {
                return Ok(None);
            }

            #[cfg(feature = "entry-timestamps")]
            state.record_access(akey);

            Ok(Some(self.draft_of(entry)))
        })
    }

    /// Writes `draft` in place of the entry of the file at `path`, which [`open_draft_at`](Self::open_draft_at)
    /// took it from: the writes of the value stored into it make one mutation, which keeps the indexes in sync,
    /// which a unique index judges whole, and which a refusal or any failure takes back whole.
    /// A draft its writes left as it was writes nothing.
    ///
    /// It never creates the file, nor writes over a change made to it since the draft was taken
    /// (see [`table::put_edited_file_into`]). `hint` is the accessor's, as for [`put_scalar_at`](Self::put_scalar_at).
    pub(crate) fn put_draft_at(&self, path: &APath, hint: Option<(AKey, u64)>, draft: Draft) -> AdbResult<()> {
        let Some(change) = draft.into_change()? else {
            return Ok(());
        };

        self.reindex_around(std::slice::from_ref(path), Some(path), |ctx| {
            table::put_edited_file_into(ctx, path, hint, &change.original, change.edited)
        })?;

        self.note_needs(change.needs);

        Ok(())
    }

    /// The transaction's resolution epoch — every `name → child` relink bumps it, and under `permissions`
    /// every ACL change. A mutable accessor from [`fetch_mut`](Self::fetch_mut) captures it when opened,
    /// and passes its key hint to a read or an in-place scalar patch only while the epoch is unchanged:
    /// an interleaved `mv`/`rm`/`store` or `set_acl` makes the read or the write re-resolve the path,
    /// rather than trust a hint the relink may have repointed, or the ACL change closed.
    pub(crate) fn resolution_epoch(&self) -> u64 {
        self.dirs.resolution_epoch()
    }

    /// How many mutations the transaction has begun: every write of an entry is part of one.
    /// So the file that a mutable accessor from [`fetch_mut`](Self::fetch_mut) reads holds the same bytes
    /// for as long as the count is the same, and the paths of its reads may remember where the vnodes stand in them.
    ///
    /// It is asked while a read holds the data table open ([`read_value_at`](Self::read_value_at)):
    /// a mutation, which counts itself once it has opened the table in turn, never runs meanwhile.
    pub(crate) fn mutations(&self) -> u64 {
        self.mutations.load(Ordering::Relaxed)
    }

    /// Opens a mutable accessor over the file at `path`, or `None` if absent.
    /// The accessor borrows the transaction, so drop it before `commit`.
    /// It takes a path alone, as each write does:
    /// [`path_of`](Self::path_of) tells that of a file known by its key, or by a link.
    ///
    /// Each read through the accessor navigates the value in place, as [`get`](Self::get) does,
    /// so that it costs the same whatever the size of the value.
    /// A scalar overwrite through it that keeps the leaf's byte width patches the blob in place,
    /// with no decode nor re-encode; a structural change still rewrites it,
    /// unless it would change nothing — a container already in place, a vnode put in place of an equal one,
    /// a removal of nothing — and then writes nothing.
    ///
    /// The accessor works on the file that `path` names when each of its operations runs,
    /// whatever the transaction stores, removes or moves beside it.
    /// Once no file is at `path` — removed, or moved away —, every operation through it fails,
    /// with [`AdbError::ValueNotFound`], as `fetch_mut` answers `None` for a missing file: none recreates the file.
    /// A write the value has no room for — through a leaf, or a container of the other kind,
    /// or past the end of a list — fails with [`AdbError::UnexpectedNode`] or [`AdbError::IndexOutOfRange`],
    /// and writes nothing. So does one that would nest the value deeper than the database takes one,
    /// with [`AdbError::TooDeep`].
    /// A write that a unique index refuses fails with [`AdbError::UniqueViolation`], and writes nothing either.
    /// Each operation of the accessor is one mutation of the transaction, whatever the shape of the value it stores:
    /// [`MapMut::insert`](crate::data::MapMut::insert), [`SetMut::insert`](crate::data::SetMut::insert),
    /// [`OptMut::set`](crate::data::OptMut::set), [`DocumentMut::set`](crate::data::DocumentMut::set),
    /// the `set` of an [`IntervalMut`](crate::data::IntervalMut), [`TaggedMut::set`](crate::data::TaggedMut::set)
    /// and [`SeqMut::push`](crate::data::SeqMut::push) put the whole value in place in one write,
    /// so that a refusal, or any failure, leaves the file as it was.
    /// So does [`access::store`](crate::access::store()) through the writer that [`AMut::open`] hands an accessor
    /// of the caller's own, whereas [`AData::store`] through it makes one mutation per write — a container,
    /// then each value it holds —: a unique index judges each state the value goes through,
    /// and a refusal takes back the refused write alone, leaving those before it.
    ///
    /// Under `permissions`, it walks `path` as a read does: a directory on it the principal may not traverse fails
    /// with [`AdbError::PermissionDenied`], and one altered outside the library with [`AdbError::Tampered`].
    /// Each read through the accessor checks `Access` on the file, as a `load` does, and each write `Modify`;
    /// both verify its integrity, and both enforce an ACL the transaction changes once the accessor is open,
    /// on the file or on a directory of `path`.
    ///
    /// Under `entry-timestamps`, each read through the accessor is recorded as an access of the file, as a `load` is,
    /// and no write through it is, even one that loads the value to rewrite it.
    pub fn fetch_mut<'t, A: AMut<'t>>(&'t self, path: impl IntoArborPath) -> AdbResult<Option<A>> {
        let apath = path.into_arbor_path()?;

        // Presence check without decoding the value — resolve the a-node and read its
        // kind alone. The resolved key is handed to the cursor as a hint, so a read or an
        // in-place scalar patch through it need not walk the directory tree again.
        //
        // The resolution is cache-aware, so a file stored earlier in this same
        // transaction — its parent directory still buffered, not yet in the engine —
        // is found here too. Under `permissions` it is the walk every read of the transaction takes:
        // a path the principal may not traverse, or one through a directory altered outside the library,
        // is refused here, and the hint stands for the checks it passed.
        // The file itself is checked by each operation through the cursor, for the right that operation needs:
        // `Access` to read it, `Modify` to write it.
        let (resolved, kind) = self.resolve_with_kind(&apath)?;

        let akey = match (resolved, kind) {
            (Some(akey), Some(EntryKind::File)) => akey,
            (Some(_), Some(EntryKind::Dir)) => {
                return Err(AdbError::CannotAccess(format!("'{apath}' is a directory, not a file")));
            }
            _ => return Ok(None),
        };

        // Capture the resolution epoch now, so a read or a scalar patch through the cursor trusts its `akey` hint
        // only while no interleaved relink has repointed `apath`, nor any ACL change closed it.
        let epoch = self.resolution_epoch();
        let cursor: Arc<dyn Writer + 't> = Arc::new(MutCursor::open(self, apath, akey, epoch));

        Ok(Some(A::open(cursor, VPath::root())))
    }

    /// Reads the current (uncommitted) value of the file at `path` for a read through a mutable accessor:
    /// hands `read` the root vnode of the value, navigated in place out of the file's entry, borrowed for the read,
    /// so that `read` decodes no more of the value than what it returns.
    /// Fails with [`AdbError::ValueNotFound`] once no file is at `path`, and errors if `path` names a directory.
    ///
    /// `hint` is the a-node key the accessor's [`fetch_mut`](Self::fetch_mut) resolved for `path`,
    /// paired with the transaction's resolution epoch at that moment, as for [`put_scalar_at`](Self::put_scalar_at).
    /// While that epoch is unchanged, `path` still resolves to the hinted a-node,
    /// through directories its principal may still traverse: the read takes that a-node without walking them again.
    /// Otherwise it walks `path` afresh, as every read of the transaction does.
    /// Either way, under `permissions`, it checks `Access` on the file and verifies its integrity, as a `load` does,
    /// and under `entry-timestamps` it records the read as an access of the file, as a `load` does too.
    pub(crate) fn read_value_at<R>(
        &self,
        path: &APath,
        hint: Option<(AKey, u64)>,
        read: impl FnOnce(ArchivedNode<'_>) -> AdbResult<R>,
    ) -> AdbResult<R> {
        let state = self.own_state()?;
        let akey = self.accessor_target(&state, path, hint)?;

        #[cfg(feature = "entry-timestamps")]
        state.record_access(akey);

        Self::accessor_read(&state, path, akey, read)
    }

    /// Reads the current (uncommitted) value of the file at `path` for a structural write through a mutable accessor,
    /// which may decode the value, edit it and write it back whole: hands `read` its root vnode, navigated in place,
    /// for it to find first whether the write changes anything.
    /// Fails with [`AdbError::ValueNotFound`] once no file is at `path`, and errors if `path` names a directory.
    ///
    /// It finds the file and checks it as [`read_value_at`](Self::read_value_at) does, but records no access of it:
    /// a write is no access, even one that loads the value to rewrite it, as an overwrite through `store` is none.
    pub(crate) fn read_value_to_rewrite_at<R>(
        &self,
        path: &APath,
        hint: Option<(AKey, u64)>,
        read: impl FnOnce(ArchivedNode<'_>) -> AdbResult<R>,
    ) -> AdbResult<R> {
        let state = self.own_state()?;
        let akey = self.accessor_target(&state, path, hint)?;

        Self::accessor_read(&state, path, akey, read)
    }

    /// The a-node that an operation of a mutable accessor on `path` reaches, given the accessor's `hint`
    /// (see [`read_value_at`](Self::read_value_at)).
    /// Fails with [`AdbError::ValueNotFound`] once no a-node is at `path`: the accessor never recreates its file.
    /// Under `permissions`, its principal must be allowed to read it.
    fn accessor_target(&self, state: &OwnState<'_>, path: &APath, hint: Option<(AKey, u64)>) -> AdbResult<AKey> {
        let akey = self.locate_accessor_target(state, path, hint)?;

        // The hint covers the directories of `path` alone: whichever way the file was found,
        // its principal must be allowed to read it, as a write through the accessor must be allowed to change it.
        #[cfg(feature = "permissions")]
        state.authorize(akey, Rights::Access)?;

        Ok(akey)
    }

    /// The a-node that an operation of a mutable accessor on `path` reaches,
    /// found as for [`accessor_target`](Self::accessor_target) but with no right checked on it:
    /// the caller authorizes the one its operation needs.
    fn locate_accessor_target(&self, state: &OwnState<'_>, path: &APath, hint: Option<(AKey, u64)>) -> AdbResult<AKey> {
        // The hinted a-node while the epoch is unchanged; otherwise `path`, walked afresh as every read walks it:
        // through the write-back cache, so that a file under a directory created earlier in this transaction is found,
        // and under `permissions` checking `Access` on each directory it traverses.
        match hint {
            Some((akey, epoch)) if epoch == self.resolution_epoch() => Ok(akey),
            _ => match state.resolve(path)? {
                Some(akey) => Ok(akey),
                None => Err(AdbError::ValueNotFound(path.clone())),
            },
        }
    }

    /// Hands `read` the root vnode of the value of the file `akey` that a mutable accessor reached at `path`,
    /// navigated in place, out of its entry borrowed for the span of the read.
    /// Fails with [`AdbError::ValueNotFound`] if the a-node has no entry, and errors if `path` names a directory.
    fn accessor_read<R>(
        state: &OwnState<'_>,
        path: &APath,
        akey: AKey,
        read: impl FnOnce(ArchivedNode<'_>) -> AdbResult<R>,
    ) -> AdbResult<R> {
        Self::accessor_entry(state, path, akey, |entry| {
            let (_, payload) = entry_split(&entry)?;

            read(ArchivedValue::new(payload, state.root_depth())?.root())
        })
    }

    /// Hands `use_entry` the entry of the file `akey` that a mutable accessor reached at `path`,
    /// held for its span: borrowed in place, or shared with the write-back cache.
    /// Fails with [`AdbError::ValueNotFound`] if the a-node has no entry, and errors if `path` names a directory.
    fn accessor_entry<'s, R>(
        state: &'s OwnState<'_>,
        path: &APath,
        akey: AKey,
        use_entry: impl FnOnce(EntryBlob<'s>) -> AdbResult<R>,
    ) -> AdbResult<R> {
        let Some(entry) = state.entry_blob(akey)? else {
            return Err(AdbError::ValueNotFound(path.clone()));
        };

        // An entry this transaction buffered is trusted, sealed only at commit; any other is verified first.
        #[cfg(feature = "permissions")]
        state.verify(akey, &entry)?;

        match entry_split(&entry)?.0 {
            EntryKind::File => use_entry(entry),
            EntryKind::Dir => Err(AdbError::CannotAccess(format!("'{path}' is a directory, not a file"))),
        }
    }

    /// Creates the directory at `path` (and any missing ancestors). Idempotent;
    /// errors if a path component is an existing file.
    ///
    /// It is one mutation, which keeps the table's indexes in sync as a `store` does:
    /// a directory it creates that an index's pattern selects is an entity of that index, with no value,
    /// so that each of its columns reads as `Null`. A unique index whose `Null`s are not distinct
    /// refuses it while another entity holds that key: `mkdir` then fails with [`AdbError::UniqueViolation`],
    /// and creates nothing.
    pub fn mkdir(&self, path: impl IntoArborPath) -> AdbResult<()> {
        let path = path.into_arbor_path()?;

        // A directory already at `path` leaves `mkdir` nothing to create, and nothing to re-index:
        // skipping the maintenance spares taking out and putting back every entity an index's pattern selects below it.
        // Otherwise nothing is below `path` yet, and the maintenance walks no more than the directories on its line.
        if self.inner.has_any_index() && self.holds_dir(&path)? {
            return Ok(());
        }

        // The directories it creates are entities of an index whose pattern selects them,
        // which a unique index may refuse: `path` is both the scope and where the mutation lands.
        self.reindex_around(std::slice::from_ref(&path), Some(&path), |ctx| {
            table::ensure_dir(ctx, &path).map(drop)
        })
    }

    /// Whether a directory is already at `path`, found through the checks that [`table::ensure_dir`] makes on its way:
    /// under `permissions`, `Access` on each directory it traverses, and the integrity of each one it reads,
    /// the directory at `path` included, the root excepted.
    /// A check that fails returns its error, as `ensure_dir` would.
    fn holds_dir(&self, path: &APath) -> AdbResult<bool> {
        let state = self.own_state()?;
        let Some(akey) = state.resolve(path)? else {
            return Ok(false);
        };

        if state.entry_kind(akey)? != Some(EntryKind::Dir) {
            return Ok(false);
        }

        // The walk verified each directory it traversed, not the one it reached, which `ensure_dir` verifies too.
        #[cfg(feature = "permissions")]
        if !path.is_root()
            && let Some(entry) = state.entry_blob(akey)?
        {
            state.verify(akey, &entry)?;
        }

        Ok(true)
    }

    /// Changes the owner of the file or directory at `path` to the user named
    /// `owner`. Only the master user, a master-group member, or the current owner
    /// may do this (write access alone is not enough).
    #[cfg(feature = "permissions")]
    pub fn chown(&self, path: impl IntoArborPath, owner: &str) -> AdbResult<()> {
        let path = path.into_arbor_path()?;

        let new_uid = {
            let meta = self.txn.open_table(META_TABLE).engine()?;
            perm::store::uid_of(&meta, owner)?
        }
        .ok_or_else(|| AdbError::CannotAccess(format!("no user named '{owner}'")))?;

        let mut data = self.target.open(&self.txn)?;
        let mut inodes = self.txn.open_table(INODES_TABLE).engine()?;
        let mut ctx = Context::new(
            &mut data,
            &mut inodes,
            self.target.table_ref(),
            self.inner.format(),
            self.principal.as_ref(),
            &self.dirs,
            &self.checks,
        );

        table::chown_into(&mut ctx, &path, new_uid)
    }

    /// Resolves a group name to its id, erroring if no such group exists.
    #[cfg(feature = "permissions")]
    fn require_gid(&self, group: &str) -> AdbResult<u32> {
        let meta = self.txn.open_table(META_TABLE).engine()?;

        perm::store::gid_of(&meta, group)?.ok_or_else(|| AdbError::CannotAccess(format!("no group named '{group}'")))
    }

    /// Grants `rights` to `class` on the file or directory at `path`. For a
    /// [`Group`](AclClass::Group) this inserts or updates that group's entry — adding
    /// the a-node to the group if needed — and setting a group to [`Rights::None`]
    /// removes it. Requires `Modify` on the a-node; the root's ACL cannot be changed.
    #[cfg(feature = "permissions")]
    pub fn set_acl(&self, path: impl IntoArborPath, class: AclClass, rights: Rights) -> AdbResult<()> {
        let path = path.into_arbor_path()?;

        // Resolve a group name to its id before opening the write context.
        let gid = match &class {
            AclClass::Group(name) => Some(self.require_gid(name)?),
            _ => None,
        };

        let mut data = self.target.open(&self.txn)?;
        let mut inodes = self.txn.open_table(INODES_TABLE).engine()?;
        let mut ctx = Context::new(
            &mut data,
            &mut inodes,
            self.target.table_ref(),
            self.inner.format(),
            self.principal.as_ref(),
            &self.dirs,
            &self.checks,
        );

        table::set_acl_into(&mut ctx, &path, |acl| match class {
            AclClass::User => acl.set_owner_rights(rights),
            AclClass::Other => acl.set_other_rights(rights),
            AclClass::Group(_) => acl.set_group_rights(gid.expect("a group class resolves a gid"), rights),
        })
    }

    /// Adds the file or directory at `path` to `group`, granting that group
    /// [`Access`](Rights::Access) unless it already has an entry (whose grade is
    /// then kept). Use [`set_acl`](Self::set_acl) to grant a stronger grade.
    /// Requires `Modify` on the a-node.
    #[cfg(feature = "permissions")]
    pub fn add_group(&self, path: impl IntoArborPath, group: &str) -> AdbResult<()> {
        let path = path.into_arbor_path()?;
        let gid = self.require_gid(group)?;

        let mut data = self.target.open(&self.txn)?;
        let mut inodes = self.txn.open_table(INODES_TABLE).engine()?;
        let mut ctx = Context::new(
            &mut data,
            &mut inodes,
            self.target.table_ref(),
            self.inner.format(),
            self.principal.as_ref(),
            &self.dirs,
            &self.checks,
        );

        table::set_acl_into(&mut ctx, &path, |acl| acl.add_group(gid))
    }

    /// Removes the file or directory at `path` from `group` (a no-op if it is not a
    /// member). Requires `Modify` on the a-node.
    #[cfg(feature = "permissions")]
    pub fn del_group(&self, path: impl IntoArborPath, group: &str) -> AdbResult<()> {
        let path = path.into_arbor_path()?;
        let gid = self.require_gid(group)?;

        let mut data = self.target.open(&self.txn)?;
        let mut inodes = self.txn.open_table(INODES_TABLE).engine()?;
        let mut ctx = Context::new(
            &mut data,
            &mut inodes,
            self.target.table_ref(),
            self.inner.format(),
            self.principal.as_ref(),
            &self.dirs,
            &self.checks,
        );

        table::set_acl_into(&mut ctx, &path, |acl| acl.remove_group(gid))
    }

    /// Removes the file or directory at `path` (a directory with its whole
    /// subtree). Returns whether anything was removed.
    ///
    /// The database file keeps the space of what is removed, for later writes to fill:
    /// [`ArborDb::compact`](crate::ArborDb::compact) gives it back to the system.
    pub fn rm(&self, path: impl IntoArborPath) -> AdbResult<bool> {
        let path = path.into_arbor_path()?;
        if path.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot remove the root")));
        }

        // A removal only takes entities out of the indexes, which no unique index refuses.
        self.reindex_around(std::slice::from_ref(&path), None, |ctx| table::rm_into(ctx, &path))
    }

    /// Moves the a-node at `src` to `dst`, keeping its identity: a relink, not a copy, so the a-node keeps its `AKey`,
    /// and what a directory holds goes along with it, neither read nor written, however much it is.
    /// Creates `dst`'s parent directories and replaces an existing `dst`.
    /// Errors if `src` or `dst` is the root, or if `dst` is `src` itself, a descendant or an ancestor of it.
    ///
    /// The entry of an a-node records which directory holds it: a move to another one writes it again,
    /// with the value of the file, or the names that the directory lists. A new name in the same directory does not,
    /// nor does any move in a database that ArborDb 1.0 created, whose entries record no directory.
    /// Under `permissions`, that entry is verified first: the move of one altered outside the library
    /// fails with [`AdbError::Tampered`], and changes nothing.
    ///
    /// A mutable accessor from [`fetch_mut`](Self::fetch_mut) follows its path, not the a-node it was opened on:
    /// once `src` is moved, each operation of one opened on it fails with [`AdbError::ValueNotFound`],
    /// until a file is stored at `src` again.
    pub fn mv(&self, src: impl IntoArborPath, dst: impl IntoArborPath) -> AdbResult<()> {
        let src = src.into_arbor_path()?;
        let dst = dst.into_arbor_path()?;

        // The root comes first: every path descends from it,
        // so the check below would refuse to move it too, but less precisely.
        if src.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot move the root")));
        }
        if dst.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot move onto the root")));
        }

        if dst.names().starts_with(src.names()) {
            return Err(AdbError::CannotAccess(String::from(
                "cannot move an a-node onto itself or into a descendant",
            )));
        }

        // Replacing `dst` deletes its subtree, so an ancestor of `src` would take `src` with it.
        if src.names().starts_with(dst.names()) {
            return Err(AdbError::CannotAccess(String::from(
                "cannot move an a-node onto one of its ancestors",
            )));
        }

        // The entity leaves `src` and appears at `dst`, so both scopes are re-indexed,
        // and a unique index may refuse it at `dst`.
        let scopes = [src.clone(), dst.clone()];

        self.reindex_around(&scopes, Some(&dst), |ctx| table::mv_into(ctx, &src, &dst))
    }

    /// Copies the subtree at `src` to `dst` under fresh identities (a deep copy).
    /// Creates `dst`'s parent directories and replaces an existing `dst`. Errors if `src` or `dst` is the root,
    /// or if `dst` is `src` itself, a descendant or an ancestor of it.
    ///
    /// The copy checks `Access` on, and verifies, each a-node of `src` as it reaches it.
    /// When one fails (a [`PermissionDenied`](AdbError::PermissionDenied) or [`Tampered`](AdbError::Tampered) error),
    /// `dst` is left as it was, and no a-node copied before the failure is left behind.
    ///
    /// Under `entry-timestamps`, the copy reads the value of each file of `src` and the children of each directory:
    /// it records the read as an access of each a-node, as a `load` of the file or an `ls` of the directory does,
    /// once its principal may read it, and so of each one it read before a failure too.
    pub fn cp(&self, src: impl IntoArborPath, dst: impl IntoArborPath) -> AdbResult<()> {
        let src = src.into_arbor_path()?;
        let dst = dst.into_arbor_path()?;

        // The root comes first: every path descends from it,
        // so the check below would refuse to copy it too, but less precisely.
        if src.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot copy the root")));
        }
        if dst.is_root() {
            return Err(AdbError::CannotAccess(String::from("cannot copy onto the root")));
        }

        if dst.names().starts_with(src.names()) {
            return Err(AdbError::CannotAccess(String::from(
                "cannot copy an a-node onto itself or into a descendant",
            )));
        }

        // Replacing `dst` deletes its subtree, so an ancestor of `src` would take `src` with it.
        if src.names().starts_with(dst.names()) {
            return Err(AdbError::CannotAccess(String::from(
                "cannot copy an a-node onto one of its ancestors",
            )));
        }

        // A copy creates fresh entities at `dst`; `src` is unchanged, so only `dst`
        // needs re-indexing.
        self.reindex_around(std::slice::from_ref(&dst), Some(&dst), |ctx| {
            let copied = table::cp_into(ctx, &src, &dst);

            // The copy records its reads of `src` together, once it has read them all,
            // or as many as it read before a failure.
            #[cfg(feature = "entry-timestamps")]
            self.record_accesses(&ctx.take_accesses());

            copied
        })
    }

    /// Loads the table's registered indexes (empty when it has none).
    fn indexes(&self) -> AdbResult<Vec<IndexEntry>> {
        let meta = self.txn.open_table(META_TABLE).engine()?;

        registry::for_table(&meta, self.target.id())
    }

    /// Brackets a mutation with index maintenance: remove the affected entities'
    /// current index entries, apply the mutation, then insert the entries the new
    /// state implies. An unindexed table takes the zero-overhead path.
    ///
    /// `lands` is where the mutation lands a value — a store's path, a copy's or a move's destination —,
    /// which may give an entity there, above it or below it, a column tuple a unique index refuses
    /// with [`AdbError::UniqueViolation`]; a removal lands none, and no unique index refuses it.
    /// When a unique index may refuse what the mutation lands, a journal records every write the mutation makes —
    /// the index rows it takes out and puts in, what each a-node it writes or removes held —
    /// and a refusal, or any failure, takes them all back: the call leaves the transaction as it found it.
    ///
    /// Otherwise the entries go back in even when the mutation fails, since the transaction may still commit:
    /// a mutation refused before it changed anything — for a right its principal lacks,
    /// or a write its value has no room for — so leaves the index as it found it, every entity still indexed.
    /// The mutation's own error, if any, is the one returned.
    fn reindex_around<T>(
        &self,
        scopes: &[APath],
        lands: Option<&APath>,
        apply: impl FnOnce(&mut Context<'_, '_>) -> AdbResult<T>,
    ) -> AdbResult<T> {
        // An index-free database (the common case) skips the registry read entirely —
        // no `$metadata` open, no registry decode — on every mutation.
        let indexes = if self.inner.has_any_index() {
            self.indexes()?
        } else {
            Vec::new()
        };

        let format = self.inner.format();
        let mut data = self.target.open(&self.txn)?;
        self.mutations.fetch_add(1, Ordering::Relaxed);

        #[cfg(feature = "entry-timestamps")]
        let mut inodes = self.txn.open_table(INODES_TABLE).engine()?;

        if indexes.is_empty() {
            let mut ctx = cfg_select! {
                feature = "permissions" => Context::new(
                    &mut data,
                    &mut inodes,
                    self.target.table_ref(),
                    format,
                    self.principal.as_ref(),
                    &self.dirs,
                    &self.checks,
                ),
                feature = "entry-timestamps" => {
                    Context::new(&mut data, &mut inodes, self.target.table_ref(), format, &self.dirs)
                }
                _ => Context::new(&mut data, format, &self.dirs),
            };

            return apply(&mut ctx);
        }

        // Index maintenance below reads the engine directly, so the engine must
        // reflect the current directory structure: flush any buffered directories
        // (from earlier writes in this transaction) and stop buffering for the rest
        // of it. A no-op when buffering is already off (the usual indexed case).
        {
            let (dirs, files) = self.dirs.take_and_disable();
            if !dirs.is_empty() || !files.is_empty() {
                let mut ctx = cfg_select! {
                    feature = "permissions" => Context::new(
                        &mut data,
                        &mut inodes,
                        self.target.table_ref(),
                        format,
                        self.principal.as_ref(),
                        &self.dirs,
                        &self.checks,
                    ),
                    feature = "entry-timestamps" => {
                        Context::new(&mut data, &mut inodes, self.target.table_ref(), format, &self.dirs)
                    }
                    _ => Context::new(&mut data, format, &self.dirs),
                };

                table::flush_buffered(&mut ctx, dirs, files)?;
            }
        }

        let mut index = self.txn.open_table(INDEX_TABLE).engine()?;

        // A unique index may refuse what the mutation lands only once it is applied:
        // the journals then record every write it makes, so that a refusal takes them all back.
        let journaled = match lands {
            Some(lands) => maintenance::may_refuse(&indexes, lands)?,
            None => false,
        };

        let mut journal = journaled.then(Journal::default);
        let mut rows = journaled.then(IndexJournal::default);
        let kept_null_distinct = self.keeps_null_distinct.load(Ordering::Relaxed);

        for scope in scopes {
            maintenance::delete(&data, &mut index, &indexes, scope, rows.as_mut())?;
        }

        // Build the write context once the entries are out: the re-insertion reads the data table through it,
        // and a journaled mutation is taken back through it.
        let ctx = cfg_select! {
            feature = "permissions" => Context::new(
                &mut data,
                &mut inodes,
                self.target.table_ref(),
                format,
                self.principal.as_ref(),
                &self.dirs,
                &self.checks,
            ),
            feature = "entry-timestamps" => {
                Context::new(&mut data, &mut inodes, self.target.table_ref(), format, &self.dirs)
            }
            _ => Context::new(&mut data, format, &self.dirs),
        };

        let mut ctx = ctx.journaled(journal.as_mut());

        // No `?` here: a failed mutation must still reach the re-insertion below, or be taken back.
        let applied = apply(&mut ctx);

        // Whether the mutation applied or failed, the index takes the entries the data now implies:
        // a mutation that failed before it changed anything gets back the very entries removed above.
        // A journaled one that failed takes none: it is taken back whole below.
        let reindexed: AdbResult<()> = if journaled && applied.is_err() {
            Ok(())
        } else {
            scopes.iter().try_for_each(|scope| {
                if maintenance::insert(ctx.data(), &mut index, &indexes, scope, rows.as_mut())? {
                    self.keeps_null_distinct.store(true, Ordering::Relaxed);
                }

                Ok(())
            })
        };

        // A journaled mutation that a unique index refused, or that failed, is taken back whole:
        // the index rows it changed, what each a-node it wrote or removed held, and whether the transaction kept a
        // `Null` distinct. The transaction reads as before the call.
        if (applied.is_err() || reindexed.is_err())
            && let Some(rows) = rows
        {
            rows.undo(&mut index)?;
            ctx.undo()?;

            self.keeps_null_distinct.store(kept_null_distinct, Ordering::Relaxed);
        }

        // The mutation's error returns only now, once the index has its entries back, and before the index's own.
        let result = applied?;
        reindexed?;

        Ok(result)
    }

    /// A view of this transaction whose access paths are relative to `root`.
    /// By a [key](AKey) or a [link](FKey), it finds what stands at `root`, or below it, and nothing else.
    pub fn rooted(&self, root: impl IntoArborPath) -> AdbResult<RootedWrite<'_>> {
        Ok(RootedWrite::new(self, root.into_arbor_path()?))
    }

    // -- Reads over this transaction's own (uncommitted) state ---------------
    //
    // A writer reads exactly what a reader does, but over its own pending
    // changes and without the caches — so a read-modify-write stays atomic
    // within one transaction. Each read runs over an [`OwnState`] opened for its
    // span alone; see the [`Grab`] surface for the shared bodies.

    /// The key of the file or the directory at `path`, or `None` if nothing is there,
    /// as [`ReadTxn::key_of`](super::ReadTxn::key_of) tells it.
    pub fn key_of(&self, path: impl IntoArborPath) -> AdbResult<Option<AKey>> {
        grab::key_of(&self.own_state()?, path)
    }

    /// The path of the file or the directory at `location`, a key or a link most often, or `None` if nothing is there,
    /// as [`ReadTxn::path_of`](super::ReadTxn::path_of) tells it.
    ///
    /// Each write takes a path alone: this one leads it to what is known by its key, or by a link.
    /// Errors for a link to another table, which this transaction does not write.
    pub fn path_of(&self, location: impl IntoLocation) -> AdbResult<Option<APath>> {
        self.path_in(&APath::root(), location)
    }

    /// The link to the value of the file at `location`, for another value to hold it, or `None` if nothing is there,
    /// as [`ReadTxn::link`](super::ReadTxn::link) makes it.
    ///
    /// It leads as well to a value that this transaction has just stored.
    pub fn link<T>(&self, location: impl IntoLocation) -> AdbResult<Option<FKey<T>>> {
        self.read_at(location, grab::link)
    }

    /// Loads the value that `link` leads to, as the type that the link tells, whichever table of the database holds it,
    /// as [`ReadTxn::follow`](super::ReadTxn::follow) does.
    ///
    /// In the table that this transaction writes, it reads its own uncommitted state, as each of its reads does,
    /// and in any other one, the latest version of the database.
    pub fn follow<T: AData>(&self, link: &FKey<T>) -> AdbResult<T> {
        self.in_table_of(At::from(link), grab::follow)
    }

    /// Loads a typed value from the file at `location`, or `None` if absent. Errors if
    /// `location` names a directory.
    pub fn load<T: AData>(&self, location: impl IntoLocation) -> AdbResult<Option<T>> {
        self.read_at(location, grab::load)
    }

    /// Loads a file stored at `location` into any [`serde::de::DeserializeOwned`] value,
    /// reading the value blob directly over the zero-copy codec. `None` if absent;
    /// errors if `location` names a directory.
    #[cfg(feature = "serde")]
    pub fn load_serde_value<T: serde::de::DeserializeOwned>(
        &self,
        location: impl IntoLocation,
    ) -> AdbResult<Option<T>> {
        self.read_at(location, grab::load_serde_value)
    }

    /// Loads the whole dynamic [`Value`] stored in the file at `location`, or `None` if
    /// there is nothing there. Errors if `location` names a directory.
    pub fn load_value(&self, location: impl IntoLocation) -> AdbResult<Option<Value>> {
        self.read_at(location, grab::load_value)
    }

    /// Opens a read accessor over the file at `location`, navigating its value blob
    /// zero-copy. `None` if the file is absent; errors if `location` names a directory.
    /// The accessor holds its own copy of the blob, so it may outlive the transaction.
    /// For a *mutable* accessor use [`fetch_mut`](Self::fetch_mut).
    pub fn fetch<A: ARef<'static>>(&self, location: impl IntoLocation) -> AdbResult<Option<A>> {
        self.read_at(location, grab::fetch)
    }

    /// Reads the scalar at `at` inside the file at `location`, navigating the value
    /// blob zero-copy. `None` if the file or the inner path is absent, or if the
    /// inner path does not land on a scalar leaf.
    pub fn get(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<Scalar>> {
        self.read_at(location, |table, file| grab::get(table, file, at))
    }

    /// Reads a typed scalar at `at` inside the file at `location`.
    pub fn get_as<V: AValue>(&self, location: impl IntoLocation, at: impl IntoValuePath) -> AdbResult<Option<V>> {
        self.read_at(location, |table, file| grab::get_as(table, file, at))
    }

    /// The filesystem kind (file or directory) at `location`, or `None` if absent.
    pub fn kind(&self, location: impl IntoLocation) -> AdbResult<Option<EntryKind>> {
        self.read_at(location, grab::kind)
    }

    /// Whether a file or directory exists at `location`.
    pub fn exists(&self, location: impl IntoLocation) -> AdbResult<bool> {
        self.read_at(location, grab::exists)
    }

    /// Lists the direct children of the directory at `location`, each with its name, its kind
    /// and its key, in name order. Errors if `location` names a file, or if nothing is there.
    pub fn ls(&self, location: impl IntoLocation) -> AdbResult<Vec<Entry>> {
        self.read_at(location, grab::ls)
    }

    /// The created / modified / accessed timestamps of the a-node at `location`, or
    /// `None` if the a-node is absent or has no recorded metadata yet.
    #[cfg(feature = "entry-timestamps")]
    pub fn times(&self, location: impl IntoLocation) -> AdbResult<Option<NodeTimestamps>> {
        self.read_at(location, grab::times)
    }

    /// The [`Rights`] the file or directory at `location` grants `class`. Errors if nothing exists there:
    /// with [`ValueNotFound`](AdbError::ValueNotFound) for a path,
    /// with [`KeyNotFound`](AdbError::KeyNotFound) for a key,
    /// and with [`LinkedValueNotFound`](AdbError::LinkedValueNotFound) for a link.
    #[cfg(feature = "permissions")]
    pub fn get_acl(&self, location: impl IntoLocation, class: AclClass) -> AdbResult<Rights> {
        self.read_at(location, |table, at| grab::get_acl(table, at, class))
    }

    /// The name of the owner of the file or directory at `location`, or `None` if the
    /// a-node is absent or has no ACL.
    #[cfg(feature = "permissions")]
    pub fn owner(&self, location: impl IntoLocation) -> AdbResult<Option<String>> {
        self.read_at(location, grab::owner)
    }

    /// The names of the groups the file or directory at `location` belongs to, sorted.
    #[cfg(feature = "permissions")]
    pub fn groups(&self, location: impl IntoLocation) -> AdbResult<Vec<String>> {
        self.read_at(location, grab::groups)
    }

    /// Finds the entities an index points at, recomposing each as a `T`. Sees this
    /// transaction's own uncommitted changes.
    ///
    /// Under `entry-timestamps`, it records the read of each value it recomposes as an access of its file,
    /// as a `load` does, and records none of an entity it skips: a directory that the pattern of the index matches,
    /// or, under `permissions`, a file its principal may not read, or may not reach by its path.
    pub fn find<T: AData>(&self, index: &str, values: &[Scalar]) -> AdbResult<Vec<T>> {
        self.query(index).prefixed(values).run()
    }

    /// Starts an [`IndexQuery`] against `index` — a builder for prefix matches, ranges, limits,
    /// reverse order, and subtree scoping, that also returns the paths of what it finds,
    /// the values of the columns there, or how many entities they are, with no value loaded.
    /// Sees this transaction's own uncommitted changes as they stand when the query [runs](IndexQuery::run).
    pub fn query(&self, index: &str) -> IndexQuery<'_> {
        IndexQuery::new(QueryTxn::Write(self), index, APath::root())
    }

    /// Commits the transaction, making its changes durable and advancing the
    /// database generation (so cached resolutions from earlier snapshots retire).
    ///
    /// A commit that the system fails, as on a full disk ([`Io`](crate::AdbError::Io)), stops the database.
    /// It may have been written all the same, and whole: open the database again, then look for its changes
    /// before you make them once more.
    pub fn commit(self) -> AdbResult<()> {
        let WriteTxn {
            mut txn,
            target,
            inner,
            committed,
            dirs,
            durability,
            keeps_null_distinct,
            needs,
            mutations: _,
            #[cfg(feature = "permissions")]
            principal,
            #[cfg(feature = "permissions")]
            checks,
        } = self;

        // Flush the write-back cache and seal what this transaction wrote:
        // every directory and file it buffered is written and — under `permissions` — sealed once here,
        // as one batch rather than on each link or edit;
        // then every a-node it wrote straight through, its seal left for the commit, is sealed in batches of its own.
        // Each batch is spread across threads under `parallel`.
        {
            let (buffered_dirs, buffered_files) = dirs.take();
            if !buffered_dirs.is_empty() || !buffered_files.is_empty() || dirs.unsealed_dirty() {
                let mut data = target.open(&txn)?;

                #[cfg(feature = "entry-timestamps")]
                let mut inodes = txn.open_table(INODES_TABLE).engine()?;

                let mut ctx = cfg_select! {
                    feature = "permissions" => Context::new(
                        &mut data,
                        &mut inodes,
                        target.table_ref(),
                        inner.format(),
                        principal.as_ref(),
                        &dirs,
                        &checks,
                    ),
                    feature = "entry-timestamps" => {
                        Context::new(&mut data, &mut inodes, target.table_ref(), inner.format(), &dirs)
                    }
                    _ => Context::new(&mut data, inner.format(), &dirs),
                };

                table::flush_buffered(&mut ctx, buffered_dirs, buffered_files)?;

                #[cfg(feature = "permissions")]
                ctx.seal_unsealed()?;
            }
        }

        // What it read of other tables ends before the commit: the access times recorded there go with this one,
        // and the engine keeps no page for that snapshot.
        drop(committed);

        // Persist any buffered read access times in this same transaction.
        #[cfg(feature = "entry-timestamps")]
        {
            let batch = inner.drain_access_log();
            if !batch.is_empty() {
                let mut inodes = txn.open_table(INODES_TABLE).engine()?;
                for (table, times) in batch {
                    for (akey, when) in times {
                        inode::bump_access(&mut inodes, &table, akey, when)?;
                    }
                }
            }
        }

        // A transaction that kept a `Null` distinct in a unique index records, with
        // those entries, that a reader must understand them (once per database).
        let nulls = keeps_null_distinct.into_inner() && inner.unique_nulls_distinct().record(&txn)?;

        // So does one that stored a link to another value, or a scalar of the standard library.
        let needs = needs.into_inner();
        let links = needs.include(Needs::FOREIGN_KEYS) && inner.foreign_keys().record(&txn)?;
        let standard = needs.include(Needs::STANDARD_SCALARS) && inner.standard_scalars().record(&txn)?;

        // One that creates its table records the name of it, in a database that records those of its tables.
        target.record(
            &txn,
            #[cfg(feature = "permissions")]
            &principal,
        )?;

        // Apply this transaction's durability to the engine commit (the default is
        // full/`Immediate`; a relaxed level trades recent-commit crash-safety for speed).
        txn.set_durability(durability.to_engine()).engine()?;

        inner.commit(txn, &target)?;

        if nulls {
            inner.unique_nulls_distinct().mark();
        }

        if links {
            inner.foreign_keys().mark();
        }

        if standard {
            inner.standard_scalars().mark();
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, collections::BTreeMap};

    use redb::ReadableTable; // `index.iter()` in the assertions below

    use super::*;
    use crate::{
        codec::{decode, encode_dir},
        engine::{dir_entry, file_entry},
        index::{registry, IndexColumn, IndexDef},
        data::Scalar,
        ArborDb,
    };

    fn user(age: i64) -> Value {
        Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(age)))]))
    }

    /// The number of physical entries in the shared index table.
    fn index_entries(w: &WriteTxn) -> usize {
        let index = w.txn.open_table(INDEX_TABLE).unwrap();

        index.iter().unwrap().count()
    }

    #[test]
    fn store_and_rm_maintain_a_registered_index() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // Register a `users/*` index on the `age` column (raw, via the txn — the
        // public `create_index` lands in a later sub-phase).
        {
            let mut meta = w.txn.open_table(META_TABLE).unwrap();
            let def = IndexDef::new(
                String::from("by_age"),
                String::from("users/*"),
                vec![IndexColumn::asc(VPath::root().child_name("age"))],
                false,
            );

            registry::create(&mut meta, "t", &def).unwrap();
        }

        // Creating the index the raw way skips `Table::create_index`, which is what
        // primes the write path's fast-path flag; set it by hand so the stores below
        // take the index-maintaining path, as they would through the public API.
        w.inner.mark_has_index(&w.txn);

        // Each store under the pattern adds one entry.
        w.store_value("users/alice", &user(30)).unwrap();
        w.store_value("users/bob", &user(40)).unwrap();
        assert_eq!(index_entries(&w), 2);

        // Editing a column rewrites the entity's entry — still one per entity.
        w.store_value("users/alice", &user(31)).unwrap();
        assert_eq!(index_entries(&w), 2);

        // A store outside the pattern is not indexed.
        w.store_value("orgs/acme", &user(99)).unwrap();
        assert_eq!(index_entries(&w), 2);

        // Removing an entity drops its entry.
        w.rm("users/bob").unwrap();
        assert_eq!(index_entries(&w), 1);

        w.commit().unwrap();
    }

    #[test]
    fn an_indexed_mutation_first_flushes_what_the_transaction_buffered_before_the_index() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let w = table.write().unwrap();

        // No index yet: the transaction buffers the directories this store creates.
        w.store_value("users/alice", &user(30)).unwrap();

        // An index registered raw within the transaction, as above, so the next mutation is the first to find one.
        {
            let mut meta = w.txn.open_table(META_TABLE).unwrap();
            let def = IndexDef::new(
                String::from("by_age"),
                String::from("users/*"),
                vec![IndexColumn::asc(VPath::root().child_name("age"))],
                false,
            );

            registry::create(&mut meta, "t", &def).unwrap();
        }
        w.inner.mark_has_index(&w.txn);

        // Its index maintenance reads the engine, so the buffered directories are written there first:
        // the entity it indexes is found, and the value stored before stays reachable.
        w.store_value("users/bob", &user(40)).unwrap();
        assert_eq!(index_entries(&w), 1);

        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.load_value("users/alice").unwrap(), Some(user(30)));
        assert_eq!(r.load_value("users/bob").unwrap(), Some(user(40)));
    }

    #[test]
    fn patch_scalar_replaces_a_same_width_leaf_in_place() {
        let mut entry = file_entry(None, &encode(&user(30), Layout::NEWEST, Depth::default()).unwrap());
        let len_before = entry.len();
        let age = VPath::root().child_name("age");

        // I64 → I64 keeps the width, so the blob is patched without changing length.
        assert!(table::patch_scalar(&mut entry, &age, &Scalar::I64(31), Depth::default()).unwrap());
        assert_eq!(entry.len(), len_before);

        let (kind, payload) = entry_split(&entry).unwrap();
        assert_eq!(kind, EntryKind::File);
        assert_eq!(decode(payload, Depth::default()).unwrap(), user(31));
    }

    #[test]
    fn patch_scalar_declines_a_width_change_or_non_leaf() {
        let mut entry = file_entry(None, &encode(&user(30), Layout::NEWEST, Depth::default()).unwrap());

        // A width change (a wider scalar than the I64 there, or a narrower one, which would leave bytes of it behind),
        // a non-leaf path (the object root), and an absent field all decline, leaving the caller to re-encode.
        let age = VPath::root().child_name("age");
        for scalar in [Scalar::Str(String::from("thirty")), Scalar::U8(30), Scalar::Null] {
            assert!(
                !table::patch_scalar(&mut entry, &age, &scalar, Depth::default()).unwrap(),
                "{scalar:?}"
            );
        }

        assert!(!table::patch_scalar(&mut entry, &VPath::root(), &Scalar::I64(1), Depth::default()).unwrap());

        let missing = VPath::root().child_name("missing");
        assert!(!table::patch_scalar(&mut entry, &missing, &Scalar::I64(1), Depth::default()).unwrap());

        // A declined patch leaves the entry byte-for-byte unchanged.
        let (_, payload) = entry_split(&entry).unwrap();
        assert_eq!(decode(payload, Depth::default()).unwrap(), user(30));

        // The entry of a directory holds no leaf to patch.
        let dir = dir_entry(None, &encode_dir(&BTreeMap::new()));
        let mut entry = dir.clone();

        assert!(!table::patch_scalar(&mut entry, &VPath::root(), &Scalar::Null, Depth::default()).unwrap());
        assert_eq!(entry, dir);
    }

    #[test]
    fn an_in_place_scalar_edit_maintains_a_registered_index() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();

        {
            let w = table.write().unwrap();

            {
                let mut meta = w.txn.open_table(META_TABLE).unwrap();
                let def = IndexDef::new(
                    String::from("by_age"),
                    String::from("users/*"),
                    vec![IndexColumn::asc(VPath::root().child_name("age"))],
                    false,
                );

                registry::create(&mut meta, "t", &def).unwrap();
            }

            // See `store_and_rm_maintain_a_registered_index`: the raw registry write
            // skips the flag `Table::create_index` normally sets, so prime it by hand.
            w.inner.mark_has_index(&w.txn);

            w.store_value("users/alice", &user(30)).unwrap();
            assert_eq!(index_entries(&w), 1);

            // An in-place edit of the indexed column keeps exactly one entry: the old
            // key is removed and the new one inserted around the patch.
            let age = VPath::root().child_name("age");
            w.put_scalar_at(&APath::parse("users/alice").unwrap(), None, &age, Scalar::I64(31))
                .unwrap();
            assert_eq!(index_entries(&w), 1);

            w.commit().unwrap();
        }

        // The edit persisted.
        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(31));
    }

    #[test]
    fn a_correct_scalar_hint_patches_the_hinted_a_node() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let alice = APath::parse("users/alice").unwrap();
        let age = VPath::root().child_name("age");

        {
            let w = table.write().unwrap();
            w.store_value("users/alice", &user(30)).unwrap();

            // The key the file actually resolves to — the hint a mutable accessor
            // would carry. Resolved through the transaction's own (cache-aware) surface
            // so it sees the just-stored file whose parent directory is still buffered.
            let akey = Grab::resolve(&w.own_state().unwrap(), &alice).unwrap().unwrap();
            let epoch = w.resolution_epoch();

            w.put_scalar_at(&alice, Some((akey, epoch)), &age, Scalar::I64(31))
                .unwrap();
            w.commit().unwrap();
        }

        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(31));
    }

    #[test]
    fn a_stale_scalar_hint_falls_back_to_resolving_the_path() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let alice = APath::parse("users/alice").unwrap();
        let age = VPath::root().child_name("age");

        {
            let w = table.write().unwrap();
            w.store_value("users/alice", &user(30)).unwrap();

            // A hint that names no live a-node (as a cursor's key would after the path
            // was removed) is not trusted: the write resolves the path afresh and still
            // lands on the real file, exactly as the un-hinted path does.
            let stale = AKey::generate();
            w.put_scalar_at(&alice, Some((stale, w.resolution_epoch())), &age, Scalar::I64(31))
                .unwrap();
            w.commit().unwrap();
        }

        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(31));
    }

    #[test]
    fn a_relinked_target_invalidates_the_scalar_hint() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let src = APath::parse("a/b").unwrap();
        let root = VPath::root();

        {
            let w = table.write().unwrap();
            // A leaf file, the shape a `LeafMut` cursor edits (its scalar patch targets
            // the root `VPath`).
            w.store::<i64>("a/b", &30).unwrap();

            // The hint a mutable cursor would carry: the file's key and the
            // resolution epoch at the moment it was resolved.
            let akey = Grab::resolve(&w.own_state().unwrap(), &src).unwrap().unwrap();
            let epoch = w.resolution_epoch();

            // `mv` relinks that key to `c/d`; since an `AKey` is stable across renames
            // the hinted key is still live, but `a/b` no longer resolves to it. The
            // bumped resolution epoch invalidates the hint, so the write
            // re-resolves `a/b` afresh — and, finding nothing there, fails rather than recreate the file —
            // instead of silently patching the moved `c/d` entry the hint still names.
            w.mv("a/b", "c/d").unwrap();
            let refused = w.put_scalar_at(&src, Some((akey, epoch)), &root, Scalar::I64(99));
            assert_matches!(refused, Err(AdbError::ValueNotFound(path)) if path == src);

            w.commit().unwrap();
        }

        let r = table.read().unwrap();
        // The moved original is untouched, and nothing took its place.
        assert_eq!(r.load::<i64>("c/d").unwrap(), Some(30));
        assert!(!r.exists("a/b").unwrap());
    }

    #[test]
    fn a_structural_write_through_a_mutable_accessor_that_changes_nothing_writes_nothing() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let path = APath::parse("d/v").unwrap();
        let xs = || {
            Value::Node(BTreeMap::from([(
                String::from("xs"),
                Value::List(vec![Value::Leaf(Scalar::I64(1))]),
            )]))
        };

        {
            let w = table.write().unwrap();
            w.store_value("d/v", &xs()).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        let (akey, _) = w.resolve_with_kind(&path).unwrap();
        let akey = akey.unwrap();
        let cursor = MutCursor::open(&w, path, akey, w.resolution_epoch());

        // An in-place edit buffers the file's entry, which any write of the whole value supersedes.
        let first = VPath::parse("xs[0]").unwrap();
        cursor.put_scalar(&first, Scalar::I64(2)).unwrap();
        let buffered = w.dirs().file_get(akey).unwrap();

        // A container already in place, or a removal of nothing, leaves the buffered entry as it is.
        cursor.ensure_container(&VPath::parse("xs").unwrap(), true).unwrap();
        cursor.ensure_container(&VPath::root(), false).unwrap();
        assert!(!cursor.remove(&VPath::parse("missing").unwrap()).unwrap());
        assert!(!cursor.remove(&VPath::parse("xs[1]").unwrap()).unwrap());
        assert!(Arc::ptr_eq(&w.dirs().file_get(akey).unwrap(), &buffered));

        // A change writes the value whole, straight through.
        cursor.ensure_container(&VPath::parse("ys").unwrap(), false).unwrap();
        assert!(w.dirs().file_get(akey).is_none());

        let mut expected = xs();
        expected.set_value("xs[0]", Value::Leaf(Scalar::I64(2)));
        expected.set_value("ys", Value::new_empty_node());
        assert_eq!(w.load_value("d/v").unwrap(), Some(expected));
    }

    #[test]
    fn a_write_through_a_mutable_accessor_that_its_value_has_no_room_for_writes_nothing() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let path = APath::parse("d/v").unwrap();
        let vp = |s: &str| VPath::parse(s).unwrap();

        {
            let w = table.write().unwrap();
            w.store_value("d/v", &user(30)).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        let (akey, _) = w.resolve_with_kind(&path).unwrap();
        let akey = akey.unwrap();
        let cursor = MutCursor::open(&w, path, akey, w.resolution_epoch());

        // An in-place edit buffers the file's entry, which any write of the value replaces.
        cursor.put_scalar(&vp("age"), Scalar::I64(31)).unwrap();
        let buffered = w.dirs().file_get(akey).unwrap();

        // Through the `age` leaf, or past the end of a list, a scalar or a container is refused,
        // and the buffered entry is left as it is.
        for (at, refusal) in [
            ("age/years", "unexpected vnode at 'age': expected object, found leaf"),
            ("xs[2]", "list index out of range at 'xs[2]': 2 (length 0)"),
        ] {
            let at = vp(at);

            assert_eq!(cursor.put_scalar(&at, Scalar::I64(1)).unwrap_err().to_string(), refusal);
            assert_eq!(cursor.ensure_container(&at, true).unwrap_err().to_string(), refusal);
            assert_eq!(cursor.ensure_container(&at, false).unwrap_err().to_string(), refusal);
        }

        assert!(Arc::ptr_eq(&w.dirs().file_get(akey).unwrap(), &buffered));
        assert_eq!(w.load_value("d/v").unwrap(), Some(user(31)));
    }

    #[test]
    fn a_failed_mutation_keeps_its_entities_indexed() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let alice = APath::parse("users/alice").unwrap();
        let bob = APath::parse("users/bob").unwrap();
        let w = table.write().unwrap();

        // See `store_and_rm_maintain_a_registered_index` for the raw registration.
        {
            let mut meta = w.txn.open_table(META_TABLE).unwrap();
            let def = IndexDef::new(
                String::from("by_age"),
                String::from("users/*"),
                vec![IndexColumn::asc(VPath::root().child_name("age"))],
                false,
            );

            registry::create(&mut meta, "t", &def).unwrap();
        }

        w.inner.mark_has_index(&w.txn);
        w.store_value("users/alice", &user(30)).unwrap();
        assert_eq!(index_entries(&w), 1);

        // A write refused once the index maintenance has removed the entity's entry puts it back:
        // through a leaf, past the end of a list, or on a file gone from its path.
        let refused = [
            w.put_scalar_at(&alice, None, &VPath::parse("age/years").unwrap(), Scalar::I64(1)),
            w.put_scalar_at(&alice, None, &VPath::parse("xs[1]").unwrap(), Scalar::I64(1)),
            w.put_scalar_at(&bob, None, &VPath::root(), Scalar::I64(1)),
        ];

        assert!(refused.iter().all(Result::is_err));
        assert_eq!(index_entries(&w), 1);

        let found: Vec<BTreeMap<String, i64>> = w.find("by_age", &[Scalar::I64(30)]).unwrap();
        assert_eq!(found, [BTreeMap::from([(String::from("age"), 30)])]);
    }

    #[test]
    fn a_refused_move_takes_back_the_null_it_kept_distinct() {
        let db = ArborDb::create_in_memory().unwrap();
        let table = db.open_table("t").unwrap();
        let def = IndexDef::new(
            String::from("by_age"),
            String::from("*/*"),
            vec![IndexColumn::asc(VPath::root().child_name("age"))],
            true,
        );

        table.create_index(&def).unwrap();
        {
            let w = table.write().unwrap();
            w.store_value("teams/red/lead", &user(30)).unwrap();
            w.store_value("staff/alice", &user(30)).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        let kept_null_distinct = || w.keeps_null_distinct.load(Ordering::Relaxed);

        // The move re-indexes `teams/red`, a directory, so with no age, under a `Null` kept distinct,
        // before the index refuses the age `lead` takes to `staff`: the transaction then keeps no `Null` distinct.
        assert_matches!(
            w.mv("teams/red/lead", "staff/lead"),
            Err(AdbError::UniqueViolation { .. })
        );
        assert!(w.exists("teams/red/lead").unwrap());
        assert!(!kept_null_distinct());

        // Re-indexing it alone keeps one, so that the commit records that a reader must understand it.
        assert!(w.rm("teams/red/lead").unwrap());
        assert!(kept_null_distinct());
    }

    #[test]
    fn durability_levels_commit_visibly() {
        // Both levels commit successfully and are visible to later reads in the same
        // process; the level governs only crash-survival, never in-process visibility.
        for durability in [Durability::None, Durability::Immediate] {
            let db = ArborDb::create_in_memory().unwrap();
            let table = db.open_table("t").unwrap();

            let w = table.write().unwrap().with_durability(durability);
            w.store_value("users/alice", &user(30)).unwrap();
            w.commit().unwrap();

            let r = table.read().unwrap();
            assert_eq!(r.get_as::<i64>("users/alice", "age").unwrap(), Some(30));
        }
    }

    #[test]
    fn none_durability_commits_on_a_file_backend() {
        // The relaxed level applies on a real file backend (not just in-memory): the
        // commit succeeds and its write is readable back on the same handle.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.adb");

        let db = ArborDb::create(&path).unwrap();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap().with_durability(Durability::None);
        w.store_value("k", &user(7)).unwrap();
        w.commit().unwrap();

        let r = table.read().unwrap();
        assert_eq!(r.get_as::<i64>("k", "age").unwrap(), Some(7));
    }

    #[cfg(feature = "permissions")]
    #[test]
    fn a_commit_seals_more_unsealed_a_nodes_than_one_batch_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.adb");

        // Under unit tests a batch holds a few dozen a-nodes, so these fresh values span several batches.
        let count = 3 * crate::perm::seal::MAX_BATCH as i64 + 1;

        {
            let db = ArborDb::create(&path).unwrap().change_password("pw").unwrap();
            let w = db.open_table("t").unwrap().write().unwrap();
            for i in 0..count {
                w.store(format!("d/v{i}"), &i).unwrap();
            }

            w.commit().unwrap();
        }

        // A guest verifies the signature of each value, whatever batch sealed it.
        let guest = ArborDb::open(&path).unwrap();
        let r = guest.open_table("t").unwrap().read().unwrap();
        for i in 0..count {
            assert_eq!(r.load::<i64>(format!("d/v{i}")).unwrap(), Some(i));
        }
    }

    #[cfg(feature = "permissions")]
    #[test]
    fn a_transaction_remembers_the_checks_it_passed_until_a_write_forgets_them() {
        use crate::data::LeafMut;

        let db = ArborDb::create_in_memory().unwrap().change_password("pw").unwrap();
        let table = db.open_table("t").unwrap();
        {
            let w = table.write().unwrap();
            w.store("d/x", &1i64).unwrap();
            w.store("d/y", &2i64).unwrap();
            w.commit().unwrap();
        }

        let w = table.write().unwrap();
        let key = |path: &str| {
            let state = w.own_state().unwrap();

            state.walk(&APath::parse(path).unwrap()).unwrap().unwrap()
        };

        let (dir, x, y) = (key("d"), key("d/x"), key("d/y"));

        // A read verifies the directory it walks through and the value it reads, and remembers the grades it needed.
        assert_eq!(w.load::<i64>("d/x").unwrap(), Some(1));
        assert_eq!(w.load::<i64>("d/y").unwrap(), Some(2));
        assert!(w.checks().verified(dir));
        assert!(w.checks().verified(x));
        assert!(w.checks().granted(dir, Rights::Access));
        assert!(w.checks().granted(x, Rights::Access));
        assert!(!w.checks().granted(x, Rights::Modify));

        // An edit checks `Modify` on its value, then buffers it: the transaction's own state, no longer verified.
        let value: LeafMut<'_, i64> = w.fetch_mut("d/x").unwrap().unwrap();
        value.set(&10).unwrap();
        assert!(!w.checks().verified(x));
        assert!(w.checks().granted(x, Rights::Modify));

        // An overwrite writes its value straight through: it forgets that it was verified, and keeps its grades.
        w.store("d/y", &20i64).unwrap();
        assert!(!w.checks().verified(y));
        assert!(w.checks().granted(y, Rights::Modify));

        // An ACL change forgets every check of its a-node, and stales the key of every mutable accessor.
        let epoch = w.resolution_epoch();
        w.set_acl("d", AclClass::Other, Rights::None).unwrap();
        assert!(!w.checks().verified(dir));
        assert!(!w.checks().granted(dir, Rights::Access));
        assert!(w.resolution_epoch() > epoch);

        // The next walk through the directory checks it again, against its new ACL and the seal that ACL brought.
        assert_eq!(w.get_as::<i64>("d/x", "").unwrap(), Some(10));
        assert!(w.checks().verified(dir));
        assert!(w.checks().granted(dir, Rights::Access));

        // A removal forgets every check of the a-node it removes.
        w.rm("d/y").unwrap();
        assert!(!w.checks().granted(y, Rights::Access));

        drop(value);
        w.commit().unwrap();
    }
}
