//! The [`AData`] composite trait.

use super::{
    encode::encode_built,
    refs::{AMut, ARef},
    NodeEncoder,
    Stored,
    StoredField,
    Tell,
};

use crate::{
    access::{Reader, Writer},
    error::AdbResult,
    path::VPath,
};

/// A type that stores into, and loads from, one value's vnode tree.
///
/// Implemented automatically by `#[derive(AData)]`. Scalars implement it too (as a
/// single leaf), so decomposition is uniform: every field is stored and loaded
/// through this same trait, at a [`VPath`] relative to the value's root.
/// So do these types of the standard library, where `T` is any type of this trait:
///
/// | Type                                         | Stored as                                                        |
/// |----------------------------------------------|------------------------------------------------------------------|
/// | `Vec<T>`, `VecDeque<T>`, `LinkedList<T>`     | the list of its elements                                         |
/// | `[T; N]`, a tuple of one to twelve elements  | the list of its elements, and loads from one of its length alone |
/// | `BinaryHeap<T>`                              | the list of its elements, the greatest one first                 |
/// | `BTreeSet<T>`, `HashSet<T>`                  | the list of its elements, the least one first                    |
/// | `BTreeMap<K, T>`, `HashMap<K, T>`            | an object, which holds each value at the name of its key         |
/// | `Option<T>`                                  | the value that it holds, or a `Null` leaf                        |
/// | `Range<T>`, `RangeInclusive<T>`              | an object, which holds its bounds at the names `start` and `end` |
/// | `RangeFrom<T>`, `RangeTo<T>`                 | an object, which holds the bound that it has                     |
/// | `Result<T, E>`, `Bound<T>`                   | an object, which holds its value at the name of its variant      |
/// | `Box<T>`, `Rc<T>`, `Arc<T>`, `Cow<'_, T>`    | what it holds: a value, a slice `[T]`, or a `str`                |
/// | `Reverse<T>`, `Wrapping<T>`, `Saturating<T>` | what it holds                                                    |
/// | `NonZero<T>`, of an integer                  | that integer, and loads from any but 0                           |
/// | `Duration`, `SystemTime`                     | one scalar, which no type of `jiff` loads from                   |
/// | `IpAddr`, `Ipv4Addr`, `Ipv6Addr`             | one scalar, of the type of its version                           |
/// | `SocketAddr`, `SocketAddrV4`, `SocketAddrV6` | one scalar, of the type of its version                           |
/// | `PathBuf`, or a pointer to a `Path`          | its text: a path that is not UTF-8 has none, and is refused      |
/// | `char`                                       | a text of one character                                          |
/// | `()`                                         | a `Null` leaf                                                    |
/// | `!`, the never type                          | nothing, since it has no value                                   |
///
/// The keys of a map are of a type that gives each of them a name, a `String` or an integer, say
/// ([`AMapKey`](super::AMapKey)). The elements of a set and those of a heap are `Ord`, those of a `HashSet` too:
/// two maps, two sets or two heaps that hold the same are so stored as the same bytes, whatever their hashers,
/// each of which must have a default.
///
/// A range is stored as a derived struct whose fields are its bounds would be: an index column goes to one of them,
/// and [`AFlatten`](super::AFlatten) lets them stand among the fields of the type that holds the range.
/// Nothing stored tells a `Range` from a `RangeInclusive`, each of which loads what the other stored.
/// A `RangeInclusive` that an iteration went through to its end loads as one that still holds its last element.
///
/// A `Result` and a [`Bound`](std::ops::Bound) are stored as a derived enum with their variants would be:
/// `Ok(5)` as `{"Ok": 5}`, and `Unbounded`, which holds nothing, as `{"Unbounded": null}`.
///
/// Where the type of a part is known only once the program runs, two types of ArborDb stand for it,
/// beside others in a struct as anywhere else: a [`Scalar`](super::Scalar), for a leaf that holds one of any type,
/// and a [`Value`](crate::Value), for a vnode of any shape. A `Value` is stored as what it holds,
/// and loads from what a value of any other type is stored as: a [`Document`](super::Document) reads it in place.
///
/// A part that is another value of the database, stored for itself, takes a link to it, an [`FKey`](crate::FKey):
/// it is stored as one scalar, whatever the type of that value, which may be the one that holds the link.
///
/// An option stores its `None` as a `Null` leaf.
/// So a value that is stored as one itself loads as `None` from an option, as a `Some(())` does, or a `Some(None)`,
/// or a `Some` of a `Scalar` or of a `Value` that is null.
///
/// The never type stands for what cannot be, as an argument of a generic type.
///
/// An impl written by hand needs the accessors of the type, a [`store`](Self::store) and a [`load`](Self::load).
/// [`MemTree`](crate::access::MemTree) tests them with no database: its docs show such an impl.
/// An [`encode_node`](Self::encode_node) may come later, for a store that takes less time.
pub trait AData: Sized {
    /// Write accessor produced by `WriteTxn::fetch_mut` (an `ArborXxxMut` or
    /// [`LeafMut`](super::LeafMut)).
    type Mut<'t>: AMut<'t>;

    /// Read accessor produced by `ReadTxn::fetch` (an `ArborXxx` or [`Leaf`](super::Leaf)).
    type Ref<'t>: ARef<'t>;

    /// The fields that a derived struct stores, with the names of each, or none in a positional one ([`StoredField`]):
    /// both [`STORED`](Self::STORED) and [`STORED_OR_DELEGATED`](Self::STORED_OR_DELEGATED) tell them.
    /// Those of a range are its bounds. Any other type has none.
    /// Public only so that the code the derive generates can declare and read it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const FIELDS: &'static [StoredField] = &[];

    /// How [`store`](Self::store) stores a value ([`Stored`]): what an index column finds at its vnode.
    /// It is [`Stored::Struct`] for a derived struct, as for a range, or [`Stored::Positional`] for a positional one,
    /// each of which tells its fields,
    /// and [`Stored::Container`] for any other type stored as a container, or as a `Null` leaf, whatever its value:
    /// a list, a map, a `Result`, a `Bound`, and a derived enum, but for an untagged one,
    /// which stores the element of a newtype variant bare, as a scalar where the element's type may be one.
    /// An `Option`, a type stored as another one (`into`) and a pointer take that of the type they store
    /// ([`STORED_OR_DELEGATED`](Self::STORED_OR_DELEGATED), for the last two).
    /// The derive of an index refuses a column on a field that is never stored as a scalar other than `Null`,
    /// which would read `Null` for every value, and one that goes through a field to another that it does not store
    /// (see [`AIndexed`](crate::index::AIndexed)).
    /// A scalar keeps the default, [`Stored::Any`], and so do a [`Value`](crate::Value) and an impl written by hand:
    /// a column on a field of such a type is taken, whatever it stores, but none goes through that field.
    /// Public only so that the code the derive generates can declare and check it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const STORED: Stored = Stored::Any;

    /// [`STORED`](Self::STORED), told without a look into the type that another one is stored as (`into`):
    /// [`Stored::Any`] for a type stored as another one, wherever it stands, at the vnode of this type or below it.
    /// A type stored as this one takes it for its own `STORED`: this one may hold it in turn,
    /// as an untagged enum does in a newtype variant, or a struct in a field,
    /// and two constants that read each other fail to compile, by an error about neither definition (E0391).
    /// So a column on a type stored as an untagged enum, which holds bare another type stored as another one,
    /// compiles even where none of them is ever stored as a scalar,
    /// and none goes through a type stored as another one that such a type holds in turn.
    /// A `Box`, an `Rc` and an `Arc` are such types here: each is stored as what it holds, which may hold it in turn.
    /// Public only so that the code the derive generates can declare and read it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const STORED_OR_DELEGATED: Stored = Self::STORED;

    /// Whether [`load`](Self::load) may come back to this type, at the vnode that it was given,
    /// through another type that it loads there: the derive then notes it, so that it fails rather than never end
    /// ([`Loading`](super::Loading)).
    /// It is `false` for a type that reads a leaf, or that goes down into the value:
    /// a scalar, a list, a map, a range, a `Result`, a `Bound`, a `Value`,
    /// and a derived struct or enum, but for what they load at their own vnode, whose constant they take:
    /// a flattened field, and the element of a newtype variant of an untagged enum.
    /// An `Option` takes that of the type it holds.
    /// A type stored as another one (`from`) keeps the default, `true`, whatever that other type is:
    /// the other may hold it in turn, and two constants that read each other fail to compile (E0391).
    /// So does an impl written by hand, whose `load` the derive does not see, and that of a `Box`, an `Rc` or an `Arc`:
    /// a type that holds a value behind a pointer must keep it for the same reason.
    /// Public only so that the code the derive generates can declare and read it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const COMES_BACK: bool = true;

    /// Whether [`load`](Self::load) may give a value where nothing stands at the path that it was given:
    /// a field or an element of such a type may be missing from the value that holds it.
    /// A type whose parts may all be missing looks at its own vnode first,
    /// since none of its parts would tell what stands there ([`object_or_nothing`](super::object_or_nothing),
    /// or [`elements_at`](super::elements_at) for one stored as a list).
    /// It is `false` for a type that needs its vnode: a scalar, a list, a map, a `Value`, and a tagged enum,
    /// as a `Result` and a `Bound` are; and `true` for an `Option`, which is `None` where nothing stands.
    /// A derived struct has it `true` where it is for each of its fields, but for those that need no vnode,
    /// whatever their types: one that is never loaded, one with a `default`,
    /// and one that a function of the user's own loads (`load_with`), which may need none.
    /// So has a range, where it is for the type of its bounds.
    /// An untagged enum has it `true` where the element of one newtype variant does, by the same rule:
    /// it loads that element from its own vnode, unless it does not try it there ([`MAY_NOT_END`](Self::MAY_NOT_END)).
    /// A type stored as another one takes that of the type it is loaded from, and so does a pointer
    /// ([`MAY_BE_MISSING_OR_DELEGATED`](Self::MAY_BE_MISSING_OR_DELEGATED)).
    /// An impl written by hand keeps the default, `true`, since the derive does not see its `load`:
    /// where it needs its vnode all the same, a type that holds nothing else looks at its own vnode for nothing.
    /// Public only so that the code the derive generates can declare and read it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const MAY_BE_MISSING: bool = true;

    /// [`MAY_BE_MISSING`](Self::MAY_BE_MISSING), told without a look into the type that another one is loaded from
    /// (`from`): `true` for a type stored as another one, and for a pointer.
    /// A type stored as this one takes it for its own `MAY_BE_MISSING`: this one may hold it in turn,
    /// and two constants that read each other fail to compile
    /// ([`STORED_OR_DELEGATED`](Self::STORED_OR_DELEGATED)).
    /// Public only so that the code the derive generates can declare and read it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const MAY_BE_MISSING_OR_DELEGATED: bool = Self::MAY_BE_MISSING;

    /// Whether [`load`](Self::load) may never end where nothing stands at the path that it was given:
    /// it goes on there to a type whose `load` the derive does not see, and which may lead back to this one,
    /// further down each time.
    /// It is `true` for each type that the derive does not see through, whatever it holds:
    /// a `Box`, an `Rc`, an `Arc`, or a type written by hand, which keep the default,
    /// and one stored as another one (`from`).
    /// A derived struct has it `true` where it is for one of the fields that it loads there: not one with a `default`,
    /// and one that a function of the user's own loads (`load_with`) counts as a type written by hand.
    /// So has a range, where it is for the type of its bounds.
    /// Its `load` then fails below the depth that a value reaches ([`within_reach`](super::within_reach)).
    /// It is `false` for any other type: a scalar, a list, a map, a `Value` and a tagged enum,
    /// as a `Result` and a `Bound` are, fail there, an `Option` is `None`,
    /// and an untagged enum tries no newtype variant whose element's type has it `true`.
    /// Public only so that the code the derive generates can declare and read it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    const MAY_NOT_END: bool = true;

    /// Writes `self` at `at`, through `writer`, in place of the vnode there, if any.
    ///
    /// It writes a vnode whatever the value: one that wrote none would leave the vnode that it finds, if any,
    /// and have [`WriteTxn::store`](crate::txn::WriteTxn::store) put an empty object there.
    /// So a type that may hold nothing writes a `Null` leaf where it does, as an `Option` does,
    /// and a field that a struct, or a variant, may leave out takes `skip_store_if`.
    ///
    /// A scalar, `None`, a derived enum, a `Result` and a `Bound` take the place of that vnode whole,
    /// and so do a list and a map: one that finds a container of its kind there, holding more than it stores,
    /// clears it first, so that none of the elements past its length, nor of the fields it does not hold, survives.
    /// The list is that of a `Vec`, of an array, of a tuple, or of a positional struct, say.
    /// That of a set or of a heap is cleared whatever it holds, since none of its elements has a place of its own.
    /// A [`Value`](crate::Value) does as the scalar, the list or the map that it holds.
    /// Any other derived struct writes its fields into the object there, and leaves the others,
    /// as the fields of a flattened struct merge into the object of its parent ([`AFlatten`](super::AFlatten)):
    /// a field of another name keeps its vnode, and so does a field that the struct skips (`skip_store_if`).
    /// So does a range, whose fields are its bounds.
    /// To put a struct in place of a vnode whole, vacate the place first: remove the vnode,
    /// or put a `Null` leaf in place of an element of a list, which keeps its index,
    /// as [`OptMut::set`](super::OptMut::set) and [`MapMut::insert`](super::MapMut::insert) do.
    ///
    /// Building a value for `WriteTxn::store`, a list or a map that would clear a container another field stored
    /// is refused, as any write that would replace a vnode an earlier write placed, and nothing is written.
    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()>;

    /// Reconstructs a value from the subtree rooted at `at`.
    ///
    /// Where that subtree is sound, but holds a value of another type, the error tells what stands there:
    /// a vnode of another kind ([`UnexpectedNode`](crate::AdbError::UnexpectedNode)),
    /// a scalar of another type ([`TypeMismatch`](crate::AdbError::TypeMismatch)),
    /// nothing ([`PathNotFound`](crate::AdbError::PathNotFound)),
    /// a value that no variant of an enum takes ([`VariantNotFound`](crate::AdbError::VariantNotFound)),
    /// or an entry whose name is that of no key of a map ([`UnexpectedKey`](crate::AdbError::UnexpectedKey)).
    /// A type that tells how many elements its list holds, as a tuple does, takes no longer one:
    /// it would lose the elements past its own, and nothing tells what they are.
    /// An impl written by hand passes on what the methods of [`Reader`] that need a vnode there answer:
    /// [`leaf_at`](Reader::leaf_at), [`len_at`](Reader::len_at) and [`keys_at`](Reader::keys_at),
    /// each of which needs one of a given kind, and [`value_at`](Reader::value_at), which takes any.
    ///
    /// Where nothing stands at `at`, an `Option` is `None`,
    /// and so a type whose parts may all be missing, as a struct of options, loads each of them by default.
    /// It needs a vnode of its own kind as any other type does, but none of its parts tells of another one:
    /// an impl written by hand for such a type asks for the kind of its vnode first ([`kind_at`](Reader::kind_at)).
    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self>;

    /// Writes `self` into `enc` as one vnode, with all that it holds, and returns the offset of that vnode:
    /// [`WriteTxn::store`](crate::txn::WriteTxn::store) gets the bytes of a value from it.
    ///
    /// By default, it builds the value in memory through [`store`](Self::store), then writes the bytes of that one:
    /// an impl written by hand is right without an `encode_node` of its own.
    /// An override writes these bytes straight away, which takes less time.
    /// The scalars and the types that hold others have one, and so does a derived type.
    /// What a function of your own stores there (`store_with`, `with`) is built in memory first, and that alone,
    /// but for what the function asks for beyond its own field: the fields stored before it are then built too.
    /// So are the fields of a flattened type written by hand.
    ///
    /// An override MUST write the very bytes that the default would: what a container holds before the container,
    /// the elements of a list in order, and the fields of an object in the order of their names.
    /// [`encodes_as_stored`](super::encodes_as_stored) checks it, in a test.
    ///
    /// ```
    /// use arbordb::{
    ///     access::{Reader, Writer},
    ///     data::{encodes_as_stored, Map, MapMut, NodeEncoder},
    ///     path::VPath,
    ///     AData,
    ///     AdbResult,
    /// };
    ///
    /// use geometry::Size;
    ///
    /// # mod geometry {
    /// #     pub struct Size {
    /// #         pub width:  u32,
    /// #         pub height: u32,
    /// #     }
    /// # }
    /// #
    /// /// A frame, whose `Size` another crate defines, stored as an object that holds its two dimensions.
    /// struct Frame(Size);
    ///
    /// impl AData for Frame {
    ///     type Mut<'t> = MapMut<'t, u32>;
    ///     type Ref<'t> = Map<'t, u32>;
    ///
    ///     fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
    ///         writer.ensure_container(at, false)?;
    ///         self.0.width.store(writer, &at.child_name("width"))?;
    ///         self.0.height.store(writer, &at.child_name("height"))
    ///     }
    ///
    ///     fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
    ///         let width = u32::load(reader, &at.child_name("width"))?;
    ///         let height = u32::load(reader, &at.child_name("height"))?;
    ///
    ///         Ok(Self(Size { width, height }))
    ///     }
    ///
    ///     fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
    ///         enc.begin()?;
    ///
    ///         // In the order of their names, whatever that of `store`.
    ///         let height = self.0.height.encode_node(enc)?;
    ///         let width = self.0.width.encode_node(enc)?;
    ///
    ///         Ok(enc.object(&[("height", height), ("width", width)]))
    ///     }
    /// }
    ///
    /// # fn main() -> AdbResult<()> {
    /// assert!(encodes_as_stored(&Frame(Size { width: 640, height: 480 }))?);
    /// # Ok(())
    /// # }
    /// ```
    fn encode_node(&self, enc: &mut NodeEncoder) -> AdbResult<u32> {
        encode_built(self, enc)
    }

    /// Writes into `enc` the variant named `tag` that holds `self` alone, as a newtype one does under external tagging,
    /// and returns its offset: that of the object which holds `self` at this name.
    ///
    /// The `encode_node` of a derived enum calls it for each such variant, as those of a `Result` and of a `Bound` do.
    /// It is a method, rather than a function that asks for a `T: AData`:
    /// where the type of an element is not `AData`, the compiler would report it once more, at the call of that
    /// function. Public only so that the code the derive generates can call it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    fn encode_variant(&self, tag: &str, enc: &mut NodeEncoder) -> AdbResult<u32> {
        enc.begin()?;
        let held = self.encode_node(enc)?;

        Ok(enc.object(&[(tag, held)]))
    }

    /// Tells the value to `parts`, as the part named `name` of a container ([`Tell::value`]): no name in a list.
    ///
    /// The derive makes this call for each field that its type stores, where the container holds one
    /// that only a [`Writer`] takes. It is a method of the trait, as [`encode_variant`](Self::encode_variant) is,
    /// for the compiler to report once a type that is not `AData`.
    /// Public only so that the code the derive generates can make it from the user's crate;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    #[inline]
    fn tell_part<'t, P: Tell<'t>>(&'t self, name: &'t str, parts: &mut P) {
        parts.value(name, self);
    }
}
