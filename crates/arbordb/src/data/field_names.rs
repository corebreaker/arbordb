//! [`FieldNames`]: the names at which a struct stores its fields, and those from which they load,
//! for the derive to check at compile time.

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
/// Public only so that the code the derive generates can build and check them from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub struct FieldNames {
    /// The names of the struct's own fields, each stored at a child of its object.
    own:       &'static [&'static str],
    /// The aliases of the struct's own fields, from which each loads where it is missing at its name.
    aliases:   &'static [&'static str],
    /// The names of the structs it flattens, whose fields it stores in its own object.
    flattened: &'static [&'static FieldNames],
}

impl FieldNames {
    /// No name, nor alias: those of a hand-written `AFlatten` impl, which declares none,
    /// so that the derive of a struct that flattens it checks no name, nor alias, against it.
    pub const NONE: Self = Self::new(&[], &[], &[]);

    /// The names of a struct that stores its own fields at `own`, loads them from `aliases` where they are missing,
    /// and flattens structs whose names are `flattened`.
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
        if contains(self.own, name) {
            return true;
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

    /// Whether a field loads from `name` where it is missing at its own:
    /// one of the struct's own has that alias, or one of a struct it flattens, at any depth.
    pub const fn has_alias(&self, name: &str) -> bool {
        if contains(self.aliases, name) {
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

    /// Whether a field of `self` has an alias at a name at which `other` holds a field, at any depth of either:
    /// where the field is missing, it would load the value of the other.
    pub const fn reads(&self, other: &FieldNames) -> bool {
        let mut index = 0;
        while index < self.aliases.len() {
            if other.holds(self.aliases[index]) {
                return true;
            }

            index += 1;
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
}

/// Whether `names` holds `name`, compared byte by byte: a constant can neither call `<[&str]>::contains`,
/// nor compare two `str` with `==`.
const fn contains(names: &[&str], name: &str) -> bool {
    let name = name.as_bytes();

    let mut index = 0;
    while index < names.len() {
        let held = names[index].as_bytes();

        if held.len() == name.len() {
            let mut byte = 0;
            while byte < name.len() && held[byte] == name[byte] {
                byte += 1;
            }

            if byte == name.len() {
                return true;
            }
        }

        index += 1;
    }

    false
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
    const LABELED: FieldNames = FieldNames::new(&["label"], &["title", "name"], &[&SIZED]);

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
}
