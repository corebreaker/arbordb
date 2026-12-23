//! A type that its definition names as `Self`, in the type of a field or in a bound, as Rust allows.
//!
//! The derive copies both out of the impls of the type, where `Self` would mean something else:
//! onto its accessors, where it would be the accessor, and into free constants, where it would be no type.
//! It writes the name of the type there instead, with its parameters, so that the type compiles,
//! and each getter opens the accessor that the field's type has where the definition names the type:
//! `folder.parent().get()` reads a `Key<Folder>`, not a `Key<ArborFolder<'_>>`.
//! The `Self` of an item that a constant declares, in the type of a field, is another type, and stays as it is.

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

use std::{collections::BTreeMap, fmt::Debug, marker::PhantomData};

/// The id of a value of `T`, stored as a scalar, whatever `T` is: its accessors read and set a `Key<T>`.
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
    type Mut<'t> = LeafMut<'t, Self>;
    type Ref<'t> = Leaf<'t, Self>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.put_scalar(at, self.to_scalar())
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        i64::load(reader, at).map(key)
    }
}

/// Who created a value of `T`, which flattens it, whatever `T` is.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "")]
struct Audit<T> {
    created_by: String,
    #[arbor(skip)]
    _marker:    PhantomData<fn() -> T>,
}

fn audit<T>(created_by: &str) -> Audit<T> {
    Audit {
        created_by: String::from(created_by),
        _marker:    PhantomData,
    }
}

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

/// A folder that holds folders, in a list and by name.
#[derive(AData, Debug, PartialEq)]
struct Tree {
    name:     String,
    children: Vec<Self>,
    links:    BTreeMap<String, Self>,
}

fn tree(name: &str, children: Vec<Tree>, links: BTreeMap<String, Tree>) -> Tree {
    Tree {
        name: String::from(name),
        children,
        links,
    }
}

fn leaf(name: &str) -> Tree {
    tree(name, Vec::new(), BTreeMap::new())
}

/// A tree whose nodes each hold a value of any type.
#[derive(AData, Debug, PartialEq)]
struct Forest<T> {
    value:    T,
    children: Vec<Self>,
}

#[test]
fn a_struct_holds_values_of_its_own_type_named_as_self() {
    let table = table_of(&tree(
        "root",
        vec![leaf("docs")],
        BTreeMap::from([(String::from("home"), leaf("ann"))]),
    ));

    let root: ArborTree<'static> = view::<Tree>(&table);
    let child: ArborTree<'static> = root.children().get(0).unwrap().unwrap();
    let link: ArborTree<'static> = root.links().get("home").unwrap().unwrap();

    assert_eq!(child.name().get().unwrap(), "docs");
    assert_eq!(link.name().get().unwrap(), "ann");

    edit::<Tree>(&table, |root| {
        let child: ArborTreeMut<'_> = root.children_mut().get(0).unwrap().unwrap();

        child.name_mut().set(&String::from("papers")).unwrap();
        child.children_mut().push(&leaf("drafts")).unwrap();
        root.links_mut().insert("home", &leaf("bob")).unwrap();
    });

    assert_eq!(
        table.read().unwrap().load::<Tree>("v").unwrap(),
        Some(tree(
            "root",
            vec![tree("papers", vec![leaf("drafts")], BTreeMap::new())],
            BTreeMap::from([(String::from("home"), leaf("bob"))]),
        ))
    );
}

#[test]
fn a_generic_struct_holds_values_of_its_own_type_named_as_self() {
    let table = table_of(&Forest {
        value:    1_i64,
        children: vec![Forest {
            value:    2,
            children: Vec::new(),
        }],
    });

    let child: ArborForest<'static, i64> = view::<Forest<i64>>(&table).children().get(0).unwrap().unwrap();

    assert_eq!(child.value().get().unwrap(), 2);
}

/// A document that flattens its audit.
#[derive(AData, Debug, PartialEq)]
struct Doc {
    title: String,
    #[arbor(flatten)]
    audit: Audit<Self>,
}

/// A page, titled by a value of any type, that flattens its audit.
#[derive(AData, Debug, PartialEq)]
struct Page<T> {
    title: T,
    #[arbor(flatten)]
    audit: Audit<Self>,
}

/// An event whose struct variant flattens its audit.
#[derive(AData, Debug, PartialEq)]
enum Event {
    Created {
        at:    i64,
        #[arbor(flatten)]
        audit: Audit<Self>,
    },
}

#[test]
fn a_type_flattens_a_struct_generic_over_it_named_as_self() {
    let doc = table_of(&Doc {
        title: String::from("T"),
        audit: audit("Ann"),
    });
    let of_doc: ArborAudit<'static, Doc> = view::<Doc>(&doc).audit();

    assert_eq!(of_doc.created_by().get().unwrap(), "Ann");

    let page = table_of(&Page {
        title: 1_i64,
        audit: audit("Bob"),
    });
    let of_page: ArborAudit<'static, Page<i64>> = view::<Page<i64>>(&page).audit();

    assert_eq!(of_page.created_by().get().unwrap(), "Bob");

    // The audit of an event shares the object of the variant's payload.
    let event = table_of(&Event::Created {
        at:    1,
        audit: audit("Eve"),
    });
    let created_by = event.read().unwrap().get("v", "Created/created_by").unwrap();

    assert_eq!(created_by, Some(Scalar::Str(String::from("Eve"))));
}

/// A folder that keeps the key of its parent.
#[derive(AData, Debug, PartialEq)]
struct Folder {
    name:   String,
    parent: Key<Self>,
}

#[test]
fn an_accessor_reads_and_sets_a_field_as_the_type_that_names_itself_as_self() {
    let table = table_of(&Folder {
        name:   String::from("docs"),
        parent: key(1),
    });

    // Each names the folder, not the accessor that opens the field, where `Self` is the accessor.
    let parent: Key<Folder> = view::<Folder>(&table).parent().get().unwrap();
    assert_eq!(parent, key(1));

    let moved: Key<Folder> = key(2);
    edit::<Folder>(&table, |folder| folder.parent_mut().set(&moved).unwrap());

    assert_eq!(view::<Folder>(&table).parent().get().unwrap(), moved);
}

/// A type that chooses the type of its key.
trait Keyed {
    type Id;
}

/// An amount made of `N` parts.
#[derive(AData, Debug, PartialEq)]
struct Parts<const N: usize> {
    amount: i64,
}

/// A list of `$item`.
macro_rules! list {
    ($item:ty) => {
        Vec<$item>
    };
}

/// A report whose fields name it as `Self` in each other form that a type takes:
/// the type of a trait's impl, an item in a constant, a function pointer, and the input of a macro;
/// then a constant whose block declares a type, with a `Self` of its own.
#[derive(AData, Debug, PartialEq)]
struct Report {
    id:       <Self as Keyed>::Id,
    shares:   Parts<{ Self::SHARES }>,
    template: Key<fn(&Self) -> Self>,
    earlier:  list![Key<(Self, i64)>],
    columns: Parts<
        {
            struct Columns;

            impl Columns {
                const ALL: usize = Self::SHOWN + 1;
                const SHOWN: usize = 3;
            }

            Columns::ALL
        },
    >,
}

impl Keyed for Report {
    type Id = u32;
}

impl Report {
    const SHARES: usize = 3;
}

#[test]
fn the_type_of_a_field_names_its_type_as_self_in_each_form_that_a_type_takes() {
    let table = table_of(&Report {
        id:       7,
        shares:   Parts {
            amount: 30,
        },
        template: key(1),
        earlier:  vec![key(2)],
        columns:  Parts {
            amount: 40,
        },
    });

    let report: ArborReport<'static> = view::<Report>(&table);
    let id: u32 = report.id().get().unwrap();
    let shares: ArborParts<'static, 3> = report.shares();
    let template: Key<fn(&Report) -> Report> = report.template().get().unwrap();
    let earlier: Key<(Report, i64)> = report.earlier().get(0).unwrap().unwrap().get().unwrap();
    let columns: ArborParts<'static, 4> = report.columns();

    assert_eq!((id, template.id, earlier.id), (7, 1, 2));
    assert_eq!(shares.amount().get().unwrap(), 30);
    assert_eq!(columns.amount().get().unwrap(), 40);

    edit::<Report>(&table, |report| {
        let template: Key<fn(&Report) -> Report> = key(3);
        let earlier: Key<(Report, i64)> = key(4);
        let shares: ArborPartsMut<'_, 3> = report.shares_mut();
        let columns: ArborPartsMut<'_, 4> = report.columns_mut();

        report.id_mut().set(&8_u32).unwrap();
        report.template_mut().set(&template).unwrap();
        report.earlier_mut().push(&earlier).unwrap();
        shares.amount_mut().set(&31).unwrap();
        columns.amount_mut().set(&41).unwrap();
    });

    assert_eq!(
        table.read().unwrap().load::<Report>("v").unwrap(),
        Some(Report {
            id:       8,
            shares:   Parts {
                amount: 31,
            },
            template: key(3),
            earlier:  vec![key(2), key(4)],
            columns:  Parts {
                amount: 41,
            },
        })
    );
}

/// What a type parameter owes the type that takes it.
trait PartOf<T> {}

/// A type that owes something itself.
trait Listed {}

/// A row whose bounds name it as `Self`: that of its parameter, and one of its `where` clause.
#[derive(AData, Debug, PartialEq)]
struct Row<T: PartOf<Self>>
where
    Self: Listed, {
    cell: T,
}

impl PartOf<Row<i64>> for i64 {}
impl Listed for Row<i64> {}

/// A column whose attribute gives the bound that names it as `Self`.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "T: AData + PartOf<Self>")]
struct Column<T> {
    cell: T,
}

impl PartOf<Column<i64>> for i64 {}

/// A cell, an enum whose bounds name it as `Self`: that of its parameter, and one of its `where` clause.
#[derive(AData, Debug, PartialEq)]
enum Cell<T: PartOf<Self>>
where
    Self: Listed, {
    Filled(T),
}

impl PartOf<Cell<i64>> for i64 {}
impl Listed for Cell<i64> {}

/// A span of cells, an enum whose attribute gives the bound that names it as `Self`.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "T: AData + PartOf<Self>")]
enum Span<T> {
    Merged(T, T),
}

impl PartOf<Span<i64>> for i64 {}

/// A footer, which is not generic, whose `where` clause names it as `Self`.
#[derive(AData, Debug, PartialEq)]
struct Footer
where
    Self: Listed, {
    text: String,
}

impl Listed for Footer {}

#[test]
fn a_bound_names_its_type_as_self() {
    // Each accessor takes the bounds of its type, which name the type, not the accessor:
    // `i64` is a part of a `Row<i64>`, but not of an `ArborRow<'_, i64>`.
    let row = table_of(&Row {
        cell: 1_i64,
    });
    let column = table_of(&Column {
        cell: 2_i64,
    });
    let cell = table_of(&Cell::Filled(3_i64));
    let span = table_of(&Span::Merged(4_i64, 5));
    let footer = table_of(&Footer {
        text: String::from("end"),
    });

    assert_eq!(view::<Row<i64>>(&row).cell().get().unwrap(), 1);
    assert_eq!(view::<Column<i64>>(&column).cell().get().unwrap(), 2);
    assert_eq!(view::<Cell<i64>>(&cell).variant().unwrap(), "Filled");
    assert_eq!(view::<Span<i64>>(&span).variant().unwrap(), "Merged");
    assert_eq!(view::<Footer>(&footer).text().get().unwrap(), "end");

    edit::<Row<i64>>(&row, |row| row.cell_mut().set(&6).unwrap());
    edit::<Cell<i64>>(&cell, |cell| assert_eq!(cell.variant().unwrap(), "Filled"));

    assert_eq!(view::<Row<i64>>(&row).cell().get().unwrap(), 6);
}

/// A node, whose variants hold nodes: an enum has no accessor of its fields.
#[derive(AData, Debug, PartialEq)]
enum Node {
    Leaf(Key<Self>),
    Branch(i64, Vec<Self>),
    Named { name: String, children: Vec<Self> },
}

/// A counter whose attributes name its functions through `Self`, beside a field never stored that names it too.
#[derive(AData, Debug, PartialEq)]
struct Counter {
    #[arbor(default = "Self::one", skip_store_if = "Self::is_one")]
    step:    i64,
    #[arbor(store_with = "Self::store_doubled", load_with = "Self::load_halved")]
    count:   i64,
    #[arbor(skip)]
    _marker: PhantomData<Self>,
}

impl Counter {
    fn one() -> i64 {
        1
    }

    fn is_one(step: &i64) -> bool {
        *step == 1
    }

    fn store_doubled<W: Writer>(count: &i64, writer: &W, at: &VPath) -> AdbResult<()> {
        (count * 2).store(writer, at)
    }

    fn load_halved<R: Reader>(reader: &R, at: &VPath) -> AdbResult<i64> {
        Ok(i64::load(reader, at)? / 2)
    }
}

/// A ticket stored as its key, a type that names it as `Self`, as its bound does.
#[derive(AData, Debug, PartialEq)]
#[arbor(from = "Key<Self>", into = "Key<Self>")]
struct Ticket<T: PartOf<Self>> {
    id:      i64,
    _marker: PhantomData<T>,
}

impl PartOf<Ticket<i64>> for i64 {}

impl<T: PartOf<Self>> Clone for Ticket<T> {
    fn clone(&self) -> Self {
        Self::from(key(self.id))
    }
}

impl<T: PartOf<Self>> From<Key<Self>> for Ticket<T> {
    fn from(key: Key<Self>) -> Self {
        Self {
            id:      key.id,
            _marker: PhantomData,
        }
    }
}

impl<T: PartOf<Ticket<T>>> From<Ticket<T>> for Key<Ticket<T>> {
    fn from(ticket: Ticket<T>) -> Self {
        key(ticket.id)
    }
}

#[test]
fn self_is_the_type_too_where_the_derive_copies_it_into_the_impls_of_the_type_alone() {
    table_of(&Node::Leaf(key(1)));
    table_of(&Node::Branch(2, vec![Node::Leaf(key(3))]));
    table_of(&Node::Named {
        name:     String::from("root"),
        children: vec![Node::Leaf(key(4))],
    });

    let counter = table_of(&Counter {
        step:    1,
        count:   5,
        _marker: PhantomData,
    });
    let r = counter.read().unwrap();

    assert_eq!(r.get("v", "step").unwrap(), None);
    assert_eq!(r.get("v", "count").unwrap(), Some(Scalar::I64(10)));

    let ticket = table_of(&Ticket::<i64>::from(key(6)));
    let id: Key<Ticket<i64>> = view::<Ticket<i64>>(&ticket).get().unwrap();

    assert_eq!(id, key(6));
}

#[test]
fn a_definition_that_names_its_type_as_self_is_refused_as_any_other_by_an_error_that_names_the_type() {
    trybuild::TestCases::new().compile_fail("tests/ui/self_types/*.rs");
}
