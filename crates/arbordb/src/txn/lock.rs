//! [`lock`] — the one way a transaction locks the mutexes that hold its state.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks `mutex`, recovering it through a poison rather than wedging the transaction.
/// Each of these mutexes guards a plain map or set that no holder can panic halfway through changing,
/// so a poison is unreachable; and a lock given up on would drop a buffered write,
/// or skip forgetting a mark that must be forgotten.
pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
