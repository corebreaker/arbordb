//! An a-node's entry bytes as one read holds them: borrowed in place from the engine's page,
//! shared with a read snapshot's blob cache or a writer's write-back cache, or encoded for the read —
//! so a read never copies an entry just to navigate it.

use super::functions::EntryBytes;

use redb::AccessGuard;
use std::{ops::Deref, sync::Arc};

/// An a-node's entry bytes — the kind tag followed by the directory or value blob — held for the span of one read.
///
/// A read that misses its blob cache — as every read through a writer does, a writer having none —
/// borrows the engine's own page in place, so navigating an entry copies nothing, however large it is.
/// A warm read shares the copy the cache holds; a writer shares the bytes of a file it edited,
/// and encodes a directory it changed. Only a holder that keeps the bytes past the read — an accessor from `fetch` —
/// takes them out with [`into_shared`](Self::into_shared),
/// which copies them once unless the cache already holds a copy.
///
/// `'t` ties a borrowed page to what it was read from. A writer's page borrows the data table it opened for the read,
/// so the engine itself bounds `'t`: the table can be neither written nor closed while the page is held.
/// A read snapshot's page is another matter: the engine recycles a page once no snapshot can see it,
/// so the page must never outlive the snapshot that read it,
/// yet a read-only table hands out an `AccessGuard<'static, _>`, which no borrow ties to its transaction.
/// There `'t` is this crate's own bound:
/// every function handing out a snapshot's `EntryBlob` holds the snapshot borrowed for `'t`,
/// and a holder that must outlive it goes through [`into_shared`](Self::into_shared) instead.
pub(crate) struct EntryBlob<'t> {
    /// Where the bytes live.
    bytes: Bytes<'t>,
}

/// Where an [`EntryBlob`]'s bytes live.
enum Bytes<'t> {
    /// The engine's page, borrowed in place.
    Page(AccessGuard<'t, EntryBytes>),
    /// A copy shared with a read snapshot's blob cache.
    Shared(Arc<[u8]>),
    /// A file a writer edited, shared with its write-back cache.
    Buffered(Arc<Vec<u8>>),
    /// A directory a writer changed, encoded from its write-back cache for the read.
    Owned(Vec<u8>),
}

impl<'t> EntryBlob<'t> {
    /// Borrows the engine's page behind `guard` in place, for `'t`.
    /// A writer's guard borrows the table it was read from, which bounds `'t`; a read snapshot's is `'static`,
    /// so nothing checks the `'t` this picks: the caller must bound it by the snapshot,
    /// as by returning the blob under a borrow of it.
    pub(crate) fn page(guard: AccessGuard<'t, EntryBytes>) -> Self {
        Self {
            bytes: Bytes::Page(guard),
        }
    }

    /// Shares a copy the blob cache holds.
    pub(crate) fn shared(bytes: Arc<[u8]>) -> Self {
        Self {
            bytes: Bytes::Shared(bytes),
        }
    }

    /// Shares the entry of a file a writer edited, as its write-back cache holds it.
    pub(crate) fn buffered(bytes: Arc<Vec<u8>>) -> Self {
        Self {
            bytes: Bytes::Buffered(bytes),
        }
    }

    /// Takes the entry of a directory a writer changed, encoded for the read.
    pub(crate) fn owned(bytes: Vec<u8>) -> Self {
        Self {
            bytes: Bytes::Owned(bytes),
        }
    }

    /// The bytes as a shared buffer that may outlive the transaction:
    /// a cached copy is handed over as is, while any other is copied once.
    pub(crate) fn into_shared(self) -> Arc<[u8]> {
        match self.bytes {
            Bytes::Page(guard) => Arc::from(guard.value()),
            Bytes::Shared(bytes) => bytes,
            Bytes::Buffered(bytes) => Arc::from(bytes.as_slice()),
            Bytes::Owned(bytes) => Arc::from(bytes),
        }
    }

    /// The bytes as a writer's own copy, which it edits before writing it back:
    /// a file the writer edited already is shared as its write-back cache holds it, while any other is copied once.
    pub(crate) fn into_edit(self) -> Arc<Vec<u8>> {
        match self.bytes {
            Bytes::Buffered(bytes) => bytes,
            _ => Arc::new(self.to_vec()),
        }
    }
}

impl Deref for EntryBlob<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &self.bytes {
            Bytes::Page(guard) => guard.value(),
            Bytes::Shared(bytes) => bytes,
            Bytes::Buffered(bytes) => bytes,
            Bytes::Owned(bytes) => bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::data_def;

    use redb::{backends::InMemoryBackend, Database, ReadableDatabase, ReadableTable};

    #[test]
    fn every_source_derefs_to_its_bytes_and_shares_them() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(data_def("t")).unwrap();
            table.insert(7u128, [1u8, 2, 3].as_slice()).unwrap();
        }
        txn.commit().unwrap();

        let snapshot = db.begin_read().unwrap();
        let table = snapshot.open_table(data_def("t")).unwrap();

        let page = EntryBlob::page(table.get(7u128).unwrap().unwrap());
        assert_eq!(&*page, &[1, 2, 3]);
        assert_eq!(&*page.into_shared(), &[1, 2, 3]);

        // A writer's copy to edit is taken out of the page, and shared as its write-back cache holds it.
        let page = EntryBlob::page(table.get(7u128).unwrap().unwrap());
        assert_eq!(*page.into_edit(), [1, 2, 3]);

        let held = Arc::new(vec![11u8, 12]);
        assert!(Arc::ptr_eq(&EntryBlob::buffered(Arc::clone(&held)).into_edit(), &held));

        // A shared copy is handed over as is — the very same buffer, not a new one.
        let cached: Arc<[u8]> = Arc::from([4u8, 5].as_slice());
        let shared = EntryBlob::shared(Arc::clone(&cached));
        assert_eq!(&*shared, &[4, 5]);
        assert!(Arc::ptr_eq(&shared.into_shared(), &cached));

        // A buffered edit is read where the write-back cache holds it.
        let edited = Arc::new(vec![9u8, 10]);
        let buffered = EntryBlob::buffered(Arc::clone(&edited));
        assert_eq!(buffered.as_ptr(), edited.as_ptr());
        assert_eq!(&*buffered.into_shared(), &[9, 10]);

        let owned = EntryBlob::owned(vec![6, 7, 8]);
        assert_eq!(&*owned, &[6, 7, 8]);
        assert_eq!(&*owned.into_shared(), &[6, 7, 8]);
    }

    #[test]
    fn a_page_borrows_a_write_transaction_table_in_place() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut table = txn.open_table(data_def("t")).unwrap();
        table.insert(7u128, [1u8, 2, 3].as_slice()).unwrap();

        // The write transaction reads its own uncommitted entry, borrowed from the table it was written through.
        let page = EntryBlob::page(table.get(7u128).unwrap().unwrap());
        assert_eq!(&*page, &[1, 2, 3]);
        assert_eq!(&*page.into_shared(), &[1, 2, 3]);

        // Once the page is released, the table takes writes again.
        table.insert(8u128, [4u8].as_slice()).unwrap();
        assert_eq!(&*EntryBlob::page(table.get(8u128).unwrap().unwrap()), &[4]);
    }
}
