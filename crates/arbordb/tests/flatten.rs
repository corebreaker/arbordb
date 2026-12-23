//! `#[arbor(flatten)]`: a flattened field shares the object of its parent, beside the parent's other fields.
//!
//! The type of the field must be [`AFlatten`], stored as an object whose fields merge into the parent's.
//! `#[derive(AData)]` implements it for each struct with named fields, and requires it of each flattened type,
//! of a struct or of a struct variant, so that a field of any other type fails to compile:
//! a scalar, a list, an option, a map, an enum, or a type stored as another one (the cases under `tests/ui/flatten`).
//! A hand-written type that implements it, but stores a vnode of another kind, is caught when a value is stored:
//! the in-memory writer that builds the value refuses to replace the object of the parent, and nothing is written.
//! A field stored at the name of a field of a flattened struct fails to compile, as does an alias at such a name,
//! on either side (`tests/shared_names.rs`).
//! A struct variant flattens a struct as a struct does (`tests/variant_fields.rs`),
//! and either may flatten a struct that holds values of it (`tests/recursive_types.rs`).
//!
//! A generic type that flattens its parameter asks it to be `AFlatten` wherever the type is stored or loaded.
//! Any other type that depends on a parameter must be `AFlatten` by the bounds of the type that flattens it,
//! which the derive checks where the type is defined (`tests/ui/flatten/unbound.rs`).

#![cfg(feature = "derive")]

use arbordb::{
    access::{Reader, Writer},
    data::{AFlatten, Scalar},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbResult,
    ArborDb,
    Value,
};

use std::collections::BTreeMap;

/// A struct that may be flattened.
#[derive(AData, Debug, Clone, PartialEq)]
struct Meta {
    created: i64,
    author:  String,
}

/// A struct that flattens a `Meta` before its own field.
#[derive(AData, Debug, Clone, PartialEq)]
struct MetaFirst {
    #[arbor(flatten)]
    meta:  Meta,
    title: String,
}

/// A struct that flattens a `Meta` after its own field.
#[derive(AData, Debug, Clone, PartialEq)]
struct MetaLast {
    title: String,
    #[arbor(flatten)]
    meta:  Meta,
}

/// A struct that flattens a struct which flattens another in turn.
#[derive(AData, Debug, Clone, PartialEq)]
struct Post {
    body: String,
    #[arbor(flatten)]
    doc:  MetaLast,
}

/// A struct that flattens its type parameter, which its `AData` impl thus requires to be `AFlatten`.
#[derive(AData, Debug, Clone, PartialEq)]
struct Tagged<T> {
    tag:   String,
    #[arbor(flatten)]
    inner: T,
}

/// A struct that flattens a type parameter which a macro captured as a type.
macro_rules! labeled {
    ($name:ident, $inner:ty) => {
        #[derive(AData, Debug, Clone, PartialEq)]
        struct $name<T> {
            label: String,
            #[arbor(flatten)]
            inner: $inner,
        }
    };
}

labeled!(Labeled, T);

/// A struct that flattens its type parameter under a raw identifier, which names it as well.
#[derive(AData, Debug, Clone, PartialEq)]
struct Raw<T> {
    label: String,
    #[arbor(flatten)]
    inner: r#T,
}

/// A struct that flattens its type parameter in parentheses.
#[derive(AData, Debug, Clone, PartialEq)]
#[allow(unused_parens)]
struct Parenthesized<T> {
    label: String,
    #[arbor(flatten)]
    inner: (T),
}

/// The type `$ty`, as a macro writes it.
macro_rules! same {
    ($ty:ty) => {
        $ty
    };
}

/// A struct that flattens a type which a macro writes.
#[derive(AData, Debug, Clone, PartialEq)]
struct Expanded {
    label: String,
    #[arbor(flatten)]
    inner: same!(Meta),
}

/// A box around a `T`, written by hand, stored as the `T` is: it merges where the `T` does.
#[derive(Debug, Clone, PartialEq)]
struct Boxed<T>(Box<T>);

impl<T: AData> AData for Boxed<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self(Box::new(T::load(reader, at)?)))
    }
}

impl<T: AFlatten> AFlatten for Boxed<T> {}

/// A struct that flattens its parameter in a box, whose attribute says that the parameter merges.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(bound = "T: AFlatten")]
struct Envelope<T> {
    id:    i64,
    #[arbor(flatten)]
    inner: Boxed<T>,
}

/// The type `T`, under another name.
type Same<T> = T;

/// A struct that flattens its parameter under another name, which the derive takes for another type.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(bound = "T: AFlatten")]
struct Aliased<T> {
    id:    i64,
    #[arbor(flatten)]
    inner: Same<T>,
}

/// A struct that flattens another one which flattens its parameter, whose definition says that the parameter merges.
#[derive(AData, Debug, Clone, PartialEq)]
struct Parcel<T: AFlatten> {
    id:    i64,
    #[arbor(flatten)]
    inner: Tagged<T>,
}

/// A kind of record, which chooses the struct that its records flatten.
trait Kind {
    type Meta: AFlatten;
}

/// A record that flattens the struct that its kind chooses, which the kind says to merge.
#[derive(AData, Debug, Clone, PartialEq)]
#[arbor(bound = "K: Kind")]
struct Record<K: Kind> {
    id:   i64,
    #[arbor(flatten)]
    meta: K::Meta,
}

/// The kind of record that flattens a `Meta`.
#[derive(Debug, Clone, PartialEq)]
struct Dated;

impl Kind for Dated {
    type Meta = Meta;
}

/// A hand-written type that claims to merge into the object of its parent, but stores its `T` as `T` is stored:
/// a scalar, a list, or the `Null` of a `None` would take the place of that object.
struct Breaks<T>(T);

impl<T: AData> AData for Breaks<T> {
    type Mut<'t> = T::Mut<'t>;
    type Ref<'t> = T::Ref<'t>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.0.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self(T::load(reader, at)?))
    }
}

impl<T: AData> AFlatten for Breaks<T> {}

/// A struct that flattens a `Breaks` before its own field.
#[derive(AData)]
struct BreaksFirst<T> {
    #[arbor(flatten)]
    inner: Breaks<T>,
    name:  String,
}

/// A struct that flattens a `Breaks` after its own field.
#[derive(AData)]
struct BreaksLast<T> {
    name:  String,
    #[arbor(flatten)]
    inner: Breaks<T>,
}

/// An object of the given fields.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect::<BTreeMap<_, _>>(),
    )
}

/// A string leaf.
fn text(text: &str) -> Value {
    Value::Leaf(Scalar::Str(text.to_string()))
}

/// The `Meta` the tests flatten.
fn meta() -> Meta {
    Meta {
        created: 100,
        author:  String::from("Ann"),
    }
}

#[test]
fn a_flattened_struct_merges_its_fields_into_its_parents_before_or_after_them() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let first = MetaFirst {
        meta:  meta(),
        title: String::from("T"),
    };
    let last = MetaLast {
        title: String::from("T"),
        meta:  meta(),
    };

    {
        let w = table.write().unwrap();
        w.store("first", &first).unwrap();
        w.store("last", &last).unwrap();
        w.commit().unwrap();
    }

    // Wherever the flattened field sits, its fields and the parent's share one object, and the value round-trips.
    let merged = object([
        ("author", text("Ann")),
        ("created", Value::Leaf(Scalar::I64(100))),
        ("title", text("T")),
    ]);

    let r = table.read().unwrap();
    assert_eq!(r.load_value("first").unwrap(), Some(merged.clone()));
    assert_eq!(r.load_value("last").unwrap(), Some(merged));
    assert_eq!(r.load::<MetaFirst>("first").unwrap(), Some(first));
    assert_eq!(r.load::<MetaLast>("last").unwrap(), Some(last.clone()));
    drop(r);

    // A write through the flattened field's accessor lands in the shared object, beside the parent's own field.
    {
        let w = table.write().unwrap();
        {
            let edit: ArborMetaLastMut<'_> = w.fetch_mut("last").unwrap().unwrap();
            edit.meta_mut().created_mut().set(&200).unwrap();
            edit.title_mut().set(&String::from("U")).unwrap();
        }
        w.commit().unwrap();
    }

    let edited = MetaLast {
        title: String::from("U"),
        meta:  Meta {
            created: 200,
            ..meta()
        },
    };

    assert_eq!(table.read().unwrap().load::<MetaLast>("last").unwrap(), Some(edited));
}

#[test]
fn a_flattened_struct_may_flatten_another_and_a_type_parameter_may_be_flattened() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();

    let post = Post {
        body: String::from("B"),
        doc:  MetaLast {
            title: String::from("T"),
            meta:  meta(),
        },
    };
    let tagged = Tagged {
        tag:   String::from("G"),
        inner: meta(),
    };

    {
        let w = table.write().unwrap();
        w.store("post", &post).unwrap();
        w.store("tagged", &tagged).unwrap();
        w.commit().unwrap();
    }

    // Flattened at every level, the fields of the three structs share the one object of the outermost.
    let r = table.read().unwrap();
    assert_eq!(
        r.load_value("post").unwrap(),
        Some(object([
            ("author", text("Ann")),
            ("body", text("B")),
            ("created", Value::Leaf(Scalar::I64(100))),
            ("title", text("T")),
        ]))
    );
    assert_eq!(r.load::<Post>("post").unwrap(), Some(post));

    // A type parameter flattens as the struct it stands for.
    assert_eq!(
        r.load_value("tagged").unwrap(),
        Some(object([
            ("author", text("Ann")),
            ("created", Value::Leaf(Scalar::I64(100))),
            ("tag", text("G")),
        ]))
    );
    assert_eq!(r.load::<Tagged<Meta>>("tagged").unwrap(), Some(tagged));
}

/// Stores `value` in a table of its own, loads it back, and returns the object that holds it.
#[track_caller]
fn stored<T: AData + std::fmt::Debug + PartialEq>(value: &T) -> Value {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store("v", value).unwrap();
    assert_eq!(w.load::<T>("v").unwrap().as_ref(), Some(value));

    w.load_value("v").unwrap().unwrap()
}

/// The object that holds a `meta()` flattened beside the label `L`.
fn labeled_meta() -> Value {
    object([
        ("author", text("Ann")),
        ("created", Value::Leaf(Scalar::I64(100))),
        ("label", text("L")),
    ])
}

#[test]
fn a_type_parameter_is_flattened_whether_captured_by_a_macro_written_raw_or_in_parentheses() {
    let captured = Labeled {
        label: String::from("L"),
        inner: meta(),
    };
    let raw = Raw {
        label: String::from("L"),
        inner: meta(),
    };
    let parenthesized = Parenthesized {
        label: String::from("L"),
        inner: meta(),
    };

    assert_eq!(stored(&captured), labeled_meta());
    assert_eq!(stored(&raw), labeled_meta());
    assert_eq!(stored(&parenthesized), labeled_meta());
}

#[test]
fn a_type_that_a_macro_writes_is_flattened() {
    let expanded = Expanded {
        label: String::from("L"),
        inner: meta(),
    };

    assert_eq!(stored(&expanded), labeled_meta());
}

#[test]
fn a_generic_type_flattens_a_type_that_depends_on_its_parameter_where_its_bounds_say_that_it_merges() {
    let id = ("id", Value::Leaf(Scalar::I64(1)));
    let author = ("author", text("Ann"));
    let created = ("created", Value::Leaf(Scalar::I64(100)));

    let envelope = Envelope {
        id:    1,
        inner: Boxed(Box::new(meta())),
    };
    let aliased = Aliased {
        id:    1,
        inner: meta(),
    };
    let parcel = Parcel {
        id:    1,
        inner: Tagged {
            tag:   String::from("G"),
            inner: meta(),
        },
    };
    let record = Record::<Dated> {
        id:   1,
        meta: meta(),
    };

    let merged = object([author.clone(), created.clone(), id.clone()]);

    assert_eq!(stored(&envelope), merged);
    assert_eq!(stored(&aliased), merged);
    assert_eq!(stored(&record), merged);
    assert_eq!(stored(&parcel), object([author, created, id, ("tag", text("G"))]));
}

/// Stores at `v` a struct that flattens `Breaks(inner)` before its other field, then one that flattens it after,
/// and asserts that both are refused as `refusal` puts it, so that `v` keeps the value it held.
#[track_caller]
fn assert_refused<T: AData + Clone>(w: &WriteTxn, inner: T, refusal: &str) {
    let first = BreaksFirst {
        inner: Breaks(inner.clone()),
        name:  String::from("x"),
    };
    let last = BreaksLast {
        name:  String::from("x"),
        inner: Breaks(inner),
    };

    assert_eq!(w.store("v", &first).unwrap_err().to_string(), refusal);
    assert_eq!(w.store("v", &last).unwrap_err().to_string(), refusal);
    assert_eq!(w.load_value("v").unwrap(), Some(Value::Leaf(Scalar::I64(0))));
}

#[test]
fn a_flattened_type_that_stores_no_object_is_refused_when_stored_and_writes_nothing() {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store_value("v", &Value::Leaf(Scalar::I64(0))).unwrap();

    // Before or after the parent's other field, a scalar, a list, or an option, `None` or `Some`,
    // would take the place of the parent's object: the store fails, rather than drop the parent's fields.
    assert_refused(&w, 7i64, "unexpected vnode at '': expected leaf, found object");
    assert_refused(&w, vec![1i64, 2], "unexpected vnode at '': expected list, found object");
    assert_refused(
        &w,
        None::<String>,
        "unexpected vnode at '': expected leaf, found object",
    );
    assert_refused(
        &w,
        Some(String::from("y")),
        "unexpected vnode at '': expected leaf, found object",
    );

    // After the parent's other field, a map finds the parent's object holding a field it does not, and would clear it:
    // the store fails too. Before that field, the map finds the object empty, and has nothing to clear.
    let last = BreaksLast {
        name:  String::from("x"),
        inner: Breaks(BTreeMap::from([(String::from("k"), 1_i64)])),
    };

    assert_eq!(
        w.store("v", &last).unwrap_err().to_string(),
        "unexpected vnode at '': expected leaf, found object"
    );
    assert_eq!(w.load_value("v").unwrap(), Some(Value::Leaf(Scalar::I64(0))));
}

#[test]
fn a_flattened_field_whose_type_is_not_stored_as_a_mergeable_object_fails_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/flatten/*.rs");
}
