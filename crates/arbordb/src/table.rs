//! A handle to a single table, from which transactions are started.

use crate::{
    cache::PathCache,
    db::DbInner,
    engine::{self, INDEX_TABLE, META_TABLE},
    error::AdbResult,
    index::{
        declared_indexes,
        maintenance,
        registry::{self, IndexEntry, MetaTable},
        requirement,
        AIndexed,
        IndexDef,
    },
    path::APath,
    txn::{ReadTxn, WriteTxn},
};

use redb::WriteTransaction;
use std::sync::Arc;

#[cfg(feature = "permissions")]
use crate::perm::{Principal, PrincipalCell};

// The errors that the docs name, which no code of this module builds.
#[cfg(doc)]
use crate::error::AdbError;

/// A handle to one named table. Cheap to clone; reads are concurrent, writes are
/// serialized by the engine.
#[derive(Clone)]
pub struct Table {
    /// The database-wide shared state.
    inner: Arc<DbInner>,
    /// This table's name. An `Arc<str>` so each transaction start clones a pointer,
    /// not the string bytes.
    name:  Arc<str>,
    /// This table's shared path/blob cache.
    cache: Arc<PathCache>,

    /// The identity transactions from this handle act as, shared with the [`ArborDb`](crate::ArborDb)
    /// that opened it: each transaction acts as the principal current when it begins.
    #[cfg(feature = "permissions")]
    principal: Arc<PrincipalCell>,
}

impl Table {
    pub(crate) fn new(
        inner: Arc<DbInner>,
        name: Arc<str>,
        cache: Arc<PathCache>,
        #[cfg(feature = "permissions")] principal: Arc<PrincipalCell>,
    ) -> Self {
        Self {
            inner,
            name,
            cache,
            #[cfg(feature = "permissions")]
            principal,
        }
    }

    /// The table's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Begins a read transaction — a consistent snapshot. The snapshot and its
    /// generation are captured atomically against concurrent commits.
    ///
    /// Under `permissions`, the transaction acts as the principal of the handle as of its snapshot:
    /// a change to the users, the groups or the protection of the database that committed before it began
    /// reaches it, and it fails with [`PermissionDenied`](AdbError::PermissionDenied) once the user of the handle
    /// was removed (see [`ArborDb::is_readonly`](crate::ArborDb::is_readonly)).
    pub fn read(&self) -> AdbResult<ReadTxn> {
        let snapshot = self.inner.begin_read()?;

        #[cfg(feature = "permissions")]
        let principal = self
            .principal
            .at_with(snapshot.principals, || Ok(snapshot.txn.open_table(META_TABLE)?))?;

        ReadTxn::new(
            snapshot.txn,
            self.name.clone(),
            Arc::clone(&self.cache),
            snapshot.generation,
            self.inner.root_depth(),
            #[cfg(feature = "entry-timestamps")]
            Arc::clone(&self.inner),
            #[cfg(feature = "permissions")]
            principal,
        )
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

        let txn = self.inner.db().begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_writer(&txn)?;

        Ok(WriteTxn::new(
            txn,
            self.name.clone(),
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
    /// matches literally (`users/*` indexes every direct child of `users`). It is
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
        let txn = self.inner.db().begin_read()?;
        let meta = txn.open_table(META_TABLE)?;

        Ok(registry::lookup(&meta, &self.name, name)?.map(|entry| entry.into_def()))
    }

    /// Whether an index named `name` is registered on this table (decodes only each
    /// record's table and name, never a full definition).
    pub fn has_index(&self, name: &str) -> AdbResult<bool> {
        let txn = self.inner.db().begin_read()?;
        let meta = txn.open_table(META_TABLE)?;

        registry::has(&meta, &self.name, name)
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

    /// Requires a handle that may write: it fails with [`PermissionDenied`](AdbError::PermissionDenied)
    /// on a database opened read-only, whatever the principal (`EngineDb::require_writable`),
    /// and, under `permissions`, for the guest of a protected database, which is read-only
    /// (`Principal::require_writer`).
    /// Every call that begins a write transaction on this table makes this check first,
    /// whether it writes values ([`write`](Self::write)), or registers or drops indexes
    /// ([`register_all`](Self::register_all), [`unregister`](Self::unregister)),
    /// so that a refusal never waits for the write lock,
    /// and confirms the principal once its transaction holds it (`confirmed_writer`, under `permissions`).
    /// It fails likewise, under `permissions`, for a handle whose user was removed.
    fn require_writer(&self) -> AdbResult<()> {
        self.inner.db().require_writable()?;

        #[cfg(feature = "permissions")]
        self.principal.current(&self.inner)?.require_writer()?;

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

        let txn = self.inner.db().begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_writer(&txn)?;

        // Register each definition; on a fresh creation recover the entry (it carries the new id)
        // so the back-fill below can build its keys.
        let fresh = {
            let mut meta = txn.open_table(META_TABLE)?;
            let mut fresh = Vec::new();

            for def in defs {
                if register(&mut meta, &self.name, def)? {
                    // Only an administrator registers an index: the transaction, dropped, takes this one back.
                    #[cfg(feature = "permissions")]
                    principal.require_index_manager()?;

                    fresh.extend(registry::lookup(&meta, &self.name, def.name())?);
                }
            }

            fresh
        };

        let recorded = self.backfill(&txn, &fresh)? && requirement::require_unique_nulls_distinct(&txn, &self.inner)?;

        txn.commit()?;
        self.inner.mark_has_index();

        if recorded {
            self.inner.mark_requires_unique_nulls_distinct();
        }

        Ok(())
    }

    /// Back-fills the freshly-registered indexes `entries`: indexes every pre-existing entity each one matches,
    /// reading from the data table into the shared index table.
    /// Returns whether it kept a `Null` distinct in a unique index (see [`maintenance::insert`]).
    fn backfill(&self, txn: &WriteTransaction, entries: &[IndexEntry]) -> AdbResult<bool> {
        if entries.is_empty() {
            return Ok(false);
        }

        let data = txn.open_table(engine::data_def(&self.name))?;
        let mut index = txn.open_table(INDEX_TABLE)?;

        maintenance::insert(&data, &mut index, entries, &APath::root(), None)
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

        let txn = self.inner.db().begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_writer(&txn)?;

        let removed = {
            let mut meta = txn.open_table(META_TABLE)?;
            let mut removed = 0;

            for name in names {
                // Drop the registry record first; the recovered entry carries the id the physical purge below needs.
                // The index table opens only for an index to purge, so that a database with none gains no `$index`.
                if let Some(entry) = registry::delete(&mut meta, &self.name, name)? {
                    // Only an administrator drops an index: the transaction, dropped, keeps its record.
                    #[cfg(feature = "permissions")]
                    principal.require_index_manager()?;

                    let mut index = txn.open_table(INDEX_TABLE)?;
                    maintenance::delete_all(&mut index, &entry)?;
                    removed += 1;
                }
            }

            removed
        };

        txn.commit()?;

        Ok(removed)
    }
}
