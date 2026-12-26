//! [`Loading`]: a `load` that runs, which the derive notes so that it fails where it comes back, rather than never end.
//!
//! A type loads most of what it holds from children of the vnode that it is given:
//! its `load` goes down into the value, and ends with it.
//! The derive has it load three things from that very vnode: the element of a newtype variant of an untagged enum,
//! a flattened field, and the type that another one is stored as (`from`, `try_from`).
//! One of them may lead back to the type, through a box written by hand, say:
//! the `load` is then asked for the very value that it is loading, and would go on so until it overflows the stack,
//! which ends the process, where its caller expects an error.
//!
//! So the derive notes such a `load` for as long as it runs, by what tells it from any other:
//! its type, its reader, and the path of its vnode. The same one, asked for meanwhile, fails at once:
//! it would read the same vnode, and ask for itself again.
//! An untagged enum then tries its next variant, as it does where any other fails,
//! so that it loads a value that a later variant matches, and returns its own error where none does.
//! No value is lost with the variant that it gives up, which stores what the enum that it holds does,
//! and so what another variant loads.
//!
//! [`AData::COMES_BACK`](super::AData::COMES_BACK) tells the types whose `load` may come back:
//! any other goes unnoted, and pays nothing for the check.
//!
//! A type may lead back to itself from a child of its vnode as well, and from a child of that one in turn.
//! The value ends such a `load` where it holds the type, and nothing does where it does not:
//! [`AData::MAY_NOT_END`](super::AData::MAY_NOT_END) tells the types that it concerns.
//!
//! A `load` written by hand is not noted. One that comes back to itself through no type of the derive's own,
//! that reads each time through another reader, or that leaves its vnode for another one, is left to its author.

use crate::{
    access::Reader,
    error::{AdbError, AdbResult},
    path::VPath,
};

use std::{
    any::{type_name, TypeId},
    cell::RefCell,
    ptr,
};

thread_local! {
    /// The loads noted on this thread, each of which runs within the one before it.
    static RUNNING: RefCell<Vec<Load>> = const { RefCell::new(Vec::new()) };
}

/// A `load`, by what tells it from any other: two that are equal read the same vnode, as the same type.
#[derive(PartialEq)]
struct Load {
    /// The definition of its type: that of a type which the derive declares for it alone, and gives no parameter,
    /// since a type that borrows has no `TypeId`.
    definition: TypeId,
    /// The address of its reader, which outlives it.
    reader:     *const (),
    /// The path of its vnode.
    at:         VPath,
    /// The names of its type and of its reader's, which tell apart two instances of one definition
    /// (`OneOrMany<i64>`, which a `OneOrMany<OneOrMany<i64>>` holds bare) by their arguments.
    types:      &'static str,
}

/// A `load` that runs, until this is dropped, which the code of the derive does as the `load` returns.
///
/// Public only so that the code the derive generates can note a `load` from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub struct Loading {
    /// Whether the `load` is noted, and so is the last of [`RUNNING`], once those that it runs have returned.
    noted: bool,
}

impl Loading {
    /// Begins the `load` of a `T`, whose definition is that of `D`, from `at`, through `reader`,
    /// or returns `None` where the same one runs already.
    /// `comes_back` tells whether it may ([`AData::COMES_BACK`](super::AData::COMES_BACK)), or needs no note.
    #[inline]
    pub fn begin<D: 'static, T, R: Reader>(comes_back: bool, reader: &R, at: &VPath) -> Option<Self> {
        if !comes_back {
            return Some(Self {
                noted: false,
            });
        }

        note(Load {
            definition: TypeId::of::<D>(),
            reader:     ptr::from_ref(reader).cast(),
            at:         at.clone(),
            types:      type_name::<(T, R)>(),
        })
    }

    /// Begins the `load` of a `T`, as [`begin`](Self::begin) does, or fails where the same one runs already.
    #[inline]
    pub fn begin_or_fail<D: 'static, T, R: Reader>(comes_back: bool, reader: &R, at: &VPath) -> AdbResult<Self> {
        Self::begin::<D, T, R>(comes_back, reader, at).ok_or_else(|| {
            AdbError::CannotAccess(format!(
                "the load of `{}` comes back to it at '{at}', and would never end",
                type_name::<T>()
            ))
        })
    }
}

impl Drop for Loading {
    #[inline]
    fn drop(&mut self) {
        if self.noted {
            RUNNING.with_borrow_mut(Vec::pop);
        }
    }
}

/// Notes `load`, or returns `None` where the same one runs already.
/// One that a destructor of the thread runs, once the notes are gone, goes unnoted.
fn note(load: Load) -> Option<Loading> {
    RUNNING
        .try_with(|running| {
            let mut running = running.borrow_mut();

            if running.contains(&load) {
                return None;
            }

            running.push(load);

            Some(Loading {
                noted: true,
            })
        })
        .unwrap_or(Some(Loading {
            noted: false,
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{access::MemWriter, codec::Depth};

    use std::{
        panic::{catch_unwind, AssertUnwindSafe},
        sync::mpsc::{channel, Sender},
        thread,
    };

    /// The definition of a type, as the derive declares it.
    struct Definition;

    /// The definition of another type.
    struct Other;

    /// Begins the `load` of an `i64` at `at`, through `reader`, as a type that may come back.
    fn begin(reader: &MemWriter, at: &VPath) -> Option<Loading> {
        Loading::begin::<Definition, i64, _>(true, reader, at)
    }

    /// How many loads are noted on this thread.
    fn noted() -> usize {
        RUNNING.with_borrow(Vec::len)
    }

    #[test]
    fn a_load_that_comes_back_is_refused_for_as_long_as_the_first_one_runs() {
        let (reader, at) = (
            MemWriter::new(Depth::default()),
            VPath::root().child_name("a").child_index(1),
        );
        let first = begin(&reader, &at);

        assert!(first.is_some());
        assert!(begin(&reader, &at).is_none());

        // The path is told by what it is, rather than by where it stands.
        assert!(begin(&reader, &at.clone()).is_none());

        // One refused leaves the note of the first, below those of the loads that it runs.
        let below = begin(&reader, &at.child_index(0));

        assert!(below.is_some() && begin(&reader, &at).is_none());
        assert_eq!(noted(), 2);

        drop(below);
        assert!(begin(&reader, &at).is_none());

        drop(first);
        assert_eq!(noted(), 0);
        assert!(begin(&reader, &at).is_some());
    }

    #[test]
    fn a_load_of_another_type_or_reader_or_vnode_runs_within_the_first_one() {
        let (reader, another, at) = (
            MemWriter::new(Depth::default()),
            MemWriter::new(Depth::default()),
            VPath::root().child_name("a"),
        );
        let _first = begin(&reader, &at).unwrap();

        // Another definition, though its name and its arguments are the same, or another instance of the same one.
        assert!(Loading::begin::<Other, i64, _>(true, &reader, &at).is_some());
        assert!(Loading::begin::<Definition, Vec<i64>, _>(true, &reader, &at).is_some());

        assert!(begin(&another, &at).is_some());
        assert!(begin(&reader, &VPath::root()).is_some());
        assert!(begin(&reader, &VPath::root().child_name("b")).is_some());
        assert_eq!(noted(), 1);
    }

    #[test]
    fn a_load_that_cannot_come_back_is_not_noted() {
        let (reader, at) = (MemWriter::new(Depth::default()), VPath::root());
        let _first = Loading::begin::<Definition, i64, _>(false, &reader, &at).unwrap();

        assert_eq!(noted(), 0);
        assert!(begin(&reader, &at).is_some());
    }

    #[test]
    fn a_load_that_comes_back_fails_by_an_error_that_names_its_type_and_its_vnode() {
        let (reader, at) = (MemWriter::new(Depth::default()), VPath::root().child_name("a"));
        let first = Loading::begin_or_fail::<Definition, Option<i64>, _>(true, &reader, &at);
        let second = Loading::begin_or_fail::<Definition, Option<i64>, _>(true, &reader, &at);

        assert!(first.is_ok());
        assert_eq!(
            second.err().unwrap().to_string(),
            format!(
                "impossible access: the load of `{}` comes back to it at 'a', and would never end",
                type_name::<Option<i64>>()
            )
        );
    }

    #[test]
    fn a_load_that_panics_is_no_longer_noted() {
        let (reader, at) = (MemWriter::new(Depth::default()), VPath::root());
        let run = AssertUnwindSafe(|| {
            let _first = begin(&reader, &at).unwrap();
            let _second = begin(&reader, &at.child_index(0)).unwrap();

            panic!("a load that panics");
        });

        assert!(catch_unwind(run).is_err());
        assert_eq!(noted(), 0);
    }

    #[test]
    fn a_load_that_a_destructor_of_its_thread_runs_once_the_notes_are_gone_goes_unnoted() {
        /// Begins a `load` when its thread ends, and sends whether the notes were gone, and whether it began.
        struct Last(Sender<(bool, bool)>);

        impl Drop for Last {
            fn drop(&mut self) {
                let (reader, at) = (MemWriter::new(Depth::default()), VPath::root());
                let gone = RUNNING.try_with(|_| ()).is_err();

                self.0.send((gone, begin(&reader, &at).is_some())).unwrap();
            }
        }

        thread_local! {
            static LAST: RefCell<Option<Last>> = const { RefCell::new(None) };
        }

        let (sender, receiver) = channel();
        let ended = thread::spawn(move || {
            // Its first use has the thread drop it, after what it uses next.
            LAST.set(Some(Last(sender)));

            assert!(begin(&MemWriter::new(Depth::default()), &VPath::root()).is_some());
        });

        ended.join().unwrap();
        assert_eq!(receiver.recv().unwrap(), (true, true));
    }
}
