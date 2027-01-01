//! [`IndexJournal`] — the rows of the `$index` table that a mutation changed, each with what it held first,
//! kept so that the mutation can be taken back.
//!
//! A write transaction re-indexes the entities a mutation affects: it takes their entries out, applies the mutation,
//! then puts in the entries the new state implies, which a unique index may refuse.
//! The rows each step changed are recorded here, so that a refused mutation puts back the index as it found it,
//! the entries it took out included (see `WriteTxn::reindex_around`).

use std::collections::HashMap;

use redb::AccessGuard;

use super::physical::IndexTable;
use crate::{engine::EngineResult, error::AdbResult};

/// The rows of the `$index` table that a mutation changed, each with the value it held before the mutation first
/// changed it, or `None` when it held none: what taking the mutation back puts in place.
#[derive(Default)]
pub(crate) struct IndexJournal {
    /// The value each changed row held first, by its key.
    rows: HashMap<Vec<u8>, Option<Vec<u8>>>,
}

impl IndexJournal {
    /// Records in `journal`, when one is open, that the row at `key` held `before` until a write just replaced
    /// or removed it, unless an earlier write recorded there changed it first:
    /// the value it held first is the one to put back. Either way, it releases `before`.
    pub(super) fn record(journal: Option<&mut Self>, key: &[u8], before: Option<AccessGuard<'_, &'static [u8]>>) {
        if let Some(journal) = journal
            && !journal.rows.contains_key(key)
        {
            journal
                .rows
                .insert(key.to_vec(), before.map(|row| row.value().to_vec()));
        }
    }

    /// Puts back the value each recorded row held first, and removes each row that held none.
    pub(crate) fn undo(self, index: &mut IndexTable<'_>) -> AdbResult<()> {
        for (key, before) in self.rows {
            match before {
                Some(value) => index.insert(key.as_slice(), value.as_slice()).engine()?,
                None => index.remove(key.as_slice()).engine()?,
            };
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use redb::{Database, ReadableTable, backends::InMemoryBackend};

    use super::*;
    use crate::engine::INDEX_TABLE;

    /// Every `(key, value)` row the table holds, in key order.
    fn rows(index: &IndexTable<'_>) -> Vec<(Vec<u8>, Vec<u8>)> {
        index
            .iter()
            .unwrap()
            .map(|item| {
                let (key, value) = item.unwrap();

                (key.value().to_vec(), value.value().to_vec())
            })
            .collect()
    }

    #[test]
    fn undoing_the_journal_puts_back_the_value_each_row_held_first() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut index = txn.open_table(INDEX_TABLE).unwrap();

        index.insert(b"kept".as_slice(), b"0".as_slice()).unwrap();
        index.insert(b"removed".as_slice(), b"1".as_slice()).unwrap();
        index.insert(b"rewritten".as_slice(), b"2".as_slice()).unwrap();
        let before = rows(&index);

        let mut journal = IndexJournal::default();

        // A row removed, a row written twice, a row created: each recorded with what it held first.
        let removed = index.remove(b"removed".as_slice()).unwrap();
        IndexJournal::record(Some(&mut journal), b"removed", removed);

        let rewritten = index.insert(b"rewritten".as_slice(), b"3".as_slice()).unwrap();
        IndexJournal::record(Some(&mut journal), b"rewritten", rewritten);
        let rewritten = index.insert(b"rewritten".as_slice(), b"4".as_slice()).unwrap();
        IndexJournal::record(Some(&mut journal), b"rewritten", rewritten);

        let created = index.insert(b"created".as_slice(), b"5".as_slice()).unwrap();
        IndexJournal::record(Some(&mut journal), b"created", created);

        // Without a journal, a write is recorded nowhere.
        let unrecorded = index.insert(b"kept".as_slice(), b"6".as_slice()).unwrap();
        IndexJournal::record(None, b"kept", unrecorded);
        index.insert(b"kept".as_slice(), b"0".as_slice()).unwrap();

        journal.undo(&mut index).unwrap();
        assert_eq!(rows(&index), before);
    }
}
