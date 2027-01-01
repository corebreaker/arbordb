//! The platform that created a database, which the file records by how many bits a `usize` has there.
//!
//! A `usize` is stored in 64 bits on every platform, so that a file has one form.
//! But a program of 32 bits holds only some of those that one of 64 bits may store:
//! it refuses, as a whole, a database created on 64 bits.
//!
//! The record never changes. A program of 64 bits opens a database created on 32 bits, which it leaves as such,
//! though it may store there a `usize` that no program of 32 bits holds: the load of that one alone then fails
//! ([`Conversion`](AdbError::Conversion)). A database of ArborDb 1.0 records nothing, and opens on any platform.
//!
//! The record is one metadata value, under [`META_USIZE_BITS_KEY`]: a `u32`.

use redb::{ReadableTable, Table};

use super::errors::EngineResult;
use crate::{
    constants::META_USIZE_BITS_KEY,
    error::{AdbError, AdbResult},
};

/// Records in `meta`, the metadata of a new database, that a `usize` has `bits` bits on the platform that creates it.
pub(super) fn record(meta: &mut Table<'_, &'static str, &'static [u8]>, bits: u32) -> AdbResult<()> {
    meta.insert(META_USIZE_BITS_KEY, bits.to_be_bytes().as_slice())
        .engine()?;

    Ok(())
}

/// Rejects the database of `meta`, on a platform where a `usize` has `bits` bits, when a wider platform created it.
pub(super) fn check<T>(meta: &T, bits: u32) -> AdbResult<()>
where
    T: ReadableTable<&'static str, &'static [u8]>, {
    let Some(guard) = meta.get(META_USIZE_BITS_KEY).engine()? else {
        return Ok(());
    };

    let recorded = guard
        .value()
        .try_into()
        .map(u32::from_be_bytes)
        .map_err(|_| AdbError::Corrupt("invalid record of the platform of the database".into()))?;

    if recorded > bits {
        return Err(AdbError::SchemaMismatch(format!(
            "the database was created on a platform of {recorded} bits, and this one has {bits} bits"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use redb::{backends::InMemoryBackend, Database};

    use super::*;
    use crate::engine::META_TABLE;

    #[test]
    fn a_platform_refuses_a_database_that_a_wider_one_created() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        // Whether a program of 32 bits, then one of 64, opens the database.
        let opened = |meta: &Table<'_, &'static str, &'static [u8]>| [32, 64].map(|bits| check(meta, bits).is_ok());
        assert_eq!(opened(&meta), [true, true]);

        record(&mut meta, 32).unwrap();
        assert_eq!(opened(&meta), [true, true]);

        record(&mut meta, 64).unwrap();
        assert_eq!(opened(&meta), [false, true]);
        assert_eq!(
            check(&meta, 32).unwrap_err().to_string(),
            "schema mismatch: the database was created on a platform of 64 bits, and this one has 32 bits"
        );
    }

    #[test]
    fn a_record_of_another_length_is_corrupted() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();

        for corrupted in [&[][..], &[32], &[0, 0, 0, 0, 32]] {
            meta.insert(META_USIZE_BITS_KEY, corrupted).unwrap();

            assert_matches!(check(&meta, 64), Err(AdbError::Corrupt(_)), "{corrupted:?}");
        }
    }
}
