//! `Value` as `AData`: a part of a value whose shape its type does not tell, beside others whose types do.
//!
//! A [`Value`] is stored as what it holds, by the types that hold as much: a leaf as its scalar,
//! a list as a `Vec<Value>`, an object as a `BTreeMap<String, Value>`.
//! It loads from any vnode, in one read of the whole ([`Reader::value_at`]), rather than in one for each vnode below.
//!
//! Its accessors, [`Document`] and [`DocumentMut`], tell which kind of vnode stands there,
//! then go down into it by the accessors of these types.

use std::sync::Arc;

use super::{
    refs::{AIdentifiable, AMut, ARef},
    AData,
    Leaf,
    LeafMut,
    Map,
    MapMut,
    NodeEncoder,
    Scalar,
    Seq,
    SeqMut,
};

use crate::{
    access::{replace, unexpected, Reader, Writer},
    error::AdbResult,
    path::VPath,
    value::Value,
    vnode::NodeKind,
};

impl AData for Value {
    type Mut<'t> = DocumentMut<'t>;
    type Ref<'t> = Document<'t>;

    const COMES_BACK: bool = false;
    const MAY_BE_MISSING: bool = false;
    const MAY_NOT_END: bool = false;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        match self {
            Self::Leaf(scalar) => writer.put_scalar(at, scalar.clone()),
            Self::List(elements) => elements.store(writer, at),
            Self::Node(entries) => entries.store(writer, at),
        }
    }

    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.value(self)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        reader.value_at(at)
    }
}

/// The kind of the vnode at `at`, which must stand there, whatever it is.
fn kind_of<R: Reader>(reader: &R, at: &VPath) -> AdbResult<NodeKind> {
    match reader.kind_at(at)? {
        Some(kind) => Ok(kind),
        // No vnode stands at `at`, so the error never tells the kind named here.
        None => Err(unexpected(reader, at, NodeKind::Object.as_str())),
    }
}

/// A read accessor for a [`Value`]: a file, or a part of one, whose shape is known only once it is read.
///
/// It tells the [kind](Self::kind) of what stands there, then goes down into it, as a [leaf](Self::leaf),
/// a [list](Self::list) or a [map](Self::map), and reads no more than what is asked for.
/// [`get`](Self::get) reads the whole of it.
///
/// ```
/// use arbordb::{
///     data::{Document, Scalar},
///     AdbResult,
///     ArborDb,
///     NodeKind,
///     Value,
/// };
///
/// # fn main() -> AdbResult<()> {
/// let events = ArborDb::create_in_memory()?.open_table("events")?;
///
/// let mut event = Value::new_empty_node();
/// event.set_value("size", Value::Leaf(Scalar::I64(3)));
/// event.set_value("tags[0]", Value::Leaf(Scalar::Str(String::from("new"))));
///
/// let w = events.write()?;
/// w.store("first", &event)?;
/// w.commit()?;
///
/// let first: Document<'_> = events.read()?.fetch("first")?.expect("a file at that path");
/// assert_eq!(first.kind()?, NodeKind::Object);
/// assert_eq!(first.map().keys()?, ["size", "tags"]);
///
/// // Each entry of the map, as each element of a list, is such an accessor in turn.
/// let tags = first.map().get("tags")?.expect("an entry of that name");
/// assert_eq!(tags.kind()?, NodeKind::List);
/// assert_eq!(tags.get()?, event.get_value("tags").unwrap());
/// # Ok(())
/// # }
/// ```
pub struct Document<'t> {
    /// The cursor this accessor reads through.
    reader: Arc<dyn Reader + 't>,
    /// The intra-value path of the vnode that holds the value.
    base:   VPath,
}

impl<'t> Document<'t> {
    /// The kind of what stands there; errors if nothing does.
    pub fn kind(&self) -> AdbResult<NodeKind> {
        kind_of(&self.reader, &self.base)
    }

    /// Reads the whole of it, as a `load` does; errors if nothing stands there.
    pub fn get(&self) -> AdbResult<Value> {
        Value::load(&self.reader, &self.base)
    }

    /// A read accessor for it as a leaf, which holds a scalar of any type.
    ///
    /// It is opened whatever stands there, as those of [`list`](Self::list) and of [`map`](Self::map) are:
    /// its reads fail where a vnode of another [kind](Self::kind) does.
    pub fn leaf(&self) -> Leaf<'t, Scalar> {
        self.accessor()
    }

    /// A read accessor for it as a list, each element of which is of any shape in turn.
    pub fn list(&self) -> Seq<'t, Value> {
        self.accessor()
    }

    /// A read accessor for it as a map, each value of which is of any shape in turn.
    pub fn map(&self) -> Map<'t, Value> {
        self.accessor()
    }

    /// An accessor of another type for the same vnode.
    fn accessor<A: ARef<'t>>(&self) -> A {
        A::open(Arc::clone(&self.reader), self.base.clone())
    }
}

impl AIdentifiable for Document<'_> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> ARef<'t> for Document<'t> {
    fn open(reader: Arc<dyn Reader + 't>, base: VPath) -> Self {
        Self {
            reader,
            base,
        }
    }
}

/// A read/write accessor for a [`Value`], as [`Document`] reads one.
///
/// [`set`](Self::set) replaces the whole of it, by a value of any shape;
/// a part of it changes through the accessor of its [list](Self::list), of its [map](Self::map)
/// or of its [leaf](Self::leaf).
pub struct DocumentMut<'t> {
    /// The cursor this accessor reads and writes through.
    writer: Arc<dyn Writer + 't>,
    /// The intra-value path of the vnode that holds the value.
    base:   VPath,
}

impl<'t> DocumentMut<'t> {
    /// The kind of what stands there, as [`Document::kind`] tells it.
    pub fn kind(&self) -> AdbResult<NodeKind> {
        kind_of(&self.writer, &self.base)
    }

    /// Reads the whole of it, as [`Document::get`] does.
    pub fn get(&self) -> AdbResult<Value> {
        Value::load(&self.writer, &self.base)
    }

    /// Puts `value` in place of whatever stands there, whole: nothing of it survives, whatever the shape of either.
    ///
    /// Through an accessor from `fetch_mut`, it is one write of the transaction, whatever the shape of `value`:
    /// `value` stands there, or the write is refused — by a unique index, say — and what was there is as it was.
    pub fn set(&self, value: &Value) -> AdbResult<()> {
        replace(&self.writer, &self.base, value)
    }

    /// A read/write accessor for it as a leaf, whose scalar may be replaced by one of any other type.
    ///
    /// It is opened whatever stands there, as those of [`list`](Self::list) and of [`map`](Self::map) are:
    /// its reads fail where a vnode of another [kind](Self::kind) does.
    pub fn leaf(&self) -> LeafMut<'t, Scalar> {
        self.accessor()
    }

    /// A read/write accessor for it as a list, each element of which is of any shape in turn.
    pub fn list(&self) -> SeqMut<'t, Value> {
        self.accessor()
    }

    /// A read/write accessor for it as a map, each value of which is of any shape in turn.
    pub fn map(&self) -> MapMut<'t, Value> {
        self.accessor()
    }

    /// An accessor of another type for the same vnode.
    fn accessor<A: AMut<'t>>(&self) -> A {
        A::open(Arc::clone(&self.writer), self.base.clone())
    }
}

impl AIdentifiable for DocumentMut<'_> {
    fn path(&self) -> &VPath {
        &self.base
    }
}

impl<'t> AMut<'t> for DocumentMut<'t> {
    fn open(writer: Arc<dyn Writer + 't>, base: VPath) -> Self {
        Self {
            writer,
            base,
        }
    }
}
