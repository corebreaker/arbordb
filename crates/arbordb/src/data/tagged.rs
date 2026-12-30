//! `Result<T, E>` and `Bound<T>` as `AData`: each is stored as an object of one entry,
//! which holds, at the name of its variant, what that variant does.
//!
//! It is what the derive makes of an enum with these variants, whose tag is external, and each does all that
//! such an enum does. It clears the vnode that it finds before it stores a variant,
//! so that nothing of another one survives, and no struct flattens it.
//! [`Bound::Unbounded`], which holds nothing, has a `Null` leaf at its name, as any unit variant:
//! the Serde API stores that name alone, as a text.

use std::{marker::PhantomData, ops::Bound, sync::Arc};

use super::{
    refs::{AIdentifiable, AMut, ARef},
    AData,
    NodeEncoder,
    Scalar,
    Stored,
};

use crate::{
    access::{replace, Reader, Writer},
    error::{AdbError, AdbResult},
    path::{Segment, VPath},
};

/// The name at which a `Result` holds the value of an `Ok`.
const OK: &str = "Ok";

/// The name at which a `Result` holds the error of an `Err`.
const ERR: &str = "Err";

/// The name at which a `Bound` holds the value of an `Included`.
const INCLUDED: &str = "Included";

/// The name at which a `Bound` holds the value of an `Excluded`.
const EXCLUDED: &str = "Excluded";

/// The name at which a `Bound` holds the `Null` leaf of an `Unbounded`.
const UNBOUNDED: &str = "Unbounded";

/// Vacates the place of the vnode at `at`, if any, for a variant to take it, as the `store` of a derived enum does
/// (`arbordb-derive`, `enums/store.rs`): it removes the vnode, or puts a `Null` leaf in place of an element of a list,
/// which keeps its index, and writes nothing where no element is yet, as in a list that a `store` builds.
fn vacate<W: Writer>(writer: &W, at: &VPath) -> AdbResult<()> {
    if !matches!(at.last(), Some(Segment::Index(_))) {
        return writer.remove(at).map(drop);
    }

    if writer.exists_at(at)? {
        writer.put_scalar(at, Scalar::Null)?;
    }

    Ok(())
}

/// Stores the variant named `tag`, which holds `content`, in place of the vnode at `at`, if any.
fn store_variant<D: AData, W: Writer>(tag: &str, content: &D, writer: &W, at: &VPath) -> AdbResult<()> {
    vacate(writer, at)?;
    writer.ensure_container(at, false)?;

    content.store(writer, &at.child_name(tag))
}

/// Writes the variant named `tag`, which holds `content`, into `enc`.
fn encode_variant<D: AData>(tag: &str, content: &D, enc: &mut NodeEncoder) -> AdbResult<u32> {
    enc.begin()?;
    let content = content.encode_node(enc)?;

    Ok(enc.object(&[(tag, content)]))
}

/// The name of the variant that stands at `at`: the first one that its object holds, as a derived enum reads it.
fn tag_at<R: Reader>(reader: &R, at: &VPath) -> AdbResult<String> {
    let mut names = reader.keys_at(at)?.into_iter();

    names.next().ok_or_else(|| no_variant(at, None))
}

/// The error of a value at `at` that no variant takes, by the `tag` that it holds, if any.
fn no_variant(at: &VPath, tag: Option<String>) -> AdbError {
    AdbError::VariantNotFound {
        path: at.clone(),
        tag,
        expecting: None,
    }
}

impl<T: AData, E: AData> AData for Result<T, E> {
    type Mut<'t> = TaggedMut<'t, Self>;
    type Ref<'t> = Tagged<'t, Self>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        match self {
            Ok(value) => store_variant(OK, value, writer, at),
            Err(error) => store_variant(ERR, error, writer, at),
        }
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        match self {
            Ok(value) => encode_variant(OK, value, enc),
            Err(error) => encode_variant(ERR, error, enc),
        }
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let tag = tag_at(reader, at)?;

        match tag.as_str() {
            OK => T::load(reader, &at.child_name(OK)).map(Ok),
            ERR => E::load(reader, &at.child_name(ERR)).map(Err),
            _ => Err(no_variant(at, Some(tag))),
        }
    }
}

impl<T: AData> AData for Bound<T> {
    type Mut<'t> = TaggedMut<'t, Self>;
    type Ref<'t> = Tagged<'t, Self>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;
    const STORED: Stored = Stored::Container;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        match self {
            Self::Included(value) => store_variant(INCLUDED, value, writer, at),
            Self::Excluded(value) => store_variant(EXCLUDED, value, writer, at),
            Self::Unbounded => store_variant(UNBOUNDED, &(), writer, at),
        }
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        match self {
            Self::Included(value) => encode_variant(INCLUDED, value, enc),
            Self::Excluded(value) => encode_variant(EXCLUDED, value, enc),
            Self::Unbounded => encode_variant(UNBOUNDED, &(), enc),
        }
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let tag = tag_at(reader, at)?;

        match tag.as_str() {
            INCLUDED => T::load(reader, &at.child_name(INCLUDED)).map(Self::Included),
            EXCLUDED => T::load(reader, &at.child_name(EXCLUDED)).map(Self::Excluded),
            // As a unit variant of a derived enum, it asks nothing of what stands at its name.
            UNBOUNDED => Ok(Self::Unbounded),
            _ => Err(no_variant(at, Some(tag))),
        }
    }
}

/// A read accessor for a `V` that is told by the name of its variant: a `Result` or a [`Bound`].
///
/// Its `get` tells the variant that stands there, with the read accessor of what it holds:
///
/// ```
/// use arbordb::{data::Tagged, ArborDb};
///
/// # fn main() -> arbordb::AdbResult<()> {
/// let jobs = ArborDb::create_in_memory()?.open_table("jobs")?;
///
/// let w = jobs.write()?;
/// w.store("first", &Ok::<u32, String>(12))?;
/// w.store("second", &Err::<u32, String>(String::from("out of paper")))?;
/// w.commit()?;
///
/// let second: Tagged<'_, Result<u32, String>> =
///     jobs.read()?.fetch("second")?.expect("it was stored");
///
/// match second.get()? {
///     Ok(pages) => println!("{} pages", pages.get()?),
///     Err(reason) => assert_eq!(reason.get()?, "out of paper"),
/// }
/// # Ok(())
/// # }
/// ```
pub struct Tagged<'t, V: AData> {
    /// The cursor this accessor reads through.
    reader:  Arc<dyn Reader + 't>,
    /// The intra-value path of the object that holds the variant.
    base:    VPath,
    /// Binds the type `V` without storing one.
    _marker: PhantomData<fn() -> V>,
}

impl<'t, V: AData> Tagged<'t, V> {
    /// The read accessor of what the variant named `tag` holds.
    fn content<A: ARef<'t>>(&self, tag: &str) -> A {
        A::open(Arc::clone(&self.reader), self.base.child_name(tag))
    }
}

impl<'t, T: AData, E: AData> Tagged<'t, Result<T, E>> {
    /// Reads which of the two stands there, and opens the read accessor of the value of an `Ok`,
    /// or that of the error of an `Err`.
    pub fn get(&self) -> AdbResult<Result<T::Ref<'t>, E::Ref<'t>>> {
        let tag = tag_at(&self.reader, &self.base)?;

        match tag.as_str() {
            OK => Ok(Ok(self.content(OK))),
            ERR => Ok(Err(self.content(ERR))),
            _ => Err(no_variant(&self.base, Some(tag))),
        }
    }
}

impl<'t, T: AData> Tagged<'t, Bound<T>> {
    /// Reads which bound stands there, and opens the read accessor of its value, if it has one.
    pub fn get(&self) -> AdbResult<Bound<T::Ref<'t>>> {
        let tag = tag_at(&self.reader, &self.base)?;

        match tag.as_str() {
            INCLUDED => Ok(Bound::Included(self.content(INCLUDED))),
            EXCLUDED => Ok(Bound::Excluded(self.content(EXCLUDED))),
            UNBOUNDED => Ok(Bound::Unbounded),
            _ => Err(no_variant(&self.base, Some(tag))),
        }
    }
}

impl<V: AData> AIdentifiable for Tagged<'_, V> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, V: AData> ARef<'t> for Tagged<'t, V> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
            _marker: PhantomData,
        }
    }
}

/// A read/write accessor for a `V` that is told by the name of its variant: a `Result` or a [`Bound`].
///
/// Its `get` tells the variant that stands there, with the write accessor of what it holds,
/// and [`set`](Self::set) puts any other in its place.
pub struct TaggedMut<'t, V: AData> {
    /// The cursor this accessor reads and writes through.
    writer:  Arc<dyn Writer + 't>,
    /// The intra-value path of the object that holds the variant.
    base:    VPath,
    /// Binds the type `V` without storing one.
    _marker: PhantomData<fn() -> V>,
}

impl<'t, V: AData> TaggedMut<'t, V> {
    /// Puts `value` in place of whatever stands there, whole: nothing of it survives, whichever variant either is of.
    ///
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever `value` holds:
    /// `value` stands there, or the write is refused — by a unique index, say — and what was there is as it was.
    pub fn set(&self, value: &V) -> AdbResult<()> {
        replace(&self.writer, &self.base, value)
    }

    /// The write accessor of what the variant named `tag` holds.
    fn content<A: AMut<'t>>(&self, tag: &str) -> A {
        A::open(Arc::clone(&self.writer), self.base.child_name(tag))
    }
}

impl<'t, T: AData, E: AData> TaggedMut<'t, Result<T, E>> {
    /// Reads which of the two stands there, and opens the write accessor of the value of an `Ok`,
    /// or that of the error of an `Err`.
    pub fn get(&self) -> AdbResult<Result<T::Mut<'t>, E::Mut<'t>>> {
        let tag = tag_at(&self.writer, &self.base)?;

        match tag.as_str() {
            OK => Ok(Ok(self.content(OK))),
            ERR => Ok(Err(self.content(ERR))),
            _ => Err(no_variant(&self.base, Some(tag))),
        }
    }
}

impl<'t, T: AData> TaggedMut<'t, Bound<T>> {
    /// Reads which bound stands there, and opens the write accessor of its value, if it has one.
    pub fn get(&self) -> AdbResult<Bound<T::Mut<'t>>> {
        let tag = tag_at(&self.writer, &self.base)?;

        match tag.as_str() {
            INCLUDED => Ok(Bound::Included(self.content(INCLUDED))),
            EXCLUDED => Ok(Bound::Excluded(self.content(EXCLUDED))),
            UNBOUNDED => Ok(Bound::Unbounded),
            _ => Err(no_variant(&self.base, Some(tag))),
        }
    }
}

impl<V: AData> AIdentifiable for TaggedMut<'_, V> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t, V: AData> AMut<'t> for TaggedMut<'t, V> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
            _marker: PhantomData,
        }
    }
}
