//! [`Target`]: the table that a write transaction writes.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use redb::{Table, WriteTransaction};

use super::{functions::record, Binding, TableNames, TableState};
use crate::{
    engine::{data_def, EngineResult, EntryBytes, META_TABLE},
    error::AdbResult,
};

#[cfg(feature = "entry-timestamps")]
use super::TableRef;

#[cfg(feature = "permissions")]
use crate::perm::Principal;

/// The table that a write transaction writes: one of the database, or one that it creates.
pub(crate) struct Target {
    /// The table. No other transaction knows of one that this transaction creates, until it commits.
    table: Arc<TableState>,
    /// What the commit has lead to the table, where no table had its name as the transaction began.
    fresh: Option<Fresh>,
}

/// A table that a write transaction may create.
struct Fresh {
    /// The binding of its name, which leads to no table yet.
    binding: Arc<Binding>,
    /// Whether the transaction opened it, even to read it: the engine then creates it as the transaction commits.
    opened:  AtomicBool,
}

impl Target {
    /// The target of a transaction that writes `table`, one of the database.
    pub(crate) fn existing(table: Arc<TableState>) -> Self {
        Self {
            table,
            fresh: None,
        }
    }

    /// The target of a transaction that may create `table`, for `binding`, which leads to none, to lead to it.
    pub(crate) fn fresh(table: Arc<TableState>, binding: Arc<Binding>) -> Self {
        Self {
            table,
            fresh: Some(Fresh {
                binding,
                opened: AtomicBool::new(false),
            }),
        }
    }

    /// The identifier of the table.
    pub(crate) fn id(&self) -> &str {
        self.table.id()
    }

    /// The name of the table.
    pub(crate) fn name(&self) -> &str {
        self.table.name()
    }

    /// The table, as what writes it takes it.
    #[cfg(feature = "entry-timestamps")]
    pub(crate) fn table_ref(&self) -> TableRef<'_> {
        self.table.table_ref()
    }

    /// Opens the data table, within `txn`, the transaction that writes this target.
    /// It is opened here alone, since the engine then creates one that it does not hold, and the commit has to know it.
    pub(crate) fn open<'txn>(&self, txn: &'txn WriteTransaction) -> AdbResult<Table<'txn, u128, EntryBytes>> {
        let data = txn.open_table(data_def(self.table.id())).engine()?;
        if let Some(fresh) = &self.fresh {
            fresh.opened.store(true, Ordering::Relaxed);
        }

        Ok(data)
    }

    /// What the commit of the transaction creates: the table, and the binding that then leads to it,
    /// or `None` where it creates none.
    fn created(&self) -> Option<(&Arc<TableState>, &Binding)> {
        let fresh = self.fresh.as_ref()?;

        fresh
            .opened
            .load(Ordering::Relaxed)
            .then_some((&self.table, &fresh.binding))
    }

    /// Whether the commit of the transaction creates the table.
    pub(crate) fn is_created(&self) -> bool {
        self.created().is_some()
    }

    /// Whether the transaction may create the table, which the database does not hold.
    #[cfg(test)]
    pub(crate) fn is_new(&self) -> bool {
        self.fresh.is_some()
    }

    /// Records the table within `txn`, about to commit, where it creates one
    /// in a database that records the names of its tables, sealed as [`record`] tells.
    pub(crate) fn record(
        &self,
        txn: &WriteTransaction,
        #[cfg(feature = "permissions")] principal: &Principal,
    ) -> AdbResult<()> {
        match self.created() {
            // The database records no name where a new table has its own for identifier.
            Some((table, _)) if table.id() != table.name() => {
                let mut names = TableNames::load(&txn.open_table(META_TABLE).engine()?)?;
                names.create(table.id(), table.name())?;

                record(
                    txn,
                    #[cfg(feature = "permissions")]
                    principal,
                    &names,
                )
            }
            _ => Ok(()),
        }
    }

    /// Has the handles opened on the name of the table lead to it from now on, where the transaction created it:
    /// its commit calls this under the version lock (see [`DbInner::commit`](crate::db::DbInner::commit)).
    pub(crate) fn settle(&self) {
        if let Some((table, binding)) = self.created() {
            binding.bind(Arc::clone(table));
        }
    }
}
