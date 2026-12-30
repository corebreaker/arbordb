//! The typed **direct encoder**: building a value blob straight from an [`AData`]
//! value, without the intermediate [`Value`](crate::Value) tree.
//!
//! `WriteTxn::store` used to decompose a typed value into an in-memory `Value`
//! (a `BTreeMap`-backed tree, one heap key per field) and then walk that tree a
//! second time to encode it. [`encode_data`] instead drives the value's own
//! [`AData::encode_node`] to emit the blob in a single children-first pass — no
//! `Value`, no second walk. The scalars, containers, and simple derived structs
//! override `encode_node` to take this path; anything with a custom or flattened
//! store falls back to the (still correct) default, which builds the value in memory first.
//!
//! An override must write the bytes that the default would: [`encodes_as_stored`] checks it,
//! in the tests of this crate as in those of a type written by hand.

use crate::{
    access::MemTree,
    codec::{Depth, NodeEncoder, ValueBlob},
    data::AData,
    error::AdbResult,
    path::VPath,
};

/// Encodes `value`, whose root stands at `depth`, straight into a value blob, bypassing the intermediate
/// [`Value`](crate::Value) tree — the fast path behind `WriteTxn::store`.
pub(crate) fn encode_data<T: AData>(value: &T, depth: Depth) -> AdbResult<ValueBlob> {
    NodeEncoder::blob(depth, |enc| value.encode_node(enc))
}

/// Whether [`AData::encode_node`] writes `value` as the bytes that its [`store`](AData::store) comes to, as it must.
/// It is for the tests of a type whose `encode_node` is written by hand.
///
/// [`WriteTxn::store`](crate::txn::WriteTxn::store) runs `encode_node`, and the mutable accessors run `store`:
/// where the two differ, what is stored depends on which one ran.
/// To compare the values that they store may not show it: where `encode_node` writes the names of an object
/// out of order, the two values are equal, but a read of a field may miss it.
///
/// The answer is about `value` alone. Ask for each shape that the type takes:
/// a map with no entry, for instance, then one with several.
///
/// # Errors
///
/// Those of `store` and of `encode_node`, [`TooDeep`](crate::AdbError::TooDeep) among them,
/// for a value that is more than 128 steps deep.
///
/// # Panics
///
/// In a build with debug assertions, names out of order panic in [`NodeEncoder::object`], before there is an answer.
pub fn encodes_as_stored<T: AData>(value: &T) -> AdbResult<bool> {
    let stored = MemTree::new();
    value.store(&stored, &VPath::root())?;

    Ok(encode_data(value, Depth::default())? == stored.into_tree().blob()?)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::data::Bytes;

    /// Asserts that the direct encoder writes `value` as the default would, through its `store`.
    #[track_caller]
    fn assert_matches<T: AData>(value: &T) {
        assert!(encodes_as_stored(value).unwrap());
    }

    #[test]
    fn direct_matches_the_value_path_for_scalars() {
        assert_matches(&42i64);
        assert_matches(&true);
        assert_matches(&String::from("hello"));
        assert_matches(&3.5f64);
        assert_matches(&7u8);
        assert_matches(&Bytes(vec![0, 1, 2, 255]));
    }

    #[test]
    fn direct_matches_the_value_path_for_options() {
        assert_matches(&Some(5i64));
        assert_matches(&Option::<i64>::None);
        assert_matches(&Some(String::from("x")));
    }

    #[test]
    fn direct_matches_the_value_path_for_lists() {
        assert_matches(&vec![1i64, 2, 3]);
        assert_matches(&Vec::<i64>::new());
        assert_matches(&vec![String::from("a"), String::from("bb")]);
    }

    #[test]
    fn direct_matches_the_value_path_for_tuples_and_arrays() {
        assert_matches(&(5i64, String::from("five"), Some(true)));
        assert_matches(&(vec![(1i64, 2i64), (3, 4)],));
        assert_matches(&[[1i64, 2], [3, 4]]);
        assert_matches(&[None, Some((String::from("x"), [0i64; 0]))]);
        assert_matches(&<[String; 0]>::default());
    }

    #[test]
    fn direct_matches_the_value_path_for_maps_and_nesting() {
        let mut map: BTreeMap<String, i64> = BTreeMap::new();
        map.insert(String::from("zoe"), 9);
        map.insert(String::from("amy"), 1);
        map.insert(String::from("mia"), 5);
        assert_matches(&map);

        let mut nested: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        nested.insert(String::from("evens"), vec![2, 4, 6]);
        nested.insert(String::from("odds"), vec![1, 3, 5]);
        assert_matches(&nested);

        let mut opts: BTreeMap<String, Option<String>> = BTreeMap::new();
        opts.insert(String::from("set"), Some(String::from("v")));
        opts.insert(String::from("unset"), None);
        assert_matches(&opts);
    }
}
