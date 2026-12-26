//! [`FieldNames`]: the names at which a struct stores its fields, and those from which they load,
//! for the derive to check at compile time.

use std::cmp::Ordering;

/// The names at which a struct stores its fields, and the aliases from which they load where they are missing,
/// in its own object or in that of a struct, or of a struct variant, that flattens it:
/// those of its own fields, and those of the structs it flattens in turn, at any depth.
///
/// `#[derive(AData)]` declares them in the `AFlatten` impl of each struct it stores field by field,
/// and checks, in a constant per pair of fields of a struct or of a struct variant,
/// that it stores no field at a name that a struct it flattens holds too,
/// nor two structs it flattens a field at one name: a value holds one vnode per name,
/// so the two fields would share it, and `store` keep one of them, or merge them.
/// It checks as well that no field has an alias at a name at which another one of the object is stored:
/// where the field is missing, it would load the other's value.
/// In a variant of an internally tagged enum, it checks that no struct it flattens holds the name of the tag,
/// nor a field with that alias.
///
/// Each list is sorted, for two of them to be compared in one pass over both:
/// the compiler refuses a constant that it evaluates in too many steps (`long_running_const_eval`),
/// as one that compared each name of a struct with each of another would for two wide structs.
/// Public only so that the code the derive generates can build and check them from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub struct FieldNames {
    /// The names of the struct's own fields, each stored at a child of its object, in the order of their bytes.
    own:       &'static [&'static str],
    /// The aliases of the struct's own fields, from which each loads where it is missing at its name,
    /// in the order of their bytes.
    aliases:   &'static [&'static str],
    /// The names of the structs it flattens, whose fields it stores in its own object.
    flattened: &'static [&'static FieldNames],
}

impl FieldNames {
    /// No name, nor alias: those of a hand-written `AFlatten` impl, which declares none,
    /// so that the derive of a struct that flattens it checks no name, nor alias, against it.
    pub const NONE: Self = Self::new(&[], &[], &[]);

    /// The names of a struct that stores its own fields at `own`, loads them from `aliases` where they are missing,
    /// both in the order of their bytes, and flattens structs whose names are `flattened`.
    pub const fn new(
        own: &'static [&'static str],
        aliases: &'static [&'static str],
        flattened: &'static [&'static FieldNames],
    ) -> Self {
        Self {
            own,
            aliases,
            flattened,
        }
    }

    /// Whether a field is stored at `name`: one of the struct's own, or one of a struct it flattens, at any depth.
    pub const fn holds(&self, name: &str) -> bool {
        self.holds_any(&[name])
    }

    /// Whether a field loads from `name` where it is missing at its own:
    /// one of the struct's own has that alias, or one of a struct it flattens, at any depth.
    pub const fn has_alias(&self, name: &str) -> bool {
        if share(self.aliases, &[name]) {
            return true;
        }

        let mut index = 0;
        while index < self.flattened.len() {
            if self.flattened[index].has_alias(name) {
                return true;
            }

            index += 1;
        }

        false
    }

    /// Whether `self` and `other` both hold a field at one name, at any depth of either.
    pub const fn meets(&self, other: &FieldNames) -> bool {
        if other.holds_any(self.own) {
            return true;
        }

        let mut index = 0;
        while index < self.flattened.len() {
            if self.flattened[index].meets(other) {
                return true;
            }

            index += 1;
        }

        false
    }

    /// Whether a field of `self` has an alias at a name at which `other` holds a field, at any depth of either:
    /// where the field is missing, it would load the value of the other.
    pub const fn reads(&self, other: &FieldNames) -> bool {
        if other.holds_any(self.aliases) {
            return true;
        }

        let mut index = 0;
        while index < self.flattened.len() {
            if self.flattened[index].reads(other) {
                return true;
            }

            index += 1;
        }

        false
    }

    /// Whether a field is stored at one of `names`, in the order of their bytes:
    /// one of the struct's own, or one of a struct it flattens, at any depth.
    const fn holds_any(&self, names: &[&str]) -> bool {
        if share(self.own, names) {
            return true;
        }

        let mut index = 0;
        while index < self.flattened.len() {
            if self.flattened[index].holds_any(names) {
                return true;
            }

            index += 1;
        }

        false
    }
}

/// Whether `first` and `second` hold one name, each in the order of its bytes:
/// the lesser of the next two names is in neither, and gives way to the next one of its list.
const fn share(first: &[&str], second: &[&str]) -> bool {
    let (mut left, mut right) = (0, 0);

    while left < first.len() && right < second.len() {
        match compared(first[left], second[right]) {
            Ordering::Equal => return true,
            Ordering::Less => left += 1,
            Ordering::Greater => right += 1,
        }
    }

    false
}

/// The order of two names, that of their bytes, as `Ord` has it for two `str`, which a constant cannot call.
pub(super) const fn compared(first: &str, second: &str) -> Ordering {
    let (first, second) = (first.as_bytes(), second.as_bytes());

    let mut index = 0;
    while index < first.len() && index < second.len() {
        if first[index] < second[index] {
            return Ordering::Less;
        }

        if first[index] > second[index] {
            return Ordering::Greater;
        }

        index += 1;
    }

    if first.len() < second.len() {
        Ordering::Less
    } else if first.len() > second.len() {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of a struct with the fields `x`, which loads from `left` where it is missing, and `y`.
    const POINT: FieldNames = FieldNames::new(&["x", "y"], &["left"], &[]);

    /// The names of a struct with the field `w`, which loads from `width`, and flattens a point.
    const SIZED: FieldNames = FieldNames::new(&["w"], &["width"], &[&POINT]);

    /// The names of a struct with the field `label`, which loads from `title` or `name`,
    /// and flattens a sized point, and so a point in turn.
    const LABELED: FieldNames = FieldNames::new(&["label"], &["name", "title"], &[&SIZED]);

    #[test]
    fn a_struct_holds_the_names_of_its_own_fields_and_those_of_the_structs_it_flattens_at_any_depth() {
        for name in ["label", "w", "x", "y"] {
            assert!(LABELED.holds(name), "{name}");
        }

        // A name of the same length, even one that differs from `label` in its last byte alone, or a prefix,
        // is another name; an alias is not one at which a field is stored.
        for name in ["", "z", "xx", "lab", "labex", "labels", "title", "width", "left"] {
            assert!(!LABELED.holds(name), "{name}");
        }

        assert!(!FieldNames::NONE.holds("x"));
    }

    #[test]
    fn a_struct_has_the_aliases_of_its_own_fields_and_those_of_the_structs_it_flattens_at_any_depth() {
        for name in ["title", "name", "width", "left"] {
            assert!(LABELED.has_alias(name), "{name}");
        }

        // A name at which a field is stored is not an alias, nor is a prefix.
        for name in ["", "label", "w", "x", "y", "lef", "titles"] {
            assert!(!LABELED.has_alias(name), "{name}");
        }

        assert!(!FieldNames::NONE.has_alias("left"));
    }

    #[test]
    fn two_structs_meet_at_a_name_that_both_hold_at_any_depth_of_either() {
        let other = FieldNames::new(&["h", "y"], &[], &[]);
        let apart = FieldNames::new(&["h"], &["y"], &[&FieldNames::NONE]);

        // `y` is a field of the point that `LABELED` flattens through `SIZED`, and one of `other`'s own.
        assert!(LABELED.meets(&other));
        assert!(other.meets(&LABELED));
        assert!(SIZED.meets(&POINT));

        // An alias of `apart` at the name `y` is no field stored there.
        assert!(!LABELED.meets(&apart));
        assert!(!apart.meets(&LABELED));
        assert!(!LABELED.meets(&FieldNames::NONE));
        assert!(!FieldNames::NONE.meets(&LABELED));
    }

    #[test]
    fn a_struct_reads_another_where_one_of_its_aliases_is_a_name_that_the_other_holds_at_any_depth_of_either() {
        /// The names of a struct with the field `width`, which another flattens.
        const WIDTH: FieldNames = FieldNames::new(&["width"], &[], &[]);

        let left = FieldNames::new(&["left"], &[], &[]);
        let wide = FieldNames::new(&["h"], &[], &[&WIDTH]);
        let reader = FieldNames::new(&[], &["h", "w"], &[]);

        // `left` and `width` are aliases of the point and of the sized point that `LABELED` flattens.
        assert!(LABELED.reads(&left));
        assert!(LABELED.reads(&wide));
        assert!(SIZED.reads(&left));

        // `w` is a field of the sized point that `LABELED` flattens.
        assert!(reader.reads(&LABELED));

        // Neither holds a field with an alias at a name that the other holds.
        assert!(!left.reads(&LABELED));
        assert!(!wide.reads(&LABELED));
        assert!(!LABELED.reads(&reader));
        assert!(!POINT.reads(&SIZED));
        assert!(!LABELED.reads(&FieldNames::NONE));
        assert!(!FieldNames::NONE.reads(&LABELED));
    }

    #[test]
    fn names_compare_as_the_derive_sorts_them() {
        let names = ["", "a", "a b", "a_b", "ab", "abc", "b", "B", "é", "ab\u{0}"];

        for first in names {
            for second in names {
                assert_eq!(compared(first, second), first.cmp(second), "{first:?} and {second:?}");
            }
        }
    }

    #[test]
    fn two_lists_share_a_name_wherever_it_stands_in_either() {
        let names = ["a", "c", "e", "g"];

        for name in names {
            assert!(share(&names, &[name]) && share(&[name], &names), "{name}");
            assert!(share(&names, &["B", name, "z"]), "{name}");
        }

        for apart in [&[][..], &["b"], &["b", "d", "f", "h"], &["A", "aa", "z"]] {
            assert!(!share(&names, apart) && !share(apart, &names), "{apart:?}");
        }
    }
}
