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

use crate::{
    codec::{Depth, NodeEncoder},
    data::AData,
    error::AdbResult,
};

/// Encodes `value`, whose root stands at `depth`, straight into a value blob, bypassing the intermediate
/// [`Value`](crate::Value) tree — the fast path behind `WriteTxn::store`.
pub(crate) fn encode_data<T: AData>(value: &T, depth: Depth) -> AdbResult<Vec<u8>> {
    NodeEncoder::blob(depth, |enc| value.encode_node(enc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{access::MemWriter, codec::encode, data::Bytes, path::VPath};
    use std::collections::BTreeMap;

    /// The reference blob: the pre-direct-encoder path — decompose into a `Value`
    /// through `store`, then encode that tree.
    fn reference<T: AData>(value: &T) -> Vec<u8> {
        let writer = MemWriter::new(Depth::default());
        value.store(&writer, &VPath::root()).unwrap();

        encode(&writer.into_value(), Depth::default()).unwrap()
    }

    /// Every `AData::encode_node` override MUST emit the byte-for-byte blob the
    /// `Value`-based default produces, so the direct path is a faithful replacement.
    fn assert_matches<T: AData>(value: &T) {
        assert_eq!(encode_data(value, Depth::default()).unwrap(), reference(value));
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
