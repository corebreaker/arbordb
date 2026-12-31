//! A number that the `usize` of the platform does not hold is never taken for another one.
//!
//! ArborDb stores a `usize` in 64 bits, whatever the platform, and a path holds the index of a list in as many.
//! On a platform of 32 bits, whose `usize` holds the lower half of such a number alone:
//!
//! - an integer too large for it fails to load as a `usize`, or as an `isize`, alone or in another type.
//!
//! Each test holds on any platform: the CI runs them on 64 bits, then on 32.

#![cfg(feature = "derive")]

use std::{
    collections::BTreeMap,
    fmt::Debug,
    num::{NonZero, Saturating, Wrapping},
};

use arbordb::{
    data::{AValue, Leaf, LeafMut, Scalar},
    AData,
    AdbResult,
    ArborDb,
    Table,
};

/// A number that 32 bits do not hold, whose lower half is 1.
const WIDE: u64 = (1 << 32) + 1;

/// The first integer past those of an `isize` of 32 bits.
const ABOVE: i64 = 1 << 31;

/// The last integer before those of an `isize` of 32 bits.
const BELOW: i64 = -(1 << 31) - 1;

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// An answer, whose error is told by its text.
fn told<T>(answer: AdbResult<T>) -> Result<T, String> {
    answer.map_err(|error| error.to_string())
}

/// Asserts that a `T` loads from the value that `stored` is stored as: `held`, where the platform holds it.
/// Where it does not, `held` is `None`, and the load fails for `integer`, that the value holds.
#[track_caller]
fn assert_loads<T: AData + Debug + PartialEq>(stored: &impl AData, held: Option<T>, integer: &str) {
    let table = table();
    let w = table.write().unwrap();
    w.store("v", stored).unwrap();

    let expected = held
        .map(Some)
        .ok_or_else(|| format!("conversion failed: this platform has no {integer}"));
    assert_eq!(told(w.load::<T>("v")), expected);
}

/// A struct as a platform of 64 bits may store it, and one of 32 bits load it.
#[derive(AData)]
struct Stored {
    /// An integer that both hold.
    count:  u64,
    /// The one that they may not both hold.
    offset: i64,
}

/// [`Stored`], whose fields are as wide as the platform is.
#[derive(AData, Debug, PartialEq)]
struct Loaded {
    /// An integer that every platform holds.
    count:  usize,
    /// The one that the platform may not hold.
    offset: isize,
}

/// An enum that takes any integer that it finds, by its first variant where that one holds it.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Number {
    Size(usize),
    Wide(u64),
}

#[test]
fn a_usize_that_the_platform_does_not_hold_fails_to_load_alone_or_in_another_type() {
    let size = usize::try_from(WIDE).ok();
    let integer = "`usize` for 4294967297";

    assert_loads(&WIDE, size, integer);
    assert_loads(&WIDE, size.map(Some), integer);
    assert_loads(&WIDE, size.map(Box::new), integer);
    assert_loads(&WIDE, size.map(Wrapping), integer);
    assert_loads(&WIDE, size.map(Saturating), integer);
    assert_loads(&WIDE, size.and_then(NonZero::new), integer);
    assert_loads(&(true, WIDE), size.map(|size| (true, size)), integer);
    assert_loads(&[1, WIDE], size.map(|size| [1, size]), integer);
    assert_loads(&vec![1, WIDE], size.map(|size| vec![1, size]), integer);
    assert_loads(&(1..WIDE), size.map(|size| 1..size), integer);

    let map = |size| BTreeMap::from([(String::from("k"), size)]);
    assert_loads(&BTreeMap::from([(String::from("k"), WIDE)]), size.map(map), integer);
}

#[test]
fn an_isize_that_the_platform_does_not_hold_fails_to_load_alone_or_in_another_type() {
    for (stored, integer) in [(ABOVE, "`isize` for 2147483648"), (BELOW, "`isize` for -2147483649")] {
        let offset = isize::try_from(stored).ok();

        assert_loads(&stored, offset, integer);
        assert_loads(&stored, offset.and_then(NonZero::new), integer);
        assert_loads(
            &Stored {
                count:  7,
                offset: stored,
            },
            offset.map(|offset| Loaded {
                count: 7,
                offset,
            }),
            integer,
        );
    }
}

#[test]
fn an_integer_that_the_platform_does_not_hold_is_told_as_such_by_each_read_of_it() {
    let table = table();
    let w = table.write().unwrap();
    w.store("v", &WIDE).unwrap();

    let scalar = Scalar::U64(WIDE);
    let leaf: Leaf<'_, usize> = w.fetch("v").unwrap().unwrap();
    let leaf_mut: LeafMut<'_, usize> = w.fetch_mut("v").unwrap().unwrap();

    let expected =
        usize::try_from(WIDE).map_err(|_| "conversion failed: this platform has no `usize` for 4294967297".into());
    for read in [
        usize::from_scalar(&scalar),
        usize::from_scalar_owned(scalar),
        leaf.get(),
        leaf_mut.get(),
        w.get_as("v", "").map(Option::unwrap),
    ] {
        assert_eq!(told(read), expected);
    }

    // It is sound, and loads whole as an integer of 64 bits, to which an enum may come where its first variant fails.
    assert_eq!(w.load("v").unwrap(), Some(WIDE));
    let number = usize::try_from(WIDE).map_or(Number::Wide(WIDE), Number::Size);
    assert_eq!(w.load("v").unwrap(), Some(number));

    #[cfg(feature = "serde")]
    assert_eq!(
        told(w.load_serde_value::<usize>("v").map(Option::unwrap)),
        usize::try_from(WIDE).map_err(|_| "serde error: invalid value: integer `4294967297`, expected usize".into())
    );

    // The key of a map is a text, which that of no `usize` is.
    w.store("v", &BTreeMap::from([(WIDE, true)])).unwrap();
    assert_eq!(
        told(w.load::<BTreeMap<usize, bool>>("v").map(Option::unwrap)),
        usize::try_from(WIDE)
            .map(|size| BTreeMap::from([(size, true)]))
            .map_err(|_| "unexpected key of a map at '4294967297'".into())
    );
}
