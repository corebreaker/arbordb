//! A program that has `?` turn each error of the engine into one of ArborDb.

use redb::{CompactionMode, Database, Durability, ReadableDatabase, ReadableTable, TableDefinition, WriteTransaction};

use arbordb::AdbResult;

const TABLE: TableDefinition<'static, &str, u32> = TableDefinition::new("table");

fn errors_of_a_database(db: &mut Database) -> AdbResult<()> {
    Database::create("file.redb")?;
    db.begin_read()?;
    db.compact(CompactionMode::Maximum)?;

    Ok(())
}

fn errors_of_a_transaction(mut txn: WriteTransaction) -> AdbResult<()> {
    txn.open_table(TABLE)?;
    txn.set_durability(Durability::None)?;
    txn.commit()?;

    Ok(())
}

fn error_of_a_table(table: &impl ReadableTable<&'static str, u32>) -> AdbResult<()> {
    table.get("key")?;

    Ok(())
}

fn main() {}
