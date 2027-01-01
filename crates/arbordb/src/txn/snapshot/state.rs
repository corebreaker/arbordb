//! [`SnapshotState`]: what the tables of a snapshot share.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[cfg(feature = "permissions")]
use std::sync::OnceLock;

use redb::ReadTransaction;
use smol_str::SmolStr;

#[cfg(feature = "permissions")]
use redb::ReadOnlyTable;

use super::TableReads;

use crate::{
    db::{DbInner, Snapshot},
    engine::{data_def, open_existing, EngineResult, META_TABLE},
    error::AdbResult,
    tables::TableNames,
    txn::lock::lock,
};

#[cfg(feature = "permissions")]
use crate::{inode::INODES_TABLE, perm::Principal};

/// What the tables of a snapshot share: one version of the database, as one principal reads it.
///
/// It must stay the last field of whatever holds it beside what reads this snapshot, for the reason
/// that [`inner`](Self::inner) tells.
pub(in crate::txn) struct SnapshotState {
    /// The underlying engine read snapshot.
    pub(super) txn:        ReadTransaction,
    /// The generation captured at snapshot start, tagging cache lookups.
    pub(super) generation: u64,
    /// What the snapshot keeps of each table that a link led it to, by identifier.
    linked:                Mutex<BTreeMap<SmolStr, Arc<TableReads>>>,

    /// The identity this snapshot reads as; drives ACL enforcement on a protected DB.
    #[cfg(feature = "permissions")]
    pub(super) principal: Arc<Principal>,

    /// The `$inodes` table handle, opened lazily and memoised for the snapshot (like
    /// [`data_table`](TableReads::data_table)) so a protected read opens it at most once.
    #[cfg(feature = "permissions")]
    inodes_table: OnceLock<Option<ReadOnlyTable<&'static [u8], &'static [u8]>>>,

    /// The database-wide shared state, which keeps the database open for as long as this snapshot lives,
    /// even once every handle of it is gone.
    ///
    /// It must stay the last field, since fields are dropped in the order of their declaration.
    /// The engine closes the database once nothing holds this state any more:
    /// what then still reads this snapshot, its transaction or a table that it opened,
    /// would keep in the file the room of every value removed since the snapshot began.
    pub(super) inner: Arc<DbInner>,
}

impl SnapshotState {
    /// The state of `snapshot`, begun on the database `inner`, which has read nothing yet.
    pub(in crate::txn) fn new(
        snapshot: Snapshot,
        inner: Arc<DbInner>,
        #[cfg(feature = "permissions")] principal: Arc<Principal>,
    ) -> Self {
        Self {
            txn: snapshot.txn,
            generation: snapshot.generation,
            linked: Mutex::new(BTreeMap::new()),
            #[cfg(feature = "permissions")]
            principal,
            #[cfg(feature = "permissions")]
            inodes_table: OnceLock::new(),
            inner,
        }
    }

    /// What this snapshot keeps of the table whose identifier is `id`, for a read to find there what a link leads to,
    /// or `None` where the version that it reads holds no such table, as once it was deleted.
    /// Of one that a later version created, it may answer either: a read by a link finds nothing there.
    pub(in crate::txn) fn linked(&self, id: &str) -> AdbResult<Option<Arc<TableReads>>> {
        let known = lock(&self.linked).get(id).map(Arc::clone);
        if known.is_some() {
            return Ok(known);
        }

        let table = self.inner.linked_table(&self.txn, id)?;

        Ok(table.map(|table| self.keep(id, TableReads::new(table))))
    }

    /// Keeps `reads` for the table whose identifier is `id`, and returns it, or what another thread kept there first:
    /// they share it, since this snapshot deposits as it ends what is recorded in the one that it keeps, and no other.
    fn keep(&self, id: &str, reads: TableReads) -> Arc<TableReads> {
        let mut linked = lock(&self.linked);
        let kept = linked.entry(SmolStr::new(id)).or_insert_with(|| Arc::new(reads));

        Arc::clone(kept)
    }

    /// The name that the table whose identifier is `id` has in this version of the database,
    /// or `None` where it holds no such table.
    pub(in crate::txn) fn name_of_table(&self, id: &str) -> AdbResult<Option<String>> {
        match open_existing(&self.txn, data_def(id))? {
            Some(_) => self.name_of_held(id).map(Some),
            None => Ok(None),
        }
    }

    /// The name that the table whose identifier is `id` has in this version of the database, which holds it.
    pub(super) fn name_of_held(&self, id: &str) -> AdbResult<String> {
        // The state of the table tells its last name, which it may have taken since the snapshot began.
        let names = TableNames::load(&self.txn.open_table(META_TABLE).engine()?)?;

        Ok(names.name_of(id).to_string())
    }

    /// Deposits the access times that this snapshot, about to end, recorded in the table of `reads`
    /// into the database-wide log, to be persisted on the next committed write or explicit flush.
    #[cfg(feature = "entry-timestamps")]
    pub(in crate::txn) fn deposit_accesses(&self, reads: &TableReads) {
        self.inner.deposit_access(reads.table.id(), reads.take_accesses());
    }

    /// The per-a-node metadata table, opened lazily on first protected access and
    /// memoised for the snapshot. `None` if it does not exist yet (a database with no
    /// `$inodes` has no ACLs — every a-node reads as `None`).
    #[cfg(feature = "permissions")]
    pub(super) fn inodes(&self) -> AdbResult<Option<&ReadOnlyTable<&'static [u8], &'static [u8]>>> {
        if let Some(slot) = self.inodes_table.get() {
            return Ok(slot.as_ref());
        }

        let opened = open_existing(&self.txn, INODES_TABLE)?;

        let _ = self.inodes_table.set(opened);

        Ok(self
            .inodes_table
            .get()
            .expect("the inode table slot was just set")
            .as_ref())
    }
}

#[cfg(feature = "entry-timestamps")]
impl Drop for SnapshotState {
    /// Deposits the access times that this snapshot recorded in each table that a link led it to.
    fn drop(&mut self) {
        for reads in lock(&self.linked).values() {
            self.deposit_accesses(reads);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::TableReads;
    use crate::{txn::ReadTxn, ArborDb, FKey};

    #[test]
    fn a_link_reads_through_the_caches_of_the_table_that_it_leads_to() {
        let db = ArborDb::create_in_memory().unwrap();
        let [users, pets] = ["users", "pets"].map(|name| db.open_table(name).unwrap());

        let w = users.write().unwrap();
        w.store("ann", &41_i64).unwrap();
        let ann: FKey<i64> = w.link("ann").unwrap().unwrap();
        w.commit().unwrap();

        // Whether a snapshot that follows the link twice opens the table of its value.
        let opens = |r: ReadTxn| {
            for _ in 0..2 {
                assert_eq!(r.follow(&ann).unwrap(), 41);
            }

            r.own_table().snapshot.linked("users").unwrap().unwrap().has_opened()
        };

        // The first one leaves there a copy of the entry, alone, since a key leads straight to it.
        assert!(opens(pets.read().unwrap()));
        assert_eq!(users.read().unwrap().own_table().cache().blob_usage().0, 1);
        assert!(!opens(pets.read().unwrap()));

        // So does a read of the table itself.
        let w = pets.write().unwrap();
        w.store("rex", &ann).unwrap();
        w.commit().unwrap();
        assert_eq!(users.read().unwrap().load("ann").unwrap(), Some(41_i64));
        assert!(!opens(pets.read().unwrap()));
    }

    /// The first link that leads to a table lets the next ones find it by its identifier alone,
    /// with no look at the names of the tables: even in a snapshot older than a rename, whose name leads to none.
    #[test]
    fn each_link_finds_the_table_that_the_first_one_found_whatever_its_name_became() {
        let db = ArborDb::create_in_memory().unwrap();
        let [users, pets] = ["users", "pets"].map(|name| db.open_table(name).unwrap());

        let w = users.write().unwrap();
        w.store("ann", &41_i64).unwrap();
        w.commit().unwrap();

        let found = |r: &ReadTxn| Arc::clone(&r.own_table().snapshot.linked("users").unwrap().unwrap().table);
        let older = pets.read().unwrap();
        let first = found(&pets.read().unwrap());

        db.rename_table("users", "people").unwrap();
        assert!(Arc::ptr_eq(&first, &found(&older)));
        assert!(Arc::ptr_eq(&first, &found(&pets.read().unwrap())));
    }

    /// Two threads may each follow a first link to a table at once: neither loses what the other records there.
    #[test]
    fn a_snapshot_keeps_one_state_of_a_table_whatever_the_threads_that_reach_it_at_once() {
        let db = ArborDb::create_in_memory().unwrap();
        let r = db.open_table("pets").unwrap().read().unwrap();

        let [first, second] = [(); 2].map(|()| {
            let own = r.own_table();

            own.snapshot
                .keep("users", TableReads::new(Arc::clone(&own.reads.table)))
        });

        assert!(Arc::ptr_eq(&first, &second));
    }
}
