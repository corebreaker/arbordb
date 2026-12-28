//! `Box<T>`, `Rc<T>`, `Arc<T>` and `Cow<'_, T>` as `AData`: each is stored as what it holds,
//! and leaves no trace of itself.
//!
//! So a field may go behind a pointer, or out of it, with no change to the values stored before,
//! and its accessors are those of what it holds. An `Rc` or an `Arc` that several fields share is stored in each,
//! and loads as one pointer for each of them.
//!
//! A pointer may also hold a text (`Arc<str>`), stored as a `String` is, or a slice (`Box<[T]>`), as a `Vec<T>` is.
//!
//! A type may hold itself behind a pointer: a `Node`, whose field `next` is an `Option<Box<Node>>`.
//! The constants of `AData` tell the derive how a type is stored, and what its `load` does.
//! Those of a `Box<Node>` cannot be the ones of a `Node`, which reads them for its own:
//! two constants that read each other fail to compile (E0391).
//! So a `Box`, an `Rc` and an `Arc` have the constants of a type stored as another one (`from`, `into`),
//! which may hold it in turn as well: those that look into no such type, or else the default ones.
//! A `Cow` holds its value in place, and no type holds itself in place: it takes those of the value.
//!
//! A pointer is [`AFlatten`] where what it holds is. A struct that so flattens itself, which has no value,
//! fails to compile, since its names are those of the pointer, and the other way round (E0391 again).

use super::{
    leaf::{Leaf, LeafMut},
    seq::{encode_items, load_items, store_items},
    AData,
    AFlatten,
    FieldNames,
    NodeEncoder,
    Scalar,
    Seq,
    SeqMut,
    Stored,
};

use crate::{
    access::{Reader, Writer},
    error::AdbResult,
    path::VPath,
};

use std::{borrow::Cow, rc::Rc, sync::Arc};

/// Implements `AData` for a pointer to a slice, stored as the list of a `Vec` is:
/// `$pointer` is made from the `Vec` that loads, by `$own`.
macro_rules! slice_adata {
    ($pointer:ty, $own:path $(, $clone:ident)?) => {
        impl<T: AData $(+ $clone)?> AData for $pointer {
            type Mut<'t> = SeqMut<'t, T>;
            type Ref<'t> = Seq<'t, T>;

            const COMES_BACK: bool = false;
            const MAY_BE_MISSING: bool = false;
            const MAY_NOT_END: bool = false;
            const STORED: Stored = Stored::Container;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                store_items(self.iter(), writer, at)
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                encode_items(self.iter(), enc)
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                load_items(reader, at, $own)
            }
        }
    };
}

/// Implements `AData` for a pointer to a text, stored as the leaf of a `String` is:
/// `$pointer` is made from the `String` that loads, by `$own`.
macro_rules! text_adata {
    ($pointer:ty, $own:path) => {
        impl AData for $pointer {
            type Mut<'t> = LeafMut<'t, String>;
            type Ref<'t> = Leaf<'t, String>;

            const COMES_BACK: bool = false;
            const MAY_BE_MISSING: bool = false;
            const MAY_NOT_END: bool = false;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                writer.put_scalar(at, Scalar::Str(String::from(&**self)))
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                enc.leaf(&Scalar::Str(String::from(&**self)))
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                String::load(reader, at).map($own)
            }
        }
    };
}

/// Implements `AData` for a pointer of the standard library that owns what it holds, whatever that is.
macro_rules! pointer_adata {
    ($pointer:ident) => {
        impl<T: AData> AData for $pointer<T> {
            type Mut<'t> = T::Mut<'t>;
            type Ref<'t> = T::Ref<'t>;

            const MAY_BE_MISSING: bool = T::MAY_BE_MISSING_OR_DELEGATED;
            const MAY_BE_MISSING_OR_DELEGATED: bool = true;
            const STORED: Stored = T::STORED_OR_DELEGATED;
            const STORED_OR_DELEGATED: Stored = Stored::Any;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                T::store(self, writer, at)
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                T::encode_node(self, enc)
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                T::load(reader, at).map(Self::new)
            }
        }

        // The error of a field that cannot be flattened lists the types that can: a pointer to its type is none.
        #[diagnostic::do_not_recommend]
        impl<T: AFlatten> AFlatten for $pointer<T> {
            const NAMES: &'static FieldNames = T::NAMES;
        }

        slice_adata!($pointer<[T]>, Self::from);
        text_adata!($pointer<str>, Self::from);
    };
}

pointer_adata!(Box);
pointer_adata!(Rc);
pointer_adata!(Arc);

/// What it borrows is stored as what it owns is. It loads a value that it owns.
impl<T: AData + Clone> AData for Cow<'_, T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    const COMES_BACK: bool = T::COMES_BACK;
    const MAY_BE_MISSING: bool = T::MAY_BE_MISSING;
    const MAY_BE_MISSING_OR_DELEGATED: bool = T::MAY_BE_MISSING_OR_DELEGATED;
    const MAY_NOT_END: bool = T::MAY_NOT_END;
    const STORED: Stored = T::STORED;
    const STORED_OR_DELEGATED: Stored = T::STORED_OR_DELEGATED;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        T::store(self, writer, at)
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        T::encode_node(self, enc)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        T::load(reader, at).map(Self::Owned)
    }
}

#[diagnostic::do_not_recommend]
impl<T: AFlatten + Clone> AFlatten for Cow<'_, T> {
    const NAMES: &'static FieldNames = T::NAMES;
}

slice_adata!(Cow<'_, [T]>, Self::Owned, Clone);
text_adata!(Cow<'_, str>, Self::Owned);
