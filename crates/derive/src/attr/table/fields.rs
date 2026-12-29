//! The `#[arbor(...)]` attributes that a field reads, or an element of a tuple variant,
//! by where it stands ([`FieldSite`]), and by what its other attributes make of it ([`FieldShape`]).

use syn::Error;

use crate::{
    attr::{
        default::FieldDefault,
        field::{FieldAttrs, FieldKey as Key},
    },
    enums::Tagging::{self, Adjacent, External, Internal, Untagged},
};

/// Where a field stands, which tells how it is stored.
#[derive(Clone, Copy)]
pub(crate) enum FieldSite {
    /// In a struct, or in a struct variant: at its name.
    Named,
    /// In a positional struct: at its position among the fields that the struct stores.
    Positional,
    /// In a tuple variant: at its position among the elements that the variant stores.
    Element,
    /// Alone in a newtype variant, of an enum tagged so: as the payload of the variant.
    Newtype(Tagging),
}

impl FieldSite {
    /// What stands there, as a refusal names it.
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Named | Self::Positional => "field",
            Self::Element | Self::Newtype(_) => "element",
        }
    }
}

/// What the attributes of a field make of it, which tells what each of them does beside the others.
#[derive(Clone, Copy)]
enum FieldShape {
    /// Stored, and loaded.
    Whole,
    /// Stored, but never loaded, as the flag it holds has it: `skip_load`.
    Unloaded(&'static str),
    /// Never stored, nor loaded, as the flag it holds has it: `skip`, else `skip_store`.
    LeftOut(&'static str),
    /// Merged into the object that holds it (`flatten`), with no vnode of its own.
    Flattened,
}

impl FieldShape {
    /// The shape that `attrs` give the field.
    fn of(attrs: &FieldAttrs) -> Self {
        match (attrs.left_out_by(), attrs.unloaded_by()) {
            _ if attrs.is_flatten() => Self::Flattened,
            (Some(skip), _) => Self::LeftOut(skip),
            (None, Some(skip)) => Self::Unloaded(skip),
            (None, None) => Self::Whole,
        }
    }
}

/// The refusals of the attributes `attrs` that do nothing on the field, or on the element, at `site`,
/// each pointing at its key: those that the field would not read there, whatever the others are,
/// and those that another one leaves with nothing to do.
pub(crate) fn unused_on_field(attrs: &FieldAttrs, site: FieldSite) -> Vec<Error> {
    let shape = FieldShape::of(attrs);

    attrs
        .given()
        .iter()
        .filter_map(|given| {
            let key = *given.key();
            let unread = unread(key, site, attrs).map(|site| format!("does not apply to {site}"));

            given.refusal(unread.or_else(|| undone(key, shape, attrs, site.noun())))
        })
        .collect()
}

/// The place of the field, as the refusal of `key` ends, with why the key does nothing there,
/// or none where the expansion reads it.
fn unread(key: Key, site: FieldSite, attrs: &FieldAttrs) -> Option<&'static str> {
    use FieldSite::{Element, Named, Newtype, Positional};

    match (key, site) {
        (Key::Skip | Key::SkipStore | Key::SkipLoad | Key::StoreWith | Key::LoadWith | Key::With, _) => None,
        (Key::Rename | Key::Alias | Key::Flatten, Named) => None,
        // One that others follow in a list keeps their positions: `positions` refuses the predicate there.
        (Key::SkipStoreIf, Named | Positional | Element) => None,
        (Key::Default, Named | Positional | Element | Newtype(Internal | Adjacent | Untagged)) => None,
        // An element never loaded takes its default, wherever it stands.
        (Key::Default, Newtype(External)) if !attrs.loads_from_node() => None,

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        (Key::Rename, Positional) => Some("a field of a positional struct, which is stored at its position"),
        (Key::Alias, Positional) => Some("a field of a positional struct, which is loaded from its position"),
        (Key::Flatten, Positional) => {
            Some("a field of a positional struct, which is stored as a list: a flattened field merges into an object")
        }
        (Key::Rename, Element | Newtype(_)) => Some("an element of a tuple variant, which is stored at its position"),
        (Key::Alias, Element | Newtype(_)) => Some("an element of a tuple variant, which is loaded from its position"),
        (Key::Flatten, Element | Newtype(_)) => Some(
            "an element of a tuple variant, which is stored at its position: \
             only a named field merges into the object that holds it",
        ),
        (Key::SkipStoreIf, Newtype(_)) => {
            Some("the element of a newtype variant, which is stored as the variant's payload")
        }
        (Key::Default, Newtype(External)) => Some(
            "the element of a newtype variant under external tagging, \
             which stands at the name of the tag: a value with the tag never misses it",
        ),
        // no-coverage:stop
    }
}

/// Why `key` does nothing on a field that `attrs` give the shape `shape`, as its refusal ends,
/// or none where the expansion reads it. `noun` names the field, or the element.
fn undone(key: Key, shape: FieldShape, attrs: &FieldAttrs, noun: &str) -> Option<String> {
    use FieldShape::{Flattened, LeftOut, Unloaded, Whole};

    match (key, shape) {
        (Key::Flatten, _) => None,
        // The strongest flag alone is read.
        (Key::Skip, Whole | Unloaded(_) | LeftOut(_)) => None,
        (Key::SkipStore, Whole | Unloaded(_) | LeftOut("skip_store")) => None,
        (Key::SkipLoad, Whole | Unloaded(_)) => None,
        // How the field is stored, which one never loaded is all the same.
        (Key::Rename | Key::SkipStoreIf, Whole | Unloaded(_)) => None,
        (Key::StoreWith, Whole | Unloaded(_)) if !attrs.has_with() => None,
        // How it is loaded.
        (Key::Alias | Key::With | Key::Default, Whole) => None,
        (Key::LoadWith, Whole) if !attrs.has_with() => None,
        // A field never loaded takes its default: a bare one is the default that it takes without the attribute.
        (Key::Default, Unloaded(_) | LeftOut(_)) if matches!(attrs.field_default(), Some(FieldDefault::Path(_))) => {
            None
        }

        // no-coverage:start — attribute-validation error (invalid input never compiles)
        (Key::Rename | Key::With, LeftOut(skip)) => Some(format!(
            "conflicts with `{skip}`: the {noun} is never stored, nor loaded"
        )),
        (Key::SkipStoreIf | Key::StoreWith, LeftOut(skip)) => {
            Some(format!("conflicts with `{skip}`: the {noun} is never stored"))
        }
        (Key::Alias | Key::LoadWith, Unloaded(skip) | LeftOut(skip)) | (Key::With, Unloaded(skip)) => {
            Some(format!("conflicts with `{skip}`: the {noun} is never loaded"))
        }
        (Key::SkipStore | Key::SkipLoad, LeftOut(skip)) => {
            Some(format!("repeats `{skip}`: the {noun} is never stored, nor loaded"))
        }
        (Key::Default, Unloaded(skip) | LeftOut(skip)) => Some(format!(
            "repeats `{skip}`: the {noun} is never loaded, and takes its default without it"
        )),
        (Key::StoreWith, Whole | Unloaded(_)) => Some(format!(
            "cannot be combined with `with`, whose module stores the {noun}"
        )),
        (Key::LoadWith, Whole) => Some(format!("cannot be combined with `with`, whose module loads the {noun}")),
        (_, Flattened) => Some(format!(
            "cannot be combined with `flatten`: the {noun} has no vnode of its own"
        )),
        // no-coverage:stop
    }
}
