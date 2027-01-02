//! The database handle and the database-wide shared state behind it.

use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64},
        Arc,
    },
};

#[cfg(feature = "permissions")]
use redb::{ReadOnlyTable, WriteTransaction};

use super::{ArborDbBuilder, DbInner, Settings};
use crate::{
    engine::{self, EngineDb, EngineResult},
    error::{AdbError, AdbResult},
    table::Table,
    tables::{self, TableNames},
};

#[cfg(feature = "permissions")]
use crate::{
    perm::{
        constants::{MASTER_UID, GUEST_UID},
        Principal,
        PrincipalCell,
        PublicKey,
        Session,
        self,
    },
    tables::TableRef,
};

/// An ArborDb database: one file (or an in-memory store) holding any number of
/// named [`Table`]s.
///
/// The database stays open for as long as a handle of it, an `ArborDb` or a [`Table`], or a transaction lives:
/// a transaction may outlive every handle (see [`ReadTxn`](crate::txn::ReadTxn)).
/// The last of them to be dropped closes it: the commits made with [`Durability::None`](crate::Durability::None)
/// have all reached the disk by then, and the file, locked until then, may be opened again.
#[derive(Clone)]
pub struct ArborDb {
    /// The database-wide shared state, shared by every clone of this handle.
    inner: Arc<DbInner>,

    /// The identity this handle acts as, which follows the changes that the database makes to its users,
    /// its groups and its protection. Re-authentication mints a new handle with a principal of its own;
    /// clones share it, as the tables they open do.
    #[cfg(feature = "permissions")]
    principal: Arc<PrincipalCell>,
}

impl ArborDb {
    /// A builder to configure a database — its caches, how deep a value may be nested — before creating or opening
    /// it. The constructors below use the default configuration.
    pub fn builder() -> ArborDbBuilder {
        ArborDbBuilder::new()
    }

    /// Opens the database at `path` to be read and written, or creates one where the file is missing or empty.
    ///
    /// A database already there opens as [`open`](Self::open) opens it: with its tables and values,
    /// with nothing committed to it, and a protected one as its guest (`permissions` feature),
    /// which writes nothing until it authenticates (`with_authentication`).
    /// To start from an empty database, remove the file first.
    ///
    /// Unlike `open`, it never opens a file read-only: where the system refuses to let this process write the file,
    /// it fails ([`Io`](AdbError::Io)), as it does where the directory of the file is missing,
    /// on a file that holds no database, which it leaves as it is ([`NotADatabase`](AdbError::NotADatabase)),
    /// or on a database that another handle, or a transaction, holds open ([`AlreadyOpen`](AdbError::AlreadyOpen)).
    pub fn create(path: impl AsRef<Path>) -> AdbResult<Self> {
        Self::builder().create(path)
    }

    /// Opens an existing database file at `path`. Opening an existing database commits nothing to it.
    ///
    /// A database that ArborDb 1.0 created keeps its format, whatever is written there. A new one is of a later format,
    /// which ArborDb 1.0 refuses to open, as this release refuses that of a release to come
    /// ([`SchemaMismatch`](AdbError::SchemaMismatch)).
    ///
    /// A new database records as well whether a platform of 32 or of 64 bits created it.
    /// One created on 64 bits may hold a `usize` that a platform of 32 bits does not:
    /// a program there refuses to open it (`SchemaMismatch`).
    /// One created on 32 bits opens on both, as one of ArborDb 1.0 does, which records nothing:
    /// a `usize` too large for the platform then fails to load ([`Conversion`](AdbError::Conversion)).
    ///
    /// Where the system refuses to let this process write the file (a file it may not write,
    /// or one on a read-only mount or medium), it opens the database read-only: the handle reads,
    /// and so does every handle that shares its database, a clone or one authenticated from it,
    /// but each refuses every write, whatever its principal ([`is_readonly`](Self::is_readonly)).
    /// Such a file must hold a database that ArborDb created, and that its last writer closed cleanly:
    /// recording the format of a fresh database, or repairing one ([`RepairRequired`](AdbError::RepairRequired)),
    /// would write the file.
    ///
    /// An open that fails tells why, for the application to act on it: this program or another one has the database
    /// open ([`AlreadyOpen`](AdbError::AlreadyOpen)), the system finds no file there, or refuses even to read it
    /// ([`Io`](AdbError::Io)), or the file holds no database ([`NotADatabase`](AdbError::NotADatabase)),
    /// or a damaged one ([`Corrupt`](AdbError::Corrupt)).
    ///
    /// ```
    /// use std::io::ErrorKind;
    ///
    /// use arbordb::{AdbError, ArborDb};
    /// # let dir = tempfile::tempdir().unwrap();
    /// # let path = dir.path().join("db.redb");
    ///
    /// // `create` alone would do as much, but tell nothing of a first start.
    /// let (db, first_start) = match ArborDb::open(&path) {
    ///     Err(AdbError::Io(error)) if error.kind() == ErrorKind::NotFound => {
    ///         (ArborDb::create(&path)?, true)
    ///     }
    ///     opened => (opened?, false),
    /// };
    /// assert!(first_start);
    ///
    /// // Until this handle is dropped, nothing else opens the database.
    /// assert!(matches!(ArborDb::open(&path), Err(AdbError::AlreadyOpen)));
    /// # drop(db);
    /// # Ok::<(), AdbError>(())
    /// ```
    pub fn open(path: impl AsRef<Path>) -> AdbResult<Self> {
        Self::builder().open(path)
    }

    /// Creates a database kept entirely in memory (useful for tests).
    ///
    /// Nothing of it outlives the process, yet each commit writes down what the engine would need after a crash,
    /// unless it is made with [`Durability::None`](crate::Durability::None):
    /// a small write is then about three times faster.
    /// A process that makes millions of such commits should still make a durable one from time to time,
    /// for the reason that the docs of that level give.
    pub fn create_in_memory() -> AdbResult<Self> {
        Self::builder().create_in_memory()
    }

    /// Whether the database has a permission system installed — that is, whether it
    /// has been promoted to a protected database by setting a master password
    /// (`change_password` on an unprotected handle, `permissions` feature). A
    /// protected database enforces authentication and per-a-node ACLs, and can only be
    /// opened by a binary built with the `permissions` feature. Always `false` on a
    /// build without that feature.
    pub fn is_protected(&self) -> AdbResult<bool> {
        cfg_select! {
            feature = "permissions" => perm::store::is_protected(&self.inner.begin_read()?.txn),
            _ => Ok(false),
        }
    }

    /// Whether this handle is read-only: every write is refused,
    /// the registration and the deletion of an index included, and so are the [compaction](Self::compact)
    /// of the database and the flush of the access times ([`PermissionDenied`](AdbError::PermissionDenied)),
    /// which its reads do not record.
    /// True on a database that [`open`](Self::open) opened read-only, since the system refuses to let this process
    /// write its file, whatever the principal of the handle; and for a guest on a protected database,
    /// which holds no write key, a handle kept across the promotion of its database included;
    /// and for a handle whose user was removed. False otherwise: for an authenticated user and on an unprotected
    /// database (and always, without the `permissions` feature, on a database opened to be written).
    /// A `false` result does not promise a *given* write will succeed —
    /// a non-guest write is still subject to per-a-node ACLs.
    pub fn is_readonly(&self) -> bool {
        #[cfg(feature = "permissions")]
        {
            let (principal, removed) = self.principal.latest(&self.inner);
            if removed || principal.is_guest() {
                return true;
            }
        }

        self.inner.is_read_only()
    }

    /// Bootstraps the metadata table then wraps the engine handle, for a database that works
    /// by `settings`. A protected database opens as the guest
    /// principal; an unprotected one is unrestricted.
    pub(super) fn wrap(db: EngineDb, settings: Settings) -> AdbResult<Self> {
        let format = engine::bootstrap_metadata(&db)?;

        // Prime what the write path knows of `$metadata`: whether any index exists, so an
        // index-free database never touches the registry on a mutation, and the features
        // that the file already requires, so no commit records one of them again.
        let (has_indexes, features) = {
            let txn = db.begin_read().engine()?;
            let meta = txn.open_table(engine::META_TABLE).engine()?;

            (crate::index::registry::any(&meta)?, engine::required_features(&meta)?)
        };

        // Current at the first epoch of the principals, from which the database starts.
        #[cfg(feature = "permissions")]
        let principal = {
            let txn = db.begin_read().engine()?;
            let principal = if perm::store::is_protected(&txn)? {
                // A guest carries the public verification key so its reads still verify
                // each value's signature (it has no private key to seal one).
                Principal::guest(perm::store::load_pubkey(&txn)?)
            } else {
                Principal::Unrestricted
            };

            Arc::new(PrincipalCell::new(principal, 0))
        };

        Ok(Self {
            inner: Arc::new(DbInner::new(
                db,
                format,
                AtomicU64::new(0),
                settings,
                AtomicBool::new(has_indexes),
                &features,
            )),
            #[cfg(feature = "permissions")]
            principal,
        })
    }

    /// Opens a handle to the table named `name`, from which transactions start.
    /// The empty name is rejected, as is any name starting with `$` (reserved for engine-internal tables such
    /// as `$metadata`, `$index`, and `$inodes`).
    ///
    /// Where no table has the name, the handle waits for one: the table is created lazily on its first write.
    /// The handle leads to the first table that takes the name, whether a write through any handle creates it,
    /// or a [rename](Self::rename_table) gives it the name.
    ///
    /// A handle leads to one table for as long as it lives: it follows its table through each rename,
    /// and never leads to another one that takes the name which its own left.
    /// Once its table is [deleted](Self::delete_table), each of its calls fails
    /// with [`TableNotFound`](AdbError::TableNotFound), and none creates the table again:
    /// open the name again for a handle on the table to create.
    ///
    /// Under `permissions`, a guest verifies the names that the database records of its tables,
    /// which a rename or a deletion makes it record: the first table that it opens fails
    /// with [`Tampered`](AdbError::Tampered) where they were altered outside the library.
    /// A guest holds no secret, so it misses names that were put back as they stood earlier, or erased altogether,
    /// which an authentication tells.
    pub fn open_table(&self, name: &str) -> AdbResult<Table> {
        tables::check_name(name)?;

        #[cfg(feature = "permissions")]
        self.verify_table_names()?;

        Ok(Table::new(
            Arc::clone(&self.inner),
            self.inner.binding(name)?,
            #[cfg(feature = "permissions")]
            Arc::clone(&self.principal),
        ))
    }

    /// The names of every user table, in sorted order.
    ///
    /// Reserved (`$`-prefixed) tables are omitted. A table is created lazily on
    /// its first write, so one that was [`open_table`](Self::open_table)ed but
    /// never written to does not appear yet. A table that was [renamed](Self::rename_table)
    /// appears under the name that it has now.
    pub fn list_tables(&self) -> AdbResult<Vec<String>> {
        #[cfg(feature = "permissions")]
        self.verify_table_names()?;

        let txn = self.inner.begin_read()?.txn;
        let names = TableNames::load(&txn.open_table(engine::META_TABLE).engine()?)?;

        let mut names = tables::list(txn.list_tables().engine()?, &names)?
            .into_values()
            .collect::<Vec<_>>();

        names.sort();

        Ok(names)
    }

    /// Gives the table named `name` the name `new_name`.
    ///
    /// It writes one short record, however much the table holds: its values, their keys, their times and their rights,
    /// and its indexes, stay as they are.
    ///
    /// ```
    /// # use arbordb::ArborDb;
    /// # fn main() -> arbordb::AdbResult<()> {
    /// # let db = ArborDb::create_in_memory()?;
    /// let users = db.open_table("users")?;
    /// let w = users.write()?;
    /// w.store("alice", &30_i64)?;
    /// w.commit()?;
    ///
    /// db.rename_table("users", "people")?;
    /// assert_eq!(db.list_tables()?, ["people"]);
    ///
    /// // The handle follows its table.
    /// assert_eq!(users.name(), "people");
    /// assert_eq!(users.read()?.load("alice")?, Some(30_i64));
    ///
    /// // The former name is free: a write there creates another table.
    /// let w = db.open_table("users")?.write()?;
    /// w.store("bob", &40_i64)?;
    /// w.commit()?;
    ///
    /// assert_eq!(db.list_tables()?, ["people", "users"]);
    /// assert!(!users.read()?.exists("bob")?);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The handles opened on the table lead to it all the same, whatever thread uses them,
    /// and so do those opened on `new_name`, which waited for a table to take it.
    /// It is one more write transaction, serialized against those of the other threads:
    /// it waits for the one that lives to end. A snapshot begun before it reads on.
    ///
    /// It fails with [`TableNotFound`](AdbError::TableNotFound) if no table is named `name`,
    /// and with [`TableExists`](AdbError::TableExists) if one is named `new_name`, `name` itself included.
    /// A table that was opened, and never written to, is no table yet.
    /// Either name is one that [`open_table`](Self::open_table) takes
    /// ([`InvalidTableName`](AdbError::InvalidTableName)).
    ///
    /// The database then requires the feature `table-names`, as a [deletion](Self::delete_table) makes it do:
    /// ArborDb 1.0, which would look for the table under its former name, refuses to open it.
    ///
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) for a read-only handle
    /// ([`is_readonly`](Self::is_readonly)). Under `permissions`, only the master user and the members
    /// of the master group rename a table, which holds the values of every owner:
    /// it fails likewise for any other user.
    pub fn rename_table(&self, name: &str, new_name: &str) -> AdbResult<()> {
        self.require_table_manager()?;
        tables::check_name(name)?;
        tables::check_name(new_name)?;

        let txn = self.inner.begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_table_manager(&txn)?;

        // The transaction holds the write lock: this snapshot reads the version that it began from.
        let current = self.inner.begin_read()?.txn;
        let id = tables::find(&current, name)?.ok_or_else(|| AdbError::TableNotFound {
            table: name.to_string(),
        })?;

        if tables::find(&current, new_name)?.is_some() {
            return Err(AdbError::TableExists {
                table: new_name.to_string(),
            });
        }

        let mut names = TableNames::load(&txn.open_table(engine::META_TABLE).engine()?)?;
        names.rename(&id, new_name);
        tables::record(
            &txn,
            #[cfg(feature = "permissions")]
            &principal,
            &names,
        )?;

        self.inner.commit_rename(txn, &id, name, new_name)
    }

    /// Deletes the table named `name`, whatever it holds: its values, their times and their rights, and its indexes.
    /// Returns whether there was one (`false`, and nothing changes, where no table has the name).
    ///
    /// ```
    /// # use arbordb::{AdbError, ArborDb};
    /// # fn main() -> arbordb::AdbResult<()> {
    /// # let db = ArborDb::create_in_memory()?;
    /// let drafts = db.open_table("drafts")?;
    /// let w = drafts.write()?;
    /// w.store("note", &String::from("Buy milk"))?;
    /// w.commit()?;
    ///
    /// assert!(db.delete_table("drafts")?);
    /// assert!(!db.delete_table("drafts")?);
    ///
    /// // The handle leads to no table any more, and brings none back.
    /// let refused = drafts.write().map(drop);
    /// assert!(matches!(refused, Err(AdbError::TableNotFound { .. })));
    ///
    /// // The name is free: a handle opened anew creates another table.
    /// let w = db.open_table("drafts")?.write()?;
    /// assert_eq!(w.load::<String>("note")?, None);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// It is one write transaction, which changes nothing where it fails, serialized against those of the other
    /// threads: it waits for the one that lives to end. A snapshot begun before it reads on, to its end.
    /// It goes through all that the database holds of the table, though it decodes no value:
    /// a table goes even where a value of it is damaged.
    ///
    /// The database file keeps the space of what it held, for later writes to fill:
    /// [`compact`](Self::compact) gives it back to the system.
    ///
    /// The database then requires the feature `table-names`, as a [rename](Self::rename_table) makes it do:
    /// ArborDb 1.0 would list no table created since, and refuses to open it.
    ///
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) for a read-only handle
    /// ([`is_readonly`](Self::is_readonly)), even where no table has the name.
    /// Under `permissions`, only the master user and the members of the master group delete a table,
    /// whoever owns the values that it holds, and whatever their rights: it fails likewise for any other user.
    pub fn delete_table(&self, name: &str) -> AdbResult<bool> {
        self.require_table_manager()?;
        tables::check_name(name)?;

        let txn = self.inner.begin_write()?;

        #[cfg(feature = "permissions")]
        let principal = self.confirmed_table_manager(&txn)?;

        // The transaction holds the write lock: this snapshot reads the version that it began from.
        let found = tables::find(&self.inner.begin_read()?.txn, name)?;
        let Some(id) = found else {
            return Ok(false);
        };

        tables::delete(&txn, &id)?;

        let mut names = TableNames::load(&txn.open_table(engine::META_TABLE).engine()?)?;
        names.delete(&id);
        tables::record(
            &txn,
            #[cfg(feature = "permissions")]
            &principal,
            &names,
        )?;

        self.inner.commit_deletion(txn, name)?;

        Ok(true)
    }

    /// Requires a handle that may rename a table, or delete it: it fails
    /// with [`PermissionDenied`](AdbError::PermissionDenied) on a database opened read-only, whatever the principal,
    /// and, under `permissions`, for one that manages no table (`Principal::require_table_manager`).
    /// A change of a table makes this check before it waits for the write lock,
    /// and confirms the principal once its transaction holds it (`confirmed_table_manager`, under `permissions`).
    fn require_table_manager(&self) -> AdbResult<()> {
        self.inner.require_writable()?;

        #[cfg(feature = "permissions")]
        self.principal.current(&self.inner)?.require_table_manager()?;

        Ok(())
    }

    /// Compacts the database: packs what its file holds at the start of it, and gives the space that this frees
    /// back to the system. Returns whether the file is now shorter.
    ///
    /// The space of a value that is removed, or replaced, stays in the file, for later writes to fill,
    /// and a bulk load leaves some free too: the file seldom gets shorter on its own.
    /// So call it after a bulk load or a large deletion, or before a copy of the file.
    /// One call does all that can be done.
    ///
    /// It suits a database that is then read more than it is written: a compact file has hardly any free space,
    /// so that one of the next writes may double its length, as happens each time that the file is full.
    ///
    /// ```
    /// # use arbordb::ArborDb;
    /// # fn main() -> arbordb::AdbResult<()> {
    /// # let dir = tempfile::tempdir().expect("a directory for the database");
    /// # let path = dir.path().join("data.adb");
    /// let db = ArborDb::create(path)?;
    /// let table = db.open_table("notes")?;
    ///
    /// let w = table.write()?;
    /// for n in 0..500 {
    ///     w.store(format!("drafts/{n}"), &"text ".repeat(100))?;
    /// }
    /// w.commit()?;
    ///
    /// let w = table.write()?;
    /// w.rm("drafts")?;
    /// w.commit()?;
    ///
    /// assert!(db.compact()?);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// It needs the database to itself: while a transaction is open, a [`ReadTxn`](crate::txn::ReadTxn)
    /// or a [`WriteTxn`](crate::txn::WriteTxn), whichever handle began it,
    /// it fails with [`TransactionInProgress`](AdbError::TransactionInProgress), and changes nothing.
    /// It waits for none of them to end. The handles and the tables may stay open:
    /// a transaction that would begin during the compaction waits for its end,
    /// some milliseconds for a small file, and seconds for one of several gigabytes.
    ///
    /// A large deletion leaves free space enough in the file for the compaction to work in.
    /// Where there is little, as after a bulk load, the file first grows, to about twice its length at most.
    /// On a disk that has no room for it, the call fails ([`Io`](AdbError::Io)) and loses nothing, but the database,
    /// as after any failure of its disk, refuses every write, and every read that needs the disk,
    /// until it is opened again ([`ReopenRequired`](AdbError::ReopenRequired)).
    /// A process that ends in the middle of a compaction loses nothing either.
    /// Once the call returns, each commit made before it is durable,
    /// even with [`Durability::None`](crate::Durability::None).
    ///
    /// A database kept [in memory](Self::create_in_memory) has no file, and gives no memory back:
    /// the call returns `false`.
    ///
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) for a read-only handle
    /// ([`is_readonly`](Self::is_readonly)), even where there is nothing to compact.
    /// Under `permissions`, only the master user and the members of the master group compact a protected database,
    /// since its file holds the values of every owner: it fails likewise for any other user.
    pub fn compact(&self) -> AdbResult<bool> {
        cfg_select! {
            feature = "permissions" => self
                .inner
                .compact(|snapshot| self.principal.in_snapshot(&snapshot)?.require_compactor()),
            _ => self.inner.compact(|_| Ok(())),
        }
    }

    /// Persists buffered a-node access times to the `$inodes` table.
    ///
    /// Reads record an a-node's access time in memory; it is otherwise written only on
    /// the next committed write. Call this after a read-only burst to make the
    /// access times durable. A no-op when nothing is buffered.
    /// The database buffers the access times of every handle that shares it, a clone or a handle authenticated from it:
    /// a flush, as a commit, persists them all, whichever handle read them.
    ///
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied), and persists nothing,
    /// for a read-only handle ([`is_readonly`](Self::is_readonly)), as [`Table::write`] refuses it,
    /// even where nothing is buffered: on a database opened read-only, whose reads record no access time,
    /// and, under `permissions`, for the guest of a protected database:
    /// the reads of the guest record no access time,
    /// and those that another handle buffered stay buffered, for the next flush or commit of a handle that may write.
    /// It fails likewise for a handle whose user was removed.
    #[cfg(feature = "entry-timestamps")]
    pub fn flush_access_times(&self) -> AdbResult<()> {
        // A read-only handle is refused before the drain:
        // the guest leaves buffered the access times of the other handles of its database.
        self.inner.require_writable()?;

        #[cfg(feature = "permissions")]
        self.principal.current(&self.inner)?.require_writer()?;

        if !self.inner.buffers_access_times() {
            return Ok(());
        }

        let txn = self.inner.begin_write()?;

        // Confirmed once the transaction holds the write lock, and before the drain:
        // a handle that a change committed since the check made read-only leaves the access times buffered.
        #[cfg(feature = "permissions")]
        self.principal.within(&self.inner, &txn)?.require_writer()?;

        // A writer that held the write lock before this one may have drained the log meanwhile:
        // the transaction then commits no change.
        {
            let mut inodes = txn.open_table(crate::inode::INODES_TABLE).engine()?;
            for (table, times) in self.inner.drain_access_log() {
                for (akey, when) in times {
                    crate::inode::bump_access(&mut inodes, &table, akey, when)?;
                }
            }
        }

        self.inner.commit_metadata(txn)
    }
}

#[cfg(feature = "permissions")]
impl ArborDb {
    /// Opens the database at `path` and authenticates as `user`.
    ///
    /// Errors with [`NoPermissions`](AdbError::NoPermissions) if the database has
    /// no permission system, or [`AuthenticationFailed`](AdbError::AuthenticationFailed)
    /// for an unknown user or a wrong password.
    pub fn open_with_authentication(path: impl AsRef<Path>, user: &str, password: &str) -> AdbResult<Self> {
        Self::open(path)?.with_authentication(user, password)
    }

    /// Re-authenticates this handle as `user`, returning a handle that acts as that
    /// user. Errors with [`NoPermissions`](AdbError::NoPermissions) on a database
    /// that has no permission system.
    ///
    /// Any handle of a protected database may re-authenticate: its guest, one kept across the promotion of the
    /// database, which acts as its guest, and one whose user was removed, which is refused every other call.
    pub fn with_authentication(self, user: &str, password: &str) -> AdbResult<Self> {
        if matches!(self.principal.latest(&self.inner).0, Principal::Unrestricted) {
            return Err(AdbError::NoPermissions);
        }

        // The session is current at the epoch of the principals of the snapshot it authenticates against.
        let snapshot = self.inner.begin_read()?;
        let session = {
            let meta = snapshot.txn.open_table(engine::META_TABLE).engine()?;

            perm::store::authenticate(&meta, user, password)?
        };

        Ok(Self {
            inner:     self.inner,
            principal: Arc::new(PrincipalCell::new(
                Principal::User(Box::new(session)),
                snapshot.principals,
            )),
        })
    }

    /// Changes a password.
    ///
    /// On a database with **no** permission system this *promotes* it: the caller
    /// becomes the master user, `new_password` becomes the master password, and the
    /// database is henceforth protected. Every other handle of the database, a clone of this one included,
    /// then acts as its guest (see [`is_readonly`](Self::is_readonly)).
    /// On a protected database it changes the **current** user's password: the other handles that the user
    /// authenticated go on as they were, as a process keeps running once its user changed its password,
    /// until they authenticate again. The guest user has no password and is rejected,
    /// and so is a handle whose user was removed.
    /// A handle on a database opened read-only is refused too, whatever its principal
    /// ([`PermissionDenied`](AdbError::PermissionDenied)): either change writes the database.
    pub fn change_password(self, new_password: &str) -> AdbResult<Self> {
        // Refused before it derives a key from the password.
        self.inner.require_writable()?;

        // So is a principal that may not change a password; each arm checks again once its transaction holds
        // the write lock, since a change may commit meanwhile.
        let principal = self.principal.current(&self.inner)?;

        match principal.as_ref() {
            Principal::Guest {
                ..
            } => Err(AdbError::PermissionDenied(String::from(
                "the guest user has no password to change",
            ))),
            Principal::Unrestricted => {
                // The secrets are minted, and the key derived from the password, before the transaction begins.
                let promotion = perm::store::Promotion::new(new_password)?;

                let txn = self.inner.begin_write()?;

                // Refused where another promotion protected the database since the check.
                let session = promotion.apply(&txn)?;

                // Through the database, which retires the caches of every table — each a-node that the promotion
                // sealed is read anew, with its seals and the ACL of the master —, and moves its principals on
                // to a new epoch, at which the master is current: every other handle of the database then acts as
                // its guest.
                let epoch = self.inner.commit_principals(txn)?;

                Ok(Self {
                    inner:     Arc::clone(&self.inner),
                    principal: Arc::new(PrincipalCell::new(Principal::User(Box::new(session)), epoch)),
                })
            }
            Principal::User(session) => {
                // The key is derived from the new password before the transaction begins.
                let entry = perm::store::KeyringEntry::wrap(new_password, session.key(), session.sign_seed())?;

                let txn = self.inner.begin_write()?;

                // A user removed since the check has no password left to change.
                self.principal.within(&self.inner, &txn)?;

                // A password changes no principal: the other handles of the user go on as they were.
                perm::store::change_user_password(&txn, session, entry)?;
                self.inner.commit_metadata(txn)?;

                Ok(self)
            }
        }
    }

    /// The name of the user this handle acts as: the authenticated user, `"guest"`
    /// on an unauthenticated protected database, or `None` when the database has no
    /// permission system.
    ///
    /// It follows the changes that the database makes: a renamed user reports its new name,
    /// a handle kept across the promotion of its database reports `"guest"`, as the guest it acts as,
    /// and a handle whose user was removed, the name it had.
    pub fn current_user(&self) -> Option<&str> {
        self.principal.latest(&self.inner).0.name()
    }

    /// The database's public verification key.
    ///
    /// A keyless guest verifies each value's signature with this key. It is public
    /// by nature, so it is safe to copy and share. Retrieve it from a *trusted*
    /// database — for example right after promoting one — save it out-of-band with
    /// [`PublicKey::write_key`], and later pin it with [`with_pubkey`](Self::with_pubkey),
    /// so a guest verifies against the trusted copy rather than the one in the file
    /// and thus detects a swap of the stored key.
    ///
    /// A default guest read is *not* trustworthy without this — see
    /// [`with_pubkey`](Self::with_pubkey). Errors with
    /// [`NoPermissions`](AdbError::NoPermissions) on a database with no permission
    /// system.
    ///
    /// ```
    /// # use arbordb::{ArborDb, perm::PublicKey};
    /// # fn main() -> arbordb::AdbResult<()> {
    /// let db = ArborDb::create_in_memory()?.change_password("master-pw")?;
    /// let key = db.pubkey()?;
    /// assert_eq!(key.as_bytes().len(), 32);
    /// assert_eq!(PublicKey::from_bytes(key.into_bytes()), key);
    /// # Ok(())
    /// # }
    /// ```
    pub fn pubkey(&self) -> AdbResult<PublicKey> {
        if !self.is_protected()? {
            return Err(AdbError::NoPermissions);
        }

        let txn = self.inner.begin_read()?.txn;

        Ok(PublicKey::from_bytes(perm::store::load_pubkey(&txn)?))
    }

    /// Returns a handle that verifies value signatures against `pubkey` — a trusted
    /// key obtained out-of-band — instead of the one stored in the database.
    ///
    /// This closes the one gap a keyless guest cannot otherwise close: an attacker
    /// who swaps the stored public key *and* re-signs a tampered value would fool a
    /// guest trusting the stored key, but not one pinned to the genuine key (the
    /// forged signatures no longer verify, so the read reports
    /// [`Tampered`](AdbError::Tampered)). Pinning is therefore **recommended before
    /// reading as a guest**; without it a guest read is not trustworthy, though the
    /// database remains fully write-protected either way (a guest cannot write).
    ///
    /// It applies to a guest handle: open a protected database without credentials,
    /// then pin. An authenticated user already verifies through its own integrity
    /// key (and detects a key swap at authentication), so it is not offered a pinned
    /// key — [`PermissionDenied`](AdbError::PermissionDenied); a database with no
    /// permission system errors with [`NoPermissions`](AdbError::NoPermissions).
    ///
    /// ```no_run
    /// # use arbordb::{ArborDb, perm::PublicKey};
    /// # fn main() -> arbordb::AdbResult<()> {
    /// // While the database is trusted, save its public key out-of-band.
    /// ArborDb::open_with_authentication("data.adb", "master", "pw")?
    ///     .pubkey()?
    ///     .write_key("trusted.pub")?;
    ///
    /// // Later, pin the trusted key so a guest detects a swap of the stored one.
    /// let trusted = PublicKey::read_key("trusted.pub")?;
    /// let guest = ArborDb::open("data.adb")?.with_pubkey(trusted)?;
    /// # let _ = guest;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_pubkey(self, pubkey: PublicKey) -> AdbResult<Self> {
        match self.principal.current(&self.inner)?.as_ref() {
            Principal::Guest {
                ..
            } => {}
            Principal::User(_) => {
                return Err(AdbError::PermissionDenied(String::from(
                    "an authenticated handle already verifies via its own key; pin only on a guest handle",
                )));
            }
            Principal::Unrestricted => return Err(AdbError::NoPermissions),
        }

        // A guest follows no change, so it is current at any epoch of the principals.
        let guest = Principal::guest(*pubkey.as_bytes());

        Ok(Self {
            principal: Arc::new(PrincipalCell::new(guest, self.inner.principals())),
            inner:     self.inner,
        })
    }

    /// The principal that `txn`, which renames a table or deletes it, acts as: the one current once it holds the write
    /// lock, so that no change to the users, the groups or the protection of the database commits before it ends.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) where a change committed
    /// since [`require_table_manager`](Self::require_table_manager) leaves it no right to.
    fn confirmed_table_manager(&self, txn: &WriteTransaction) -> AdbResult<Arc<Principal>> {
        let principal = self.principal.within(&self.inner, txn)?;
        principal.require_table_manager()?;

        Ok(principal)
    }

    /// Verifies the names that the database records of its tables, for a guest, which holds no key to check them with
    /// the rest of `$metadata`, as an authentication does. It fails with [`Tampered`](AdbError::Tampered)
    /// where they were altered outside the library.
    ///
    /// A guest does it once, under the key that it trusts: the engine keeps the file for this process, whose own
    /// changes seal the names again.
    fn verify_table_names(&self) -> AdbResult<()> {
        self.principal.latest(&self.inner).0.verify_table_names(|pubkey| {
            let txn = self.inner.begin_read()?.txn;

            perm::store::verify_table_names(&txn.open_table(engine::META_TABLE).engine()?, pubkey)
        })
    }

    /// Makes one change to the users or the groups of the database through `apply`, in one write transaction,
    /// as the administrator this handle acts as (the master user or a master-group member),
    /// whose session seals the change: [`PermissionDenied`](AdbError::PermissionDenied) for any other principal.
    ///
    /// The principal is checked before the transaction begins, so that a refusal never waits for the write lock,
    /// and confirmed once it holds it: an administrator that a change committed since the check demoted,
    /// or removed, administers nothing.
    ///
    /// The transaction commits through the database, which retires the caches of every table,
    /// so that no copy of an a-node that the change wrote outlives it,
    /// and moves the principals on to a new epoch, so that the change reaches every handle at its next transaction.
    /// A failure of `apply` drops the transaction, which then changes nothing.
    fn administer<T>(
        &self,
        apply: impl FnOnce(&WriteTransaction, &Principal, &Session) -> AdbResult<T>,
    ) -> AdbResult<T> {
        self.principal.current(&self.inner)?.administrator()?;

        let txn = self.inner.begin_write()?;

        let principal = self.principal.within(&self.inner, &txn)?;
        let session = principal.administrator()?;

        let applied = apply(&txn, &principal, session)?;
        self.inner.commit_principals(txn)?;

        Ok(applied)
    }

    /// Reads the users and the groups of the database through `list`, out of the `$metadata` of one snapshot,
    /// for a principal that may list them as of that snapshot, loaded again from that table where it must be:
    /// an administrator or a super-group member, [`PermissionDenied`](AdbError::PermissionDenied) for any other.
    fn listing<T>(
        &self,
        list: impl FnOnce(&ReadOnlyTable<&'static str, &'static [u8]>) -> AdbResult<T>,
    ) -> AdbResult<T> {
        let snapshot = self.inner.begin_read()?;
        let meta = snapshot.txn.open_table(engine::META_TABLE).engine()?;

        self.principal.at(snapshot.principals, &meta)?.require_lister()?;

        list(&meta)
    }

    /// Creates user `name` with `password`. When `create_group`, also creates a
    /// same-named group and adds the user to it. Administrators only.
    pub fn add_user(&self, name: &str, password: &str, create_group: bool) -> AdbResult<()> {
        // The key is derived from the password before the transaction begins: it takes a while, on purpose.
        // It wraps the secrets of the database, which every session holds, and no change to a principal changes.
        // The administrator is checked before the derivation, so that a refusal never waits for it;
        // `administer` checks again once its transaction holds the write lock, since a change may commit meanwhile.
        let entry = {
            let principal = self.principal.current(&self.inner)?;
            let session = principal.administrator()?;

            perm::store::KeyringEntry::wrap(password, session.key(), session.sign_seed())?
        };

        self.administer(|txn, _, session| perm::store::add_user(txn, session.key(), entry, name, create_group))
    }

    /// Creates an empty group `name`. Administrators only.
    pub fn add_group(&self, name: &str) -> AdbResult<()> {
        self.administer(|txn, _, session| perm::store::add_group(txn, session.key(), name))
    }

    /// Renames a user. The built-in master and guest users cannot be renamed.
    /// Administrators only.
    pub fn rename_user(&self, old: &str, new: &str) -> AdbResult<()> {
        self.administer(|txn, _, session| perm::store::rename_user(txn, session.key(), old, new))
    }

    /// Renames a group. The built-in master and super groups cannot be renamed.
    /// Administrators only.
    pub fn rename_group(&self, old: &str, new: &str) -> AdbResult<()> {
        self.administer(|txn, _, session| perm::store::rename_group(txn, session.key(), old, new))
    }

    /// Adds `user` to `group`. The frozen guest user cannot be assigned to any group.
    /// Administrators only.
    pub fn assign_user_to_group(&self, user: &str, group: &str) -> AdbResult<()> {
        self.administer(|txn, _, session| perm::store::assign(txn, session.key(), user, group))
    }

    /// Removes `user` from `group`. Administrators only.
    pub fn remove_user_from_group(&self, user: &str, group: &str) -> AdbResult<()> {
        self.administer(|txn, _, session| perm::store::unassign(txn, session.key(), user, group))
    }

    /// The names of every user, sorted. Administrators and super-group members.
    pub fn list_users(&self) -> AdbResult<Vec<String>> {
        self.listing(perm::store::list_users)
    }

    /// The names of every group, sorted. Administrators and super-group members.
    pub fn list_groups(&self) -> AdbResult<Vec<String>> {
        self.listing(perm::store::list_groups)
    }

    /// The groups `user` belongs to, sorted. Administrators and super-group members.
    pub fn user_groups(&self, user: &str) -> AdbResult<Vec<String>> {
        self.listing(|meta| perm::store::user_groups(meta, user))
    }

    /// The members of `group`, sorted. Administrators and super-group members.
    pub fn group_members(&self, group: &str) -> AdbResult<Vec<String>> {
        self.listing(|meta| perm::store::group_members(meta, group))
    }

    /// Removes a group: unassigns it from every user and takes it out of the ACL of every a-node that names it,
    /// whose integrity tags it seals again, since they bind the ACL.
    /// The built-in master and super groups cannot be removed. Administrators only.
    ///
    /// It verifies each of those a-nodes before it seals it again, as a change of its ACL through
    /// [`WriteTxn::del_group`](crate::txn::WriteTxn::del_group) does: where one was altered outside the library,
    /// it fails with [`Tampered`](AdbError::Tampered), and changes nothing.
    pub fn remove_group(&self, name: &str) -> AdbResult<()> {
        self.administer(|txn, _, session| perm::store::remove_group(txn, session, name))
    }

    /// Removes a user together with **every value it owns**, so nothing is left
    /// orphaned. The built-in master and guest users cannot be removed. Administrators
    /// only (a master-group member may remove their own account).
    ///
    /// A directory the user owns goes whole, with what others own in it.
    /// Each value it removes leaves the indexes of its table, as one that [`WriteTxn::rm`](crate::txn::WriteTxn::rm)
    /// removes does: a unique index no longer holds the values of a removed one taken.
    pub fn remove_user(&self, name: &str) -> AdbResult<()> {
        self.administer(|txn, principal, session| {
            let (uid, names) = {
                let meta = txn.open_table(engine::META_TABLE).engine()?;

                (perm::store::uid_of(&meta, name)?, TableNames::load(&meta)?)
            };
            let uid = uid.ok_or_else(|| AdbError::CannotAccess(format!("no user named '{name}'")))?;

            if uid == MASTER_UID || uid == GUEST_UID {
                return Err(AdbError::PermissionDenied(format!(
                    "the built-in user '{name}' cannot be removed"
                )));
            }

            // The user tables to sweep for values this user owns, as the transaction sees them.
            let tables = tables::list(txn.list_tables().engine()?, &names)?;

            // Reap the owned values in every table, taking them out of its indexes, then drop the record.
            for (id, name) in &tables {
                let table = TableRef {
                    id,
                    name,
                };

                crate::txn::reap_owned_in(txn, &self.inner, table, uid, principal)?;
            }

            let mut meta = txn.open_table(engine::META_TABLE).engine()?;
            perm::store::forget_user(&mut meta, session.key(), uid)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        collections::BTreeMap,
        io::{self, ErrorKind},
        panic::{self, AssertUnwindSafe},
        sync::{
            atomic::{AtomicI64, Ordering},
            Mutex,
            OnceLock,
            Weak,
        },
        thread,
    };

    use redb::{backends::InMemoryBackend, BackendError, Builder, Database, StorageBackend, WriteTransaction};

    use super::*;
    use crate::{
        data::Scalar,
        index::{AIndexed, IndexColumn, IndexDef},
        path::VPath,
        Durability,
        Value,
    };

    /// A storage in memory that notes, each time a commit syncs it,
    /// whether its database is marked as one that holds an index.
    #[derive(Debug)]
    struct Watched {
        /// The storage.
        memory: InMemoryBackend,
        /// What it notes, shared with the test.
        notes:  Arc<Notes>,
    }

    /// What a [`Watched`] storage notes.
    #[derive(Debug, Default)]
    struct Notes {
        /// The database that the storage holds, once it is open.
        database: OnceLock<Weak<DbInner>>,
        /// Whether the database was marked, at each sync since the last [`take`](Self::take).
        marked:   Mutex<Vec<bool>>,
    }

    impl Notes {
        /// Whether the database was marked at the syncs since the last call: one answer for those in a row that agree.
        fn take(&self) -> Vec<bool> {
            let mut marked = std::mem::take(&mut *self.marked.lock().unwrap());
            marked.dedup();

            marked
        }
    }

    impl StorageBackend for Watched {
        fn len(&self) -> Result<u64, BackendError> {
            self.memory.len()
        }

        fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
            self.memory.read(offset, out)
        }

        fn set_len(&self, len: u64) -> Result<(), BackendError> {
            self.memory.set_len(len)
        }

        fn sync_data(&self) -> Result<(), BackendError> {
            if let Some(database) = self.notes.database.get().and_then(Weak::upgrade) {
                self.notes.marked.lock().unwrap().push(database.has_any_index());
            }

            self.memory.sync_data()
        }

        fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
            self.memory.write(offset, data)
        }
    }

    /// A disk that holds the file of one database, in memory.
    #[derive(Debug)]
    struct Disk {
        /// The file.
        file:    Mutex<Vec<u8>>,
        /// What a crash would leave of it: the file as the last sync found it.
        synced:  Mutex<Vec<u8>>,
        /// How long the file may be.
        room:    AtomicU64,
        /// How many more times the disk writes the file, sizes it or syncs it, before it fails each time.
        changes: AtomicI64,
        /// Whether it panics as the engine writes the file.
        panics:  AtomicBool,
    }

    impl Disk {
        /// A disk that holds `file`, and has room for whatever the engine asks for.
        fn new(file: Vec<u8>) -> Arc<Self> {
            Arc::new(Self {
                file:    Mutex::new(file.clone()),
                synced:  Mutex::new(file),
                room:    AtomicU64::new(u64::MAX),
                changes: AtomicI64::new(i64::MAX),
                panics:  AtomicBool::new(false),
            })
        }

        /// The disk as a crash would leave it now.
        fn after_a_crash(&self) -> Arc<Self> {
            Self::new(self.synced.lock().unwrap().clone())
        }

        /// Leaves the disk no room but that of its file as it is now.
        fn fill(&self) {
            let length = self.file.lock().unwrap().len();

            self.room.store(length as u64, Ordering::Relaxed);
        }

        /// Counts one more change of the file, or fails it once the disk made as many as it may.
        fn change(&self) -> Result<(), BackendError> {
            if self.changes.fetch_sub(1, Ordering::Relaxed) <= 0 {
                return Err(BackendError::Io(io::Error::other("the disk is gone")));
            }

            Ok(())
        }

        /// Has the engine panic in the middle of `commit`, as it writes the file.
        /// It does so nowhere else, where the store of a value may already have it size the file, and sync it.
        #[track_caller]
        fn panic_in(&self, commit: impl FnOnce() -> AdbResult<()>) {
            self.panics.store(true, Ordering::Relaxed);
            let committed = panic::catch_unwind(AssertUnwindSafe(commit));
            assert!(committed.is_err(), "the commit wrote nothing");

            self.panics.store(false, Ordering::Relaxed);
        }

        /// Opens the database that the disk holds, or creates one there.
        fn open(self: &Arc<Self>) -> ArborDb {
            self.open_by(&Database::builder())
        }

        /// Opens it as [`open`](Self::open) does, by `builder`.
        fn open_by(self: &Arc<Self>, builder: &Builder) -> ArborDb {
            let storage = Mounted(Arc::clone(self));

            wrap(builder.create_with_backend(storage).unwrap())
        }
    }

    /// The storage of the engine on a [`Disk`].
    #[derive(Debug)]
    struct Mounted(Arc<Disk>);

    impl StorageBackend for Mounted {
        fn len(&self) -> Result<u64, BackendError> {
            Ok(self.0.file.lock().unwrap().len() as u64)
        }

        fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
            let start = offset as usize;
            out.copy_from_slice(&self.0.file.lock().unwrap()[start..start + out.len()]);

            Ok(())
        }

        fn set_len(&self, len: u64) -> Result<(), BackendError> {
            if len > self.0.room.load(Ordering::Relaxed) {
                return Err(BackendError::Io(io::Error::from(ErrorKind::StorageFull)));
            }

            self.0.change()?;

            self.0.file.lock().unwrap().resize(len as usize, 0);

            Ok(())
        }

        fn sync_data(&self) -> Result<(), BackendError> {
            self.0.change()?;

            let file = self.0.file.lock().unwrap();
            self.0.synced.lock().unwrap().clone_from(&file);

            Ok(())
        }

        fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
            assert!(!self.0.panics.load(Ordering::Relaxed), "the disk is gone");

            self.0.change()?;

            let start = offset as usize;
            self.0.file.lock().unwrap()[start..start + data.len()].copy_from_slice(data);

            Ok(())
        }
    }

    /// The database that the engine holds as `db`, in a storage of the test.
    fn wrap(db: Database) -> ArborDb {
        let engine = EngineDb::Writable {
            db,
            file: None,
        };

        ArborDb::wrap(engine, Settings::default()).unwrap()
    }

    /// The text `n`, of some ten kilobytes: a few of them fill a [`Disk`].
    fn text(n: usize) -> String {
        format!("text {n}, ").repeat(1_000)
    }

    /// A database in a [`Watched`] storage, with what the storage notes.
    fn watched_db() -> (ArborDb, Arc<Notes>) {
        let notes = Arc::<Notes>::default();
        let storage = Watched {
            memory: InMemoryBackend::new(),
            notes:  Arc::clone(&notes),
        };

        let db = wrap(Database::builder().create_with_backend(storage).unwrap());
        notes.database.set(Arc::downgrade(&db.inner)).unwrap();

        (db, notes)
    }

    /// The index `by_age` over the users that `pattern` selects.
    fn by_age(pattern: &str, unique: bool) -> IndexDef {
        let columns = vec![IndexColumn::asc(VPath::root().child_name("age"))];

        IndexDef::new(String::from("by_age"), String::from(pattern), columns, unique)
    }

    /// A type that declares the index [`by_age`].
    struct User;

    impl AIndexed for User {
        fn index_defs(pattern: &str) -> Vec<IndexDef> {
            vec![by_age(pattern, false)]
        }
    }

    /// A call that registers the index of a table.
    type Registration = fn(&Table) -> AdbResult<()>;

    /// Makes `call` on another thread, and hands `write` the write transaction of `db` that the call waits for,
    /// once it does. Returns the answer of the call.
    fn while_it_waits<T: Send>(
        db: &ArborDb,
        write: impl FnOnce(WriteTransaction),
        call: impl FnOnce() -> T + Send,
    ) -> T {
        let txn = db.inner.begin_write().unwrap();

        thread::scope(|scope| {
            let answer = scope.spawn(call);
            while !db.inner.has_a_writer_that_waits() {
                thread::yield_now();
            }

            write(txn);
            answer.join().unwrap()
        })
    }

    #[test]
    fn open_table_rejects_empty_and_reserved_names() {
        let db = ArborDb::create_in_memory().unwrap();

        // The empty name and any `$`-prefixed name are rejected; a plain name is fine.
        assert_matches!(db.open_table("").map(drop), Err(AdbError::InvalidTableName(_)));
        assert_matches!(db.open_table("$metadata").map(drop), Err(AdbError::InvalidTableName(_)));
        assert_matches!(db.open_table("$inodes").map(drop), Err(AdbError::InvalidTableName(_)));
        assert_matches!(db.open_table("$anything").map(drop), Err(AdbError::InvalidTableName(_)));
        assert!(db.open_table("users").is_ok());
    }

    #[test]
    fn list_tables_reports_written_user_tables_only() {
        let db = ArborDb::create_in_memory().unwrap();

        // A fresh database exposes no user tables — the reserved `$metadata` table
        // is present but filtered out.
        assert!(db.list_tables().unwrap().is_empty());

        // A table opened but never written to is not materialized yet.
        let _pending = db.open_table("pending").unwrap();
        assert!(db.list_tables().unwrap().is_empty());

        // Two written tables show up in sorted order, without the reserved tables.
        for name in ["zeta", "alpha"] {
            let table = db.open_table(name).unwrap();
            let w = table.write().unwrap();
            w.store_value("k", &Value::Leaf(Scalar::I64(1))).unwrap();
            w.commit().unwrap();
        }

        assert_eq!(db.list_tables().unwrap(), vec!["alpha", "zeta"]);
    }

    #[test]
    fn a_database_opened_read_only_reads_and_records_no_access_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.redb");

        {
            let db = ArborDb::create(&path).unwrap();
            let w = db.open_table("t").unwrap().write().unwrap();
            w.store_value("note", &Value::Leaf(Scalar::I64(1))).unwrap();
            w.commit().unwrap();
        }

        // The engine's read-only database, as `open` opens it where the system refuses to let the process write it.
        let engine = EngineDb::ReadOnly(redb::ReadOnlyDatabase::open(&path).unwrap());
        let db = ArborDb::wrap(engine, Settings::default()).unwrap();
        let table = db.open_table("t").unwrap();
        assert!(db.is_readonly());

        // The read buffers no access time: no commit nor flush could ever persist it.
        let read = table.read().unwrap().load_value("note").unwrap();
        assert_eq!(read, Some(Value::Leaf(Scalar::I64(1))));

        #[cfg(feature = "entry-timestamps")]
        assert!(db.inner.drain_access_log().is_empty());

        let refused = table.write();
        assert_matches!(refused.map(drop), Err(AdbError::PermissionDenied(_)));
    }

    #[test]
    fn a_compaction_that_the_disk_has_no_room_for_loses_nothing() {
        /// How many texts the database holds.
        const TEXTS: usize = 40;

        let disk = Disk::new(Vec::new());
        let db = disk.open();
        let table = db.open_table("t").unwrap();

        let w = table.write().unwrap();
        for n in 0..TEXTS {
            w.store(format!("texts/{n}"), &text(n)).unwrap();
        }
        w.commit().unwrap();

        // The file has no free space left once it is compact, so that another compaction makes it grow first.
        db.compact().unwrap();
        disk.fill();
        assert_matches!(db.compact(), Err(AdbError::Io(error)) if error.kind() == ErrorKind::StorageFull);

        // The database then refuses every write, whatever room the disk has again.
        // A read finds what it would find otherwise, or fails.
        disk.room.store(u64::MAX, Ordering::Relaxed);
        assert_matches!(table.write().map(drop), Err(AdbError::ReopenRequired));
        assert_matches!(db.compact(), Err(AdbError::ReopenRequired));

        // Opened again, it holds every text, and compacts.
        drop((db, table));
        let db = disk.open();
        db.compact().unwrap();

        let r = db.open_table("t").unwrap().read().unwrap();
        for n in 0..TEXTS {
            assert_eq!(r.load(format!("texts/{n}")).unwrap(), Some(text(n)));
        }
    }

    #[test]
    fn a_commit_that_the_disk_has_no_room_for_stops_the_database_until_it_is_opened_again() {
        let disk = Disk::new(Vec::new());

        // With no cache, the engine reads each page from the disk.
        let db = disk.open_by(Database::builder().set_cache_size(0));
        let table = db.open_table("t").unwrap();

        let commit = |n: usize| {
            let w = table.write()?;
            w.store(format!("texts/{n}"), &text(n))?;

            w.commit()
        };

        commit(0).unwrap();
        disk.fill();
        let (failed, error) = (1..).find_map(|n| commit(n).err().map(|error| (n, error))).unwrap();
        assert_matches!(error, AdbError::Io(error) if error.kind() == ErrorKind::StorageFull);

        // Whatever room the disk has again, each call that needs it asks for the database to be opened again.
        disk.room.store(u64::MAX, Ordering::Relaxed);
        for _ in 0..2 {
            assert_matches!(commit(failed), Err(AdbError::ReopenRequired));

            let read = table.read().and_then(|r| r.load::<String>("texts/0"));
            assert_matches!(read, Err(AdbError::ReopenRequired));
        }

        // Opened again, it holds each commit that succeeded.
        drop((db, table));
        let r = disk.open().open_table("t").unwrap().read().unwrap();
        for n in 0..failed {
            assert_eq!(r.load(format!("texts/{n}")).unwrap(), Some(text(n)));
        }
    }

    #[test]
    fn a_commit_that_failed_is_there_whole_or_not_at_all_once_the_database_is_open_again() {
        let (mut kept, mut lost) = (0, 0);

        // Whichever change of the file fails, until the commit has all those that it asks for.
        for changes in 0.. {
            let disk = Disk::new(Vec::new());
            let table = disk.open().open_table("t").unwrap();

            let w = table.write().unwrap();
            w.store("text", &text(0)).unwrap();
            w.store("copy", &text(0)).unwrap();
            disk.changes.store(changes, Ordering::Relaxed);
            let committed = w.commit();

            drop(table);
            disk.changes.store(i64::MAX, Ordering::Relaxed);
            let r = disk.open().open_table("t").unwrap().read().unwrap();
            let held = ["text", "copy"].map(|path| r.load::<String>(path).unwrap());
            let whole = [Some(text(0)), Some(text(0))];

            let Err(error) = committed else {
                assert_eq!(held, whole);
                break;
            };

            // The caller cannot tell one from the other: the error is the same.
            assert_matches!(error, AdbError::Io(_), "after {changes} changes");
            if held == whole {
                kept += 1;
            } else {
                assert_eq!(held, [None, None]);
                lost += 1;
            }
        }

        assert!(kept > 0 && lost > 0, "{kept} kept, {lost} lost");
    }

    /// The commit holds locks of the database as it panics: each call that needs one of them fails.
    #[test]
    fn a_commit_that_panics_stops_the_database_until_it_is_opened_again() {
        /// A call that commits.
        type Commit = fn(&ArborDb, &Table) -> AdbResult<()>;

        fn store(table: &Table, path: &str) -> AdbResult<()> {
            let w = table.write()?;
            w.store(path, &text(0))?;

            w.commit()
        }

        // A deletion holds the lock of the tables as well.
        let commits: [(&str, Commit); 2] = [
            ("a store", |_, table| store(table, "other")),
            ("a deletion", |db, _| db.delete_table("gone").map(drop)),
        ];

        for (of, commit) in commits {
            let disk = Disk::new(Vec::new());
            let db = disk.open();
            let table = db.open_table("t").unwrap();
            for table in [&table, &db.open_table("gone").unwrap()] {
                store(table, "text").unwrap();
            }

            disk.panic_in(|| commit(&db, &table));

            // The disk is there again, and changes nothing about it.
            let calls = [
                ("read", table.read().map(drop)),
                ("write", table.write().map(drop)),
                ("open_table", db.open_table("new").map(drop)),
                ("list_tables", db.list_tables().map(drop)),
                ("rename_table", db.rename_table("t", "u")),
                ("compact", db.compact().map(drop)),
            ];
            for (call, answer) in calls {
                assert_matches!(answer, Err(AdbError::ReopenRequired), "{call} after {of}");
            }

            // Opened again, it holds each commit that succeeded.
            drop((db, table));
            let r = disk.open().open_table("t").unwrap().read().unwrap();
            assert_eq!(r.load("text").unwrap(), Some(text(0)), "{of}");
        }
    }

    #[test]
    fn a_call_that_waits_for_a_commit_that_panics_asks_for_the_database_to_be_opened_again() {
        let disk = Disk::new(Vec::new());
        let db = disk.open();
        let table = db.open_table("t").unwrap();

        let panicking = |txn: WriteTransaction| {
            let target = db.inner.target(&txn, &db.inner.binding("t").unwrap()).unwrap();
            drop(target.open(&txn).unwrap());

            disk.panic_in(|| db.inner.commit(txn, &target));
        };

        let waiting = while_it_waits(&db, panicking, || table.write().map(drop));
        assert_matches!(waiting, Err(AdbError::ReopenRequired));
    }

    #[test]
    fn a_compaction_makes_every_commit_before_it_durable() {
        let disk = Disk::new(Vec::new());
        let db = disk.open();
        let table = db.open_table("t").unwrap();

        // What a crash would leave of the note.
        let left = || {
            let table = disk.after_a_crash().open().open_table("t").unwrap();

            table.read().unwrap().load::<i64>("note").unwrap()
        };

        let w = table.write().unwrap().with_durability(Durability::None);
        w.store::<i64>("note", &1).unwrap();
        w.commit().unwrap();
        assert_eq!(left(), None);

        db.compact().unwrap();
        assert_eq!(left(), Some(1));
    }

    #[test]
    fn the_registration_of_an_index_marks_its_database_before_it_commits() {
        // Each call that registers an index.
        let registrations: [(&str, Registration); 4] = [
            ("create_index", |table| table.create_index(&by_age("*", false))),
            ("ensure_index", |table| table.ensure_index(&by_age("*", false))),
            ("create_indexes", |table| table.create_indexes::<User>("*")),
            ("ensure_indexes", |table| table.ensure_indexes::<User>("*")),
        ];

        for (call, register) in registrations {
            let (db, notes) = watched_db();
            let table = db.open_table("t").unwrap();

            // Two users of one age, stored where there is no index.
            let w = table.write().unwrap();
            for name in ["ann", "bob"] {
                w.store(name, &BTreeMap::from([(String::from("age"), 30_i64)])).unwrap();
            }
            w.commit().unwrap();
            assert_eq!(notes.take(), [false], "{call}");

            // A registration that fails before it commits, as that of a unique index over them, leaves no mark.
            let refused = table.create_index(&by_age("*", true));
            assert_matches!(refused, Err(AdbError::UniqueViolation { .. }), "{call}");
            assert!(!db.inner.has_any_index(), "{call}");

            // The commit of one that succeeds finds the mark, and so does the writer that it lets in.
            register(&table).unwrap();
            assert_eq!(notes.take(), [true], "{call}");
        }
    }

    /// A call finds its table, then waits for the writer that lives, which may delete the table meanwhile,
    /// or create another one: the call goes by what that writer leaves.
    #[test]
    fn a_call_that_waits_for_a_writer_finds_the_tables_that_the_writer_leaves() {
        /// What a call answers, on a database that holds the table `users` alone, once the writer that it waits for
        /// made `change`: the database then holds the tables `left`, and the call adds none.
        fn after(
            change: fn(&ArborDb, WriteTransaction),
            left: &[&str],
            call: impl FnOnce(&ArborDb, &Table) -> AdbResult<()> + Send,
        ) -> AdbResult<()> {
            let db = ArborDb::create_in_memory().unwrap();
            let table = db.open_table("users").unwrap();
            table.create_index(&by_age("*", false)).unwrap();

            let answer = while_it_waits(&db, |txn| change(&db, txn), || call(&db, &table));
            assert_eq!(db.list_tables().unwrap(), left);

            answer
        }

        let deleted = |db: &ArborDb, txn: WriteTransaction| {
            tables::delete(&txn, "users").unwrap();
            db.inner.commit_deletion(txn, "users").unwrap();
        };
        for (call, answer) in [
            ("write", after(deleted, &[], |_, table| table.write().map(drop))),
            (
                "create_index",
                after(deleted, &[], |_, table| table.create_index(&by_age("*", false))),
            ),
            (
                "ensure_indexes",
                after(deleted, &[], |_, table| table.ensure_indexes::<User>("*")),
            ),
            (
                "delete_index",
                after(deleted, &[], |_, table| table.delete_index("by_age").map(drop)),
            ),
            (
                "repair_index",
                after(deleted, &[], |_, table| table.repair_index("by_age").map(drop)),
            ),
            (
                "rename_table",
                after(deleted, &[], |db, _| db.rename_table("users", "people")),
            ),
        ] {
            assert_matches!(answer, Err(AdbError::TableNotFound { table }) if table == "users", "{call}");
        }

        let answer = after(deleted, &[], |db, _| {
            assert!(!db.delete_table("users")?);

            Ok(())
        });
        assert_matches!(answer, Ok(()));

        let created = |db: &ArborDb, txn: WriteTransaction| {
            let target = db.inner.target(&txn, &db.inner.binding("people").unwrap()).unwrap();
            drop(target.open(&txn).unwrap());
            db.inner.commit(txn, &target).unwrap();
        };
        assert_matches!(
            after(created, &["people", "users"], |db, _| db.rename_table("users", "people")),
            Err(AdbError::TableExists { table }) if table == "people"
        );
    }

    /// It checks its principal before it waits, so that a refusal never does, and again once it holds the write lock.
    #[cfg(feature = "permissions")]
    #[test]
    fn a_user_demoted_while_it_waits_for_a_writer_changes_no_table() {
        /// A call that renames a table, or deletes it.
        type Change = fn(&ArborDb) -> AdbResult<()>;

        let guest = ArborDb::create_in_memory().unwrap();
        let master = guest.clone().change_password("m").unwrap();
        master.add_user("root", "r", false).unwrap();
        let root = guest.with_authentication("root", "r").unwrap();

        let w = master.open_table("users").unwrap().write().unwrap();
        w.store("ann", &41_i64).unwrap();
        w.commit().unwrap();

        let demote = |txn: WriteTransaction| {
            let principal = master.principal.current(&master.inner).unwrap();
            let key = principal.administrator().unwrap().key();

            perm::store::unassign(&txn, key, "root", "master").unwrap();
            master.inner.commit_principals(txn).unwrap();
        };

        let changes: [(&str, Change); 2] = [
            ("rename_table", |db| db.rename_table("users", "people")),
            ("delete_table", |db| db.delete_table("users").map(drop)),
        ];
        for (call, change) in changes {
            master.assign_user_to_group("root", "master").unwrap();

            let answer = while_it_waits(&root, demote, || change(&root));
            assert_matches!(answer, Err(AdbError::PermissionDenied(_)), "{call}");
        }

        assert_eq!(master.list_tables().unwrap(), ["users"]);
    }
}
