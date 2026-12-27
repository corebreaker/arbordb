//! The parts that a type stores in a list, each of which is found there by its position alone:
//! the fields of a positional struct (`#[arbor(positional)]`), or the elements of a tuple variant.
//!
//! A part stands at its position among those that the type stores:
//! `skip` and `skip_store` leave one out, and the parts after it take its position, as Serde does.
//! `skip_store_if` leaves one out of some values alone, where the parts after it would each be read as another:
//! so it applies to the last part stored, whose omission shifts none.
//!
//! A `load` looks at the list first, which must hold no more elements than the type stores
//! (`arbordb::data::elements_at`): nothing would tell of one more. Where it holds fewer, each part that it lacks takes
//! its `default`, or loads as its type does where nothing stands.

use crate::{attr::FieldAttrs, field_code::load_value, field_type::FieldType, missing::Part, refusal};

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Error, Result as SynResult};

/// The position in the list of each part, whose attributes are `attrs`, or `None` for one that is never stored.
pub(crate) fn positions<'a>(attrs: impl IntoIterator<Item = &'a FieldAttrs>) -> Vec<Option<usize>> {
    let mut free = 0..;

    attrs
        .into_iter()
        .map(|attrs| if attrs.in_shape() { free.next() } else { None })
        .collect()
}

/// How many of `parts`, those of one list, the type stores: as many as the list holds at most.
pub(crate) fn stored<'p>(parts: impl IntoIterator<Item = Part<'p>>) -> usize {
    parts.into_iter().filter(|(_, attrs)| attrs.in_shape()).count()
}

/// Rejects `skip_store_if` on each part that another one stored follows, all of them at once,
/// each pointing at its predicate: the parts after it would take its position where the predicate leaves it out.
/// `attrs` are those of the parts of one list, each of which is a `noun`, and `holder` is the type that stores them,
/// as the refusal names both.
/// A `default` on the last part fills it back in, as on a field stored at its name.
pub(crate) fn none_shifted(attrs: &[&FieldAttrs], noun: &str, holder: &str) -> SynResult<()> {
    let mut refusals = Vec::new();

    for (index, part) in attrs.iter().enumerate() {
        if let Some(predicate) = part.skip_store_if()
            && attrs[index + 1..].iter().any(|later| later.in_shape())
        {
            // no-coverage:start — attribute-validation error (invalid input never compiles)
            refusals.push(Error::new_spanned(
                predicate,
                format!(
                    "`skip_store_if` applies only to the last {noun} that {holder} stores: \
                     the {noun}s after this one would take its position when it is left out"
                ),
            ));
            // no-coverage:stop
        }
    }

    refusal::all(refusals)
}

/// The statement that looks at the list of `parts`, at `at`, a `&VPath`, before any of them is loaded:
/// it fails where the list holds more elements than the type stores, or where another vnode stands in its place,
/// and where nothing does, unless `may_all_be_missing`, an expression of type `bool`, tells that each of them may be.
/// It binds `__len` to the number of its elements, which the load of a part with a `default` asks for ([`load_at`]).
pub(crate) fn list_checked<'p>(
    parts: impl IntoIterator<Item = Part<'p>>,
    may_all_be_missing: &TokenStream,
    at: &TokenStream,
) -> TokenStream {
    let most = stored(parts);

    quote! {
        let __len = ::arbordb::data::elements_at(__reader, #at, #most, #may_all_be_missing)?;
    }
}

/// The expression of the value of a part of the type `ty`, whose attributes are `attrs`, stored at `position`,
/// which returns on an error with `?`: the one at `path`, a `&VPath` that leads there,
/// or its default, if it has one, where the list, of `__len` elements ([`list_checked`]), ends before it.
/// `load_with` / `with` replace the `AData::load` of the type.
pub(crate) fn load_at(ty: &FieldType, attrs: &FieldAttrs, position: usize, path: &TokenStream) -> TokenStream {
    let load = load_value(ty, attrs.load_fn(), path);

    if attrs.field_default().is_none() {
        return load;
    }

    let default = attrs.default_expr(ty);

    quote! {
        if __len <= #position {
            #default
        } else {
            #load
        }
    }
}
