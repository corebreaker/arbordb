//! What is told of the tables of a database by their names, and what is done to one as a whole.

use std::collections::BTreeMap;

use redb::{ReadTransaction, TableHandle, UntypedTableHandle, WriteTransaction};

use super::{names::Recorded, TableNames};
use crate::{
    constants::{is_reserved_table_name, TABLE_ID_PREFIX},
    engine::{data_def, open_existing, INDEX_TABLE, META_TABLE},
    error::{AdbError, AdbResult},
    index::{maintenance, registry},
};

#[cfg(feature = "entry-timestamps")]
use crate::inode::{self, INODES_TABLE};

#[cfg(feature = "permissions")]
use crate::perm::{self, Principal};

/// Checks that a table may have the name `name`: it fails with [`InvalidTableName`](AdbError::InvalidTableName)
/// for the empty one, and for one that starts with `$`, as those of the engine's own tables do.
pub(crate) fn check_name(name: &str) -> AdbResult<()> {
    if name.is_empty() {
        return Err(AdbError::InvalidTableName(String::from("a table name cannot be empty")));
    }

    if is_reserved_table_name(name) {
        return Err(AdbError::InvalidTableName(format!(
            "'{name}' is reserved (a table name cannot start with '$')"
        )));
    }

    Ok(())
}

/// Whether `id`, the name by which the engine holds a table, is the identifier of one of the application:
/// a number, or a name that the application gave. Any other one is that of a table of the engine's own,
/// or, where it is empty, of none.
pub(crate) fn is_table_id(id: &str) -> bool {
    id.starts_with(TABLE_ID_PREFIX) || check_name(id).is_ok()
}

/// The identifier of the table named `name`, as the snapshot `txn` holds it, or `None` where no table has the name.
///
/// A table that a damaged file lost still has its name, as long as an index of it is registered:
/// it reads as an empty one, for a check of the index to tell what is missing.
pub(crate) fn find(txn: &ReadTransaction, name: &str) -> AdbResult<Option<String>> {
    let meta = txn.open_table(META_TABLE)?;

    match TableNames::find(&meta, name)? {
        Recorded::Table(id) => Ok(Some(id)),
        Recorded::Left => Ok(None),
        Recorded::Nothing => {
            let is_held = open_existing(txn, data_def(name))?.is_some();
            let is_table = is_held || !registry::for_table(&meta, name)?.is_empty();

            Ok(is_table.then(|| name.to_string()))
        }
    }
}

/// The name of each table of the application, by identifier, among `held`, the tables that the engine holds.
/// It fails with [`Corrupt`](AdbError::Corrupt) where `names` tells none for one that only a number identifies.
pub(crate) fn list(
    held: impl Iterator<Item = UntypedTableHandle>,
    names: &TableNames,
) -> AdbResult<BTreeMap<String, String>> {
    let named = |table: UntypedTableHandle| {
        let id = table.name().to_string();
        let name = names.name_of(&id).to_string();
        if is_reserved_table_name(&name) {
            return Err(AdbError::Corrupt(format!("the table '{id}' has no name")));
        }

        Ok((id, name))
    };

    held.filter(|table| is_table_id(table.name())).map(named).collect()
}

/// Deletes, within `txn`, the table whose identifier is `id`, with all that the database holds of it:
/// its indexes and their rows, the inode of each of its a-nodes, and its values.
/// It decodes no value, so that a table goes whatever it holds.
///
/// Its caller [records](record) that no table has the identifier any more.
pub(crate) fn delete(txn: &WriteTransaction, id: &str) -> AdbResult<()> {
    {
        let mut meta = txn.open_table(META_TABLE)?;

        for entry in registry::for_table(&meta, id)? {
            registry::delete(&mut meta, id, entry.def().name())?;

            // The index table opens only for an index to purge, so that a database with none gains no `$index`.
            maintenance::delete_all(&mut txn.open_table(INDEX_TABLE)?, &entry)?;
        }
    }

    #[cfg(feature = "entry-timestamps")]
    inode::forget_table(&mut txn.open_table(INODES_TABLE)?, id)?;

    // The engine takes the handle back before it deletes the table, which it checks to be one of values.
    txn.delete_table(txn.open_table(data_def(id))?)?;

    Ok(())
}

/// Records `names`, those of the tables once `txn` has changed them.
///
/// Under `permissions`, the session of `principal`, the one that `txn` acts as, seals them:
/// for a user to check them with the rest of `$metadata`, and for a guest to verify them.
pub(crate) fn record(
    txn: &WriteTransaction,
    #[cfg(feature = "permissions")] principal: &Principal,
    names: &TableNames,
) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE)?;
    names.store(&mut meta)?;

    #[cfg(feature = "permissions")]
    if let Principal::User(session) = principal {
        perm::store::seal_table_names(&mut meta, session)?;
    }

    Ok(())
}
