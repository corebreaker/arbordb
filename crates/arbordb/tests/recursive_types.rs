//! A type that flattens a struct which holds values of it, through a list, a map or an option.
//!
//! That struct is generic over what it holds: a `Doc` flattens a `History<Doc>`,
//! which is `AFlatten` where a `Doc` is `AData`, and so asks for an impl of the very type that flattens it.
//! The derive requires `History<Doc>` to be `AFlatten` in the bodies of the impls of `Doc`, where they hold already:
//! asked in their `where` clause, it would have them ask for themselves, without end (E0275).
//!
//! So the type compiles whatever leads back to it: a struct or a struct variant, generic or not,
//! another flattened struct, another type that flattens values of this one, a type alias, or an associated type.
//! A field that is not flattened leads back to its type in `tests/self_types.rs`;
//! one that cannot be flattened is refused there as anywhere else (`tests/ui/flatten/recursive.rs`).

#![cfg(feature = "derive")]

use arbordb::{
    access::{Reader, Writer},
    data::{AFlatten, AValue, Scalar},
    path::VPath,
    AData,
    AdbResult,
    ArborDb,
    Table,
    Value,
};

use std::{collections::BTreeMap, fmt::Debug, marker::PhantomData};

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

/// Edits the `T` that `table` holds through its write accessor, and returns what it holds then.
fn edit<T: AData>(table: &Table, edit: impl FnOnce(T::Mut<'_>)) -> T {
    let w = table.write().unwrap();

    edit(w.fetch_mut("v").unwrap().unwrap());
    w.commit().unwrap();

    table.read().unwrap().load("v").unwrap().unwrap()
}

/// The string that `table` holds at `path`, in its value.
#[track_caller]
fn text_at(table: &Table, path: &str) -> String {
    table.read().unwrap().get_as("v", path).unwrap().unwrap()
}

/// The earlier states of a value of `T`, which flattens them beside its own fields.
#[derive(AData, Debug, PartialEq)]
struct History<T> {
    previous: Vec<T>,
}

fn history<T, const N: usize>(previous: [T; N]) -> History<T> {
    History {
        previous: Vec::from(previous),
    }
}

/// A document that flattens its history.
#[derive(AData, Debug, PartialEq)]
struct Doc {
    title:   String,
    #[arbor(flatten)]
    history: History<Doc>,
}

fn doc<const N: usize>(title: &str, previous: [Doc; N]) -> Doc {
    Doc {
        title:   String::from(title),
        history: history(previous),
    }
}

#[test]
fn a_struct_flattens_a_history_of_itself() {
    let table = table_of(&doc("third", [doc("first", []), doc("second", [])]));

    // At every level, the history of a document shares the object that holds its title.
    let title = |title: &str| Value::Leaf(Scalar::Str(String::from(title)));
    let object = |title: Value, previous: Vec<Value>| {
        Value::Node(BTreeMap::from([
            (String::from("previous"), Value::List(previous)),
            (String::from("title"), title),
        ]))
    };

    assert_eq!(
        table.read().unwrap().load_value("v").unwrap(),
        Some(object(
            title("third"),
            vec![object(title("first"), Vec::new()), object(title("second"), Vec::new())],
        ))
    );

    let latest: ArborDoc<'static> = view::<Doc>(&table);
    let first: ArborDoc<'static> = latest.history().previous().get(0).unwrap().unwrap();

    assert_eq!(latest.title().get().unwrap(), "third");
    assert_eq!(first.title().get().unwrap(), "first");

    let edited = edit::<Doc>(&table, |latest| {
        let second: ArborDocMut<'_> = latest.history_mut().previous_mut().get(1).unwrap().unwrap();

        second.title_mut().set(&String::from("2nd")).unwrap();
        second.history_mut().previous_mut().push(&doc("draft", [])).unwrap();
    });

    assert_eq!(edited, doc("third", [doc("first", []), doc("2nd", [doc("draft", [])])]));
}

/// A page, titled by a value of any type, that flattens its history.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_title", columns(title)))]
struct Page<T> {
    title:   T,
    #[arbor(flatten)]
    history: History<Page<T>>,
}

fn page<T, const N: usize>(title: T, previous: [Page<T>; N]) -> Page<T> {
    Page {
        title,
        history: history(previous),
    }
}

/// A sheet whose parameters are a lifetime and a constant alone.
#[derive(AData, Debug, PartialEq)]
struct Sheet<'a, const N: usize> {
    title:   String,
    #[arbor(flatten)]
    history: History<Sheet<'a, N>>,
    #[arbor(skip)]
    _of:     PhantomData<&'a ()>,
}

#[test]
fn a_generic_struct_flattens_a_history_of_itself_whatever_its_parameters() {
    let table = table_of(&page(3_i64, [page(1, []), page(2, [])]));
    let second: ArborPage<'static, i64> = view::<Page<i64>>(&table).history().previous().get(1).unwrap().unwrap();

    assert_eq!(second.title().get().unwrap(), 2);

    // The index of such a type reads its columns beside what it flattens.
    table.create_indexes::<Page<i64>>("*").unwrap();
    assert_eq!(
        table
            .read()
            .unwrap()
            .find::<Page<i64>>("by_title", &[3_i64.to_scalar()])
            .unwrap(),
        [page(3, [page(1, []), page(2, [])])]
    );

    let edited = edit::<Page<i64>>(&table, |latest| {
        let second: ArborPageMut<'_, i64> = latest.history_mut().previous_mut().get(1).unwrap().unwrap();

        second.title_mut().set(&4).unwrap();
        second.history_mut().previous_mut().push(&page(5, [])).unwrap();
    });

    assert_eq!(edited, page(3, [page(1, []), page(4, [page(5, [])])]));

    let sheet = |title: &str, previous| Sheet::<'static, 2> {
        title:   String::from(title),
        history: History {
            previous,
        },
        _of:     PhantomData,
    };
    let table = table_of(&sheet("second", vec![sheet("first", Vec::new())]));

    assert_eq!(text_at(&table, "previous[0]/title"), "first");
}

/// An event whose struct variant flattens its history, under external tagging.
#[derive(AData, Debug, PartialEq)]
enum External {
    Edited {
        title:   String,
        #[arbor(flatten)]
        history: History<External>,
    },
}

/// An event, titled by a value of any type, whose struct variant flattens its history beside the tag.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind")]
enum Internal<T> {
    Edited {
        title:   T,
        #[arbor(flatten)]
        history: History<Internal<T>>,
    },
}

/// An event whose struct variant flattens its history, under adjacent tagging.
#[derive(AData, Debug, PartialEq)]
#[arbor(tag = "kind", content = "of")]
enum Adjacent {
    Edited {
        title:   String,
        #[arbor(flatten)]
        history: History<Adjacent>,
    },
}

/// An event whose struct variant flattens its history, stored bare.
#[derive(AData, Debug, PartialEq)]
#[arbor(untagged)]
enum Untagged {
    Edited {
        title:   String,
        #[arbor(flatten)]
        history: History<Untagged>,
    },
}

#[test]
fn a_struct_variant_flattens_a_history_of_its_enum_under_each_tagging() {
    let (first, second) = (|| String::from("first"), String::from("second"));

    let external = table_of(&External::Edited {
        title:   second.clone(),
        history: history([External::Edited {
            title:   first(),
            history: history([]),
        }]),
    });

    assert_eq!(text_at(&external, "Edited/previous[0]/Edited/title"), "first");
    assert_eq!(view::<External>(&external).variant().unwrap(), "Edited");

    let internal = table_of(&Internal::Edited {
        title:   second.clone(),
        history: history([Internal::Edited {
            title:   first(),
            history: history([]),
        }]),
    });

    assert_eq!(text_at(&internal, "previous[0]/title"), "first");
    assert_eq!(text_at(&internal, "previous[0]/kind"), "Edited");
    assert_eq!(view::<Internal<String>>(&internal).variant().unwrap(), "Edited");

    let adjacent = table_of(&Adjacent::Edited {
        title:   second.clone(),
        history: history([Adjacent::Edited {
            title:   first(),
            history: history([]),
        }]),
    });

    assert_eq!(text_at(&adjacent, "of/previous[0]/of/title"), "first");
    assert_eq!(view::<Adjacent>(&adjacent).variant().unwrap(), "Edited");

    let untagged = table_of(&Untagged::Edited {
        title:   second,
        history: history([Untagged::Edited {
            title:   first(),
            history: history([]),
        }]),
    });

    assert_eq!(text_at(&untagged, "previous[0]/title"), "first");
}

/// A version, and the history of a value of `T`, which flattens both.
#[derive(AData, Debug, PartialEq)]
struct Tracked<T> {
    version: i64,
    #[arbor(flatten)]
    history: History<T>,
}

/// A report that flattens its history through another struct, a field of which its index names.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_version", columns(tracked.version)))]
struct Report {
    title:   String,
    #[arbor(flatten)]
    tracked: Tracked<Report>,
}

/// A tag beside the fields of a value of `T`, its parameter.
#[derive(AData, Debug, PartialEq)]
struct Tagged<T> {
    tag:   String,
    #[arbor(flatten)]
    inner: T,
}

/// A memo that flattens its history as the parameter that another struct flattens, beside a tag that its index names.
#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_tag", columns(tagged.tag)))]
struct Memo {
    text:   String,
    #[arbor(flatten)]
    tagged: Tagged<History<Memo>>,
}

#[test]
fn a_struct_flattens_a_history_of_itself_through_another_flattened_struct() {
    let report = |title: &str, version, previous| Report {
        title:   String::from(title),
        tracked: Tracked {
            version,
            history: History {
                previous,
            },
        },
    };
    let table = table_of(&report("final", 2, vec![report("draft", 1, Vec::new())]));
    let draft: ArborReport<'static> = view::<Report>(&table)
        .tracked()
        .history()
        .previous()
        .get(0)
        .unwrap()
        .unwrap();

    assert_eq!(draft.title().get().unwrap(), "draft");
    assert_eq!(draft.tracked().version().get().unwrap(), 1);

    table.create_indexes::<Report>("*").unwrap();
    let r = table.read().unwrap();
    let latest = r.find::<Report>("by_version", &[2_i64.to_scalar()]).unwrap();

    assert_eq!(latest, [report("final", 2, vec![report("draft", 1, Vec::new())])]);

    let memo = |text: &str, tag: &str, previous| Memo {
        text:   String::from(text),
        tagged: Tagged {
            tag:   String::from(tag),
            inner: History {
                previous,
            },
        },
    };
    let table = table_of(&memo("two", "b", vec![memo("one", "a", Vec::new())]));

    assert_eq!(text_at(&table, "previous[0]/text"), "one");
    assert_eq!(text_at(&table, "previous[0]/tag"), "a");

    table.create_indexes::<Memo>("*").unwrap();
    let r = table.read().unwrap();
    let tagged = r.find::<Memo>("by_tag", &[String::from("b").to_scalar()]).unwrap();

    assert_eq!(tagged, [memo("two", "b", vec![memo("one", "a", Vec::new())])]);
}

/// The replies to a value of another type than `T`, which flattens them.
#[derive(AData, Debug, PartialEq)]
struct Thread<T> {
    replies: Vec<T>,
}

fn thread<T, const N: usize>(replies: [T; N]) -> Thread<T> {
    Thread {
        replies: Vec::from(replies),
    }
}

/// A question that flattens its answers.
#[derive(AData, Debug, PartialEq)]
struct Question {
    text:   String,
    #[arbor(flatten)]
    thread: Thread<Answer>,
}

/// An answer that flattens the questions it raises.
#[derive(AData, Debug, PartialEq)]
struct Answer {
    text:   String,
    #[arbor(flatten)]
    thread: Thread<Question>,
}

/// An offer, at a price of any type, that flattens the demands it meets.
#[derive(AData, Debug, PartialEq)]
struct Offer<T> {
    price:  T,
    #[arbor(flatten)]
    thread: Thread<Demand<T>>,
}

/// A demand, at a price of any type, whose variant flattens the offers it meets.
#[derive(AData, Debug, PartialEq)]
enum Demand<T> {
    Open {
        price:  T,
        #[arbor(flatten)]
        thread: Thread<Offer<T>>,
    },
}

#[test]
fn two_types_each_flatten_a_list_of_the_other() {
    let question = |text: &str, thread| Question {
        text: String::from(text),
        thread,
    };
    let answer = |text: &str, thread| Answer {
        text: String::from(text),
        thread,
    };
    let table = table_of(&question(
        "why?",
        thread([answer("because", thread([question("really?", thread([]))]))]),
    ));

    let because: ArborAnswer<'static> = view::<Question>(&table).thread().replies().get(0).unwrap().unwrap();
    let really: ArborQuestion<'static> = because.thread().replies().get(0).unwrap().unwrap();

    assert_eq!(because.text().get().unwrap(), "because");
    assert_eq!(really.text().get().unwrap(), "really?");

    let edited = edit::<Question>(&table, |why| {
        let because: ArborAnswerMut<'_> = why.thread_mut().replies_mut().get(0).unwrap().unwrap();

        because
            .thread_mut()
            .replies_mut()
            .push(&question("how?", thread([])))
            .unwrap();
        why.thread_mut()
            .replies_mut()
            .push(&answer("why not?", thread([])))
            .unwrap();
    });

    assert_eq!(
        edited,
        question(
            "why?",
            thread([
                answer(
                    "because",
                    thread([question("really?", thread([])), question("how?", thread([]))])
                ),
                answer("why not?", thread([])),
            ])
        )
    );

    let table = table_of(&Offer {
        price:  10_i64,
        thread: thread([Demand::Open {
            price:  8,
            thread: thread([Offer {
                price:  9,
                thread: thread([]),
            }]),
        }]),
    });
    let met = table
        .read()
        .unwrap()
        .get_as::<i64>("v", "replies[0]/Open/replies[0]/price")
        .unwrap();

    assert_eq!(met, Some(9));
}

/// Values of `T` by name, which flattens them.
#[derive(AData, Debug, PartialEq)]
struct Links<T> {
    links: BTreeMap<String, T>,
}

/// The drafts of a value of `T`, if it has any, which flattens them.
#[derive(AData, Debug, PartialEq)]
struct Drafts<T> {
    drafts: Option<Vec<T>>,
}

/// A folder that flattens the folders it links to, by name, and its drafts, if it has any.
#[derive(AData, Debug, PartialEq)]
struct Folder {
    name:   String,
    #[arbor(flatten)]
    links:  Links<Folder>,
    #[arbor(flatten)]
    drafts: Drafts<Folder>,
}

#[test]
fn a_struct_flattens_a_map_or_an_option_of_itself_that_another_struct_holds() {
    let folder = |name: &str, links: Vec<(&str, Folder)>, drafts| Folder {
        name:   String::from(name),
        links:  Links {
            links: links
                .into_iter()
                .map(|(name, folder)| (String::from(name), folder))
                .collect(),
        },
        drafts: Drafts {
            drafts,
        },
    };
    let leaf = |name: &str| folder(name, Vec::new(), None);
    let table = table_of(&folder("root", vec![("home", leaf("ann"))], Some(vec![leaf("new")])));

    let root: ArborFolder<'static> = view::<Folder>(&table);
    let home: ArborFolder<'static> = root.links().links().get("home").unwrap().unwrap();

    assert_eq!(home.name().get().unwrap(), "ann");
    assert_eq!(text_at(&table, "drafts[0]/name"), "new");

    let edited = edit::<Folder>(&table, |root| {
        root.links_mut().links_mut().insert("work", &leaf("bob")).unwrap();
        root.drafts_mut().drafts_mut().clear().unwrap();
    });

    assert_eq!(
        edited,
        folder("root", vec![("home", leaf("ann")), ("work", leaf("bob"))], None)
    );
}

/// Values of `T`, each flattened beside a tag, so that a `T` must be `AFlatten`, rather than `AData` alone.
#[derive(AData, Debug, PartialEq)]
#[arbor(bound = "T: AFlatten")]
struct Relations<T> {
    relations: Vec<Tagged<T>>,
}

/// A node that flattens its relations, each of which flattens a node: its `AFlatten` impl leads back to itself too.
#[derive(AData, Debug, PartialEq)]
struct Node {
    name:      String,
    #[arbor(flatten)]
    relations: Relations<Node>,
}

#[test]
fn a_struct_flattens_a_list_of_structs_that_flatten_it() {
    let node = |name: &str, relations| Node {
        name:      String::from(name),
        relations: Relations {
            relations,
        },
    };
    let table = table_of(&node(
        "ann",
        vec![Tagged {
            tag:   String::from("friend"),
            inner: node("bob", Vec::new()),
        }],
    ));

    let friend: ArborTagged<'static, Node> = view::<Node>(&table).relations().relations().get(0).unwrap().unwrap();

    assert_eq!(friend.tag().get().unwrap(), "friend");
    assert_eq!(friend.inner().name().get().unwrap(), "bob");
}

/// The history of a chapter, whose name tells nothing of the chapters that it holds.
type Chapters<T> = History<Chapter<T>>;

/// A chapter that flattens its history through a type alias.
#[derive(AData, Debug, PartialEq)]
struct Chapter<T> {
    title:   T,
    #[arbor(flatten)]
    history: Chapters<T>,
}

/// A kind of entry, which chooses what its entries flatten, and what they keep a history of.
trait Kind {
    type Item: AData;
    type Meta: AFlatten;
}

/// An entry that flattens what its kind chooses.
#[derive(AData)]
#[arbor(bound = "K: Kind")]
struct Entry<K: Kind> {
    title: String,
    #[arbor(flatten)]
    meta:  K::Meta,
}

/// A record that flattens a history of what its kind chooses.
#[derive(AData)]
#[arbor(bound = "K: Kind")]
struct Record<K: Kind> {
    title:   String,
    #[arbor(flatten)]
    history: History<K::Item>,
}

/// The kind of entry that flattens a history of its own entries, and of record that keeps one of its own records.
struct Book;

impl Kind for Book {
    type Item = Record<Book>;
    type Meta = History<Entry<Book>>;
}

#[test]
fn a_struct_flattens_a_history_of_itself_behind_a_type_alias_or_an_associated_type() {
    let chapter = |title: &str, previous| Chapter {
        title:   String::from(title),
        history: History {
            previous,
        },
    };
    let table = table_of(&chapter("second", vec![chapter("first", Vec::new())]));

    assert_eq!(text_at(&table, "previous[0]/title"), "first");

    // The derives of the standard library overflow on an `Entry<Book>`: it has none, and its fields tell its value.
    let entry = |title: &str, previous| Entry::<Book> {
        title: String::from(title),
        meta:  History {
            previous,
        },
    };
    let record = |title: &str, previous| Record::<Book> {
        title:   String::from(title),
        history: History {
            previous,
        },
    };

    let table = ArborDb::create_in_memory().unwrap().open_table("t").unwrap();
    let w = table.write().unwrap();
    w.store("entry", &entry("second", vec![entry("first", Vec::new())]))
        .unwrap();
    w.store("record", &record("second", vec![record("first", Vec::new())]))
        .unwrap();
    w.commit().unwrap();

    let r = table.read().unwrap();
    let entry = r.load::<Entry<Book>>("entry").unwrap().unwrap();
    let record = r.load::<Record<Book>>("record").unwrap().unwrap();

    assert_eq!(entry.title, "second");
    assert_eq!(entry.meta.previous[0].title, "first");
    assert_eq!(record.title, "second");
    assert_eq!(record.history.previous[0].title, "first");

    let second: ArborEntry<'static, Book> = r.fetch("entry").unwrap().unwrap();
    let first: ArborEntry<'static, Book> = second.meta().previous().get(0).unwrap().unwrap();

    assert_eq!(first.title().get().unwrap(), "first");
}

/// A box around a value of `T`, written by hand, which merges where the value does.
#[derive(Debug, PartialEq)]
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

/// A letter that flattens its history, in a box.
#[derive(AData, Debug, PartialEq)]
struct Letter {
    text:    String,
    #[arbor(flatten)]
    history: Boxed<History<Letter>>,
}

#[test]
fn a_struct_flattens_a_type_written_by_hand_that_holds_a_history_of_it() {
    let letter = |text: &str, previous| Letter {
        text:    String::from(text),
        history: Boxed(Box::new(History {
            previous,
        })),
    };
    let table = table_of(&letter("second", vec![letter("first", Vec::new())]));
    let first: ArborLetter<'static> = view::<Letter>(&table).history().previous().get(0).unwrap().unwrap();

    assert_eq!(first.text().get().unwrap(), "first");
}
