//! [`TableId`]: the identifier of a table, as a link to one of its values holds it.

use std::{cell::RefCell, sync::Arc};

use smol_str::SmolStr;

use super::functions::is_table_id;

/// How many identifiers a thread remembers: those of the tables that the links of a few values lead to.
const REMEMBERED: usize = 4;

thread_local! {
    /// The identifiers that the last links of this thread told.
    static RECENT: RefCell<RecentIds> = const {
        RefCell::new(RecentIds {
            ids:  [const { None }; REMEMBERED],
            next: 0,
        })
    };
}

/// The identifier of a table of the application, as a link to one of its values holds it.
///
/// It takes the room of a pointer, for a [`Scalar`](crate::data::Scalar) to stay as small as it is without links.
/// The links that a thread makes share it, where they lead to the last tables that this thread met:
/// so a value that holds many of them, or many values that hold one each, cost one allocation, and not one a link.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TableId(Arc<SmolStr>);

impl TableId {
    /// The identifier `id`, or `None` where no table of the application has such an identifier:
    /// the engine refuses to look for one, or finds a table of its own.
    pub(crate) fn of(id: &str) -> Option<Self> {
        RECENT
            .try_with(|recent| recent.borrow_mut().find_or_add(id))
            // A thread that ends may still make a link, once it has forgotten those identifiers.
            .unwrap_or_else(|_| Self::unshared(id))
    }

    /// The identifier `id`, as [`of`](Self::of) gives it, which no link shares yet.
    fn unshared(id: &str) -> Option<Self> {
        is_table_id(id).then(|| Self(Arc::new(SmolStr::new(id))))
    }

    /// The identifier, as the engine holds the table by it.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// The identifiers that the last links of a thread told: the next one most often tells one of them.
struct RecentIds {
    /// The identifiers, each at the place that it took.
    ids:  [Option<TableId>; REMEMBERED],
    /// The place that the next one takes: that of the one which came before all the others.
    next: usize,
}

impl RecentIds {
    /// The identifier `id`, which it remembers from then on, or `None` where no table has such an identifier.
    fn find_or_add(&mut self, id: &str) -> Option<TableId> {
        if let Some(known) = self.ids.iter().flatten().find(|known| known.as_str() == id) {
            return Some(known.clone());
        }

        let added = TableId::unshared(id)?;
        self.ids[self.next] = Some(added.clone());
        self.next = (self.next + 1) % REMEMBERED;

        Some(added)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::OnceCell, sync::mpsc, thread};

    use super::*;

    /// The identifier `id`, that of a table of the application.
    fn id(id: &str) -> TableId {
        TableId::of(id).unwrap()
    }

    /// Whether both are one, in memory.
    fn is_shared(one: &TableId, other: &TableId) -> bool {
        Arc::ptr_eq(&one.0, &other.0)
    }

    #[test]
    fn a_thread_shares_the_identifiers_of_the_last_tables_that_it_met() {
        let names = ["users", "pets", "a table of a rather long name", "$table-7"];
        let first = names.map(id);

        for _ in 0..3 {
            for (known, name) in first.iter().zip(names) {
                assert_eq!(known.as_str(), name);
                assert!(is_shared(known, &id(name)), "{name}");
            }
        }

        // One more takes the place of the one that came first.
        let more = id("vets");
        assert!(is_shared(&more, &id("vets")));
        assert!(is_shared(&first[1], &id("pets")));

        let again = id("users");
        assert!(!is_shared(&first[0], &again));
        assert_eq!(first[0], again);
    }

    #[test]
    fn an_identifier_is_what_it_was_made_of_whatever_the_thread_remembers() {
        // More of them than a thread remembers, in an order that changes from one round to the next.
        for round in 0..20 {
            for n in 0..7 {
                let name = format!("t{}", (n * round) % 7);

                assert_eq!(id(&name).as_str(), name);
            }
        }

        // One that no table has is refused each time, and takes the place of none.
        let users = id("users");
        for _ in 0..REMEMBERED {
            for name in ["", "$metadata", "$none"] {
                assert_eq!(TableId::of(name), None);
            }
        }
        assert!(is_shared(&users, &id("users")));
    }

    #[test]
    fn two_threads_share_nothing_and_tell_one_identifier() {
        let here = id("users");
        let there = thread::spawn(|| id("users")).join().unwrap();

        assert!(!is_shared(&here, &there));
        assert_eq!(here, there);
        assert!(here <= there && here < id("users2"));
    }

    /// A value of a thread may be dropped after all that the thread remembers.
    #[test]
    fn a_thread_that_ends_still_makes_an_identifier() {
        /// Sends an identifier, made as it is dropped.
        struct Last(mpsc::Sender<TableId>);

        impl Drop for Last {
            fn drop(&mut self) {
                self.0.send(id("users")).unwrap();
            }
        }

        thread_local! {
            /// What the thread drops as it ends.
            static LAST: OnceCell<Last> = const { OnceCell::new() };
        }

        // Each thread first uses the one, then the other: their order tells which one it drops first.
        for remembers_first in [false, true] {
            let (sender, receiver) = mpsc::channel();
            thread::spawn(move || {
                if remembers_first {
                    id("pets");
                }

                LAST.with(|last| assert!(last.set(Last(sender)).is_ok()));
                id("pets");
            })
            .join()
            .unwrap();

            assert_eq!(receiver.recv().unwrap().as_str(), "users");
        }
    }
}
