//! `String` as `AData`, and the pointers of the standard library to a `str`: each is stored as the leaf of its text.
//!
//! So a field may change from one of them to another, and load the values stored before.
//! Their accessors are those of a `String`.

use std::{borrow::Cow, convert::identity, rc::Rc, sync::Arc};

use super::{
    leaf::{Leaf, LeafMut},
    AData,
    AValue,
    NodeEncoder,
    Scalar,
};

use crate::{
    access::{Reader, Writer},
    error::AdbResult,
    path::VPath,
};

/// Implements `AData` for a text, stored as a leaf: `$text` is made from the `String` that loads, by `$own`.
macro_rules! text_adata {
    ($text:ty, $own:path) => {
        impl AData for $text {
            type Mut<'t> = LeafMut<'t, String>;
            type Ref<'t> = Leaf<'t, String>;

            const COMES_BACK: bool = false;
            const MAY_BE_MISSING: bool = false;
            const MAY_NOT_END: bool = false;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                writer.put_scalar(at, Scalar::Str(String::from(&**self)))
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                enc.text(self)
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                String::from_scalar_owned(reader.leaf_at(at)?).map($own)
            }
        }
    };
}

text_adata!(String, identity);
text_adata!(Box<str>, Self::from);
text_adata!(Rc<str>, Self::from);
text_adata!(Arc<str>, Self::from);
text_adata!(Cow<'_, str>, Self::Owned);
