//! The table of the `#[arbor(...)]` attributes that each shape reads.
//!
//! An attribute that does nothing where it is written fails to compile:
//! one that the expansion of the shape never reads, as the `tag` of a struct,
//! or one that only repeats what another one there already does, as `skip_load` beside `skip`.
//! It would compile, and read as one that applies: its author would believe that the struct is tagged,
//! that the variant answers to another tag, or that the field is stored through the function that a path names.
//! A type that changes shape, as an enum that turns untagged, would keep the attributes of the shape it had.
//!
//! There is one file per site: a type ([`unused_on_type`]), a variant ([`unused_on_variant`]),
//! a field or an element of a tuple variant ([`unused_on_field`]).
//! Each is a `match` on the key and on the shape of its site: the cells that read the key first,
//! then those that refuse it, each with its reason.
//! No arm catches a key, or a shape, that it does not name, but those that hold whatever the other is:
//! a new one needs its cells there before the derive compiles.
//! Each refusal points at the key, and those of a definition are reported at once.
//!
//! The table judges a key by its site, rather than by its value:
//! an alias that its field, or its variant, takes already is refused beside the other names
//! (`fields::aliases_apart`, `enums::tags`), as are a name that no path carries (`path_name`),
//! and an `index(...)`, or a part of one, that would read nothing (`index`).
//!
//! It leaves alone what the expansion reads, though it may change nothing:
//!
//! - an attribute that states what the derive does without it, and holds the derive to it as the definition changes;
//! - one that waits for what it applies to, a variant, a field or a name that the definition does not have yet;
//! - a `default` that a type makes useless, which the derive cannot tell, even less behind an alias of the type;
//! - an empty `#[arbor()]`, which gives nothing, as a macro may write it.
//!
//! The first is a `rename` at the name taken without it, a `rename_all` in the casing that Rust gives the names,
//! a `bound` that asks what the derive asks, or an `asc` column;
//! the second, a `content` where every variant is a unit, with no payload to store,
//! or a `rename_all` where each name has a `rename`.
//! The third is a bare `default` on an `Option`, which loads as `None` from a missing vnode without it,
//! or one on a field of a positional struct, or on an element of a tuple variant, before another that has none:
//! a list too short for the first misses the other too, which then loads only if it is an `Option`.

mod fields;
mod types;
mod variants;

pub(crate) use self::{
    fields::{unused_on_field, FieldSite},
    types::{unused_on_type, TypeShape, STORED_AS_ANOTHER},
    variants::unused_on_variant,
};
