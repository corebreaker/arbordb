//! [`Stored`]: how a type stores its values, as far as the type tells,
//! for the derive of an index to check the fields that its columns name, and to find where a value holds them.

use std::cmp::Ordering;

use super::field_names::compared;
use crate::path::VPath;

/// A field that a derived struct stores: its identifier, by which a column names it, a raw one without its `r#`,
/// then the names at which `load` looks for it in the object of the struct, in turn:
/// the one at which it is stored, then each of its aliases.
/// A flattened field has no name: the object of the struct holds the fields of its type.
/// Nor has a field of a positional struct, which stands at its position in the list of the struct.
/// The bounds of a range are such fields, each at its own name.
/// Public only so that the code the derive generates can tell them from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
pub type StoredField = (&'static str, &'static [&'static str]);

/// How a type stores its values: what stands at the vnode of each of them, as far as the type tells
/// ([`AData::STORED`](super::AData::STORED)).
///
/// A column of an index names a field of the type that declares the index, or goes through that field
/// to one of the struct that it holds, and so on (`columns(order.id)`).
/// The derive of that type sees nothing of the type of a field but its name:
/// it asks the types themselves, in constants, which field each struct on the way stores,
/// and whether the last one may be stored as a scalar other than `Null`, the only vnode that a column does not read
/// as `Null`.
///
/// Each function that takes `fields` takes the identifiers that lead to a field, from the type down:
/// that of a field of the type, then each time that of a field of the struct that the one before holds.
///
/// Public only so that the code the derive generates can tell it and check it from the user's crate;
/// it is **not** part of the stable API.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum Stored {
    /// A vnode of which the type tells nothing, and which may so be a scalar other than `Null`:
    /// that of a scalar, of a type whose impl is written by hand, or of a field that a function of its own stores.
    Any,

    /// The object of a derived struct, or that of a range, whose fields are its bounds:
    /// the fields that it stores there, then how the type of each stores its values, in the same order.
    Struct(&'static [StoredField], &'static [Stored]),

    /// The list of a derived struct that is positional: the fields that it stores there, each at its index in the list,
    /// then how the type of each stores its values, in the same order.
    Positional(&'static [StoredField], &'static [Stored]),

    /// A vnode that is never a scalar other than `Null`, and of which the type tells no field:
    /// that of a list, of a map or of an enum, or the object into which a flattened type written by hand merges.
    Container,
}

/// Where the container of a derived struct holds one of its fields.
enum Place {
    /// In its object, at each of these names, in turn, or at the object itself for a flattened field, which has none.
    Names(&'static [&'static str]),
    /// In its list, at this index.
    Index(usize),
}

impl Stored {
    /// How an untagged enum stores its values, whose newtype variants each store bare an element of a type
    /// that stores its own as one of `elements`: any variant else stores a container, or a `Null` leaf.
    /// It tells no field, even where a variant holds a struct: a value of another variant has none of them.
    pub const fn one_of(elements: &[Self]) -> Self {
        let mut index = 0;

        while index < elements.len() {
            if matches!(elements[index], Self::Any) {
                return Self::Any;
            }

            index += 1;
        }

        Self::Container
    }

    /// Whether the last of `fields` holds a derived struct or a range, or an option of one:
    /// a column may go through it.
    pub const fn is_struct_at(self, fields: &[&str]) -> bool {
        matches!(self.at(fields), Some(Self::Struct(..) | Self::Positional(..)))
    }

    /// Whether the last of `fields` is a field that its struct stores.
    pub const fn is_stored_at(self, fields: &[&str]) -> bool {
        self.at(fields).is_some()
    }

    /// Whether the last of `fields` may be stored as a scalar other than `Null`, for a column to read.
    pub const fn may_be_scalar_at(self, fields: &[&str]) -> bool {
        matches!(self.at(fields), Some(Self::Any))
    }

    /// The paths at which a column on the last of `fields` looks for it in a value, in turn, as `load` does:
    /// at each of its names, in the object that holds it, which stands itself at each of the names of its own field,
    /// or at its index alone, in the list of a positional struct.
    ///
    /// A `load` that finds a field at one of its names reads that vnode alone, even where the rest is missing from it.
    /// So the path of the vnode comes after those that lead below it, to end the search there:
    /// the column reads an object, or the `Null` leaf of a `None`, as `Null`,
    /// rather than go on to an alias of the field, and find what `load` never reads.
    /// The last name of a field needs none, since nothing comes after it.
    pub(crate) fn paths(self, fields: &[&str]) -> Vec<VPath> {
        let mut paths = Vec::new();
        self.look_for(fields, VPath::root(), &mut paths);

        paths
    }

    /// Adds to `paths` those of the last of `fields` ([`paths`](Self::paths)) in a value that stands at `vnode`.
    fn look_for(self, fields: &[&str], vnode: VPath, paths: &mut Vec<VPath>) {
        let Some((ident, below)) = fields.split_first() else {
            return paths.push(vnode);
        };

        let (place, stored) = self
            .field(ident)
            .expect("the derive checks that each struct stores its field");

        let names = match place {
            Place::Names(names) => names,
            Place::Index(index) => return stored.look_for(below, vnode.child_index(index as u64), paths),
        };

        // A flattened field has no vnode of its own: that of its struct holds its fields.
        let Some((last, others)) = names.split_last() else {
            return stored.look_for(below, vnode, paths);
        };

        for name in others {
            let child = vnode.child_name(name);
            stored.look_for(below, child.clone(), paths);

            if !below.is_empty() {
                paths.push(child);
            }
        }

        stored.look_for(below, vnode.child_name(last), paths);
    }

    /// How the last of `fields` is stored, or the type itself where there is none:
    /// `None` where one of them is not a field that its struct stores, or where no struct stands to hold it.
    const fn at(self, fields: &[&str]) -> Option<Self> {
        let [ident, below @ ..] = fields else {
            return Some(self);
        };

        match self.field(ident) {
            Some((_, stored)) => stored.at(below),
            None => None,
        }
    }

    /// Where the container of the struct holds the field `ident`, and how that one is stored,
    /// where a struct that stores it stands: as its type tells,
    /// but for a flattened one whose type tells nothing, since its impl is written by hand.
    /// The object of the struct stands at its vnode, and never a scalar.
    const fn field(self, ident: &str) -> Option<(Place, Self)> {
        let (fields, types, positional) = match self {
            Self::Struct(fields, types) => (fields, types, false),
            Self::Positional(fields, types) => (fields, types, true),
            Self::Any | Self::Container => return None,
        };

        let mut index = 0;
        while index < fields.len() {
            let (field, names) = fields[index];
            if matches!(compared(field, ident), Ordering::Equal) {
                if positional {
                    return Some((Place::Index(index), types[index]));
                }

                let stored = match types[index] {
                    Self::Any if names.is_empty() => Self::Container,
                    stored => stored,
                };

                return Some((Place::Names(names), stored));
            }

            index += 1;
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place, whose `city` loads from `town`, then from `ville`, where it is missing.
    const PLACE: Stored = Stored::Struct(&[("city", &["city", "town", "ville"])], &[Stored::Any]);

    /// What is kept of a change: who made it.
    const AUDIT: Stored = Stored::Struct(&[("by", &["by"])], &[Stored::Any]);

    /// An order, stored at `orderId` for `id`, with a list, a place that loads from `spot` too,
    /// and two flattened fields: an audit, and a stamp whose type tells nothing.
    const ORDER: Stored = Stored::Struct(
        &[
            ("id", &["orderId"]),
            ("tags", &["tags"]),
            ("place", &["place", "spot"]),
            ("audit", &[]),
            ("stamp", &[]),
        ],
        &[Stored::Any, Stored::Container, PLACE, AUDIT, Stored::Any],
    );

    /// A trade, whose `order` loads from `purchase` too.
    const TRADE: Stored = Stored::Struct(
        &[("symbol", &["symbol"]), ("order", &["order", "purchase"])],
        &[Stored::Any, ORDER],
    );

    /// A tick, stored as a list: when it came, then the place it came from.
    const TICK: Stored = Stored::Positional(&[("at", &[]), ("place", &[])], &[Stored::Any, PLACE]);

    /// The last tick of a symbol, which loads from `previous` where it is missing.
    const QUOTE: Stored = Stored::Struct(&[("last", &["last", "previous"])], &[TICK]);

    #[test]
    fn a_field_of_a_positional_struct_is_looked_for_at_its_index() {
        for (stored, fields, expected) in [
            (TICK, &["at"][..], &["[0]"][..]),
            (TICK, &["place", "city"], &["[1]/city", "[1]/town", "[1]/ville"]),
            // A tick that misses its first field ends the search: the one before it is not read.
            (QUOTE, &["last", "at"], &["last[0]", "last", "previous[0]"]),
        ] {
            assert!(stored.may_be_scalar_at(fields), "{fields:?}");

            let paths = stored.paths(fields);
            assert_eq!(paths.iter().map(VPath::to_string).collect::<Vec<_>>(), expected);
        }

        // A column goes through such a struct, and names its fields alone, never their indexes.
        assert!(TICK.is_struct_at(&[]) && QUOTE.is_struct_at(&["last"]));
        assert!(!TICK.may_be_scalar_at(&[]) && !TICK.may_be_scalar_at(&["place"]));
        assert!(!TICK.is_stored_at(&["price"]) && !TICK.is_stored_at(&["0"]));
    }

    #[test]
    fn a_field_is_told_by_the_identifiers_that_lead_to_it() {
        for fields in [
            &["symbol"][..],
            &["order"],
            &["order", "id"],
            &["order", "tags"],
            &["order", "place", "city"],
            &["order", "audit", "by"],
        ] {
            assert!(TRADE.is_stored_at(fields), "{fields:?}");
        }

        // Neither a name at which a field is stored, nor an alias, is its identifier; a flattened field holds its own.
        for fields in [
            &["id"][..],
            &["order", "orderId"],
            &["purchase", "id"],
            &["order", "place", "town"],
            &["order", "by"],
            &["order", "identity"],
        ] {
            assert!(!TRADE.is_stored_at(fields), "{fields:?}");
        }

        // Nothing is known below a scalar, nor below a list.
        assert!(!TRADE.is_stored_at(&["symbol", "len"]));
        assert!(!TRADE.is_stored_at(&["order", "tags", "id"]));
    }

    #[test]
    fn a_column_goes_through_a_struct_alone_and_reads_a_scalar_alone() {
        for (fields, is_struct, may_be_scalar) in [
            (&["symbol"][..], false, true),
            (&["order"], true, false),
            (&["order", "id"], false, true),
            (&["order", "tags"], false, false),
            (&["order", "audit"], true, false),
            (&["order", "stamp"], false, false),
            (&["order", "missing"], false, false),
            (&["symbol", "len"], false, false),
        ] {
            assert_eq!(TRADE.is_struct_at(fields), is_struct, "{fields:?}");
            assert_eq!(TRADE.may_be_scalar_at(fields), may_be_scalar, "{fields:?}");
        }
    }

    #[test]
    fn an_untagged_enum_may_be_a_scalar_where_an_element_that_it_stores_bare_may() {
        for (elements, may_be_scalar) in [
            (&[][..], false),
            (&[Stored::Container, PLACE], false),
            (&[Stored::Any], true),
            (&[PLACE, Stored::Container, Stored::Any], true),
        ] {
            let stored = Stored::one_of(elements);

            assert_eq!(stored.may_be_scalar_at(&[]), may_be_scalar, "{elements:?}");
            assert!(!stored.is_struct_at(&[]), "{elements:?}");
        }
    }

    #[test]
    fn a_field_is_looked_for_at_each_name_on_the_way_until_a_vnode_stands_at_one() {
        for (fields, expected) in [
            (&["symbol"][..], &["symbol"][..]),
            (&["order"], &["order", "purchase"]),
            // An order that misses its identifier ends the search: its own alias is not read.
            (&["order", "id"], &["order/orderId", "order", "purchase/orderId"]),
            // The fields of a flattened one stand in the object that holds it.
            (&["order", "audit", "by"], &["order/by", "order", "purchase/by"]),
            (
                &["order", "place", "city"],
                &[
                    "order/place/city",
                    "order/place/town",
                    "order/place/ville",
                    "order/place",
                    "order/spot/city",
                    "order/spot/town",
                    "order/spot/ville",
                    "order",
                    "purchase/place/city",
                    "purchase/place/town",
                    "purchase/place/ville",
                    "purchase/place",
                    "purchase/spot/city",
                    "purchase/spot/town",
                    "purchase/spot/ville",
                ],
            ),
        ] {
            let paths = TRADE.paths(fields);
            assert_eq!(paths.iter().map(VPath::to_string).collect::<Vec<_>>(), expected);
        }
    }
}
