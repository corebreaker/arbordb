//! A [`Value`] as `AData`: a part of a value whose shape is known only once the program runs,
//! beside others whose types tell theirs, as the payload of an event is.
//!
//! - It is stored as what it holds, by the types that hold as much: a leaf as its scalar, a list as a `Vec<Value>`, an
//!   object as a `BTreeMap<String, Value>`. So it loads from what a value of any other type is stored as, which loads
//!   from it in turn.
//! - Its accessors, [`Document`] and [`DocumentMut`], tell the kind of what stands there, then go down into it, as a
//!   leaf, a list or a map, each part of which has such an accessor in turn.
//! - A column of an index on it reads the scalar of a leaf, and `Null` where a list or an object stands.
//! - In an untagged enum, a variant that holds one takes whatever the variants before it refuse.
//!
//! What it answers of each kind of vnode, and of nothing, is told in `unexpected_vnodes.rs`,
//! what it leaves of a vnode that it is stored over in `overwritten_vnodes.rs`, how deep it goes in `max_depth.rs`,
//! what it costs then in `cost_of_depth.rs`, and what it answers of corrupted bytes in `corrupted_entries.rs`.

use std::{assert_matches, collections::BTreeMap, fmt::Debug};

use arbordb::{
    access::MemTree,
    data::{encodes_as_stored, AIdentifiable, Document, DocumentMut, Leaf, Map, Opt, OptMut, Scalar, Seq},
    index::{IndexColumn, IndexDef},
    path::VPath,
    txn::WriteTxn,
    AData,
    AdbError,
    ArborDb,
    NodeKind,
    Table,
    Value,
};

/// An empty table of a new database.
fn table() -> Table {
    ArborDb::create_in_memory().unwrap().open_table("t").unwrap()
}

/// A leaf that holds an integer.
fn int(value: i64) -> Value {
    Value::Leaf(Scalar::I64(value))
}

/// A leaf that holds a text.
fn text(value: &str) -> Value {
    Value::Leaf(Scalar::Str(String::from(value)))
}

/// A leaf that holds nothing.
fn null() -> Value {
    Value::Leaf(Scalar::Null)
}

/// A list of `elements`.
fn list<const N: usize>(elements: [Value; N]) -> Value {
    Value::List(elements.into())
}

/// An object that holds the given fields.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Node(BTreeMap::from(fields.map(|(name, value)| (String::from(name), value))))
}

/// Values of every shape.
fn shapes() -> Vec<Value> {
    vec![
        int(5),
        text("five"),
        null(),
        list([]),
        list([
            int(1),
            text("two"),
            null(),
            list([int(3), list([])]),
            object([("four", int(4))]),
        ]),
        object([]),
        object([
            ("id", int(7)),
            ("name", text("Bob")),
            ("tags", list([text("a"), null()])),
            (
                "of",
                object([("nothing", object([])), ("one", object([("x", int(1))]))]),
            ),
        ]),
        odd(),
    ]
}

/// An object whose names are those that the text of a path reads as a step, as several names, or as an index:
/// each is a name as any other here.
fn odd() -> Value {
    object([
        ("", int(1)),
        (".", int(2)),
        ("..", object([("..", int(3)), ("/", list([int(4)]))])),
        ("a/b", int(5)),
        ("c[0]", int(6)),
        ("é", int(7)),
    ])
}

/// Asserts that `typed` is stored as `value`, by its `store` and by the bytes that it writes straight away,
/// and that it loads back.
#[track_caller]
fn assert_round_trips<T: AData + Debug + PartialEq>(w: &WriteTxn, typed: T, value: &Value) {
    w.store("v", &typed).unwrap();

    assert_eq!(w.load_value("v").unwrap().as_ref(), Some(value));
    assert!(encodes_as_stored(&typed).unwrap(), "{typed:?}");
    assert_eq!(w.load("v").unwrap(), Some(typed));
}

#[test]
fn a_value_is_stored_as_what_it_holds_and_loads_back_whatever_its_shape() {
    let table = table();
    let w = table.write().unwrap();

    for shape in shapes() {
        assert_round_trips(&w, shape.clone(), &shape);
        assert_round_trips(&w, Box::new(shape.clone()), &shape);
        assert_round_trips(&w, (1_i64, shape.clone()), &list([int(1), shape.clone()]));
        assert_round_trips(
            &w,
            BTreeMap::from([(String::from(".."), shape.clone())]),
            &object([("..", shape)]),
        );
    }

    // With no database, it goes through a value in memory, one vnode after the other.
    for shape in shapes() {
        let tree = MemTree::new();
        shape.store(&tree, &VPath::root()).unwrap();
        assert_eq!(Value::load(&tree, &VPath::root()).unwrap(), shape);
        assert_eq!(tree.into_value(), shape);
    }

    // In a collection, each of its elements has a shape of its own.
    assert_round_trips(&w, shapes(), &Value::List(shapes()));

    // A snapshot reads what the transaction stored, as the calls that take a `Value` alone do.
    for (at, shape) in shapes().iter().enumerate() {
        w.store(format!("typed/{at}"), shape).unwrap();
        w.store_value(format!("dynamic/{at}"), shape).unwrap();
    }

    w.commit().unwrap();

    let r = table.read().unwrap();
    for (at, shape) in shapes().into_iter().enumerate() {
        for path in [format!("typed/{at}"), format!("dynamic/{at}")] {
            assert_eq!(r.load::<Value>(path.as_str()).unwrap().as_ref(), Some(&shape), "{path}");
            assert_eq!(r.load_value(path.as_str()).unwrap().as_ref(), Some(&shape), "{path}");
        }
    }

    assert_eq!(r.load::<Value>("typed/none").unwrap(), None);
    assert_matches!(r.load::<Value>("typed"), Err(AdbError::CannotAccess(_)));
}

#[test]
fn a_value_loads_from_what_any_type_stored_which_loads_from_it_in_turn() {
    let table = table();
    let w = table.write().unwrap();

    macro_rules! assert_alike {
        ($($typed:expr => $value:expr),+ $(,)?) => {$({
            w.store("v", &$typed).unwrap();
            assert_eq!(w.load("v").unwrap(), Some($value));

            w.store("v", &$value).unwrap();
            assert_eq!(w.load("v").unwrap(), Some($typed));
        })+};
    }

    assert_alike!(
        5_i64 => int(5),
        () => null(),
        Scalar::I64(5) => int(5),
        vec![1_i64, 2] => list([int(1), int(2)]),
        (1_i64, String::from("two")) => list([int(1), text("two")]),
        BTreeMap::from([(7_u32, 1_i64), (10, 2)]) => object([("10", int(2)), ("7", int(1))]),
        BTreeMap::from([(String::from(".."), Some(1_i64)), (String::from("b"), None)])
            => object([("..", int(1)), ("b", null())]),
    );

    // A type that takes one shape alone refuses the others, as it does what any other type stored.
    w.store("v", &list([int(1), text("two")])).unwrap();
    assert_eq!(
        w.load::<Vec<i64>>("v").unwrap_err().to_string(),
        "type mismatch: expected i64, found str"
    );
}

/// What stands where `document` does, read through its accessors alone, one vnode after the other.
fn walked(document: &Document<'_>) -> Value {
    match document.kind().unwrap() {
        NodeKind::Leaf => Value::Leaf(document.leaf().get().unwrap()),
        NodeKind::List => {
            let elements = document.list();
            let elements = (0..elements.len().unwrap()).map(|at| walked(&elements.get(at).unwrap().unwrap()));

            Value::List(elements.collect())
        }
        NodeKind::Object => {
            let entries = document.map();
            let walk = |name: String| {
                let entry = walked(&entries.get(&name).unwrap().unwrap());

                (name, entry)
            };

            Value::Node(entries.keys().unwrap().into_iter().map(walk).collect())
        }
    }
}

/// The same, through its mutable accessors.
fn walked_mut(document: &DocumentMut<'_>) -> Value {
    match document.kind().unwrap() {
        NodeKind::Leaf => Value::Leaf(document.leaf().get().unwrap()),
        NodeKind::List => {
            let elements = document.list();
            let elements = (0..elements.len().unwrap()).map(|at| walked_mut(&elements.get(at).unwrap().unwrap()));

            Value::List(elements.collect())
        }
        NodeKind::Object => {
            let entries = document.map();
            let walk = |name: String| {
                let entry = walked_mut(&entries.get(&name).unwrap().unwrap());

                (name, entry)
            };

            Value::Node(entries.keys().unwrap().into_iter().map(walk).collect())
        }
    }
}

#[test]
fn an_accessor_tells_the_kind_of_what_stands_there_and_goes_down_into_it() {
    let table = table();
    {
        let w = table.write().unwrap();

        for (at, shape) in shapes().iter().enumerate() {
            let path = format!("v{at}");
            w.store(path.as_str(), shape).unwrap();

            let document: DocumentMut<'_> = w.fetch_mut(path.as_str()).unwrap().unwrap();
            assert_eq!(document.kind().unwrap(), shape.node_kind());
            assert_eq!(&document.get().unwrap(), shape);
            assert_eq!(&walked_mut(&document), shape);
            assert_eq!(document.path(), &VPath::root());
        }

        w.commit().unwrap();
    }

    for (at, shape) in shapes().iter().enumerate() {
        let path = format!("v{at}");

        // The accessor outlives the transaction that opened it.
        let document: Document<'static> = table.read().unwrap().fetch(path.as_str()).unwrap().unwrap();
        assert_eq!(document.kind().unwrap(), shape.node_kind());
        assert_eq!(&document.get().unwrap(), shape);
        assert_eq!(&walked(&document), shape);
        assert_eq!(document.path(), &VPath::root());
    }

    // Each part has an accessor of the same type, which tells where it stands and reads that part alone.
    let document: Document<'static> = table.read().unwrap().fetch("v6").unwrap().unwrap();
    let entries: Map<'static, Value> = document.map();
    assert_eq!(entries.keys().unwrap(), ["id", "name", "of", "tags"]);

    let tags: Document<'static> = entries.get("tags").unwrap().unwrap();
    let elements: Seq<'static, Value> = tags.list();
    let first: Leaf<'static, Scalar> = elements.get(0).unwrap().unwrap().leaf();
    assert_eq!(tags.get().unwrap(), list([text("a"), null()]));
    assert_eq!(tags.path().to_string(), "tags");
    assert_eq!(first.get().unwrap(), Scalar::Str(String::from("a")));
    assert_eq!(first.path().to_string(), "tags[0]");
    assert!(elements.get(2).unwrap().is_none());
    assert!(entries.get("absent").unwrap().is_none());
}

#[test]
fn a_mutable_accessor_puts_a_value_of_any_shape_in_place_of_another() {
    let table = table();
    let w = table.write().unwrap();

    for before in shapes() {
        for after in shapes() {
            // The whole of a file.
            w.store("v", &before).unwrap();
            let document: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            document.set(&after).unwrap();
            assert_eq!(document.get().unwrap(), after);
            assert_eq!(document.kind().unwrap(), after.node_kind());

            // A field of an object, whatever its name, and an element of a list, whose neighbors keep their places.
            w.store("v", &object([("..", before.clone()), ("other", before.clone())]))
                .unwrap();
            document.map().get("..").unwrap().unwrap().set(&after).unwrap();
            assert_eq!(
                w.load_value("v").unwrap(),
                Some(object([("..", after.clone()), ("other", before.clone())]))
            );

            w.store("v", &list([before.clone(), before.clone(), before.clone()]))
                .unwrap();
            document.list().get(1).unwrap().unwrap().set(&after).unwrap();
            assert_eq!(
                w.load_value("v").unwrap(),
                Some(list([before.clone(), after.clone(), before.clone()]))
            );
        }
    }
}

#[test]
fn a_part_of_a_value_changes_through_the_accessor_of_its_leaf_of_its_list_or_of_its_map() {
    let table = table();
    {
        let w = table.write().unwrap();
        w.store("v", &object([("size", int(3)), ("tags", list([text("a")]))]))
            .unwrap();

        {
            let document: DocumentMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            let entries = document.map();

            // The scalar of a leaf may give way to one of another type, and a leaf to a container.
            entries
                .get("size")
                .unwrap()
                .unwrap()
                .leaf()
                .set(&Scalar::Bool(true))
                .unwrap();
            entries.insert("owner", &object([("id", int(7))])).unwrap();

            let tags = entries.get("tags").unwrap().unwrap();
            tags.list().push(&list([int(1)])).unwrap();
            tags.list().get(0).unwrap().unwrap().set(&object([])).unwrap();
            tags.list().get(1).unwrap().unwrap().list().push(&null()).unwrap();

            let owner = entries.get("owner").unwrap().unwrap();
            assert_eq!(owner.path().to_string(), "owner");
            assert!(owner.map().remove("id").unwrap());
            assert!(!owner.map().remove("id").unwrap());

            // The accessor that is open goes on with what stands there now.
            entries.get("owner").unwrap().unwrap().set(&int(8)).unwrap();
            assert_eq!(owner.kind().unwrap(), NodeKind::Leaf);
            assert_eq!(owner.leaf().get().unwrap(), Scalar::I64(8));
            assert_eq!(
                owner.map().keys().unwrap_err().to_string(),
                "unexpected vnode at 'owner': expected object, found leaf"
            );
        }

        w.commit().unwrap();
    }

    assert_eq!(
        table.read().unwrap().load("v").unwrap(),
        Some(object([
            ("owner", int(8)),
            ("size", Value::Leaf(Scalar::Bool(true))),
            ("tags", list([object([]), list([int(1), null()])])),
        ]))
    );
}

#[test]
fn a_null_leaf_in_an_option_loads_as_none() {
    let table = table();
    let w = table.write().unwrap();

    for shape in shapes() {
        w.store("v", &Some(shape.clone())).unwrap();
        assert_eq!(w.load_value("v").unwrap().as_ref(), Some(&shape));
        assert!(encodes_as_stored(&Some(shape.clone())).unwrap());

        let expected = (shape != null()).then_some(shape);
        assert_eq!(w.load::<Option<Value>>("v").unwrap(), Some(expected.clone()));

        // The accessors of the option tell as much.
        let option: Opt<'_, Value> = w.fetch("v").unwrap().unwrap();
        let held = option.get().unwrap().map(|document| document.get().unwrap());
        assert_eq!(option.is_some().unwrap(), expected.is_some());
        assert_eq!(held, expected);

        let option: OptMut<'_, Value> = w.fetch_mut("v").unwrap().unwrap();
        option.set(Some(&null())).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(None::<Value>));

        // Outside of an option, it loads as itself.
        assert_eq!(w.load("v").unwrap(), Some(null()));
    }
}

/// An index over every file of the table, on the one column that reads `path`.
fn by(name: &str, path: &str) -> IndexDef {
    IndexDef::new(
        String::from(name),
        String::from("*"),
        vec![IndexColumn::asc(VPath::parse(path).unwrap())],
        false,
    )
}

#[test]
fn a_query_finds_values_of_any_shape() {
    let table = table();
    table.create_index(&by("by_id", "id")).unwrap();

    // In the order of the index: the first one has no `id`, since it is a list.
    let entities = [
        list([int(1)]),
        object([("id", int(1)), ("tags", list([text("a"), null()]))]),
        object([("id", int(2)), ("name", text("Bob"))]),
    ];

    let w = table.write().unwrap();
    for (at, entity) in entities.iter().rev().enumerate() {
        w.store(format!("v{at}"), entity).unwrap();
    }

    assert_eq!(w.find::<Value>("by_id", &[]).unwrap(), entities);
    assert_eq!(w.find::<Value>("by_id", &[Scalar::I64(2)]).unwrap(), entities[2..]);
    assert_eq!(
        w.query("by_id").range(Scalar::I64(1)..).run::<Value>().unwrap(),
        entities[1..]
    );
}

/// The types that the derive reads, whose fields are values of any shape.
#[cfg(feature = "derive")]
mod derived {
    use super::*;

    /// An event, whose payload depends on what happened.
    #[derive(AData, Clone, Debug, PartialEq)]
    #[arbor(index(name = "by_payload", columns(payload)))]
    struct Event {
        name:    String,
        payload: Value,
    }

    /// An event of the given name.
    fn event(name: &str, payload: Value) -> Event {
        Event {
            name: String::from(name),
            payload,
        }
    }

    /// The names of `events`, in their order: an index gives those that hold one scalar in any.
    fn names(events: Vec<Event>) -> Vec<String> {
        let mut names: Vec<_> = events.into_iter().map(|event| event.name).collect();
        names.sort();

        names
    }

    /// A user, which such an event may hold.
    #[derive(AData, Debug, PartialEq)]
    struct User {
        id:   i64,
        name: String,
    }

    /// The events whose payload is a user, as the type of a later version tells.
    #[derive(AData, Debug, PartialEq)]
    struct UserEvent {
        name:    String,
        payload: User,
    }

    #[test]
    fn a_field_holds_a_value_of_any_shape_beside_the_others() {
        let table = table();
        let w = table.write().unwrap();

        for shape in shapes() {
            let value = object([("name", text("a")), ("payload", shape.clone())]);

            assert_round_trips(&w, event("a", shape), &value);
        }

        // It loads what a type stored there, which loads from it in turn.
        let typed = UserEvent {
            name:    String::from("created"),
            payload: User {
                id:   7,
                name: String::from("Bob"),
            },
        };
        let dynamic = event("created", object([("id", int(7)), ("name", text("Bob"))]));

        w.store("v", &typed).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(dynamic.clone()));
        w.store("v", &dynamic).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(typed));

        // The accessor of the struct opens that of the value.
        {
            let event: ArborEventMut<'_> = w.fetch_mut("v").unwrap().unwrap();
            let payload: DocumentMut<'_> = event.payload_mut();
            payload.map().insert("id", &int(8)).unwrap();
            assert_eq!(payload.map().get("id").unwrap().unwrap().get().unwrap(), int(8));

            payload.set(&list([int(1)])).unwrap();
        }

        let event: ArborEvent<'_> = w.fetch("v").unwrap().unwrap();
        let payload: Document<'_> = event.payload();
        assert_eq!(payload.kind().unwrap(), NodeKind::List);
        assert_eq!(payload.path().to_string(), "payload");
        assert_eq!(event.name().get().unwrap(), "created");
        assert_eq!(payload.get().unwrap(), list([int(1)]));
    }

    #[test]
    fn a_column_reads_the_scalar_of_a_leaf_and_null_in_place_of_a_container() {
        let table = table();
        table.create_indexes::<Event>("*").unwrap();

        // The derive takes no column that goes through the field: its type does not tell what stands below.
        table.create_index(&by("by_id", "payload/id")).unwrap();

        let w = table.write().unwrap();
        for (name, payload) in [
            ("leaf", int(5)),
            ("null", null()),
            ("list", list([int(5)])),
            ("empty", object([])),
            ("user", object([("id", int(7))])),
            ("nested", object([("id", object([("id", int(7))]))])),
        ] {
            w.store(name, &event(name, payload)).unwrap();
        }

        let found = |index: &str, scalar| names(w.find(index, &[scalar]).unwrap());
        assert_eq!(found("by_payload", Scalar::I64(5)), ["leaf"]);
        assert_eq!(
            found("by_payload", Scalar::Null),
            ["empty", "list", "nested", "null", "user"]
        );
        assert_eq!(found("by_id", Scalar::I64(7)), ["user"]);
        assert_eq!(
            found("by_id", Scalar::Null),
            ["empty", "leaf", "list", "nested", "null"]
        );

        // The entry of an entity follows its payload from one shape to another.
        {
            let event: ArborEventMut<'_> = w.fetch_mut("user").unwrap().unwrap();
            event.payload_mut().map().insert("id", &int(8)).unwrap();
            assert_eq!(found("by_id", Scalar::I64(8)), ["user"]);

            event.payload_mut().set(&int(5)).unwrap();
        }

        assert_eq!(found("by_payload", Scalar::I64(5)), ["leaf", "user"]);
        assert_eq!(found("by_id", Scalar::I64(8)), [""; 0]);
    }

    /// A field that is missing, beside one that takes its default.
    #[derive(AData, Debug, PartialEq)]
    struct Defaulted {
        #[arbor(default)]
        payload: Value,
        next:    Option<Value>,
    }

    #[test]
    fn a_missing_value_is_an_error_unless_its_field_has_a_default() {
        let table = table();
        let w = table.write().unwrap();
        w.store_value("v", &object([("name", text("a"))])).unwrap();

        assert_matches!(w.load::<Event>("v"), Err(AdbError::PathNotFound(at)) if at.to_string() == "payload");
        assert_eq!(
            w.load("v").unwrap(),
            Some(Defaulted {
                payload: null(),
                next:    None,
            })
        );
    }

    /// An answer of a service: a user, a number, or anything else.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    enum Answer {
        User(User),
        Number(i64),
        Other(Value),
    }

    /// The same, but for the order of the variants.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(untagged)]
    enum AnswerAnythingFirst {
        Other(Value),
        Number(i64),
    }

    #[test]
    fn a_variant_that_holds_a_value_takes_whatever_the_ones_before_it_refuse() {
        let table = table();
        let w = table.write().unwrap();

        // The last variant takes what the others refuse, and leaves them what they take.
        for shape in shapes().into_iter().filter(|shape| *shape != int(5)) {
            let answer = match shape.get_value("id") {
                Some(_) => Answer::User(User {
                    id:   7,
                    name: String::from("Bob"),
                }),
                None => Answer::Other(shape.clone()),
            };

            w.store("v", &shape).unwrap();
            assert_eq!(w.load("v").unwrap(), Some(answer), "{shape:?}");
        }

        w.store("v", &5_i64).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(Answer::Number(5)));
        assert_round_trips(
            &w,
            Answer::Other(object([("id", text("x"))])),
            &object([("id", text("x"))]),
        );

        // The first one leaves nothing to those after it.
        w.store("v", &AnswerAnythingFirst::Number(5)).unwrap();
        assert_eq!(w.load("v").unwrap(), Some(AnswerAnythingFirst::Other(int(5))));
    }

    /// A message, whose variants each hold a value, which a tag tells apart.
    #[derive(AData, Debug, PartialEq)]
    #[arbor(tag = "kind", content = "of")]
    enum Message {
        Sent(Value),
        Failed { reason: Value },
    }

    #[test]
    fn a_tag_tells_the_variants_apart_whatever_the_values_that_they_hold() {
        let table = table();
        let w = table.write().unwrap();

        for shape in shapes() {
            assert_round_trips(
                &w,
                Message::Sent(shape.clone()),
                &object([("kind", text("Sent")), ("of", shape.clone())]),
            );
            assert_round_trips(
                &w,
                Message::Failed {
                    reason: shape.clone(),
                },
                &object([("kind", text("Failed")), ("of", object([("reason", shape)]))]),
            );
        }
    }
}
