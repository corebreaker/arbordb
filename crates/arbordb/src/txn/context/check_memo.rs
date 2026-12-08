//! [`CheckMemo`] — the checks a write transaction has passed, remembered for its whole life:
//! the a-nodes whose integrity it verified, and the strongest grade its principal was granted on each a-node.
//!
//! On a protected database, an authenticated writer checks the keyed MAC of every a-node it reads out of the engine,
//! directories included, so that it never trusts, nor re-seals, a blob altered outside the library;
//! and it checks its principal's grade on every a-node it traverses, reads or changes.
//! A directory's blob grows with its children, so checking it again on every operation that walks through it would
//! make a transaction that edits, overwrites or reads many values under one directory quadratic. Every
//! [`Context`](super::Context) and every [`OwnState`](crate::txn::own_state::OwnState) of the transaction consults this
//! memo, and fills it, so each a-node is verified once and each grade checked once per transaction.
//!
//! The memo is sound because the transaction holds the write lock: the engine changes only through the transaction's
//! own writes, each of which forgets what it invalidates. Writing an a-node's entry forgets that it was verified;
//! changing its ACL, which both integrity tags bind and which decides every grade, forgets both its marks,
//! as removing it does. A fresh a-node's default ACL only ever grants its writer more than it had,
//! so stamping one forgets nothing. A fresh transaction starts with an empty memo,
//! so a blob altered at rest is caught by the first read that reaches it.

use crate::{acl::Rights, AKey};

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, MutexGuard, PoisonError},
};

/// The checks one write transaction has passed so far, each remembered until a write of the a-node invalidates it.
/// A [`Mutex`] (not a `RefCell`) keeps the enclosing write transaction — and a mutable accessor borrowing it — `Sync`;
/// it is only ever locked single-threaded.
#[derive(Default)]
pub(in crate::txn) struct CheckMemo {
    /// The a-nodes whose entry, as the engine holds it, matched its keyed MAC over that entry and the a-node's ACL.
    verified: Mutex<HashSet<AKey>>,
    /// The strongest grade the principal was granted on each a-node it was authorized on.
    /// Grades are cumulative, so one granted grade answers the check of any weaker one.
    granted:  Mutex<HashMap<AKey, Rights>>,
}

impl CheckMemo {
    /// Whether the entry the engine holds for a-node `akey` was verified in this transaction.
    pub(in crate::txn) fn verified(&self, akey: AKey) -> bool {
        lock(&self.verified).contains(&akey)
    }

    /// Records that the entry the engine holds for a-node `akey` matched its keyed MAC.
    pub(in crate::txn) fn mark_verified(&self, akey: AKey) {
        lock(&self.verified).insert(akey);
    }

    /// Whether the principal was granted `needed`, or a stronger grade, on a-node `akey` in this transaction.
    pub(in crate::txn) fn granted(&self, akey: AKey, needed: Rights) -> bool {
        lock(&self.granted)
            .get(&akey)
            .is_some_and(|rights| rights.includes(needed))
    }

    /// Records that the principal was granted `rights` on a-node `akey`, keeping the strongest grade granted so far.
    pub(in crate::txn) fn grant(&self, akey: AKey, rights: Rights) {
        lock(&self.granted)
            .entry(akey)
            .and_modify(|strongest| *strongest = (*strongest).max(rights))
            .or_insert(rights);
    }

    /// Forgets that a-node `akey` was verified: its entry was just written.
    pub(in crate::txn) fn forget_verified(&self, akey: AKey) {
        lock(&self.verified).remove(&akey);
    }

    /// Forgets every check a-node `akey` passed: its ACL changed, or it was removed.
    pub(in crate::txn) fn forget(&self, akey: AKey) {
        lock(&self.verified).remove(&akey);
        lock(&self.granted).remove(&akey);
    }
}

/// Locks `mutex`, recovering it through a poison rather than wedging the transaction:
/// it is only ever locked single-threaded, so a poison is unreachable, and forgetting a mark must never be skipped.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_granted_grade_answers_every_weaker_check_until_it_is_forgotten() {
        let memo = CheckMemo::default();
        let akey = AKey::generate();

        assert!(!memo.granted(akey, Rights::Access));

        // The strongest grade granted is kept, whatever the order the checks come in.
        memo.grant(akey, Rights::Modify);
        memo.grant(akey, Rights::Access);
        assert!(memo.granted(akey, Rights::Access));
        assert!(memo.granted(akey, Rights::Modify));
        assert!(!memo.granted(akey, Rights::Delete));

        memo.grant(akey, Rights::Delete);
        assert!(memo.granted(akey, Rights::Delete));

        // A grade granted on one a-node says nothing of another.
        assert!(!memo.granted(AKey::generate(), Rights::Access));

        memo.forget(akey);
        assert!(!memo.granted(akey, Rights::Access));
    }

    #[test]
    fn a_write_of_the_entry_forgets_the_verification_and_a_change_of_the_acl_every_check() {
        let memo = CheckMemo::default();
        let akey = AKey::generate();

        memo.mark_verified(akey);
        memo.grant(akey, Rights::Access);
        assert!(memo.verified(akey));

        // A write of the entry leaves the grade, which the ACL alone decides.
        memo.forget_verified(akey);
        assert!(!memo.verified(akey));
        assert!(memo.granted(akey, Rights::Access));

        memo.mark_verified(akey);
        memo.forget(akey);
        assert!(!memo.verified(akey));
        assert!(!memo.granted(akey, Rights::Access));
    }
}
