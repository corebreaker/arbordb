//! A type whose definition declares a lifetime, or binds one (`for<'x>`), whatever its name.
//!
//! The accessors of a type take its parameters, a lifetime included, beside the lifetime that the derive adds,
//! that of the reader or the writer that they share.
//! They hold no value of the type, but still use each of its parameters, as Rust requires;
//! and the derive names its own lifetime `'__t`, so that a definition may take any other name, `'t` included:
//! as a parameter, or in a `for<'t>`, in the type of a field, in a bound,
//! or in the type that another one is stored as.

#![cfg(feature = "derive")]

use arbordb::{
    access::{Reader, Writer},
    data::{AValue, Leaf, LeafMut, Scalar},
    path::VPath,
    AData,
    AdbResult,
    ArborDb,
    Table,
};

use std::{assert_matches, borrow::Cow, fmt::Debug, marker::PhantomData};

/// A text, borrowed where a value is stored, owned where it is loaded.
#[derive(Clone, Debug, PartialEq)]
struct Text<'a>(Cow<'a, str>);

fn text(text: &str) -> Text<'_> {
    Text(Cow::Borrowed(text))
}

impl AData for Text<'_> {
    type Mut<'r> = LeafMut<'r, String>;
    type Ref<'r> = Leaf<'r, String>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.put_scalar(at, self.0.to_string().to_scalar())
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        String::load(reader, at).map(|text| Self(Cow::Owned(text)))
    }
}

/// The id of a value of `T`, stored as a scalar, whatever `T` is.
#[derive(Debug, PartialEq)]
struct Key<T> {
    id:      i64,
    _marker: PhantomData<fn() -> T>,
}

fn key<T>(id: i64) -> Key<T> {
    Key {
        id,
        _marker: PhantomData,
    }
}

impl<T> AValue for Key<T> {
    fn to_scalar(&self) -> Scalar {
        Scalar::I64(self.id)
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        i64::from_scalar(scalar).map(key)
    }
}

impl<T> AData for Key<T> {
    type Mut<'r> = LeafMut<'r, Self>;
    type Ref<'r> = Leaf<'r, Self>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.put_scalar(at, self.to_scalar())
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        i64::load(reader, at).map(key)
    }
}

/// A type that reads values of `T`.
trait Reads<T> {}

impl Reads<&str> for i64 {}

/// A table whose file `v` holds `value`, which loads back from it.
#[track_caller]
fn table_of<T: AData + Debug + PartialEq>(value: &T) -> Table {
    let db = ArborDb::create_in_memory().unwrap();
    let table = db.open_table("t").unwrap();
    let w = table.write().unwrap();

    w.store("v", value).unwrap();
    assert_eq!(w.load::<T>("v").unwrap().as_ref(), Some(value));
    w.commit().unwrap();

    table
}

/// The read accessor of the `T` that `table` holds.
fn view<T: AData>(table: &Table) -> T::Ref<'static> {
    table.read().unwrap().fetch("v").unwrap().unwrap()
}

/// Edits the `T` that `table` holds through its write accessor.
fn edit<T: AData>(table: &Table, edit: impl FnOnce(T::Mut<'_>)) {
    let w = table.write().unwrap();

    edit(w.fetch_mut("v").unwrap().unwrap());
    w.commit().unwrap();
}

/// A document whose title may be borrowed.
#[derive(AData, Debug, PartialEq)]
struct Doc<'a> {
    title: Text<'a>,
    pages: i64,
}

#[test]
fn a_struct_borrows_what_it_stores_and_owns_what_it_loads() {
    let loaded: Doc<'static> = {
        let title = String::from("notes");
        let table = table_of(&Doc {
            title: text(&title),
            pages: 3,
        });

        edit::<Doc>(&table, |doc| doc.title_mut().set(&String::from("papers")).unwrap());

        let doc: ArborDoc<'static, '_> = view::<Doc>(&table);

        assert_eq!(doc.title().get().unwrap(), "papers");
        assert_eq!(doc.pages().get().unwrap(), 3);

        table.read().unwrap().load("v").unwrap().unwrap()
    };

    assert_matches!(&loaded.title.0, Cow::Owned(title) if title == "papers");
}

/// A page, generic over its content too, which its lifetimes bound.
#[derive(AData, Debug, PartialEq)]
struct Page<'a, 'b: 'a, T: 'a, const N: usize> {
    title:   Text<'a>,
    author:  Text<'b>,
    content: T,
}

/// A mark whose lifetime is that of a skipped field alone.
#[derive(AData, Debug, PartialEq)]
struct Mark<'a> {
    id: i64,
    #[arbor(skip)]
    of: PhantomData<&'a ()>,
}

/// A frame that asks nothing of its parameter, whose value it never stores.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "")]
struct Frame<'a, T> {
    title: Text<'a>,
    #[arbor(skip)]
    of:    PhantomData<T>,
}

#[test]
fn a_lifetime_stands_beside_any_other_parameter() {
    let page = table_of(&Page::<'_, '_, i64, 2> {
        title:   text("one"),
        author:  text("ann"),
        content: 7,
    });

    edit::<Page<i64, 2>>(&page, |page| page.content_mut().set(&8).unwrap());

    let view_of_page = view::<Page<i64, 2>>(&page);

    assert_eq!(view_of_page.title().get().unwrap(), "one");
    assert_eq!(view_of_page.author().get().unwrap(), "ann");
    assert_eq!(view_of_page.content().get().unwrap(), 8);

    let mark = table_of(&Mark {
        id: 4,
        of: PhantomData,
    });

    assert_eq!(view::<Mark>(&mark).id().get().unwrap(), 4);

    let frame = table_of(&Frame::<Reading> {
        title: text("frame"),
        of:    PhantomData,
    });

    assert_eq!(view::<Frame<Reading>>(&frame).title().get().unwrap(), "frame");
}

/// A note, an enum whose title may be borrowed.
#[derive(AData, Debug, PartialEq)]
enum Note<'a> {
    Titled(Text<'a>),
    Signed {
        #[arbor(flatten)]
        doc: Doc<'a>,
        by:  Text<'a>,
    },
    Blank,
}

#[test]
fn an_enum_borrows_what_it_stores() {
    table_of(&Note::Blank);
    table_of(&Note::Signed {
        doc: Doc {
            title: text("notes"),
            pages: 1,
        },
        by:  text("ann"),
    });

    let table = table_of(&Note::Titled(text("notes")));

    assert_eq!(view::<Note>(&table).variant().unwrap(), "Titled");
    edit::<Note>(&table, |note| assert_eq!(note.variant().unwrap(), "Titled"));
}

/// A report that flattens a document, both of one lifetime, with an index on a field that borrows, in each of them.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_author", columns(author)))]
#[arbor(index(name = "by_title", columns(doc.title)))]
struct Report<'a> {
    author: Text<'a>,
    #[arbor(flatten)]
    doc:    Doc<'a>,
}

#[test]
fn a_struct_with_a_lifetime_is_flattened_and_indexed() {
    let report = Report {
        author: text("ann"),
        doc:    Doc {
            title: text("notes"),
            pages: 2,
        },
    };

    let table = table_of(&report);

    table.create_indexes::<Report>("*").unwrap();
    assert_eq!(view::<Report>(&table).doc().title().get().unwrap(), "notes");

    let r = table.read().unwrap();
    let by = |index: &str, value: &str| r.find::<Report>(index, &[String::from(value).to_scalar()]).unwrap();

    assert_eq!(by("by_author", "ann"), [report]);
    assert_eq!(by("by_author", "bob"), []);
    assert_eq!(by("by_title", "notes"), by("by_author", "ann"));
}

/// A document whose lifetime has the name that the lifetime of an accessor usually has.
#[derive(AData, Debug, PartialEq)]
struct Named<'t> {
    title: Text<'t>,
}

/// An enum with a lifetime of that name.
#[derive(AData, Debug, PartialEq)]
enum Choice<'t> {
    One(Text<'t>),
}

/// A label with a lifetime of that name, stored as a string: the derive gives it no accessor of its own.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "String", into = "String")]
struct Label<'t>(Text<'t>);

impl From<String> for Label<'_> {
    fn from(text: String) -> Self {
        Self(Text(Cow::Owned(text)))
    }
}

impl From<Label<'_>> for String {
    fn from(label: Label<'_>) -> Self {
        label.0.0.into_owned()
    }
}

#[test]
fn a_lifetime_takes_any_name() {
    let named = table_of(&Named {
        title: text("notes"),
    });

    edit::<Named>(&named, |named| named.title_mut().set(&String::from("papers")).unwrap());
    assert_eq!(view::<Named>(&named).title().get().unwrap(), "papers");

    let choice = table_of(&Choice::One(text("notes")));

    assert_eq!(view::<Choice>(&choice).variant().unwrap(), "One");

    let label = table_of(&Label(text("notes")));

    assert_eq!(view::<Label>(&label).get().unwrap(), "notes");
}

/// A function over a text of any lifetime.
type Reading = for<'t> fn(&'t str) -> &'t str;

/// The type of a field that binds a lifetime, as a macro writes it: the derive never sees its name.
macro_rules! reading_key {
    () => {
        Key<for<'t> fn(&'t str) -> &'t str>
    };
}

/// A hook that keeps the key of a function over a text of any lifetime.
#[derive(AData, Debug, PartialEq)]
struct Hook {
    function: Key<for<'t> fn(&'t str) -> &'t str>,
    fallback: reading_key!(),
}

/// A row whose parameter reads a text of any lifetime.
#[derive(AData, Debug, PartialEq)]
struct Row<T: for<'t> Reads<&'t str>> {
    cell: T,
}

/// A cell, an enum with the same bound, in its `where` clause.
#[derive(AData, Debug, PartialEq)]
enum Cell<T>
where
    for<'t> T: Reads<&'t str>, {
    Filled(T),
}

/// A column whose attribute gives the same bound.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "T: AData + for<'t> Reads<&'t str>")]
struct Column<T> {
    cell: T,
}

/// A handler stored as the key of a function over a text of any lifetime.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(
    from = "Key<for<'t> fn(&'t str) -> &'t str>",
    into = "Key<for<'t> fn(&'t str) -> &'t str>"
)]
struct Handler(i64);

impl From<Key<Reading>> for Handler {
    fn from(key: Key<Reading>) -> Self {
        Self(key.id)
    }
}

impl From<Handler> for Key<Reading> {
    fn from(handler: Handler) -> Self {
        key(handler.0)
    }
}

#[test]
fn a_definition_binds_a_lifetime_of_any_name() {
    let hook = table_of(&Hook {
        function: key(1),
        fallback: key(2),
    });

    edit::<Hook>(&hook, |hook| hook.function_mut().set(&key(3)).unwrap());

    let function: Key<Reading> = view::<Hook>(&hook).function().get().unwrap();

    assert_eq!(function, key(3));
    assert_eq!(view::<Hook>(&hook).fallback().get().unwrap(), key(2));

    let row = table_of(&Row {
        cell: 4,
    });

    assert_eq!(view::<Row<i64>>(&row).cell().get().unwrap(), 4);

    let cell = table_of(&Cell::Filled(5));

    assert_eq!(view::<Cell<i64>>(&cell).variant().unwrap(), "Filled");

    let column = table_of(&Column {
        cell: 6,
    });

    assert_eq!(view::<Column<i64>>(&column).cell().get().unwrap(), 6);

    let handler = table_of(&Handler(7));

    assert_eq!(view::<Handler>(&handler).get().unwrap(), key(7));
}
