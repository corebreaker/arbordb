//! An a-node's entry bytes as one read holds them: borrowed in place from the
//! engine's page, shared with a read snapshot's blob cache, or owned by a writer —
//! so a read never copies an entry just to navigate it.

use super::functions::EntryBytes;

use redb::AccessGuard;
use std::{marker::PhantomData, ops::Deref, sync::Arc};

/// An a-node's entry bytes — the kind tag followed by the directory or value blob —
/// held for the span of one read.
///
/// A read snapshot that misses its blob cache borrows the engine's own page in place,
/// so navigating an entry copies nothing, however large it is; a warm read shares the
/// copy the cache holds; a writer hands over its own uncommitted bytes. Only a holder
/// that keeps the bytes past the read — an accessor from `fetch` — takes them out
/// with [`into_shared`](Self::into_shared), which copies a borrowed page once.
///
/// `'t` ties a borrowed page to the transaction that read it: the engine recycles a
/// page once no snapshot can see it, so the page must never outlive that transaction.
/// The engine does not enforce this — redb's guard is an `AccessGuard<'static, _>`,
/// which no borrow ties to its transaction — so `'t` is this crate's own bound: every
/// function handing out an `EntryBlob` holds its transaction borrowed for `'t`, and a
/// holder that must outlive the transaction goes through
/// [`into_shared`](Self::into_shared) instead.
pub(crate) struct EntryBlob<'t> {
    /// Where the bytes live.
    bytes:    Bytes,
    /// Ties a borrowed page to the transaction it was read in.
    snapshot: PhantomData<&'t ()>,
}

/// Where an [`EntryBlob`]'s bytes live.
enum Bytes {
    /// The engine's page, borrowed in place.
    Page(AccessGuard<'static, EntryBytes>),
    /// A copy shared with a read snapshot's blob cache.
    Shared(Arc<[u8]>),
    /// A writer's own bytes: buffered, freshly encoded, or read out of its pending state.
    Owned(Vec<u8>),
}

impl EntryBlob<'_> {
    /// Borrows the engine's page behind `guard` in place. Nothing checks the `'t` this
    /// picks: the caller must bound it by the transaction `guard` was read in, as by
    /// returning the blob under a borrow of that transaction.
    pub(crate) fn page(guard: AccessGuard<'static, EntryBytes>) -> Self {
        Self {
            bytes:    Bytes::Page(guard),
            snapshot: PhantomData,
        }
    }

    /// Shares a copy the blob cache holds.
    pub(crate) fn shared(bytes: Arc<[u8]>) -> Self {
        Self {
            bytes:    Bytes::Shared(bytes),
            snapshot: PhantomData,
        }
    }

    /// Takes a writer's own bytes.
    pub(crate) fn owned(bytes: Vec<u8>) -> Self {
        Self {
            bytes:    Bytes::Owned(bytes),
            snapshot: PhantomData,
        }
    }

    /// The bytes as a shared buffer that may outlive the transaction: a cached copy is
    /// handed over as is, while a borrowed page or a writer's buffer is copied once.
    pub(crate) fn into_shared(self) -> Arc<[u8]> {
        match self.bytes {
            Bytes::Page(guard) => Arc::from(guard.value()),
            Bytes::Shared(bytes) => bytes,
            Bytes::Owned(bytes) => Arc::from(bytes),
        }
    }
}

impl Deref for EntryBlob<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match &self.bytes {
            Bytes::Page(guard) => guard.value(),
            Bytes::Shared(bytes) => bytes,
            Bytes::Owned(bytes) => bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::data_def;

    use redb::{backends::InMemoryBackend, Database, ReadableDatabase};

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

        // A shared copy is handed over as is — the very same buffer, not a new one.
        let cached: Arc<[u8]> = Arc::from([4u8, 5].as_slice());
        let shared = EntryBlob::shared(Arc::clone(&cached));
        assert_eq!(&*shared, &[4, 5]);
        assert!(Arc::ptr_eq(&shared.into_shared(), &cached));

        let owned = EntryBlob::owned(vec![6, 7, 8]);
        assert_eq!(&*owned, &[6, 7, 8]);
        assert_eq!(&*owned.into_shared(), &[6, 7, 8]);
    }
}
