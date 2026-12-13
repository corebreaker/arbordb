//! [`FieldNames`]: the names at which a struct stores its fields, for the derive to check at compile time.

/// The names at which a struct stores its fields,
/// in its own object or in that of a struct, or of a struct variant, that flattens it:
/// those of its own fields, and those of the structs it flattens in turn, at any depth.
///
/// `#[derive(AData)]` declares them in the `AFlatten` impl of each struct it stores field by field,
/// and checks, in a constant per pair of fields of a struct or of a struct variant,
/// that it stores no field at a name that a struct it flattens holds too,
/// nor two structs it flattens a field at one name: a value holds one vnode per name,
/// so the two fields would share it, and `store` keep one of them, or merge them.
/// In a variant of an internally tagged enum, it checks as well that no struct it flattens holds the name of the tag.
/// Public only so that the code the derive generates can build and check them from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub struct FieldNames {
    /// The names of the struct's own fields, each stored at a child of its object.
    own:       &'static [&'static str],
    /// The names of the structs it flattens, whose fields it stores in its own object.
    flattened: &'static [&'static FieldNames],
}

impl FieldNames {
    /// No name: those of a hand-written `AFlatten` impl, which declares none,
    /// so that the derive of a struct that flattens it checks no name against it.
    pub const NONE: Self = Self::new(&[], &[]);

    /// The names of a struct that stores its own fields at `own`, and flattens structs whose names are `flattened`.
    pub const fn new(own: &'static [&'static str], flattened: &'static [&'static FieldNames]) -> Self {
        Self {
            own,
            flattened,
        }
    }

    /// Whether a field is stored at `name`: one of the struct's own, or one of a struct it flattens, at any depth.
    pub const fn holds(&self, name: &str) -> bool {
        let mut index = 0;
        while index < self.own.len() {
            if same(self.own[index], name) {
                return true;
            }

            index += 1;
        }

        let mut index = 0;
        while index < self.flattened.len() {
            if self.flattened[index].holds(name) {
                return true;
            }

            index += 1;
        }

        false
    }

    /// Whether `self` and `other` both hold a field at one name, at any depth of either.
    pub const fn meets(&self, other: &FieldNames) -> bool {
        let mut index = 0;
        while index < self.own.len() {
            if other.holds(self.own[index]) {
                return true;
            }

            index += 1;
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
}

/// Whether `a` and `b` are the same string: `==` compares no `str` in a constant.
const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());

    if a.len() != b.len() {
        return false;
    }

    let mut index = 0;
    while index < a.len() {
        if a[index] != b[index] {
            return false;
        }

        index += 1;
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of a struct with the fields `x` and `y`.
    const POINT: FieldNames = FieldNames::new(&["x", "y"], &[]);

    /// The names of a struct with the field `w`, which flattens a point.
    const SIZED: FieldNames = FieldNames::new(&["w"], &[&POINT]);

    /// The names of a struct with the field `label`, which flattens a sized point, and so a point in turn.
    const LABELED: FieldNames = FieldNames::new(&["label"], &[&SIZED]);

    #[test]
    fn a_struct_holds_the_names_of_its_own_fields_and_those_of_the_structs_it_flattens_at_any_depth() {
        for name in ["label", "w", "x", "y"] {
            assert!(LABELED.holds(name), "{name}");
        }

        // A name of the same length, or a prefix, is another name.
        for name in ["", "z", "xx", "lab", "labels"] {
            assert!(!LABELED.holds(name), "{name}");
        }

        assert!(!FieldNames::NONE.holds("x"));
    }

    #[test]
    fn two_structs_meet_at_a_name_that_both_hold_at_any_depth_of_either() {
        let other = FieldNames::new(&["h", "y"], &[]);
        let apart = FieldNames::new(&["h"], &[&FieldNames::NONE]);

        // `y` is a field of the point that `LABELED` flattens through `SIZED`, and one of `other`'s own.
        assert!(LABELED.meets(&other));
        assert!(other.meets(&LABELED));
        assert!(SIZED.meets(&POINT));

        assert!(!LABELED.meets(&apart));
        assert!(!apart.meets(&LABELED));
        assert!(!LABELED.meets(&FieldNames::NONE));
        assert!(!FieldNames::NONE.meets(&LABELED));
    }
}
