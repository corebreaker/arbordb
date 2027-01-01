//! A handle to a single table, from which transactions are started.

use std::sync::Arc;

use redb::{ReadTransaction, ReadableTable, WriteTransaction};

use crate::{
    db::DbInner,
    engine::{data_def, open_existing, EngineResult, INDEX_TABLE, META_TABLE},
    error::{AdbError, AdbResult},
    index::{
        check::Comparison,
        declared_indexes,
        maintenance,
        registry::{self, IndexEntry, MetaTable},
        AIndexed,
        IndexDef,
        IndexReport,
    },
    path::APath,
    tables::{Binding, TableState, Target},
    txn::{ReadTxn, WriteTxn},
};

#[cfg(feature = "permissions")]
use crate::perm::{Principal, PrincipalCell};

/// A handle to one named table. Cheap to clone; reads are concurrent, writes are
/// serialized by the engine.
///
/// It leads to one table for as long as it lives, through each [rename](crate::ArborDb::rename_table) of it.
/// Once that table is [deleted](crate::ArborDb::delete_table), each of its calls but [`name`](Self::name) fails
/// with [`TableNotFound`](AdbError::TableNotFound), whatever table takes the name afterwards.
/// One [opened](crate::ArborDb::open_table) on a name that no table has reads as an empty table,
/// until a table takes the name.
#[derive(Clone)]
pub struct Table {
    /// The database-wide shared state.
    inner:   Arc<DbInner>,
    /// What the name that the handle was opened on leads to, shared with every handle opened on it.
    binding: Arc<Binding>,

    /// The identity transactions from this handle act as, shared with the [`ArborDb`](crate::ArborDb)
    /// that opened it: each transaction acts as the principal current when it begins.
    #[cfg(feature = "permissions")]
    principal: Arc<PrincipalCell>,
}

impl Table {
    pub(crate) fn new(
        inner: Arc<DbInner>,
        binding: Arc<Binding>,
        #[cfg(feature = "permissions")] principal: Arc<PrincipalCell>,
    ) -> Self {
        Self {
            inner,
            binding,
            #[cfg(feature = "permissions")]
            principal,
        }
    }

    /// The table's name: the one that it has now, whatever name the handle was opened on,
    /// or the last one that it had, once it was deleted.
    ///
    /// Another thread may [rename](crate::ArborDb::rename_table) the table at any time:
    /// the text returned stays as it is, and the next call returns the new name.
    pub fn name(&self) -> &str {
        self.binding.name()
    }

    /// Begins a read transaction — a consistent snapshot. The snapshot and its
    /// generation are captured atomically against concurrent commits.
    ///
    /// Under `permissions`, the transaction acts as the principal of the handle as of its snapshot:
    /// a change to the users, the groups or the protection of the database that committed before it began
    /// reaches it, and it fails with [`PermissionDenied`](AdbError::PermissionDenied) once the user of the handle
    /// was removed (see [`ArborDb::is_readonly`](crate::ArborDb::is_readonly)).
    pub fn read(&self) -> AdbResult<ReadTxn> {
        let (snapshot, table) = self.inner.begin_read_of(&self.binding)?;

        #[cfg(feature = "permissions")]
        let principal = self.principal.in_snapshot(&snapshot)?;

        Ok(ReadTxn::new(
            snapshot,
            table,
            Arc::clone(&self.inner),
            #[cfg(feature = "permissions")]
            principal,
        ))
    }

    /// Begins a write transaction (serialized against other writers).
    /// A read-only handle cannot obtain one ([`PermissionDenied`](AdbError::PermissionDenied)):
    /// one on a database opened read-only, whatever its principal, or the guest of a protected database
    /// (see [`ArborDb::is_readonly`](crate::ArborDb::is_readonly)).
    ///
    /// Under `permissions`, the transaction acts as the principal of the handle as of its beginning:
    /// a change to the users, the groups or the protection of the database that committed before it began
    /// reaches it, and none commits before it ends, since it holds the write lock of the database.
    /// It fails likewise once the user of the handle was removed, or once its database was promoted under it,
    /// which makes it the guest.
    pub fn write(&self) -> AdbResult<WriteTxn> {
        self.require_writer()?;

        let txn = self.inner.begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_writer(&txn)?;

        let target = self.inner.target(&txn, &self.binding)?;

        Ok(WriteTxn::new(
            txn,
            target,
            Arc::clone(&self.inner),
            #[cfg(feature = "permissions")]
            principal,
        ))
    }

    /// Registers a secondary index on this table and back-fills it.
    ///
    /// Idempotent for an identical definition; errors with
    /// [`SchemaMismatch`](AdbError::SchemaMismatch) if `def.name` already names a
    /// different index here. On first creation every pre-existing entity the index
    /// matches is indexed too, so the index is correct whether data was written
    /// before or after — and creating a unique index over duplicate data fails with
    /// [`UniqueViolation`](AdbError::UniqueViolation). Entities whose indexed column
    /// is missing or `None` are never duplicates: a unique index treats `Null`s as
    /// distinct, unless built with [`Nulls::NotDistinct`](crate::index::Nulls::NotDistinct)
    /// (see [`IndexDef`]).
    ///
    /// Other threads may write meanwhile: the registration is one more write transaction, serialized against theirs.
    /// The index covers what they committed before it, and each of theirs that begins after it keeps the index in step.
    ///
    /// It fails with [`InvalidPath`](AdbError::InvalidPath), and registers nothing,
    /// if the pattern of `def` can select no value: the empty string, which selects the root of the table alone,
    /// where no value is ever stored, or a pattern with a segment `.` or `..`,
    /// a step that an access path resolves, rather than a name that it holds.
    /// So it does if the pattern has an empty segment, as `users//*` does.
    ///
    /// It fails likewise if a column reads a path, or an alias, that holds a name the text of a path cannot carry:
    /// an empty name, or one with a `/`, a `[` or a `]`,
    /// which [`VPath::child_name`](crate::path::VPath::child_name) takes as it comes,
    /// or the name `.` or `..`, which the path of the entry of a [`Map`](crate::data::Map) at such a key holds.
    /// The registry records each path as its text, which would read back as another path, or as none
    /// (see [`IndexColumn`](crate::index::IndexColumn)).
    ///
    /// It fails with [`SchemaMismatch`](AdbError::SchemaMismatch), and registers nothing,
    /// if two columns read one path, whatever their directions and aliases:
    /// wherever a vnode stands there, the later one would order nothing, and only key each entry by its value again.
    /// It fails likewise if `def` has no column, since the index would key every entity by no value:
    /// it would order none of them, and a unique one would admit a single entity, whatever its value.
    /// So it does if a column would never read one of its aliases,
    /// since a vnode stands at a path that it reads before wherever one stands at the alias:
    /// that path given again, one below it, or one that goes through a later element of a list
    /// (see [`IndexColumn`](crate::index::IndexColumn)).
    ///
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied), and registers nothing,
    /// for a read-only handle, as [`write`](Self::write) refuses it:
    /// one on a database opened read-only, or, under `permissions`, the guest of a protected database.
    ///
    /// Under `permissions`, only the master user and the members of the master group manage the indexes of a table,
    /// which span the values of every owner (see the [module docs](crate::index)):
    /// it fails likewise, and registers nothing, for any other user, where it would register `def`.
    /// Where an identical index is registered already, it changes nothing, and succeeds for any user,
    /// so that an application may create its indexes at each start, whoever it authenticates as.
    pub fn create_index(&self, def: &IndexDef) -> AdbResult<()> {
        self.register_all(std::slice::from_ref(def), registry::create)
    }

    /// Registers every index that `T` declares (via `#[arbor(index(...))]`) on this
    /// table, scoping each to `pattern`, and back-fills them:
    /// [`create_index`](Self::create_index) on each of [`T::index_defs`](AIndexed::index_defs),
    /// all in one transaction.
    ///
    /// `pattern` selects which nodes are the indexed *entities*: a slash-separated
    /// access path where `*` matches any single child and every other segment
    /// matches literally (`users/*`, or `/users/*`, indexes every direct child of `users`). It is
    /// not recursive. It must be able to select a value, as `create_index` requires:
    /// the empty string `""`, which selects the table root alone, is refused.
    ///
    /// It fails where `create_index` fails on any of them, and then registers none of them,
    /// nor records that the database requires a feature for them (see the [module docs](crate::index)):
    /// a call that fails changes nothing.
    /// It registers every index before it back-fills any,
    /// so that a definition the table refuses fails the call before a back-fill runs.
    ///
    /// It fails with [`SchemaMismatch`](AdbError::SchemaMismatch), and registers nothing,
    /// if `T` declares two indexes of one name, since a table registers one index per name:
    /// the derive refuses them at compile time, so only an [`AIndexed`] impl written by hand can declare them.
    ///
    /// It refuses a read-only handle, as `create_index` does ([`PermissionDenied`](AdbError::PermissionDenied)),
    /// even where `T` declares no index.
    /// Under `permissions`, it refuses a user that is neither the master user nor a member of the master group
    /// where it would register one of them, and then registers none of them:
    /// it succeeds for any user where each is registered already, as `T` declares it, or where `T` declares none.
    pub fn create_indexes<T: AIndexed>(&self, pattern: &str) -> AdbResult<()> {
        self.register_all(&declared_indexes::<T>(pattern)?, registry::create)
    }

    /// Registers `def` and back-fills it **only if no index of that name already
    /// exists** here; otherwise a no-op, leaving the present index untouched (its
    /// definition is *not* reconciled with `def`). The idempotent-by-name
    /// counterpart of [`create_index`](Self::create_index): where it registers `def`,
    /// it refuses what `create_index` refuses, such as a pattern that can select no value,
    /// or a column that reads a path the registry cannot record ([`InvalidPath`](AdbError::InvalidPath)),
    /// or a definition with no column, or with two columns at one path,
    /// or with an alias that its column would never read ([`SchemaMismatch`](AdbError::SchemaMismatch)).
    ///
    /// It refuses a read-only handle, as `create_index` does ([`PermissionDenied`](AdbError::PermissionDenied)),
    /// even where an index of that name exists.
    /// Under `permissions`, it refuses a user that is neither the master user nor a member of the master group
    /// where no index of that name exists, as `create_index` does:
    /// any user may ensure an index that an administrator registered, as an application does at each start.
    pub fn ensure_index(&self, def: &IndexDef) -> AdbResult<()> {
        self.register_all(std::slice::from_ref(def), registry::ensure)
    }

    /// Ensures every index that `T` declares exists here, scoping each to `pattern`.
    /// The idempotent-by-name counterpart of [`create_indexes`](Self::create_indexes):
    /// [`ensure_index`](Self::ensure_index) on each of them, all in one transaction.
    ///
    /// It fails where `ensure_index` fails on any of them, and then registers none of them,
    /// nor records that the database requires a feature for them: a call that fails changes nothing.
    /// It registers every index the table lacks before it back-fills any, as `create_indexes` does.
    ///
    /// It fails with [`SchemaMismatch`](AdbError::SchemaMismatch), and registers nothing,
    /// if `T` declares two indexes of one name, rather than take the first one for the second:
    /// the derive refuses them at compile time, so only an [`AIndexed`] impl written by hand can declare them.
    ///
    /// It refuses a read-only handle, as `ensure_index` does ([`PermissionDenied`](AdbError::PermissionDenied)),
    /// even where `T` declares no index.
    /// Under `permissions`, it refuses a user that is neither the master user nor a member of the master group
    /// where the table lacks one of them, as `ensure_index` does, and then registers none of them.
    pub fn ensure_indexes<T: AIndexed>(&self, pattern: &str) -> AdbResult<()> {
        self.register_all(&declared_indexes::<T>(pattern)?, registry::ensure)
    }

    /// The definition of the named index on this table, if it exists.
    pub fn index_def(&self, name: &str) -> AdbResult<Option<IndexDef>> {
        let (snapshot, table) = self.inner.begin_read_of(&self.binding)?;
        let meta = snapshot.txn.open_table(META_TABLE).engine()?;

        Ok(registry::lookup(&meta, table.id(), name)?.map(|entry| entry.into_def()))
    }

    /// Whether an index named `name` is registered on this table (decodes only each
    /// record's table and name, never a full definition).
    pub fn has_index(&self, name: &str) -> AdbResult<bool> {
        let (snapshot, table) = self.inner.begin_read_of(&self.binding)?;
        let meta = snapshot.txn.open_table(META_TABLE).engine()?;

        registry::has(&meta, table.id(), name)
    }

    /// Drops the index named `name`: in one transaction it removes the registry
    /// record and purges every entry the index holds. Returns whether an index was
    /// actually removed (`false`, idempotent, when none of that name exists).
    ///
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied), and drops nothing,
    /// for a read-only handle, as [`write`](Self::write) refuses it, even where no index of that name exists:
    /// one on a database opened read-only, or, under `permissions`, the guest of a protected database.
    ///
    /// Under `permissions`, only the master user and the members of the master group drop an index:
    /// it fails likewise, and drops nothing, for any other user, where an index of that name exists.
    pub fn delete_index(&self, name: &str) -> AdbResult<bool> {
        Ok(self.unregister(&[name])? > 0)
    }

    /// Drops every index that `T` declares from this table, all in one transaction,
    /// returning how many were actually removed. An index name is fixed by the derive independent of scope,
    /// so no pattern is needed; each drop is idempotent.
    ///
    /// It refuses a read-only handle, as `delete_index` does ([`PermissionDenied`](AdbError::PermissionDenied)),
    /// even where `T` declares no index.
    /// Under `permissions`, it refuses a user that is neither the master user nor a member of the master group
    /// where one of them is registered, as `delete_index` does, and then drops none of them.
    pub fn delete_indexes<T: AIndexed>(&self) -> AdbResult<usize> {
        let defs = T::index_defs("");
        let names = defs.iter().map(IndexDef::name).collect::<Vec<_>>();

        self.unregister(&names)
    }

    /// Checks the index named `name` against the data that it covers, and reports where the two are out of step:
    /// the entities with no entry, the entries that no entity implies,
    /// and, under a unique index, the keys that several entities hold.
    /// The [module docs](crate::index#check-and-repair) tell when to run it, and what each finding means.
    ///
    /// It only reads, as of one snapshot, which waits for no writer:
    /// a check runs beside them, and on a database opened read-only. It records no access time.
    /// It goes through every entity that the pattern of the index selects, and every entry of the index,
    /// and keeps the path and the entry of each entity in memory for as long as it runs.
    ///
    /// It fails with [`IndexNotFound`](AdbError::IndexNotFound) if no index of that name exists here.
    /// Where a column cannot be read from the value of an entity, it fails with an error that names the entity:
    /// [`Corrupt`](AdbError::Corrupt) for bytes that cannot be decoded,
    /// or [`SchemaMismatch`](AdbError::SchemaMismatch) for a value in another format than the one of this release.
    ///
    /// Under `permissions`, only the master user and the members of the master group check an index,
    /// since the report names entities of every owner, whatever their rights:
    /// it fails with [`PermissionDenied`](AdbError::PermissionDenied) for any other user, and for the guest,
    /// even where no index of that name exists. A check reads the values as they are stored,
    /// and leaves it to the reads of a transaction to verify their integrity.
    pub fn check_index(&self, name: &str) -> AdbResult<IndexReport> {
        let (txn, table) = self.begin_check()?;
        let entry = registered(&txn.open_table(META_TABLE).engine()?, table.id(), name)?;

        check(&txn, &table, &entry)
    }

    /// Checks every index of this table, as [`check_index`](Self::check_index) does each, all as of one snapshot:
    /// one report for each index, in the order of their registration, and none where the table has no index.
    ///
    /// It fails where `check_index` fails on any of them, and then reports none.
    /// Under `permissions`, it refuses whom `check_index` refuses, even where the table has no index.
    pub fn check_indexes(&self) -> AdbResult<Vec<IndexReport>> {
        let (txn, table) = self.begin_check()?;
        let entries = registry::for_table(&txn.open_table(META_TABLE).engine()?, table.id())?;

        entries.iter().map(|entry| check(&txn, &table, entry)).collect()
    }

    /// Repairs the index named `name`: checks it, as [`check_index`](Self::check_index) does,
    /// and brings it in step with the data that it covers, in one transaction.
    /// Returns what the check found, each finding of which is repaired.
    ///
    /// It gives each entity with none its entry, and takes out each entry that no entity implies:
    /// the index then holds what its creation over the same data would give it, and keeps its definition.
    /// It writes these entries alone, and nothing where the index is in step already.
    ///
    /// The entries of an index that ArborDb 1.0.0 created lack the names that lead to their entities,
    /// which queries then look for down the directories: it writes each of them anew, with its names,
    /// even where the index is in step. The database then requires the `index-entry-names` feature,
    /// so that ArborDb 1.0.0 refuses to open it (see the [module docs](crate::index#queries-that-load-no-value)).
    ///
    /// It fails with [`SharedKeys`](AdbError::SharedKeys), and changes nothing,
    /// where several entities hold one key of a unique index, which can give it to one of them alone:
    /// the error holds the whole report, which names them.
    /// Change these entities, or remove them, until one alone holds each key, then repair the index again.
    ///
    /// It fails where `check_index` fails, and then changes nothing.
    /// It refuses a read-only handle, as [`write`](Self::write) does, even where the index is in step
    /// ([`PermissionDenied`](AdbError::PermissionDenied)): one on a database opened read-only,
    /// or, under `permissions`, the guest of a protected database.
    /// Under `permissions`, only the master user and the members of the master group repair an index,
    /// as they alone check one.
    pub fn repair_index(&self, name: &str) -> AdbResult<IndexReport> {
        self.require_writer()?;

        let txn = self.inner.begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_writer(&txn)?;
        #[cfg(feature = "permissions")]
        principal.require_index_manager()?;

        let target = self.inner.target(&txn, &self.binding)?;

        let (report, keeps_null_distinct) = {
            let mut meta = txn.open_table(META_TABLE).engine()?;
            let entry = registered(&meta, target.id(), name)?;

            let data = target.open(&txn)?;
            let mut index = txn.open_table(INDEX_TABLE).engine()?;

            let comparison = Comparison::new(&entry, Some(&data), Some(&index))?;
            if !entry.holds_names() {
                let report = comparison.repairable()?.into_report();

                // Its rows hold no names, as those of ArborDb 1.0: compared with the entries that hold them,
                // each of them gives way to another one, which the report does not tell.
                registry::hold_names(&mut meta, target.id(), name)?;
                let entry = registered(&meta, target.id(), name)?;
                let renewed = Comparison::new(&entry, Some(&data), Some(&index))?;
                let (_, keeps_null_distinct) = renewed.repair(&mut index)?;

                (report, keeps_null_distinct)
            } else if comparison.is_in_step() {
                // Nothing to write, so nothing to commit.
                return Ok(comparison.into_report());
            } else {
                comparison.repair(&mut index)?
            }
        };

        self.commit_entries(
            txn,
            &target,
            keeps_null_distinct,
            #[cfg(feature = "permissions")]
            &principal,
        )?;

        Ok(report)
    }

    /// Begins the snapshot that a check of the indexes of this table reads, and returns the table with it.
    /// Under `permissions`, it refuses a principal that manages no index (`Principal::require_index_manager`),
    /// before the check looks for any.
    fn begin_check(&self) -> AdbResult<(ReadTransaction, Arc<TableState>)> {
        let (snapshot, table) = self.inner.begin_read_of(&self.binding)?;

        #[cfg(feature = "permissions")]
        self.principal.in_snapshot(&snapshot)?.require_index_manager()?;

        Ok((snapshot.txn, table))
    }

    /// Requires a handle that may write: it fails with [`PermissionDenied`](AdbError::PermissionDenied)
    /// on a database opened read-only, whatever the principal (`DbInner::require_writable`),
    /// and, under `permissions`, for the guest of a protected database, which is read-only
    /// (`Principal::require_writer`).
    /// Every call that begins a write transaction on this table makes this check first,
    /// whether it writes values ([`write`](Self::write)), or registers or drops indexes
    /// ([`register_all`](Self::register_all), [`unregister`](Self::unregister)),
    /// so that a refusal never waits for the write lock,
    /// and confirms the principal once its transaction holds it (`confirmed_writer`, under `permissions`),
    /// then the table (`DbInner::target`).
    /// It fails likewise, under `permissions`, for a handle whose user was removed,
    /// and with [`TableNotFound`](AdbError::TableNotFound) for one whose table was deleted.
    fn require_writer(&self) -> AdbResult<()> {
        self.inner.require_writable()?;

        #[cfg(feature = "permissions")]
        self.principal.current(&self.inner)?.require_writer()?;

        self.binding.table()?;

        Ok(())
    }

    /// The principal that `txn`, a write transaction of this table, acts as: the one current once it holds
    /// the write lock of the database, so that no change to the users, the groups or the protection of the database
    /// commits before it ends. It fails with [`PermissionDenied`](AdbError::PermissionDenied)
    /// where a change committed since [`require_writer`](Self::require_writer) made the handle read-only:
    /// its user removed, or its database promoted under it, which makes it the guest.
    #[cfg(feature = "permissions")]
    fn confirmed_writer(&self, txn: &WriteTransaction) -> AdbResult<Arc<Principal>> {
        let principal = self.principal.within(&self.inner, txn)?;
        principal.require_writer()?;

        Ok(principal)
    }

    /// Registers each of `defs` through `register`: [`registry::create`] for `create_index`,
    /// or [`registry::ensure`] for `ensure_index`. Then it back-fills each index it registered,
    /// all in one write transaction, which commits once every one is back-filled:
    /// a failure takes back every registration, with the requirements it recorded.
    /// Every registration comes first, so that a definition the registry refuses fails before any back-fill runs.
    /// With the indexes, the commit records the `unique-nulls-distinct` requirement when an entry needs it.
    /// The database is marked as one that holds an index before the commit (`DbInner::mark_has_index`),
    /// so that each write transaction that begins after it maintains the indexes.
    ///
    /// It refuses a read-only handle before anything else ([`require_writer`](Self::require_writer)),
    /// even where it would register nothing.
    /// Under `permissions`, it refuses a user that administers nothing at the first index it would register
    /// (`Principal::require_index_manager`), before any back-fill: the transaction, dropped,
    /// takes back the registrations it made, and the requirements they recorded.
    /// A call that would register no index succeeds for any user.
    fn register_all(
        &self,
        defs: &[IndexDef],
        register: fn(&mut MetaTable<'_>, &str, &IndexDef) -> AdbResult<bool>,
    ) -> AdbResult<()> {
        self.require_writer()?;

        // A type that declares no index begins no transaction.
        if defs.is_empty() {
            return Ok(());
        }

        let txn = self.inner.begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_writer(&txn)?;

        let target = self.inner.target(&txn, &self.binding)?;

        // Register each definition; on a fresh creation recover the entry (it carries the new id)
        // so the back-fill below can build its keys.
        let fresh = {
            let mut meta = txn.open_table(META_TABLE).engine()?;
            let mut fresh = Vec::new();

            for def in defs {
                if register(&mut meta, target.id(), def)? {
                    // Only an administrator registers an index: the transaction, dropped, takes this one back.
                    #[cfg(feature = "permissions")]
                    principal.require_index_manager()?;

                    fresh.extend(registry::lookup(&meta, target.id(), def.name())?);
                }
            }

            fresh
        };

        let keeps_null_distinct = backfill(&txn, &target, &fresh)?;

        // Before the commit, which lets the next writer in, but after the registrations and the back-fill,
        // which may fail: a database marked for an index that it does not hold is slower to write until it is reopened.
        self.inner.mark_has_index(&txn);

        self.commit_entries(
            txn,
            &target,
            keeps_null_distinct,
            #[cfg(feature = "permissions")]
            &principal,
        )
    }

    /// Commits `txn`, which wrote entries of the indexes of `target`, and no value.
    /// Where one of them keeps a `Null` distinct in a unique index (see [`maintenance::insert`]),
    /// the commit records the `unique-nulls-distinct` requirement with it.
    ///
    /// An index registered on a table that no write created yet creates it: the commit then goes on
    /// as that of a [`WriteTxn`] does, and any other one leaves the caches alone, since they hold no index.
    fn commit_entries(
        &self,
        txn: WriteTransaction,
        target: &Target,
        keeps_null_distinct: bool,
        #[cfg(feature = "permissions")] principal: &Principal,
    ) -> AdbResult<()> {
        let recorded = keeps_null_distinct && self.inner.unique_nulls_distinct().record(&txn)?;

        if target.is_created() {
            target.record(
                &txn,
                #[cfg(feature = "permissions")]
                principal,
            )?;

            self.inner.commit(txn, target)?;
        } else {
            txn.commit().engine()?;
        }

        if recorded {
            self.inner.unique_nulls_distinct().mark();
        }

        Ok(())
    }

    /// Drops each index of `names` registered here, all in one write transaction:
    /// it removes the registry record of the index, and purges every entry the index holds.
    /// Returns how many indexes it dropped.
    ///
    /// It refuses a read-only handle before anything else ([`require_writer`](Self::require_writer)),
    /// even where it would drop nothing.
    /// Under `permissions`, it refuses a user that administers nothing at the first index it would drop
    /// (`Principal::require_index_manager`), before it purges any entry: the transaction, dropped,
    /// keeps every record. A call that would drop no index succeeds for any user.
    fn unregister(&self, names: &[&str]) -> AdbResult<usize> {
        self.require_writer()?;

        // A type that declares no index begins no transaction.
        if names.is_empty() {
            return Ok(0);
        }

        let txn = self.inner.begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_writer(&txn)?;

        let target = self.inner.target(&txn, &self.binding)?;

        let removed = {
            let mut meta = txn.open_table(META_TABLE).engine()?;
            let mut removed = 0;

            for name in names {
                // Drop the registry record first; the recovered entry carries the id the physical purge below needs.
                // The index table opens only for an index to purge, so that a database with none gains no `$index`.
                if let Some(entry) = registry::delete(&mut meta, target.id(), name)? {
                    // Only an administrator drops an index: the transaction, dropped, keeps its record.
                    #[cfg(feature = "permissions")]
                    principal.require_index_manager()?;

                    let mut index = txn.open_table(INDEX_TABLE).engine()?;
                    maintenance::delete_all(&mut index, &entry)?;
                    removed += 1;
                }
            }

            removed
        };

        txn.commit().engine()?;

        Ok(removed)
    }
}

/// The index named `name` on the table whose identifier is `table`, as `meta` registers it:
/// it fails with [`IndexNotFound`](AdbError::IndexNotFound) if the table has none of that name.
fn registered<M>(meta: &M, table: &str, name: &str) -> AdbResult<IndexEntry>
where
    M: ReadableTable<&'static str, &'static [u8]>, {
    registry::lookup(meta, table, name)?.ok_or_else(|| AdbError::IndexNotFound {
        index: name.to_string(),
    })
}

/// Checks index `entry` of `table`, as of the snapshot `txn`.
/// A table that the file lacks reads as an empty one, as it does for a query.
fn check(txn: &ReadTransaction, table: &TableState, entry: &IndexEntry) -> AdbResult<IndexReport> {
    let data = open_existing(txn, data_def(table.id()))?;
    let index = open_existing(txn, INDEX_TABLE)?;

    Ok(Comparison::new(entry, data.as_ref(), index.as_ref())?.into_report())
}

/// Back-fills the freshly-registered indexes `entries` of `target`:
/// indexes every pre-existing entity each one matches, reading from the data table into the shared index table.
/// Returns whether it kept a `Null` distinct in a unique index (see [`maintenance::insert`]).
fn backfill(txn: &WriteTransaction, target: &Target, entries: &[IndexEntry]) -> AdbResult<bool> {
    if entries.is_empty() {
        return Ok(false);
    }

    let data = target.open(txn)?;
    let mut index = txn.open_table(INDEX_TABLE).engine()?;

    maintenance::insert(&data, &mut index, entries, &APath::root(), None)
}
