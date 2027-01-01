//! [`PrincipalCell`] — the principal that a handle acts as, which follows the changes that the database makes
//! to its users, its groups and its protection.
//!
//! Each commit of such a change moves the database on to a new epoch of its principals
//! ([`DbInner::commit_principals`]). A handle whose principal predates the epoch of a transaction it begins
//! loads its principal again from the `$metadata` of that transaction, and acts as what it finds:
//! a user that left a group no longer has its grade, a demoted administrator administers nothing,
//! a handle whose user was removed is refused every call, and one kept across the promotion of its database
//! acts as its guest. A transaction keeps the principal that it began with.
//!
//! The principals of a handle form a chain that only grows: each change that reaches the principal appends a link,
//! and the links already there stay, so that a name borrowed from one ([`ArborDb::current_user`]) lives as long as
//! the handle. A change that leaves the principal as it was only moves the epoch of the last link on.
//! Only a change of the user of the handle reaches it — of its name or its groups, or its removal —,
//! or the promotion of its database, once the handle begins a transaction after it:
//! the chain stays short, and each transaction walks it to its last link.
//! Neither takes a lock: a link is appended once, and a race to append one leaves the chain as one of them made it.
//!
//! [`ArborDb::current_user`]: crate::ArborDb::current_user

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
    OnceLock,
};

use redb::{ReadableTable, WriteTransaction};

use super::{
    store::{self, Reloaded},
    Principal,
};
use crate::{
    db::{DbInner, Snapshot},
    engine::{EngineResult, META_TABLE},
    error::{AdbError, AdbResult},
};

/// The principal that a handle acts as, shared by the handle, its clones and the tables they open,
/// which follows the changes that the database makes to its users, its groups and its protection.
pub(crate) struct PrincipalCell {
    /// The first principal of the handle: the one it was opened or authenticated as.
    head: Link,
}

/// One principal of the chain of a [`PrincipalCell`].
struct Link {
    /// The principal.
    principal: Arc<Principal>,
    /// Whether the user of the principal was removed: the handle is refused every call that acts as it.
    removed:   bool,
    /// The epoch of the principals up to which the principal is known to be current.
    epoch:     AtomicU64,
    /// The principal that a change made of this one, once the handle found it.
    next:      OnceLock<Box<Link>>,
}

impl Link {
    /// A link that holds `principal`, current at `epoch`.
    fn new(principal: Arc<Principal>, removed: bool, epoch: u64) -> Self {
        Self {
            principal,
            removed,
            epoch: AtomicU64::new(epoch),
            next: OnceLock::new(),
        }
    }

    /// The principal of this link, where it is current at `epoch`, or `None` where a change committed since
    /// may have made it another: [`PermissionDenied`](AdbError::PermissionDenied) once its user was removed.
    fn current_at(&self, epoch: u64) -> AdbResult<Option<Arc<Principal>>> {
        if self.removed {
            return Err(AdbError::PermissionDenied(format!(
                "the user '{}' was removed",
                self.principal.name().unwrap_or_default()
            )));
        }

        if self.epoch.load(Ordering::Acquire) >= epoch {
            return Ok(Some(Arc::clone(&self.principal)));
        }

        Ok(None)
    }
}

impl PrincipalCell {
    /// A cell that holds `principal`, current at the epoch of the principals `epoch`.
    pub(crate) fn new(principal: Principal, epoch: u64) -> Self {
        Self {
            head: Link::new(Arc::new(principal), false, epoch),
        }
    }

    /// The last link of the chain: the principal as of the latest change that reached it.
    fn last(&self) -> &Link {
        let mut link = &self.head;
        while let Some(next) = link.next.get() {
            link = next;
        }

        link
    }

    /// The principal current at the epoch `epoch`, that of the snapshot whose `$metadata` is `meta`:
    /// the last one, where no change committed since it, or the one that the changes made of it,
    /// loaded again from `meta`.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) once the user of the handle was removed.
    pub(crate) fn at<M>(&self, epoch: u64, meta: &M) -> AdbResult<Arc<Principal>>
    where
        M: ReadableTable<&'static str, &'static [u8]>, {
        loop {
            let last = self.last();
            if let Some(principal) = last.current_at(epoch)? {
                return Ok(principal);
            }

            let next = match store::reload(meta, &last.principal)? {
                Reloaded::Same => {
                    last.epoch.fetch_max(epoch, Ordering::AcqRel);

                    return Ok(Arc::clone(&last.principal));
                }
                Reloaded::Changed(principal) => Link::new(Arc::new(principal), false, epoch),
                // A removal is final: the next round refuses the call, with the name that the user had.
                Reloaded::Removed => Link::new(Arc::clone(&last.principal), true, epoch),
            };

            // Where another thread appended a link first, the next round reads that one instead.
            let _ = last.next.set(Box::new(next));
        }
    }

    /// The principal current at the epoch `epoch`, as [`at`](Self::at) finds it in the `$metadata` of the snapshot
    /// at that epoch, which `open` opens only where a change committed since the last principal:
    /// a transaction that follows no change opens no table.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) once the user of the handle was removed.
    pub(crate) fn at_with<M>(&self, epoch: u64, open: impl FnOnce() -> AdbResult<M>) -> AdbResult<Arc<Principal>>
    where
        M: ReadableTable<&'static str, &'static [u8]>, {
        if let Some(principal) = self.last().current_at(epoch)? {
            return Ok(principal);
        }

        self.at(epoch, &open()?)
    }

    /// The principal current in `snapshot`, which reads a change that committed before it began:
    /// that of its epoch, as [`at_with`](Self::at_with) finds it.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) once the user of the handle was removed.
    pub(crate) fn in_snapshot(&self, snapshot: &Snapshot) -> AdbResult<Arc<Principal>> {
        self.at_with(snapshot.principals, || snapshot.txn.open_table(META_TABLE).engine())
    }

    /// The principal current now: the last one, where no change committed since it,
    /// or the one that the changes made of it, loaded again from a snapshot of the database.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) once the user of the handle was removed.
    pub(crate) fn current(&self, inner: &DbInner) -> AdbResult<Arc<Principal>> {
        if let Some(principal) = self.last().current_at(inner.principals())? {
            return Ok(principal);
        }

        self.in_snapshot(&inner.begin_read()?)
    }

    /// The principal current for `txn`, a write transaction that holds the write lock of the database,
    /// so that no change commits before it ends: the last one, where no change committed since it,
    /// or the one that the changes made of it, loaded again from the `$metadata` that `txn` writes.
    /// A write checks its principal before it begins, and confirms it here once it holds the write lock.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) once the user of the handle was removed.
    pub(crate) fn within(&self, inner: &DbInner, txn: &WriteTransaction) -> AdbResult<Arc<Principal>> {
        self.at_with(inner.principals(), || txn.open_table(META_TABLE).engine())
    }

    /// The principal of the handle, brought up to date where it can be, and whether its user was removed:
    /// what the handle reports of itself ([`ArborDb::current_user`](crate::ArborDb::current_user),
    /// [`ArborDb::is_readonly`](crate::ArborDb::is_readonly)),
    /// and what [`ArborDb::with_authentication`](crate::ArborDb::with_authentication) checks.
    /// A failure to bring it up to date leaves it as it was.
    pub(crate) fn latest(&self, inner: &DbInner) -> (&Principal, bool) {
        // Only the chain matters here: a removed user, or a failure, leaves its last link as it is.
        let _ = self.current(inner);

        let last = self.last();

        (&last.principal, last.removed)
    }
}

impl Drop for PrincipalCell {
    fn drop(&mut self) {
        // Each link goes in turn, rather than through a recursion as deep as the chain is long.
        let mut next = self.head.next.take();
        while let Some(mut link) = next {
            next = link.next.take();
        }
    }
}
