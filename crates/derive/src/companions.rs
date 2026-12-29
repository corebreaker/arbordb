//! [`Companions`]: the names of the items that the derive declares beside a type.

use quote::format_ident;
use syn::Ident;

use crate::derived_name::derived;

/// The names of the types that the derive declares beside a type that it stores field by field, or by its variants:
/// `ArborXxx`, `ArborXxxMut` and `ArborXxxDesc` for a type `Xxx`, a raw one without its `r#`.
///
/// Its user names them, so they are what the documentation says, whatever else stands in the module of the type.
/// An item of the user's own that has one of them clashes with it, and so do the accessors of two types there,
/// `Xxx` and `XxxMut`: the compiler reports it, since the derive sees neither the item nor the other type.
pub(crate) struct Companions {
    /// The read accessor.
    ref_name:  Ident,
    /// The write accessor.
    mut_name:  Ident,
    /// The descriptor, which holds the names of the type.
    desc_name: Ident,
}

impl Companions {
    /// The names of the companions of the type `name`.
    pub(crate) fn of(name: &Ident) -> Self {
        let name = derived(name);

        Self {
            ref_name:  format_ident!("Arbor{}", name),
            mut_name:  format_ident!("Arbor{}Mut", name),
            desc_name: format_ident!("Arbor{}Desc", name),
        }
    }

    /// The name of the read accessor.
    pub(crate) fn ref_name(&self) -> &Ident {
        &self.ref_name
    }

    /// The name of the write accessor.
    pub(crate) fn mut_name(&self) -> &Ident {
        &self.mut_name
    }

    /// The name of the descriptor.
    pub(crate) fn desc_name(&self) -> &Ident {
        &self.desc_name
    }
}
