//! A column of an index that `#[derive(AData)]` declares may name a field of the struct that a field holds,
//! at any depth: `columns(order.id)` names each field on the way by its identifier.
//!
//! It reads the vnode that the accessor of the type reaches through the same fields (`trade.order().id()`),
//! whatever the names at which they are stored: a field on the way may be renamed, optional or flattened,
//! or hold a pointer, a type stored as another one, or the type parameter of a generic struct.
//! One of a positional struct is read at its position (`positional.rs`).
//! Where one of them has aliases, it reads what `load` reads, whichever of its names the value holds.
//!
//! A column that goes through anything but a derived struct, or that names no field of it, fails to compile:
//! see the cases `nested_columns.rs` and `nested_fields.rs` of `tests/ui/index`, and those of its `generic` folder.

#![cfg(feature = "derive")]

use std::{assert_matches, borrow::Cow, cmp::Reverse, collections::BTreeMap, fmt::Debug, rc::Rc, slice, sync::Arc};

use arbordb::{
    data::{AIdentifiable, Scalar},
    index::{Direction, IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    ArborDb,
    Table,
    Value,
};

/// What a trade buys or sells, and how much of it.
#[derive(AData, Clone, Debug, PartialEq)]
struct Order {
    id:  String,
    qty: f64,
}

/// The issue's type: no two trades share the identifier of their order (#13).
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_order", columns(order.id), unique))]
struct Trade {
    order:  Order,
    symbol: String,
}

/// The trade of the order `id`.
fn trade(id: &str) -> Trade {
    Trade {
        order:  Order {
            id:  id.into(),
            qty: 1.5,
        },
        symbol: String::from("ABC"),
    }
}

/// An empty table of a database in memory.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// A text, as an index holds it.
fn text(value: &str) -> Scalar {
    Scalar::Str(value.into())
}

/// The paths that the column at `position` of the index `name` reads in turn, as texts.
fn paths(table: &Table, name: &str, position: usize) -> Vec<String> {
    let def = table.index_def(name).unwrap().expect("the index is registered");
    let column = &def.columns()[position];

    [column.path()]
        .into_iter()
        .chain(column.aliases())
        .map(VPath::to_string)
        .collect()
}

/// Asserts that the index `name` holds `expected` alone under `values`.
#[track_caller]
fn assert_finds<T: AData + Debug + PartialEq>(w: &WriteTxn, name: &str, values: &[Scalar], expected: &T) {
    assert_eq!(
        w.find::<T>(name, values).unwrap(),
        slice::from_ref(expected),
        "{name}, under {values:?}"
    );
}

#[test]
fn an_index_finds_a_value_by_a_field_of_the_struct_that_a_field_holds() {
    let table = table();

    let w = table.write().unwrap();
    w.store("trades/1", &trade("a")).unwrap();
    w.commit().unwrap();

    // The type declares what an `IndexDef` built by hand would, over the path of the field.
    table.create_indexes::<Trade>("trades/*").unwrap();
    let column = IndexColumn::asc(VPath::parse("order/id").unwrap());
    let by_hand = IndexDef::new(String::from("by_order"), String::from("trades/*"), vec![column], true);

    assert_eq!(table.index_def("by_order").unwrap(), Some(by_hand));
    table.ensure_indexes::<Trade>("trades/*").unwrap();

    // A trade stored before the index is found, as one stored after it is.
    let w = table.write().unwrap();
    w.store("trades/2", &trade("b")).unwrap();

    for id in ["a", "b"] {
        assert_finds(&w, "by_order", &[text(id)], &trade(id));
    }

    // The index is unique: no other trade takes the order of one.
    assert_matches!(w.store("trades/3", &trade("a")), Err(AdbError::UniqueViolation { .. }));
    w.commit().unwrap();

    assert!(table.check_index("by_order").unwrap().is_sound());
}

#[test]
fn a_write_to_the_field_through_an_accessor_moves_the_value_in_the_index() {
    let table = table();
    table.create_indexes::<Trade>("trades/*").unwrap();

    let w = table.write().unwrap();
    w.store("trades/1", &trade("a")).unwrap();
    w.store("trades/2", &trade("b")).unwrap();

    let second = w.fetch_mut::<ArborTradeMut>("trades/2").unwrap().unwrap();
    second.order_mut().id_mut().set(&String::from("c")).unwrap();

    assert_finds(&w, "by_order", &[text("c")], &trade("c"));
    assert!(w.find::<Trade>("by_order", &[text("b")]).unwrap().is_empty());

    // The order of another trade is refused, and leaves the trade as it was.
    let taken = second.order_mut().id_mut().set(&String::from("a"));
    assert_matches!(taken, Err(AdbError::UniqueViolation { .. }));
    assert_finds(&w, "by_order", &[text("c")], &trade("c"));
}

/// A place, each field of which is stored at another name than its identifier, but for the last one,
/// which a raw identifier names.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(rename_all = "camelCase")]
struct Place {
    city_name:   String,
    #[arbor(rename = "zip")]
    postal_code: Option<i64>,
    r#type:      i64,
}

/// What is kept of the last change, which the type that it is about flattens.
#[derive(AData, Clone, Debug, PartialEq)]
struct Audit {
    made_by: String,
    made_at: Option<Place>,
}

/// What a badge is stored as.
#[derive(AData, Clone, Debug, PartialEq)]
struct RawBadge {
    #[arbor(rename = "no")]
    number: i64,
    desk:   Place,
}

/// A badge, stored as another type, whose fields a column names.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "RawBadge", into = "RawBadge")]
struct Badge(RawBadge);

impl From<RawBadge> for Badge {
    fn from(raw: RawBadge) -> Self {
        Self(raw)
    }
}

impl From<Badge> for RawBadge {
    fn from(badge: Badge) -> Self {
        badge.0
    }
}

/// A member, with an index on a field of each struct that it holds, some of which stand below another one.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_home", columns(home.postal_code, home.city_name)))]
#[arbor(index(name = "by_type", columns(home.r#type)))]
#[arbor(index(name = "by_author", columns(audit.made_by)))]
#[arbor(index(name = "by_origin", columns(audit.made_at.city_name)))]
#[arbor(index(name = "by_badge", columns(badge.number, badge.desk.postal_code)))]
struct Member {
    #[arbor(rename = "address")]
    home:  Option<Place>,
    #[arbor(flatten)]
    audit: Audit,
    badge: Badge,
}

/// The place of the city `name`, at a postal code and of a type of its own.
fn place(name: &str, code: i64) -> Place {
    Place {
        city_name:   name.into(),
        postal_code: Some(code),
        r#type:      code * 2,
    }
}

#[test]
fn a_column_reads_the_vnode_that_the_accessor_of_the_type_reaches_through_the_same_fields() {
    let table = table();
    table.create_indexes::<Member>("members/*").unwrap();

    let member = Member {
        home:  Some(place("Lyon", 69)),
        audit: Audit {
            made_by: String::from("Ada"),
            made_at: Some(place("Paris", 75)),
        },
        badge: Badge(RawBadge {
            number: 7,
            desk:   place("Nice", 6),
        }),
    };

    let w = table.write().unwrap();
    w.store("members/1", &member).unwrap();

    let read = w.fetch::<ArborMember>("members/1").unwrap().unwrap();
    let home = read.home().get().unwrap().unwrap();
    let origin = read.audit().made_at().get().unwrap().unwrap();
    let badge = read.badge();
    let desk = badge.desk();

    for (index, position, stored_at, reached) in [
        ("by_home", 0, "address/zip", home.postal_code().path()),
        ("by_home", 1, "address/cityName", home.city_name().path()),
        ("by_type", 0, "address/type", home.r#type().path()),
        ("by_author", 0, "made_by", read.audit().made_by().path()),
        ("by_origin", 0, "made_at/cityName", origin.city_name().path()),
        ("by_badge", 0, "badge/no", badge.number().path()),
        ("by_badge", 1, "badge/desk/zip", desk.postal_code().path()),
    ] {
        assert_eq!(
            paths(&table, index, position),
            [stored_at],
            "{index}, column {position}"
        );
        assert_eq!(reached.to_string(), stored_at, "{index}, column {position}");
    }

    // Each index finds the member by the values of the fields that its columns name.
    for (index, values) in [
        ("by_home", &[Scalar::I64(69), text("Lyon")][..]),
        ("by_type", &[Scalar::I64(138)]),
        ("by_author", &[text("Ada")]),
        ("by_origin", &[text("Paris")]),
        ("by_badge", &[Scalar::I64(7), Scalar::I64(6)]),
    ] {
        assert_finds(&w, index, values, &member);
    }
}

#[test]
fn a_value_that_misses_a_field_on_the_way_is_indexed_under_null() {
    let table = table();
    table.create_indexes::<Member>("members/*").unwrap();

    // Each option is `None`: a `Null` leaf, below which no field stands.
    let member = Member {
        home:  None,
        audit: Audit {
            made_by: String::from("Ada"),
            made_at: None,
        },
        badge: Badge(RawBadge {
            number: 7,
            desk:   Place {
                postal_code: None,
                ..place("Nice", 6)
            },
        }),
    };

    let w = table.write().unwrap();
    w.store("members/1", &member).unwrap();

    let assert_indexed = || {
        for (index, values) in [
            ("by_home", &[Scalar::Null, Scalar::Null][..]),
            ("by_type", &[Scalar::Null]),
            ("by_origin", &[Scalar::Null]),
            ("by_badge", &[Scalar::I64(7), Scalar::Null]),
        ] {
            assert_finds(&w, index, values, &member);
        }
    };

    assert_indexed();

    // Nor does any field stand below them in a value stored before they existed, which holds nothing at their names.
    let Some(Value::Node(mut fields)) = w.load_value("members/1").unwrap() else {
        panic!("a member is stored as an object");
    };

    fields.retain(|name, _| !["address", "made_at"].contains(&name.as_str()));
    assert_eq!(fields.keys().collect::<Vec<_>>(), ["badge", "made_by"]);
    w.store_value("members/1", &Value::Node(fields)).unwrap();

    assert_indexed();
}

/// A trade whose index orders the trades of a symbol by the quantity of their order, the largest one first,
/// then by the identifier of that order.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_size", columns(symbol, order.qty desc, order.id asc)))]
struct Ranked {
    order:  Order,
    symbol: String,
}

#[test]
fn a_column_on_a_field_of_a_field_takes_a_direction_among_columns_of_any_kind() {
    let table = table();
    table.create_indexes::<Ranked>("*").unwrap();

    let directions: Vec<Direction> = table
        .index_def("by_size")
        .unwrap()
        .unwrap()
        .columns()
        .iter()
        .map(IndexColumn::direction)
        .collect();

    assert_eq!(directions, [Direction::Asc, Direction::Desc, Direction::Asc]);

    let w = table.write().unwrap();
    for (name, id, qty, symbol) in [
        ("1", "d", 1.0, "ABC"),
        ("2", "c", 3.0, "ABC"),
        ("3", "b", 9.0, "XYZ"),
        ("4", "a", 3.0, "ABC"),
    ] {
        let ranked = Ranked {
            order:  Order {
                id: id.into(),
                qty,
            },
            symbol: symbol.into(),
        };

        w.store(name, &ranked).unwrap();
    }

    let found = w.find::<Ranked>("by_size", &[text("ABC")]).unwrap();
    let ids: Vec<&str> = found.iter().map(|ranked| ranked.order.id.as_str()).collect();

    assert_eq!(ids, ["a", "c", "d"]);
}

/// A letter, whose index names a field of what it carries: whether the type of `body` stores one is known
/// once its parameter is.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_body", columns(body.id)))]
struct Letter<T> {
    body: T,
}

/// A parcel, whose identifier is stored at a name of its own.
#[derive(AData, Clone, Debug, PartialEq)]
struct Parcel {
    #[arbor(rename = "tracking", alias = "number")]
    id: i64,
}

#[test]
fn a_column_goes_through_a_field_of_a_generic_struct_to_a_field_of_its_type_parameter() {
    let (orders, parcels) = (table(), table());

    orders.create_indexes::<Letter<Order>>("*").unwrap();
    parcels.create_indexes::<Letter<Option<Parcel>>>("*").unwrap();

    // The path is that of the type that each parameter stands for.
    assert_eq!(paths(&orders, "by_body", 0), ["body/id"]);
    assert_eq!(paths(&parcels, "by_body", 0), ["body/tracking", "body/number"]);

    let letter = Letter {
        body: Some(Parcel {
            id: 12,
        }),
    };

    let w = parcels.write().unwrap();
    w.store("1", &letter).unwrap();

    assert_finds(&w, "by_body", &[Scalar::I64(12)], &letter);
}

/// A letter registered under a number, beside the fields of what it carries, a value of its type parameter,
/// with an index on a field of its own, and one that goes through that parameter.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_number", columns(number)))]
#[arbor(index(name = "by_content", columns(content.id)))]
struct Registered<T> {
    number:  i64,
    #[arbor(flatten)]
    content: T,
}

#[test]
fn a_generic_struct_that_flattens_its_type_parameter_declares_an_index() {
    let table = table();
    table.create_indexes::<Registered<Order>>("*").unwrap();

    assert_eq!(paths(&table, "by_number", 0), ["number"]);
    assert_eq!(paths(&table, "by_content", 0), ["id"]);

    let registered = Registered {
        number:  7,
        content: trade("a").order,
    };

    let w = table.write().unwrap();
    w.store("1", &registered).unwrap();

    assert_finds(&w, "by_number", &[Scalar::I64(7)], &registered);
    assert_finds(&w, "by_content", &[text("a")], &registered);
}

/// A step of a route, which leads back to its own type: the next one is stored as a step.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_next", columns(name, next.name)))]
struct Step {
    name: String,
    next: Option<Next>,
}

/// The step after another one, in a box.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(from = "Step", into = "Step")]
struct Next(Box<Step>);

impl From<Step> for Next {
    fn from(step: Step) -> Self {
        Self(Box::new(step))
    }
}

impl From<Next> for Step {
    fn from(next: Next) -> Self {
        *next.0
    }
}

#[test]
fn a_column_goes_through_a_field_that_leads_back_to_the_type_that_holds_it() {
    let table = table();
    table.create_indexes::<Step>("*").unwrap();

    let step = |name: &str, next: Option<Step>| Step {
        name: name.into(),
        next: next.map(Next::from),
    };

    let route = step("a", Some(step("b", Some(step("c", None)))));

    let w = table.write().unwrap();
    w.store("route", &route).unwrap();
    w.store("end", &step("a", None)).unwrap();

    assert_finds(&w, "by_next", &[text("a"), text("b")], &route);
    assert_finds(&w, "by_next", &[text("a"), Scalar::Null], &step("a", None));
}

/// A trade that holds an order behind each kind of pointer, one of them in an option, another one around a `Cow`,
/// and one in a wrapper, then what is kept of its last change behind another pointer, which it flattens.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_boxed", columns(boxed.qty, boxed.id)))]
#[arbor(index(name = "by_counted", columns(counted.id)))]
#[arbor(index(name = "by_shared", columns(shared.id)))]
#[arbor(index(name = "by_borrowed", columns(borrowed.id)))]
#[arbor(index(name = "by_optional", columns(optional.id)))]
#[arbor(index(name = "by_lent", columns(lent.id)))]
#[arbor(index(name = "by_wrapped", columns(wrapped.id)))]
#[arbor(index(name = "by_origin", columns(audit.made_at.city_name)))]
struct Pointed {
    boxed:    Box<Order>,
    counted:  Rc<Order>,
    shared:   Arc<Order>,
    borrowed: Cow<'static, Order>,
    optional: Option<Box<Order>>,
    lent:     Box<Cow<'static, Order>>,
    wrapped:  Reverse<Order>,
    #[arbor(flatten)]
    audit:    Arc<Audit>,
}

/// A stage of a race, which holds the next one in a box, as a list linked by hand does.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_next", columns(name, next.name)))]
struct Stage {
    name: String,
    next: Option<Box<Stage>>,
}

#[test]
fn a_column_goes_through_a_pointer_to_a_field_of_the_struct_that_it_holds() {
    let table = table();
    table.create_indexes::<Pointed>("*").unwrap();

    let order = |id: &str| Order {
        id: id.into(),
        ..trade("").order
    };

    let pointed = Pointed {
        boxed:    Box::new(order("a")),
        counted:  Rc::new(order("b")),
        shared:   Arc::new(order("c")),
        borrowed: Cow::Owned(order("d")),
        optional: Some(Box::new(order("e"))),
        lent:     Box::new(Cow::Owned(order("f"))),
        wrapped:  Reverse(order("g")),
        audit:    Arc::new(Audit {
            made_by: String::from("Ada"),
            made_at: Some(place("Paris", 75)),
        }),
    };

    let w = table.write().unwrap();
    w.store("1", &pointed).unwrap();

    let read = w.fetch::<ArborPointed>("1").unwrap().unwrap();
    let optional = read.optional().get().unwrap().unwrap();
    let origin = read.audit().made_at().get().unwrap().unwrap();

    for (index, position, stored_at, reached) in [
        ("by_boxed", 0, "boxed/qty", read.boxed().qty().path()),
        ("by_boxed", 1, "boxed/id", read.boxed().id().path()),
        ("by_counted", 0, "counted/id", read.counted().id().path()),
        ("by_shared", 0, "shared/id", read.shared().id().path()),
        ("by_borrowed", 0, "borrowed/id", read.borrowed().id().path()),
        ("by_optional", 0, "optional/id", optional.id().path()),
        ("by_lent", 0, "lent/id", read.lent().id().path()),
        ("by_wrapped", 0, "wrapped/id", read.wrapped().id().path()),
        ("by_origin", 0, "made_at/cityName", origin.city_name().path()),
    ] {
        assert_eq!(
            paths(&table, index, position),
            [stored_at],
            "{index}, column {position}"
        );
        assert_eq!(reached.to_string(), stored_at, "{index}, column {position}");
    }

    for (index, values) in [
        ("by_boxed", &[Scalar::F64(1.5), text("a")][..]),
        ("by_counted", &[text("b")]),
        ("by_shared", &[text("c")]),
        ("by_borrowed", &[text("d")]),
        ("by_optional", &[text("e")]),
        ("by_lent", &[text("f")]),
        ("by_wrapped", &[text("g")]),
        ("by_origin", &[text("Paris")]),
    ] {
        assert_finds(&w, index, values, &pointed);
    }
}

#[test]
fn a_column_goes_through_a_pointer_to_a_value_of_its_own_type() {
    let table = table();
    table.create_indexes::<Stage>("*").unwrap();

    let stage = |name: &str, next: Option<Stage>| Stage {
        name: name.into(),
        next: next.map(Box::new),
    };

    let race = stage("a", Some(stage("b", Some(stage("c", None)))));

    let w = table.write().unwrap();
    w.store("race", &race).unwrap();
    w.store("end", &stage("a", None)).unwrap();

    assert_finds(&w, "by_next", &[text("a"), text("b")], &race);
    assert_finds(&w, "by_next", &[text("a"), Scalar::Null], &stage("a", None));
}

/// Where a sale takes place: its city was stored at `town` before.
#[derive(AData, Clone, Debug, PartialEq)]
struct Shop {
    #[arbor(alias = "town")]
    city: Option<i64>,
}

/// The purchase of a sale: its shop was stored at `spot` before.
#[derive(AData, Clone, Debug, PartialEq)]
struct Purchase {
    #[arbor(alias = "spot")]
    shop: Option<Shop>,
}

/// A sale whose index goes through two fields with an alias each, to another one with an alias.
#[derive(AData, Clone, Debug, PartialEq)]
#[arbor(index(name = "by_city", columns(bought.shop.city)))]
struct Sale {
    #[arbor(alias = "order")]
    bought: Option<Purchase>,
}

impl Sale {
    /// The city of the sale, as the index holds it: `Null` where the sale has none.
    fn city(&self) -> Scalar {
        self.bought
            .as_ref()
            .and_then(|bought| bought.shop.as_ref())
            .and_then(|shop| shop.city)
            .map_or(Scalar::Null, Scalar::I64)
    }
}

/// Every vnode that an option of a struct may be stored as, whose one field loads from either of `names`:
/// the `Null` leaf of a `None`, and each object that holds, at either name, nothing or one of `values`.
fn vnodes(names: [&str; 2], values: &[Value]) -> Vec<Value> {
    let held = || values.iter().map(Some).chain([None]);
    let mut vnodes = vec![Value::Leaf(Scalar::Null)];

    for first in held() {
        for second in held() {
            let fields = [(names[0], first), (names[1], second)]
                .into_iter()
                .filter_map(|(name, value)| Some((String::from(name), value?.clone())));

            vnodes.push(Value::Node(fields.collect()));
        }
    }

    vnodes
}

/// `value`, each number of which is replaced by its rank, which so tells which of them is read.
fn ranked(value: &Value, rank: &mut i64) -> Value {
    match value {
        Value::Node(fields) => {
            let fields: BTreeMap<_, _> = fields
                .iter()
                .map(|(name, value)| (name.clone(), ranked(value, rank)))
                .collect();

            Value::Node(fields)
        }
        Value::Leaf(Scalar::I64(_)) => {
            *rank += 1;

            Value::Leaf(Scalar::I64(*rank))
        }
        other => other.clone(),
    }
}

#[test]
fn a_column_that_goes_through_aliases_holds_each_value_under_what_it_loads_with() {
    let table = table();
    table.create_indexes::<Sale>("*").unwrap();

    // Each vnode found ends the search at its own level, as it does for a load:
    // a purchase with no shop, or a shop with no city, is not looked for at the other name of its field.
    assert_eq!(
        paths(&table, "by_city", 0),
        [
            "bought/shop/city",
            "bought/shop/town",
            "bought/shop",
            "bought/spot/city",
            "bought/spot/town",
            "bought",
            "order/shop/city",
            "order/shop/town",
            "order/shop",
            "order/spot/city",
            "order/spot/town",
        ]
    );

    let shops = vnodes(["city", "town"], &[Value::Leaf(Scalar::I64(0))]);
    let purchases = vnodes(["shop", "spot"], &shops);
    let sales = vnodes(["bought", "order"], &purchases);

    let w = table.write().unwrap();
    for sale in sales.iter().filter(|sale| matches!(sale, Value::Node(_))) {
        let sale = ranked(sale, &mut 0);
        w.store_value("sale", &sale).unwrap();

        let loaded = w.load::<Sale>("sale").unwrap().unwrap();
        let found = w.find::<Sale>("by_city", &[loaded.city()]).unwrap();

        assert_eq!(found, [loaded], "{sale:?}");
    }
}
