//! `PathBuf` as `AData`, and the pointers of the standard library to a `Path`: each is stored as the leaf of its text.
//!
//! So a field may change from one of them to another, or to a `String`, and load the values stored before.
//! The text keeps the separators that the path has, and so those of the platform that wrote it.
//!
//! A path that is not UTF-8 has no text: the store of a value that holds one is refused.
//! So a path is no [`AValue`](super::AValue), whose scalar never fails, and its accessors are those of a `String`.

use std::{
    borrow::Cow,
    convert::identity,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use super::{
    leaf::{Leaf, LeafMut},
    AData,
    NodeEncoder,
    Scalar,
};

use crate::{
    access::{Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
};

/// Implements `AData` for a path, stored as a leaf: `$path` is made from the `PathBuf` that loads, by `$own`.
macro_rules! path_adata {
    ($path:ty, $own:path) => {
        impl AData for $path {
            type Mut<'t> = LeafMut<'t, String>;
            type Ref<'t> = Leaf<'t, String>;

            const COMES_BACK: bool = false;
            const MAY_BE_MISSING: bool = false;
            const MAY_NOT_END: bool = false;

            fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
                match self.to_str() {
                    Some(text) => writer.put_scalar(at, Scalar::Str(String::from(text))),
                    None => Err(AdbError::NotUtf8(at.clone())),
                }
            }

            fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
                match self.to_str() {
                    Some(text) => enc.text(text),
                    None => Ok(enc.refuse(AdbError::NotUtf8(VPath::root()))),
                }
            }

            fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
                String::load(reader, at).map(PathBuf::from).map($own)
            }
        }
    };
}

path_adata!(PathBuf, identity);
path_adata!(Box<Path>, Self::from);
path_adata!(Rc<Path>, Self::from);
path_adata!(Arc<Path>, Self::from);
path_adata!(Cow<'_, Path>, Self::Owned);
