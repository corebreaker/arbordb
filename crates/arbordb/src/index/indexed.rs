//! [`AIndexed`]: the secondary indexes a type declares.

use std::{any::type_name, collections::BTreeSet};

use super::IndexDef;
use crate::error::{AdbError, AdbResult};

/// A type that declares secondary indexes, via `#[derive(AData)]`'s
/// `#[arbor(index(...))]` attributes.
///
/// Each attribute reads `index(name = "...", columns(a, b.c desc), unique)`: a column
/// names a field, or one of the struct that a field holds, `asc` unless followed by `desc`,
/// and `unique` is optional — `unique(nulls-not-distinct)` makes its `Null`s compare equal
/// (see [`Nulls`](super::Nulls)).
/// It takes each key once, every column in one `columns(...)`: a key given twice fails to compile.
///
/// An index names one column at least: an empty `columns()` fails to compile,
/// since the index would key every entity by no value: it would order none of them,
/// and a unique one would admit a single entity, whatever its value.
/// A table refuses to create an index whose [`IndexDef`], built by hand, has none
/// ([`SchemaMismatch`](crate::AdbError::SchemaMismatch)).
///
/// Each index takes a name of its own, since a table registers one index per name:
/// two `index(...)` of one name fail to compile, whatever their definitions.
/// The name is any text, the empty one included, which is never read as a path.
/// [`Table::create_indexes`](crate::Table::create_indexes) and [`Table::ensure_indexes`](crate::Table::ensure_indexes)
/// refuse an impl written by hand that declares two ([`SchemaMismatch`](crate::AdbError::SchemaMismatch)),
/// before they register any.
///
/// A column reads the field it names at the name at which the struct stores it,
/// else at the first of the field's aliases present, as `load` reads the field
/// (see the [module docs](crate::index#aliases)), or at its position in a positional struct.
/// So it must name a field stored there: one that `skip` or `skip_store` never stores,
/// or a flattened one, whose fields are stored in the object of the struct, fails to compile,
/// since the index would hold every entity under `Null`, whatever the value of the field.
///
/// It may name a field of the struct that a field holds, at any depth: `columns(order.id)` names each one
/// by its identifier, and reads the vnode that the accessor of the type reaches so (`trade.order().id()`).
/// It reads each field on the way as `load` does too, at its name, else at the first of its aliases present,
/// and goes through a flattened one, whose fields it finds in the object of the struct.
/// Each field on the way holds a derived struct or a range (`columns(period.start)`), an `Option` or a `Cow` of one,
/// or, once in a column, a type stored as one (`into`) or a pointer to one (`Box`, `Rc`, `Arc`):
/// the derive knows the fields of no other type.
/// So a column that goes through a scalar, a list, a map, an enum, a [`Value`](crate::Value),
/// a type whose [`AData`](crate::data::AData) impl is written by hand,
/// or a field that a function of its own stores (`with`, `store_with`), fails to compile,
/// and so does one that names no field that the struct there stores.
/// An [`IndexDef`] built by hand can index any vnode of a value, at its path.
///
/// It must name as well a field whose type may be stored as a scalar other than `Null`, which the column reads:
/// one on a struct, a list, a map, an `Option` of one of them, or an enum, even one of unit variants alone,
/// fails to compile, since the index would hold every entity under `Null` there too:
/// a tag stores an enum as an object, and `untagged` a unit variant as a `Null` leaf.
/// A [`Value`](crate::Value) compiles, since it may hold a scalar: a list or an object is indexed under `Null`.
/// An untagged enum compiles where a newtype variant may hold a scalar, which it stores bare,
/// a type stored as another one (`into`) where that one may be a scalar, and a pointer where what it holds may be one.
/// The derive looks no further than that one: where it is stored as another one in its turn,
/// or is an untagged enum that holds such a type bare, the column compiles, whatever that type is stored as.
/// A generic struct is checked once its type parameters are known, by its [`index_defs`](AIndexed::index_defs):
/// `cargo build` refuses such a column where a table takes its indexes, but `cargo check` does not.
/// The derive checks neither a field that a function of its own stores (`with`, `store_with`),
/// which may store anything, nor a type whose [`AData`](crate::data::AData) impl is written by hand.
///
/// Each column of an index names a field of its own:
/// a field named in two columns of one `index(...)` fails to compile, whatever their directions,
/// since the entries that the later one compares already share the value of the field:
/// it would order nothing, and only key each entry by that value again.
/// A table refuses to create an index whose [`IndexDef`], built by hand, has two columns at one path,
/// whatever their directions and aliases ([`SchemaMismatch`](crate::AdbError::SchemaMismatch)).
///
/// A column never reads the `default` of a field, which `load` falls back to where the value misses the field:
/// a value stored before the field existed, or whose field `skip_store_if` left out,
/// loads with the default, but is indexed under `Null` (see the [module docs](crate::index#defaults)).
/// So is one that misses a field on the way, or that holds `None` there.
///
/// The attributes fix each index's **schema** — its name, columns (in priority
/// order, each ASC or DESC) and uniqueness. [`index_defs`](AIndexed::index_defs)
/// pairs that schema with a **scope** (a path `pattern`) to produce ready-to-create
/// [`IndexDef`]s. The two compose: the type says *what* to index, the caller says
/// *which* entities.
pub trait AIndexed {
    /// The indexes declared on this type, each scoped to `pattern`, and each under a name of its own.
    ///
    /// `pattern` is a slash-separated **path pattern** (over access paths) naming
    /// which nodes are the indexed *entities* — the records the index sorts, and
    /// the anchor each column [`VPath`](crate::path::VPath) is resolved against. A
    /// `*` segment is a wildcard matching any single child; every other segment
    /// matches literally. It is **not** recursive: `*` spans exactly one level.
    ///
    /// For example `"users/*"` makes every direct child of `users`
    /// (`users/alice`, `users/bob`, …) an entity, so a column `age` indexes each
    /// `users/<id>`'s `age` leaf. The same `pattern` scopes every index the
    /// type declares.
    ///
    /// A table refuses to create an index whose pattern can select no value
    /// ([`InvalidPath`](crate::AdbError::InvalidPath)): the empty string `""`,
    /// which selects the table root alone, where no value is ever stored,
    /// or a pattern with a segment `.` or `..` (see [`IndexDef`]).
    ///
    /// The **schema** (names, columns, uniqueness) is fixed by the type's
    /// `#[arbor(index(...))]` attributes; `pattern` is the one thing supplied at
    /// call time — the type says *what* to index, the caller says *which* nodes.
    fn index_defs(pattern: &str) -> Vec<IndexDef>;
}

/// The indexes that `T` declares, each scoped to `pattern`, checked before a table registers any of them:
/// it fails with [`SchemaMismatch`](AdbError::SchemaMismatch) if two of them take one name,
/// since a table registers one index per name, and would keep the first one alone.
/// The derive refuses them at compile time: only an impl written by hand can declare them.
pub(crate) fn declared_indexes<T: AIndexed>(pattern: &str) -> AdbResult<Vec<IndexDef>> {
    let defs = T::index_defs(pattern);
    let mut names = BTreeSet::new();

    for def in &defs {
        if !names.insert(def.name()) {
            return Err(AdbError::SchemaMismatch(format!(
                "index '{name}' is declared twice by '{ty}': a table registers one index per name",
                name = def.name(),
                ty = type_name::<T>(),
            )));
        }
    }

    Ok(defs)
}
