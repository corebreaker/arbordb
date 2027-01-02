//! A [`Deserializer`] that reads a value blob **directly** — over the zero-copy
//! [`ArchivedNode`] cursor, with no intermediate [`Value`](crate::value::Value) tree.
//!
//! It walks the archived blob in place: a leaf feeds the matching scalar to the
//! visitor, a list drives a `visit_seq` over its elements, an object drives a
//! `visit_map` over its fields, in the order of their names. The enum shape matches the rest of
//! the crate's Serde support: a unit variant is a string leaf, every other variant a
//! one-field object `{ variant: payload }`.
//!
//! Serde reads each vnode once, so that the whole of a `T` is one walk over its blob, which reads no byte twice:
//! where a corrupted blob would have it do so, the walk fails ([`Unread`]).

use serde::{
    de::{self, DeserializeOwned, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor},
    Deserializer,
};

use crate::{
    codec::{ArchivedNode, ArchivedValue, Depth, Elements, Fields, Unread},
    data::Scalar,
    error::{AdbError, AdbResult},
    vnode::NodeKind,
};

/// Reconstructs a `T` straight from a value blob, whose root stands at `depth`, reading it zero-copy.
pub(super) fn from_blob<T: DeserializeOwned>(blob: &[u8], depth: Depth) -> AdbResult<T> {
    let archived = ArchivedValue::new(blob, depth)?;

    T::deserialize(BlobDeserializer::new(archived.root(), &Unread::new(blob.len())))
}

/// The options and the newtypes that a type may still open where it stands, around what it reads there.
///
/// None of them leads to a child, so that a type which holds itself through them alone, in a box,
/// comes back to the very vnode that it is reading: it ends at a `Null`, and would never end at any other leaf.
#[derive(Clone, Copy)]
struct Wrappers {
    /// How many of them are left.
    left: u32,
}

impl Wrappers {
    /// Those that a type may open at a vnode which stands at `depth` ([`Depth::calls_left`]).
    fn at(depth: Depth) -> Self {
        Self {
            left: depth.calls_left(),
        }
    }

    /// Opens one of them, or refuses a type that comes back to where it stands.
    fn open(self) -> AdbResult<Self> {
        let left = self.left.checked_sub(1).ok_or_else(comes_back)?;

        Ok(Self {
            left,
        })
    }
}

/// The refusal of a type that opens options and newtypes at one vnode without end.
#[cold]
fn comes_back() -> AdbError {
    AdbError::CannotAccess(String::from(
        "a type leads back to itself through options and newtypes alone, at one vnode, and would never end",
    ))
}

/// A [`Deserializer`] positioned at one vnode of the borrowed blob.
struct BlobDeserializer<'a, 'u> {
    /// The cursor at the vnode being read.
    node:     ArchivedNode<'a>,
    /// The bytes that the walk over the blob may still read.
    unread:   &'u Unread<'a>,
    /// What the type being read may still open at this vnode.
    wrappers: Wrappers,
}

impl<'a, 'u> BlobDeserializer<'a, 'u> {
    /// A deserializer at `node`, on a walk that may still read `unread`.
    fn new(node: ArchivedNode<'a>, unread: &'u Unread<'a>) -> Self {
        Self {
            node,
            unread,
            wrappers: Wrappers::at(node.depth()),
        }
    }

    /// The same one, for what an option or a newtype holds.
    fn wrapped(self) -> AdbResult<Self> {
        Ok(Self {
            wrappers: self.wrappers.open()?,
            ..self
        })
    }

    // A type that holds itself comes back to the two functions below at each step down, which so take as little
    // of the stack as they can: there is one for each kind of container, and the visitor is lent what reads it,
    // a copy of which each call on the way would keep otherwise.

    /// Has `visitor` read a list, the vnode being read.
    fn visit_list<'de, V: Visitor<'de>>(self, visitor: V) -> AdbResult<V::Value> {
        let mut list = SeqReader {
            elements: self.node.elements(),
            unread:   self.unread,
        };
        list.elements.open(self.unread)?;

        visitor.visit_seq(&mut list)
    }

    /// Has `visitor` read an object, the vnode being read.
    fn visit_object<'de, V: Visitor<'de>>(self, visitor: V) -> AdbResult<V::Value> {
        let mut object = MapReader {
            fields: self.node.fields(self.unread),
            unread: self.unread,
            value:  None,
        };
        object.fields.open()?;

        visitor.visit_map(&mut object)
    }

    /// The name and the vnode of the only field of the object being read, which holds a variant of an enum.
    ///
    /// It is read apart, so that nothing of what reads it stays on the stack while the variant is read.
    fn only_field(&self) -> AdbResult<(&'a str, ArchivedNode<'a>)> {
        let mut fields = self.node.fields(self.unread);
        fields.open()?;

        match (fields.next(), fields.next()) {
            (Some(field), None) => field,
            _ => Err(de::Error::custom("expected a one-field object for an enum variant")),
        }
    }
}

impl<'de> Deserializer<'de> for BlobDeserializer<'_, '_> {
    type Error = AdbError;

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        match self.node.kind()? {
            NodeKind::Leaf => scalar_into(self.node.scalar(self.unread)?, visitor),
            NodeKind::List => self.visit_list(visitor),
            NodeKind::Object => self.visit_object(visitor),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        if self.node.is_null()? {
            visitor.visit_none()
        } else {
            visitor.visit_some(self.wrapped()?)
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, AdbError> {
        visitor.visit_newtype_struct(self.wrapped()?)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, AdbError> {
        match self.node.kind()? {
            // A unit variant is stored as its bare name.
            NodeKind::Leaf => match self.node.scalar(self.unread)? {
                Scalar::Str(name) => visitor.visit_enum(EnumReader {
                    variant: name,
                    payload: None,
                }),
                _ => Err(de::Error::custom("expected an enum: a string or a one-field object")),
            },

            // Every other variant is a one-field object `{ variant: payload }`.
            NodeKind::Object => {
                let (name, payload) = self.only_field()?;

                visitor.visit_enum(EnumReader {
                    variant: name.to_owned(),
                    payload: Some(BlobDeserializer::new(payload, self.unread)),
                })
            }

            NodeKind::List => Err(de::Error::custom("expected an enum, found a list")),
        }
    }
}

/// Dispatches a leaf scalar to the matching visitor method. The non-serde-native
/// scalars (uuid, date/time, address, big numbers) have no Serde primitive, so they are
/// rejected rather than silently coerced.
fn scalar_into<'de, V: Visitor<'de>>(scalar: Scalar, visitor: V) -> Result<V::Value, AdbError> {
    match scalar {
        Scalar::Null => visitor.visit_unit(),
        Scalar::Bool(v) => visitor.visit_bool(v),
        Scalar::I8(v) => visitor.visit_i8(v),
        Scalar::I16(v) => visitor.visit_i16(v),
        Scalar::I32(v) => visitor.visit_i32(v),
        Scalar::I64(v) => visitor.visit_i64(v),
        Scalar::I128(v) => visitor.visit_i128(v),
        Scalar::U8(v) => visitor.visit_u8(v),
        Scalar::U16(v) => visitor.visit_u16(v),
        Scalar::U32(v) => visitor.visit_u32(v),
        Scalar::U64(v) => visitor.visit_u64(v),
        Scalar::U128(v) => visitor.visit_u128(v),
        Scalar::F32(v) => visitor.visit_f32(v),
        Scalar::F64(v) => visitor.visit_f64(v),
        Scalar::Str(v) => visitor.visit_string(v),
        Scalar::Bytes(v) => visitor.visit_byte_buf(v),
        other => Err(de::Error::custom(format!(
            "cannot deserialize a scalar of type {} via serde",
            other.type_str()
        ))),
    }
}

/// Reads a list vnode element by element.
struct SeqReader<'a, 'u> {
    /// The elements left to read.
    elements: Elements<'a>,
    /// The bytes that the walk over the blob may still read.
    unread:   &'u Unread<'a>,
}

impl<'de> SeqAccess<'de> for SeqReader<'_, '_> {
    type Error = AdbError;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, AdbError> {
        let Some(element) = self.elements.next() else {
            return Ok(None);
        };

        seed.deserialize(BlobDeserializer::new(element?, self.unread)).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.elements.len())
    }
}

/// Reads an object vnode as a map, in the order of the names of its fields.
struct MapReader<'a, 'u> {
    /// The `(field name, child vnode)` entries left to read, in name order.
    fields: Fields<'a, 'u>,
    /// The bytes that the walk over the blob may still read.
    unread: &'u Unread<'a>,
    /// The child awaiting its `next_value_seed` (set by `next_key_seed`).
    value:  Option<ArchivedNode<'a>>,
}

impl<'de> MapAccess<'de> for MapReader<'_, '_> {
    type Error = AdbError;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, AdbError> {
        let Some((name, child)) = self.fields.next().transpose()? else {
            return Ok(None);
        };

        self.value = Some(child);

        seed.deserialize(MapKeyDeserializer::new(name, child.depth())).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, AdbError> {
        let child = self.value.take().expect("next_value_seed follows next_key_seed");

        seed.deserialize(BlobDeserializer::new(child, self.unread))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.fields.len())
    }
}

/// Deserializes a map key from its stored field name: a string as-is, or a scalar
/// parsed from it (so a `HashMap<u32, _>` or a unit-enum key round-trips).
struct MapKeyDeserializer<'a> {
    /// The field name to interpret as the key.
    key:      &'a str,
    /// What the type of the key may still open.
    wrappers: Wrappers,
}

impl<'a> MapKeyDeserializer<'a> {
    /// A deserializer of the key that `key` names, that of a vnode which stands at `depth`.
    fn new(key: &'a str, depth: Depth) -> Self {
        Self {
            key,
            wrappers: Wrappers::at(depth),
        }
    }

    /// The same one, for what an option or a newtype holds.
    fn wrapped(self) -> AdbResult<Self> {
        Ok(Self {
            wrappers: self.wrappers.open()?,
            ..self
        })
    }
}

/// Parses `key` as `T`, mapping a failure to a descriptive error.
fn parse_key<T: std::str::FromStr>(key: &str, ty: &str) -> Result<T, AdbError> {
    key.parse()
        .map_err(|_| de::Error::custom(format!("map key '{key}' is not a valid {ty}")))
}

impl<'de> Deserializer<'de> for MapKeyDeserializer<'_> {
    type Error = AdbError;

    serde::forward_to_deserialize_any! {
        char str string bytes byte_buf unit unit_struct seq tuple tuple_struct
        map struct identifier ignored_any
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_str(self.key)
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_bool(parse_key(self.key, "bool")?)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_i8(parse_key(self.key, "i8")?)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_i16(parse_key(self.key, "i16")?)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_i32(parse_key(self.key, "i32")?)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_i64(parse_key(self.key, "i64")?)
    }

    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_i128(parse_key(self.key, "i128")?)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_u8(parse_key(self.key, "u8")?)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_u16(parse_key(self.key, "u16")?)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_u32(parse_key(self.key, "u32")?)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_u64(parse_key(self.key, "u64")?)
    }

    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_u128(parse_key(self.key, "u128")?)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_f32(parse_key(self.key, "f32")?)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_f64(parse_key(self.key, "f64")?)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, AdbError> {
        visitor.visit_some(self.wrapped()?)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, AdbError> {
        visitor.visit_newtype_struct(self.wrapped()?)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, AdbError> {
        visitor.visit_enum(EnumReader {
            variant: self.key.to_owned(),
            payload: None,
        })
    }
}

/// Reads an externally-tagged enum: the variant name plus its optional payload node.
struct EnumReader<'a, 'u> {
    /// The variant name.
    variant: String,
    /// The deserializer of the payload node, or `None` for a unit variant.
    payload: Option<BlobDeserializer<'a, 'u>>,
}

impl<'de, 'a, 'u> EnumAccess<'de> for EnumReader<'a, 'u> {
    type Error = AdbError;
    type Variant = VariantReader<'a, 'u>;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self::Variant), AdbError> {
        let de = serde::de::value::StrDeserializer::<AdbError>::new(&self.variant);
        let variant = seed.deserialize(de)?;

        Ok((
            variant,
            VariantReader {
                payload: self.payload,
            },
        ))
    }
}

/// Reads the payload of one enum variant.
struct VariantReader<'a, 'u> {
    /// The deserializer of the payload node, or `None` for a unit variant.
    payload: Option<BlobDeserializer<'a, 'u>>,
}

impl<'de> VariantAccess<'de> for VariantReader<'_, '_> {
    type Error = AdbError;

    fn unit_variant(self) -> Result<(), AdbError> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, AdbError> {
        match self.payload {
            Some(payload) => seed.deserialize(payload),
            None => Err(de::Error::custom("a newtype variant needs a payload")),
        }
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, AdbError> {
        match self.payload {
            Some(payload) => payload.deserialize_any(visitor),
            None => Err(de::Error::custom("a tuple variant needs a payload")),
        }
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, AdbError> {
        match self.payload {
            Some(payload) => payload.deserialize_any(visitor),
            None => Err(de::Error::custom("a struct variant needs a payload")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        assert_matches,
        cell::Cell,
        collections::{BTreeMap, HashMap},
    };

    use serde::Deserialize;

    use super::*;
    use crate::{
        codec::{self, Layout},
        value::Value,
    };

    /// A type that holds itself where it stands, with no container around it.
    #[derive(Deserialize, Debug, PartialEq, Eq, Hash)]
    struct Nest(Option<Box<Nest>>);

    #[test]
    fn a_type_that_comes_back_to_where_it_stands_fails_but_at_a_null() {
        let leaf = |scalar| codec::encode(&Value::Leaf(scalar), Layout::NEWEST, Depth::default()).unwrap();
        assert_eq!(
            from_blob::<Nest>(&leaf(Scalar::Null), Depth::default()).unwrap(),
            Nest(None)
        );

        let refused = from_blob::<Nest>(&leaf(Scalar::U64(5)), Depth::default());
        assert_matches!(refused, Err(AdbError::CannotAccess(_)));

        // The key of a map is no `Null`, whatever its name.
        let map = Value::Node(BTreeMap::from([(String::new(), Value::Leaf(Scalar::Null))]));
        let refused = from_blob::<HashMap<Nest, ()>>(
            &codec::encode(&map, Layout::NEWEST, Depth::default()).unwrap(),
            Depth::default(),
        );
        assert_matches!(refused, Err(AdbError::CannotAccess(_)));
    }

    #[test]
    fn a_type_opens_a_few_more_options_at_a_vnode_than_there_are_steps_left_below_it() {
        thread_local! {
            /// How many times the type below was asked to load.
            static LOADS: Cell<u32> = const { Cell::new(0) };
        }

        /// A type that opens one option after the other where it stands, until it is refused.
        #[derive(PartialEq, Eq, Hash)]
        struct Endless;

        impl<'de> Deserialize<'de> for Endless {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                LOADS.set(LOADS.get() + 1);

                Option::<Self>::deserialize(deserializer).map(|_| Self)
            }
        }

        // How many options it opens, from its first `load` on, in `value`, which goes at most `max` steps down.
        let opened = |value: &Value, max: u32, load: fn(&[u8], Depth) -> AdbResult<()>| {
            LOADS.set(0);

            let depth = Depth::root(max);
            let refused = load(&codec::encode(value, Layout::NEWEST, depth).unwrap(), depth);
            assert_matches!(refused, Err(AdbError::CannotAccess(_)));

            LOADS.get() - 1
        };

        let leaf = Value::Leaf(Scalar::U64(5));
        let list = Value::List(vec![leaf.clone()]);
        let map = Value::Node(BTreeMap::from([(String::from("k"), leaf.clone())]));
        for max in [1, 7, 200] {
            // At the root, then one step down, as an element, and as the key of one.
            let counts = [
                opened(&leaf, max, |blob, depth| from_blob::<Endless>(blob, depth).map(drop)),
                opened(&list, max, |blob, depth| {
                    from_blob::<Vec<Endless>>(blob, depth).map(drop)
                }),
                opened(&map, max, |blob, depth| {
                    from_blob::<HashMap<Endless, u64>>(blob, depth).map(drop)
                }),
            ];

            assert_eq!(counts, [max + 16, max + 15, max + 15]);
        }
    }

    #[test]
    fn a_type_that_ends_opens_its_options_and_its_newtypes_at_the_deepest_vnode() {
        #[derive(Deserialize, Debug, PartialEq, Eq, Hash)]
        struct Id(Option<u64>);

        // A value that is a leaf alone, then one whose only field stands as deep as it may, under a key that is parsed.
        let leaf = codec::encode(&Value::Leaf(Scalar::U64(5)), Layout::NEWEST, Depth::root(0)).unwrap();
        let read: Option<Option<Id>> = from_blob(&leaf, Depth::root(0)).unwrap();
        assert_eq!(read, Some(Some(Id(Some(5)))));

        let map = Value::Node(BTreeMap::from([(String::from("7"), Value::Leaf(Scalar::U64(5)))]));
        let read: HashMap<Id, Option<Id>> = from_blob(
            &codec::encode(&map, Layout::NEWEST, Depth::root(1)).unwrap(),
            Depth::root(1),
        )
        .unwrap();
        assert_eq!(read, HashMap::from([(Id(Some(7)), Some(Id(Some(5))))]));
    }

    /// An enum with one variant of each shape, used to drive the enum error paths. Its
    /// payloads are never read — every case here rejects before a variant is built.
    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    enum Shape {
        Unit,
        Newtype(i64),
        Tuple(i64, i64),
        Struct { a: u32 },
    }

    #[test]
    fn an_enum_from_a_non_string_leaf_is_rejected() {
        let blob = codec::encode(&Value::Leaf(Scalar::U64(5)), Layout::NEWEST, Depth::default()).unwrap();

        assert!(from_blob::<Shape>(&blob, Depth::default()).is_err());
    }

    #[test]
    fn an_enum_from_a_multi_field_object_is_rejected() {
        // Its first field, were it alone, would be a variant.
        let blob = codec::encode(
            &Value::Node(BTreeMap::from([
                (String::from("Newtype"), Value::Leaf(Scalar::I64(1))),
                (String::from("b"), Value::Leaf(Scalar::I64(2))),
            ])),
            Layout::NEWEST,
            Depth::default(),
        )
        .unwrap();

        assert!(from_blob::<Shape>(&blob, Depth::default()).is_err());
    }

    #[test]
    fn an_enum_from_a_list_is_rejected() {
        let blob = codec::encode(
            &Value::List(vec![Value::Leaf(Scalar::I64(1))]),
            Layout::NEWEST,
            Depth::default(),
        )
        .unwrap();

        assert!(from_blob::<Shape>(&blob, Depth::default()).is_err());
    }

    #[test]
    fn a_non_unit_variant_stored_without_a_payload_is_rejected() {
        // A bare name is the unit shape; a newtype/tuple/struct variant needs a payload.
        for name in ["Newtype", "Tuple", "Struct"] {
            let blob = codec::encode(
                &Value::Leaf(Scalar::Str(String::from(name))),
                Layout::NEWEST,
                Depth::default(),
            )
            .unwrap();

            assert!(
                from_blob::<Shape>(&blob, Depth::default()).is_err(),
                "{name} wrongly accepted"
            );
        }
    }

    #[test]
    fn a_scalar_with_no_serde_primitive_is_rejected() {
        let blob = codec::encode(
            &Value::Leaf(Scalar::Uuid(uuid::Uuid::nil())),
            Layout::NEWEST,
            Depth::default(),
        )
        .unwrap();

        assert!(from_blob::<Value>(&blob, Depth::default()).is_err());
    }

    #[test]
    fn a_float_map_key_is_parsed() {
        assert_eq!(
            f32::deserialize(MapKeyDeserializer::new("1.5", Depth::default())).unwrap(),
            1.5
        );
        assert_eq!(
            f64::deserialize(MapKeyDeserializer::new("2.5", Depth::default())).unwrap(),
            2.5
        );
    }

    #[test]
    fn a_malformed_map_key_is_rejected() {
        assert!(u32::deserialize(MapKeyDeserializer::new("not-a-number", Depth::default())).is_err());
    }

    #[test]
    fn a_map_reports_its_remaining_size() {
        // Deserializing into a `HashMap` pre-reserves capacity via `size_hint`.
        let blob = codec::encode(
            &Value::Node(BTreeMap::from([
                (String::from("a"), Value::Leaf(Scalar::I64(1))),
                (String::from("b"), Value::Leaf(Scalar::I64(2))),
            ])),
            Layout::NEWEST,
            Depth::default(),
        )
        .unwrap();

        let back: HashMap<String, i64> = from_blob(&blob, Depth::default()).unwrap();

        assert_eq!(back.len(), 2);
    }
}
