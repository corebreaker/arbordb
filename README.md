[![Crates.io]](https://crates.io/crates/arbordb)
[![Docs.rs]](https://docs.rs/arbordb/)
[![CircleCI]](https://circleci.com/gh/corebreaker/arbordb/tree/main)
[![Coverage Status]](https://coveralls.io/github/corebreaker/arbordb?branch=main)


# ArborDb

A pure-Rust, typed, transactional, indexed document store, layered over an embedded key-value engine.

ArborDb stores each structured value — a tree of objects, 
lists and scalar leaves — as **one zero-copy blob** in a single engine entry,
arranged as a **virtual filesystem** of directories and files. A field is read in place — straight out of the engine's
page bytes, or a cached copy of a small value — without decoding the rest of the value. On top of that sit a derive
macro for typed access, ordered secondary indexes, a dynamic document type, and rooted views — all with no
storage-engine type leaking into the public API.

It is the successor to [StratoDb](https://github.com/corebreaker/stratodb): same typed model and derive surface,
but a different storage strategy — one blob per value, navigated in place,
rather than shredding every scalar into its own keyed node.

> **Status:** 2.1 — feature-complete, with a stable public API and on-disk format.
> Not yet published: crates.io has 1.0.0. Depend on 2.1 by git until its release lands.
> See [Project status](#project-status).

---

## Highlights

- **One blob per value, read zero-copy.** A value is serialized into a single blob laid out with offset tables;
  ArborDb's own codec (an rkyv-style but bespoke,
  unaligned reader) navigates to a field and reads it in place — no decode of the whole value, no alignment requirement.
- **Each field name once.** However many structs a list or a map holds, their value has the name of each field once,
  and tells where each part stands in as few bytes as it can: there is nothing to declare, and no schema to keep.
- **Partial reads that don't scale with the value.** Reaching one field or one list element is a jump straight
  to it, so it stays ~flat as the value grows — where a decode-the-whole-blob store grows linearly
  (over 300× behind at 10 240 list elements). See [Benchmarks](#benchmarks).
- **A virtual filesystem.** A table is a tree of **directories** and **files**.
  Filesystem operations — `ls` / `mv` / `cp` / `mkdir` / `rm` — sit alongside `store` / `load` / `get`.
- **Stable identity.** Every **arbor-node** carries an opaque 16-byte `AKey` that survives renames and moves:
  `mv` relinks a name, and the key is unchanged, as is everything that a directory holds.
  Each read takes a path or a key, which finds a value wherever it was moved. See [Keys](#keys).
  Access paths are resolved by walking the directory tree, amortized by a per-table cache.
- **Links between values.** A field may hold a foreign key, `FKey<T>`, to a value of its table or of any other.
  Each transaction follows it, and each read takes it in place of a path,
  wherever that value was moved, and whatever name its table took. See [Links](#links).
- **Two path kinds.** An `APath` (names only) addresses a whole value in the filesystem;
  a `VPath` (names plus list indices) navigates *inside* a value down to a scalar leaf.
- **Typed access.** Implement `AData` [by hand](#adata-by-hand),
  or `#[derive(AData)]` with Serde-style `#[arbor(...)]` attributes
  (rename, skip, default, custom (de)serialization, `from`/`into`/`try_from`, enum representations, generics, flatten,
  and structs stored as lists, which spare the names of their fields),
  over the [types of the standard library](#types-of-the-standard-library) that hold data:
  its collections, its pointers, its ranges, its times, its addresses, its paths, `Option` and `Result`,
  and over [parts of any type](#parts-of-any-type), known only once the program runs.
- **Secondary indexes.** Named, composite, per-column ASC/DESC, optionally unique, over fields at any depth,
  scoped to a path pattern (`users/*`).
  The key encoding is order-preserving: a query matches a prefix of the columns, then a range of the next one,
  up to a limit, and reads no other value. It loads those that it finds,
  or tells their paths, their columns or their number alone; write-time maintenance keeps the indexes in sync,
  and a check tells one that is not, for a repair to bring it back.
- **Rooted views.** A view that makes every path relative to a fixed root, and scopes index queries to that subtree.
- **JSON / YAML export.** Render a stored value — or an in-memory `Value` subtree — to JSON or YAML
  with a hand-written, dependency-free, read-only writer.
- **Transactional.** Concurrent readers, a single serialized writer, snapshot-consistent reads,
  durable-on-commit writes.
- **Tables renamed and deleted.** A rename writes one short record, however large the table,
  and a deletion takes away all that the table holds. The handles open on it follow it through each rename,
  and never bring it back once it is deleted. See [Tables](#tables).
- **Compaction.** One call gives the free space of the file back to the system,
  after a large deletion or a bulk load. See [The size of the file](#the-size-of-the-file).
- **Opaque engine.** The underlying key-value engine never appears in the public API.

---

## Installation

[crates.io](https://crates.io/crates/arbordb) has 1.0.0.
This README documents 2.1, the next release, not yet published there. Depend on it by git until it lands:

```toml
[dependencies]
arbordb = { git = "https://github.com/corebreaker/arbordb", features = ["derive"] }
```

It needs Rust 1.100 or later. See [Cargo features](#cargo-features) for the full matrix.

---

## The data model

An `ArborDb` is one database (a file, or in-memory) holding any number of named **tables**.
A table is a tree of two kinds of **arbor-node** (an *a-node* for short):

| Node          | Holds                                                       | Identity |
|---------------|-------------------------------------------------------------|----------|
| **Directory** | a name-sorted map of children                               | `AKey`   |
| **File**      | one `Value` (an object/list/scalar tree, as a single blob)  | `AKey`   |

The fixed root is `AKey::ROOT`. An **access path** (`APath`) is a slash-separated address of names, e.g. `users/alice`.
Access paths are never persisted; they resolve by walking directories from the root (amortized by a per-table cache),
which is why a value's identity follows its [key](#keys), not its location.
The text of one may start with a `/`, as in a file system: `/users/alice` is `users/alice`, and `/` is the root.

A file's value is **never shredded** — it is one blob. Navigation *inside* a value, down to a scalar,
uses a `VPath` (`home/city`, `tags[2]`), read zero-copy over the blob.
The text of a `VPath` never starts with a `/`, and is refused where it does (`AdbError::InvalidPath`).
So this `/` tells an access path from a `VPath` where nothing else does, as in constants:

```rust
const ALICE: &str = "/users/alice"; // a value of the table
const CITY: &str = "home/city"; // a field inside that value
```

A map whose keys are texts (`BTreeMap<String, T>`) takes any of them:
its accessors, its `store` and its `load` reach an entry at its key whole, `.` and `..` included,
which the text of a path and `VPath::child_name` take for steps.
Keys of [another type](#types-of-the-standard-library) stand each at a name of its own.

A stored value is at most 128 steps deep, unless your application sets another limit: no path in it has more segments.
A store refuses a deeper one (`AdbError::TooDeep`), and writes nothing:
the code that stores a value, loads it or drops it calls itself at each step down,
and a stack that overflows ends the process.
Nothing limits how deep directories are nested.

The 128 steps of a value fit in 1 MiB, the stack of a main thread on Windows, even in a build that is not optimized.
A type whose code takes more of it at each step, or a call made from deep in your own code, may need a larger one.
ArborDb runs on the stack of the thread that calls it, which your application alone can size:
with `std::thread::Builder::stack_size` for a thread that it starts,
and with an option of the linker for its main thread on Windows, which its `build.rs` passes:

```rust
fn main() {
    // 8 MiB. The linkers of the other targets do not know this option.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
```

A larger stack moves no limit by itself. An application whose values go deeper, such as syntax trees or long chains,
sets the one that its stacks hold, each time that it creates or opens its database:

```rust
# use arbordb::ArborDb;
# fn main() -> arbordb::AdbResult<()> {
let db = ArborDb::builder()
    .max_depth(1_000) // each thread that handles such a value has a stack of 16 MiB
    .create_in_memory()?;
# let _ = db;
# Ok(())
# }
```

A stack twice as large goes twice as deep: each MiB holds some 140 steps of the heaviest type measured
in a build that is not optimized, and 800 in an optimized one.
Stay well below: past what the stack holds, a deep value ends the process again,
and so does a corrupted one, in a file that anyone may have made.
The docs of `ArborDbBuilder::max_depth` tell how deep each size of stack goes, and what depth costs.

The file records no limit. A value stored where it was higher, or by ArborDb 1.0, which had none,
is read down to the limit, a field at a time; it can be moved, copied, replaced and removed,
but a `load` that goes further down fails (`AdbError::TooDeep`).

---

## Quick start

`create_in_memory()` keeps everything in RAM;
for a persistent file use `ArborDb::create(path)`, which opens the database there, or creates one where there is none,
or `ArborDb::open(path)`, which only opens one.
Neither commits anything to a database already there, nor empties it: to start afresh, remove the file first.
`open` also opens read-only a file that the process may not write, such as one on a read-only mount or medium:
its handles read, but refuse every write (`is_readonly`); `create` fails there.
Where either fails, [its error tells what to do](#when-a-database-fails).
`ArborDb::builder()` configures the caches first (see [Warm and cold reads](#warm-and-cold-reads)),
and how deep a value may be nested (see [The data model](#the-data-model)).

```rust
use std::collections::BTreeMap;

use arbordb::{data::Scalar, ArborDb, Value};

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let users = db.open_table("users")?;

    // Writes are transactional: stage, then commit.
    let w = users.write()?;
    w.store_value(
        "alice",
        &Value::Node(BTreeMap::from([(String::from("age"), Value::Leaf(Scalar::I64(30)))])),
    )?;
    w.commit()?;

    // Reads see committed data; a field is reached by its intra-value path.
    let r = users.read()?;
    assert_eq!(r.get_as::<i64>("alice", "age")?, Some(30));
    Ok(())
}
```

---

## Typed data with `#[derive(AData)]`

With the `derive` feature, a Rust type stores and loads as a whole.
The derive generates the `AData` implementation plus lazy accessors (`ArborXxx` / `ArborXxxMut`)
and an `ArborXxxDesc` companion.

```rust
use arbordb::{AData, ArborDb};

#[derive(AData, Debug, PartialEq)]
struct User {
    name: String,
    age:  u32,
}

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let users = db.open_table("users")?;

    let w = users.write()?;
    w.store::<User>("alice", &User { name: String::from("Alice"), age: 30 })?;
    w.commit()?;

    let r = users.read()?;
    assert_eq!(r.load::<User>("alice")?, Some(User { name: String::from("Alice"), age: 30 }));
    Ok(())
}
```

### Types of the standard library

A field, or a whole value, may be of any of these types, where the `T` that they hold is `AData` as well:

| Type                                         | Stored as                                 | Accessors                 |
|----------------------------------------------|-------------------------------------------|---------------------------|
| `Vec<T>`, `VecDeque<T>`, `LinkedList<T>`     | the list of its elements                  | `Seq`, `SeqMut`           |
| `BinaryHeap<T>`                              | the list of its elements, greatest first  | `Seq`, `SeqMut`           |
| `BTreeSet<T>`, `HashSet<T>`                  | the list of its elements, least first     | `Set`, `SetMut`           |
| `BTreeMap<K, T>`, `HashMap<K, T>`            | an object, each value at its key's name   | `Map`, `MapMut`           |
| `Option<T>`                                  | the value that it holds, or a `Null` leaf | `Opt`, `OptMut`           |
| `Range<T>`, `RangeInclusive<T>`              | an object of its `start` and its `end`    | `Interval`, `IntervalMut` |
| `RangeFrom<T>`, `RangeTo<T>`                 | an object of the bound that it has        | `Interval`, `IntervalMut` |
| `Result<T, E>`, `Bound<T>`                   | an object, its value at its variant name  | `Tagged`, `TaggedMut`     |
| `Box<T>`, `Rc<T>`, `Arc<T>`, `Cow<'_, T>`    | what it holds: a `T`, a `[T]` or a `str`  | those of what it holds    |
| `Reverse<T>`, `Wrapping<T>`, `Saturating<T>` | what it holds                             | those of what it holds    |
| `NonZero<T>`, of an integer                  | that integer, and loads from any but 0    | `Leaf`, `LeafMut`         |
| `Duration`, `SystemTime`                     | one scalar, which no type of `jiff` takes | `Leaf`, `LeafMut`         |
| `IpAddr`, `Ipv4Addr`, `Ipv6Addr`             | one scalar, of the type of its version    | `Leaf`, `LeafMut`         |
| `SocketAddr`, `SocketAddrV4`, `SocketAddrV6` | one scalar, of the type of its version    | `Leaf`, `LeafMut`         |
| `PathBuf`, or a pointer to a `Path`          | its text, which must be UTF-8             | `Leaf`, `LeafMut`         |
| `char`                                       | a text of one character                   | `Leaf`, `LeafMut`         |
| `()`                                         | a `Null` leaf                             | `Leaf`, `LeafMut`         |

```rust
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use arbordb::{AData, ArborDb};

#[derive(AData, Debug, PartialEq)]
struct Post {
    title:   Arc<str>,
    tags:    HashSet<String>,
    views:   BTreeMap<u16, u64>, // those of each year
    replies: Vec<Box<Post>>,
}

fn main() -> arbordb::AdbResult<()> {
    let posts = ArborDb::create_in_memory()?.open_table("posts")?;

    let w = posts.write()?;
    w.store("hello", &Post {
        title:   Arc::from("Hello"),
        tags:    HashSet::from([String::from("rust"), String::from("db")]),
        views:   BTreeMap::from([(2025, 120), (2026, 45)]),
        replies: vec![],
    })?;

    if let Some(post) = w.fetch_mut::<ArborPostMut>("hello")? {
        assert!(post.tags_mut().insert(&String::from("arbor"))?);
        post.views_mut().insert(&2026, &46)?;
    }
    w.commit()?;

    let r = posts.read()?;
    assert_eq!(r.get_as::<u64>("hello", "views/2026")?, Some(46));
    assert_eq!(r.get_as::<String>("hello", "tags[0]")?, Some(String::from("arbor")));

    Ok(())
}
```

- **A field may change types,** and still load the values stored before, as long as the shape stays the same:
  from a `Vec` to a `VecDeque`, or to a set, which holds once the elements that are equal,
  from a `String` to an `Arc<str>`, from a `T` to a `Box<T>`, from a `BTreeMap` to a `HashMap`.
- **The keys of a map** are of any type that gives each key a name of its own, by the trait `AMapKey`:
  a `String` or a pointer to a `str`, an integer (`42`) or its `NonZero`, a `bool`, a `char`, a `Uuid`, an `AKey`,
  a [link](#links), a date or a time (`2026-06-28`), an address (`192.168.0.1`),
  a `Reverse`, a `Wrapping` or a `Saturating` of one of these, or a type of yours.
  A map that holds an entry at any other name fails to load (`AdbError::UnexpectedKey`), rather than lose it:
  `abc` where the keys are integers, or `07`, since the key 7 is named `7`.
- **An order that no hasher changes.** Two maps, two sets or two heaps that hold the same are stored as the same bytes.
  So the elements of a `HashSet` are `Ord`, as those of a `BTreeSet` are.
  An object holds its entries in the order of their names, `10` before `2`,
  and the accessors of a map give its keys in their own order.
- **The accessors of a set** go through its list to find an element, since another type may have stored it unsorted.
  To look for many, or to change many, load the set.
- **An option** loads as `None` from a `Null` leaf, whatever it holds: so do a `Some(())` and a `Some(None)`.
- **A range** does what a derived struct with its bounds for fields does.
  An index column goes to one of them (`columns(period.start)`),
  and [`flatten`](#arbor-attributes) puts them among the fields of the type that holds the range.
  Its accessors open each of them (`start()`, `end()`), and `set` changes them all in one write.
  Nothing stored tells a `Range` from a `RangeInclusive`: a field that goes from one to the other
  loads the values stored before, and takes their `end` in, or leaves it out.
- **A `Result` and a `Bound`** do what a derived enum with their variants does:
  `Ok(5)` is stored as `{"Ok": 5}`, and `Unbounded` as `{"Unbounded": null}`.
  The `get` of their accessors tells the variant, with the accessor of what it holds,
  and `set` puts another one in its place, in one write. No index column goes to one of them, nor through it.
- **An address** is stored by its version: an `IpAddr` loads what an `Ipv4Addr` or an `Ipv6Addr` stored,
  and a `SocketAddr` what a `SocketAddrV4` or a `SocketAddrV6` did. An index orders those of IPv4 first, as Rust does.
- **A `Duration` and a `SystemTime`** stand apart from the times of `jiff`: see [Dates and times](#dates-and-times).
- **A path** is stored as its text, with the separators of the platform that wrote it.
  Its accessors read a `String`, and an index orders it as one. No text tells a path that is not UTF-8:
  a store refuses it (`AdbError::NotUtf8`), and no path is the key of a map.
- **The Serde API** stores an address as its text, a `Duration` or a `SystemTime` as an object of two numbers,
  and an `Unbounded` as its name (`store_serde_value`): `load_serde_value` alone loads them from there.
- **A pointer leaves no trace.** An `Rc` that two fields share is stored in both, and loads as two pointers.
  A `Cow` stores what it borrows, and owns what it loads.
  Nor does a `Reverse`, a `Wrapping` or a `Saturating` leave one:
  an index orders a `Reverse<T>` by the `T` that it holds, in the direction of its column.

The first commit that stores a `Duration`, a `SystemTime` or an address
records that the database requires the `standard-scalars` feature:
ArborDb 1.0, which would take it for damage, refuses to open it from then on (`AdbError::FeatureRequired`).

### Tuples and arrays

A tuple of one to twelve elements, and an array `[T; N]`, are stored as the list of their elements, as a `Vec` is.
But the type tells how many there are: it loads only from a list of its own length,
and its accessor opens the elements all at once, to take apart.

```rust
use arbordb::{AData, ArborDb};

#[derive(AData)]
struct Day {
    range:  (f64, f64),
    levels: [f64; 3],
}

fn main() -> arbordb::AdbResult<()> {
    let days = ArborDb::create_in_memory()?.open_table("days")?;

    let w = days.write()?;
    w.store("monday", &Day { range: (99.5, 103.0), levels: [100.0, 101.0, 102.0] })?;
    w.commit()?;

    if let Some(day) = days.read()?.fetch::<ArborDay>("monday")? {
        let (low, high) = day.range().elements();
        let [first, ..] = day.levels().elements();

        println!("from {} to {}, by {}", low.get()?, high.get()?, first.get()?);
    }

    Ok(())
}
```

A `[u8; N]` holds one scalar for each byte, as a `Vec<u8>` does: `Bytes` holds them all in one.

### Parts of any type

Two types of ArborDb stand for a part of a value whose type is known only once the program runs,
in a field beside others, or in a collection:

| Type     | Loads from           | Stored as                                    | Accessors                 |
|----------|----------------------|----------------------------------------------|---------------------------|
| `Scalar` | a scalar of any type | that scalar                                  | `Leaf`, `LeafMut`         |
| `Value`  | anything             | what it holds: a scalar, a list or an object | `Document`, `DocumentMut` |

```rust
use arbordb::{data::Scalar, AData, ArborDb, NodeKind, Value};

#[derive(AData)]
struct Event {
    source:  String,
    level:   Scalar, // a number or a text, as each source has it
    payload: Value,  // whatever the source sends
}

fn main() -> arbordb::AdbResult<()> {
    let events = ArborDb::create_in_memory()?.open_table("events")?;

    let mut payload = Value::new_empty_node();
    payload.set_value("user", Value::Leaf(Scalar::Str(String::from("alice"))));
    payload.set_value("tries[0]", Value::Leaf(Scalar::U32(3)));

    let w = events.write()?;
    w.store("login", &Event { source: String::from("auth"), level: Scalar::I64(2), payload })?;

    if let Some(event) = w.fetch_mut::<ArborEventMut>("login")? {
        let payload = event.payload_mut();

        // Each entry of a map has such an accessor in turn, and so does each element of a list.
        if payload.kind()? == NodeKind::Object
            && let Some(tries) = payload.map().get("tries")?
        {
            tries.list().push(&Value::Leaf(Scalar::U32(4)))?;
        }
    }
    w.commit()?;

    let r = events.read()?;
    assert_eq!(r.get_as::<u32>("login", "payload/tries[1]")?, Some(4));

    Ok(())
}
```

- **The accessor of a `Value`** tells the `kind` of what stands there, then goes down into it,
  as a `leaf()`, a `list()` or a `map()`. `get` reads the whole of it,
  and `set` puts a value of any shape in its place, in one write.
- **A field may become one of them,** or be one no longer, and still load the values stored before:
  a `Value` that holds a list is stored as a `Vec` is, and one that holds an object, as a map is.
- **An option of either** loads as `None` where it holds a `Null`, which is what a `None` is stored as.
- **An index column** reads the scalar that either holds, and `Null` where a `Value` holds a list or an object.
  No column that a type declares goes further down, as `columns(payload.user)` would, since no type tells what is there:
  an `IndexDef` built by hand reads `payload/user`.
- **A query over values of several types** returns each as a `Value`: `find::<Value>("by_date", &[])`.

### Positional structs

A struct is stored as an object, which tells its fields by their names.
The structs of a value that have the same fields share their names:
in a long list of them, the names weigh next to nothing.
But in a value that is one small struct, they may weigh as much as what they name.
`#[arbor(positional)]` stores the struct as the list of its fields instead, in the order of their declaration:

```rust
use arbordb::AData;

#[derive(AData)]
#[arbor(positional)]
struct Sample {
    ts:     i64,
    open:   f64,
    high:   f64,
    low:    f64,
    close:  f64,
    volume: f64,
    trades: u32,
    closed: bool,
}
```

Stored on its own, such a sample takes 76 bytes, where it takes 130 as an object.
A list of six hundred takes 44 KB either way, but for a database that [ArborDb 1.0](#databases-of-arbordb-10) created,
where each object holds the names of its own fields: 66 KB there, rather than 126.

The order of the fields is then all that tells them apart, in every value that is stored:

- **Add a field at the end,** as an `Option` or with a `default`: the values stored before lack it,
  and load all the same.
  An accessor sets the fields that such a value lacks in their order alone:
  one that comes after another missing one fails with `AdbError::IndexOutOfRange`.
  The type without the field loads no value that holds it, though (`AdbError::UnexpectedNode`),
  where a struct stored as an object ignores a field that it does not know.
- **Move no field, insert none among the others, and take none out:** the values stored before
  would give their elements to other fields, with no error where the types agree.
  A `skip` or a `skip_store` given to a field, or taken from it, does as much, since the fields after it change places.
  To retire a field, keep it in its place, under `skip_load`, say.
- **Turn no struct positional over the values that it stored,** nor the other way round: a list does not load
  as an object, nor an object as a list.
  Load these values by the type as it was, and store them by the new one.

The accessors, the descriptor and the declared indexes still go by the names of the fields,
as `columns(ts)` on the struct itself, or `columns(last.ts)` on one with a field `last: Sample`.
But no value holds these names: a path written by hand takes the position of the field, as `[0]` for `ts`,
and an export shows a list.
So `rename_all`, `rename` and `alias` fail to compile on a positional struct,
and so does `flatten`, both on one of its fields and on a field that holds such a struct: a list merges into no object.
`skip_store_if` applies to its last field alone, whose omission moves no other.

### `#[arbor(...)]` attributes

The derive supports a Serde-style attribute set under the `arbor` namespace:

- **Naming:** `rename = "..."`, `rename_all = "camelCase"` (the eight casings),
  `alias = "..."` (read-only: by `load`, and by an index column).
  A raw identifier names a field or a variant without its `r#`, as Serde's does:
  a field `r#type` is stored at `type`, and `rename_all` applies to that name.
  A `rename` or an `alias` that a path cannot carry as one name fails to compile:
  the empty name, `.` and `..`, which a path takes for steps, and a name with a `/`, a `[` or a `]`,
  which the text of a path reads as the end of a name, or around a list index.
  So does such a `tag` or `content`, and the `rename` or the `alias` of a variant of an externally tagged enum,
  which stores the variant at the name of its tag.
- **Presence:** `skip`, `skip_store`, `skip_load`, `skip_store_if = "path"`, `default` / `default = "path"`.
  A field that `skip` or `skip_store` leaves out is never stored, nor loaded;
  one that `skip_load` leaves out is stored, but never loaded: each loads as its default.
  An attribute that such a field has no use for fails to compile, rather than be ignored:
  a `rename`, a `skip_store_if`, a `store_with` or a `with` on a field never stored,
  an `alias`, a `load_with` or a `with` on a field never loaded,
  a bare `default` on either, since each loads as the default of its type without it,
  and a flag beside one that does as much: `skip_store` or `skip_load` beside `skip`, `skip_load` beside `skip_store`.
  Only `load` falls back to a `default`: an index column reads a field missing from the value as `Null`.
  A struct whose fields may all be missing, each an `Option` or with a `default`, say, may be missing itself:
  where a value was stored before the field that holds it was added, each of its own fields loads by default.
  It needs its object as any other struct does: it fails to load from a scalar, from a `None` or from a list.
  A positional one needs its list as much.
- **Custom (de)serialization:** `with = "module"`, `store_with = "path"`, `load_with = "path"`.
  A function that stores a field takes its value, a `Writer` and the path `at` of the field.
  It may read and write anywhere in the object or the list that holds the field, but no further:
  `at.child_name("..")` leads there, where the fields declared before its own already stand.
  Start from `at` each time, since the beginning of that path changes with the way the value is stored.
  A function that keeps to its own field is the fastest:
  where one goes to a field that already stands there, all of these are built in memory first.
- **Whole-type conversion:** `from = "T"`, `into = "T"`, `try_from = "T"`.
  A `T` is stored and loaded in place of the type, which takes no other attribute but `bound`:
  `rename_all`, `tag`, `content`, `untagged`, `expecting`, `index` and `positional` fail to compile on it,
  as any attribute does on one of its variants or fields, a misspelled one included.
- **Enum representation:** external (default), `tag = "..."` (internal), `tag` + `content` (adjacent), `untagged`, 
  plus a variant `other` catch-all and `expecting = "..."`, which says what the enum takes
  in the error of a value that none of its variants does (see [Values of another type](#values-of-another-type)).
  An `untagged` enum tries its variants as they are declared, and the first that loads wins, as with Serde.
  A struct ignores the fields that it does not know, so one whose fields may all be missing takes any object:
  declare its variant after those of the other structs, and after that of a map.
  A `Value` takes anything: declare its variant last.
  A positional struct, or a tuple variant, whose last fields or elements may be missing takes a list that lacks them:
  declare it after the variants that store fewer.
  An enum with no variant takes any of them, as Serde's does: it has no value to store, and no value loads as one.
- **Generics:** supported, with an optional `bound = "..."`.
  A lifetime parameter is one of them: a type may borrow what it stores, and own what it loads,
  through a field that is a `Cow<'a, str>`.
  A type that has no value may be the argument of a type parameter, for what cannot be there:
  `!`, the never type, of which `Infallible` is another name, or an enum with no variant.
  An `Outcome<i64, !>` so stores its successes, loads them and opens them, and no value loads as one of its failures.
  A parameter takes no `#[arbor(...)]`, which would do nothing there, and a type parameter fails to compile
  under the name of the type, or of one of its accessors, which it would hide.
- **`Self`:** the type of a field, or a bound, one of `bound = "..."` included,
  may name the type being defined as `Self`, as Rust allows: `children: Vec<Self>`, `parent: Key<Self>`.
  It stands for that type everywhere, on the accessors too: `folder.parent().get()` reads a `Key<Folder>`.
- **Recursive types:** a type may hold values of itself, through a list, a map, or a pointer (`Option<Box<Node>>`),
  as deep as [a stored value](#the-data-model) goes.
  An `untagged` enum may hold one bare, in a newtype variant, which is then stored as the value it holds is:
  `Neg(Number(3))` as `3`, which loads as `Number(3)`. A struct variant, which names its field, tells the two apart.
  A `load` that comes back to its type, at the vnode that it is loading, fails rather than never end:
  the enum then tries its next variant, and a value that none matches is an error, as for any other enum.
  A struct that flattens itself has no value: through a `Box`, an `Rc` or an `Arc`, it fails to compile,
  and through a type whose `AData` you wrote yourself, it fails to load.
  An `untagged` enum may also hold structs that hold it in turn, in any order, as the nodes of a formula do.
  Where a field that holds the enum is missing, nothing would end a `load` that so leads back to it:
  the enum then tries no variant around a `Box`, an `Rc` or an `Arc`, around a type whose `AData` you wrote yourself,
  around one stored as another (`from`), or around a struct that holds any of them.
  Give the field a `default` if it may be missing.
- **Names:** those of your definition are free, and so are those of what stands around it:
  a constant, a function, a trait or a type of yours may have any name, that of a standard one included.
  The derive takes those that start with `__`, and declares three types beside an `Xxx`,
  `ArborXxx`, `ArborXxxMut` and `ArborXxxDesc`:
  so a `Foo` and a `FooMut` that both derive `AData` clash in one module, as an `ArborFoo` of your own would.
  It names the two crates that it uses `::arbordb` and `::std`:
  a crate that takes ArborDb under another name declares it, as in `extern crate db as arbordb;`,
  and a `#![no_std]` one declares `extern crate std;`.
- **Packed structs:** a struct marked `#[repr(packed)]` may hold a field where no reference to it may point,
  so each field that it stores is copied first, and must be `Copy`:
  the derives of the standard library ask as much, and so do Serde's.
- **Errors:** a definition that cannot be stored as it is written fails to compile, with an error that points at it.
  The derive refuses what the definition alone tells. The compiler tells the rest:
  at the type of a field that is not `AData`, or at the path or the type that an attribute gives,
  for a function that takes or returns something else, a conversion that is missing,
  or an `into` type less visible than the type itself.
- **Lints:** the compiler and clippy report nothing by default about the code that the derive writes,
  nor does `missing_docs`: a type marked `#[deprecated]` is reported to its users alone.
  A lint that the definition allows — `#[allow(...)]` or `#[expect(...)]` on the type, a parameter, a variant
  or a field — is allowed on that code too.
  An item that an attribute names (`default = "path"`, `from = "T"`) is one that the definition uses:
  a deprecated one is reported there, unless the definition allows it.
- **Flatten:** `flatten` merges the fields of a struct that the derive stores as an object into that of its parent,
  whether the field holds the struct or a pointer to it (`Box<Meta>`), and so the bounds of a range (`Range<T>`).
  A field of any other type — a scalar, a list, an option, a map, an enum, a `Value` — fails to compile,
  as it is not `AFlatten`.
  The struct may hold values of the type that flattens it, through a list, a map or an option:
  a `Doc` may flatten a `History<Doc>`, which keeps the earlier states of the document in a `Vec<Doc>`.
  A generic type may flatten its own parameter, which must then be `AFlatten` wherever the type is stored or loaded.
  Any other type that depends on a parameter must be `AFlatten` by the bounds of the generic type alone,
  those of its definition or of `bound = "..."`: a `History<T>` is, without one of your own;
  a struct that flattens a `T` in turn needs `T: AFlatten`,
  and an associated type `type Meta: AFlatten` in its trait, or else a bound `K::Meta: AFlatten`.
- **Fields of enum variants:** a field of a struct variant takes the field attributes, `flatten` included,
  with the same effect as on a field of a struct, whatever the representation;
  `rename_all` renames the tags of the variants alone, as Serde's does.
  An element of a tuple variant is stored at its position among those that the variant stores:
  `skip` leaves it out, and the elements after it take its position;
  a newtype variant whose element is left out is stored as a unit variant.
  An element takes no attribute that names a field (`rename`, `alias`, `flatten`),
  and takes `skip_store_if` only as the last element that the variant stores, whose omission shifts no other.
  The element of a newtype variant, which is the payload itself, takes no `skip_store_if`,
  nor a `default` under external tagging, unless it is never loaded: a value that holds the tag holds the element.
  Nothing names the elements of a list, so a tuple variant loads from none that is longer than its own,
  whose last elements it would lose, but under internal tagging, which stores each beside the tag, at its number.
  An untagged struct variant is tried on an object alone, and an untagged tuple variant on such a list alone.
- **Distinct names:** two fields stored at one name fail to compile, whatever their kinds:
  two fields of a struct or of a struct variant, a field and a field of a struct flattened beside it, at any depth,
  or two flattened structs that hold one name (a generic type is checked once its type parameters are known,
  where it is stored or loaded);
  so do a field or an element of an internally tagged variant stored at the name of the tag,
  whether the variant holds it or flattens a struct that does, and an adjacent `content` named like the `tag`.
  An alias of a field fails to compile at the name of another field in the same cases, or at the name of the tag:
  where the field is missing, it would load the value stored there as its own.
  So does an alias at a name that its field reads before it, where it would read nothing else:
  the name at which the field is stored — its name, its `rename`, or its name under `rename_all` —,
  or an alias given to it before.
- **Distinct tags:** two variants of an enum that take one tag fail to compile, under any tagging but `untagged`,
  whether each takes it as the tag it stores — its name, its `rename`, or its name under `rename_all` — or as an alias,
  the `other` catch-all included: a value holds one tag, which loads one variant alone,
  so a value of the other would be read as it, or an alias of the other would never load it.
  So does an alias at a tag that its own variant takes already, where it would load nothing else:
  the tag that the variant stores, or an alias given to it before.
- **Each key once:** a type, a variant, a field, an element and an `index(...)` take each of their keys once,
  a flag included, in one attribute or across several: a key given twice fails to compile, pointing at the second,
  whatever their values. Only `alias` and `index(...)` repeat: each `alias` adds a name to load from,
  a new one for a field or a variant (see above), and each `index(...)` an index, under a name of its own (see below).
- **No idle attribute:** an attribute that does nothing where it is written fails to compile, pointing at it,
  rather than read as one that applies: one that the derive never reads there,
  or one that only repeats what another one there already does. Beside those above:
  - on a struct: `tag`, `content`, `untagged` and `expecting`, which tell the variants of an enum apart;
  - on an enum: `index(...)`, `positional`, a `content` without a `tag`,
    and an `expecting` beside an `other` variant, which loads any tag that no other variant takes;
  - on an untagged enum, which stores no tag: `tag`, `content` and `rename_all`,
    and on each of its variants, `rename`, `alias` and `other`;
  - on a variant: an `other` where it has a payload, and an `alias` beside `other`;
  - on a field: any other attribute beside `flatten`, and a `store_with` or a `load_with` beside `with`;
  - on a type of any kind: a `bound` where it has no generic parameter, or an empty one where it has no type parameter.

  The derive takes an attribute that it reads, though it may change nothing:
  one that states what the derive does without it, as a `rename` at the name that the field has,
  or a `bound = "T: AData"`; one that waits for what it applies to, as a `content` where no variant has a payload yet;
  and a bare `default` on an `Option`, which loads as `None` without it.
  It takes as well an alias that two fields share, for a field that the two replace,
  and a variant of an untagged enum after one that takes its values: the first that loads wins, as with Serde.

### `AData` by hand

The derive reads the definition of a type. For a type that another crate defines,
such as a struct `Size` of a crate `geometry`, whose fields are `width` and `height`,
write the `AData` of a wrapper: the accessors of a type stored alike, a `store` and a `load`.

```rust
use geometry::Size;

use arbordb::{
    access::{Reader, Writer},
    data::{Map, MapMut},
    path::VPath,
    AData,
    AdbResult,
};

/// A frame, stored as an object that holds its two dimensions.
#[derive(Debug, PartialEq)]
struct Frame(Size);

impl AData for Frame {
    type Mut<'t> = MapMut<'t, u32>;
    type Ref<'t> = Map<'t, u32>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        writer.ensure_container(at, false)?; // an object: `true` is for a list
        self.0.width.store(writer, &at.child_name("width"))?;
        self.0.height.store(writer, &at.child_name("height"))
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        let width = u32::load(reader, &at.child_name("width"))?;
        let height = u32::load(reader, &at.child_name("height"))?;

        Ok(Self(Size { width, height }))
    }
}
```

A `store` writes something whatever the value: a type that may hold nothing writes a `Null` leaf there,
as an `Option` does, through `writer.put_scalar(at, Scalar::Null)`.

Its tests need no database: a `MemTree` holds a value in memory, for `store` to write, and for `load` to read.

```rust
use arbordb::{access::MemTree, data::Scalar, Value};

#[test]
fn a_frame_is_stored_as_its_two_dimensions() -> AdbResult<()> {
    let frame = Frame(Size { width: 640, height: 480 });

    let tree = MemTree::new();
    frame.store(&tree, &VPath::root())?;

    let stored = tree.into_value();
    assert_eq!(stored.get_value("width"), Some(Value::Leaf(Scalar::U32(640))));
    assert_eq!(stored.get_value("height"), Some(Value::Leaf(Scalar::U32(480))));

    let tree = MemTree::from(stored);
    assert_eq!(Frame::load(&tree, &VPath::root())?, frame);

    Ok(())
}
```

- **`MemTree::new()`** builds a value, as `WriteTxn::store` does: a second write at one vnode is refused.
- **`MemTree::from(value)`** edits a value, as an accessor from `fetch_mut` does:
  a test so sees what a `store` leaves of a value already there.
- **`encode_node`,** which an `AData` may add, writes the bytes of a value straight away, in less time.
  `WriteTxn::store` then runs it alone, where the accessors still run `store`:
  `data::encodes_as_stored` checks, in a test, that both come to the same bytes.

---

## Secondary indexes

Declare indexes on a derived type and register them in one call, or build an `IndexDef` by hand.
An index is named, has one or more columns (each ASC or DESC), may be unique,
and is scoped to a path pattern selecting the indexed entities.

```rust
use arbordb::{AData, ArborDb};

#[derive(AData, Debug, PartialEq)]
#[arbor(index(name = "by_age", columns(age)))]
struct User {
    name: String,
    age:  i64,
}

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let users = db.open_table("users")?;

    // Create + back-fill every index the type declares, scoped to `users/*`.
    users.create_indexes::<User>("users/*")?;

    let w = users.write()?;
    w.store::<User>("users/alice", &User { name: String::from("Alice"), age: 30 })?;
    w.store::<User>("users/bob", &User { name: String::from("Bob"), age: 40 })?;
    w.commit()?;

    // Query in index order (ascending by age); an empty prefix matches all.
    let r = users.read()?;
    let ages: Vec<i64> = r.find::<User>("by_age", &[])?.into_iter().map(|u| u.age).collect();
    assert_eq!(ages, [30, 40]);
    Ok(())
}
```

`create_indexes` and `ensure_indexes` register every index of the type, and back-fill it, in one transaction:
a call that fails on one of them, such as a unique index over duplicate values, registers none of them,
nor records that the database requires a feature for them (see below).
Other threads may write meanwhile: an index covers what they committed before its registration,
and each write transaction that begins after keeps it in step.

Under `permissions`, an index spans the values of every owner, whatever their rights,
so only the master user and the members of the master group register or drop one:
`create_index`, `ensure_index` and `delete_index` refuse any other user (`AdbError::PermissionDenied`)
where they would register or drop an index, and so do `create_indexes`, `ensure_indexes` and `delete_indexes`.
A call that changes no index, such as the creation of indexes registered already, succeeds for any user,
so that an application may create or ensure its indexes at each start, whoever it authenticates as.
The guest of a protected database, which is read-only, can neither register nor drop an index:
each of these calls refuses it, as `Table::write` does, even where the call would change nothing.

A query finds the values that its user may load, and no other: it skips one that the user may not read,
or that stands below a directory that the user may not go down.
Yet a unique index judges every entity its pattern matches:
a store that it refuses (`AdbError::UniqueViolation`) tells the writer that another entity holds those values.
Register a unique index only where every user that may write an entity of its pattern may read all of them.

A table registers one index per name, so each index of a type takes a name of its own:
two `index(...)` of one name fail to compile, whatever their definitions.
`create_indexes` and `ensure_indexes` refuse a type whose `AIndexed` impl, written by hand, declares two
(`AdbError::SchemaMismatch`), before they register any of its indexes.
A name is any text, the empty one included: a table compares it whole, and never reads it as a path.

A pattern is a path in which each segment `*` matches any single child, and any other is a name, matched as it stands.
It may start with a `/`, as an access path may: `/users/*` and `users/*` are one pattern.
A table refuses to create an index whose pattern can select no value (`AdbError::InvalidPath`):
the empty one, which selects the root of the table alone, where no value is ever stored,
or one with a segment `.` or `..`, a step that an access path resolves, rather than a name that it holds.
An index already registered with such a pattern stays as it is, and finds nothing: `ensure_index` keeps it,
and `create_index` refuses the definition it holds. Delete it, and create it again with another pattern.

A column of a declared index names a field of the type, and reads it at the name at which the type stores it,
or at its position in a positional struct, else at the first of its aliases present, as `load` reads it:
a value stored under an alias, before the field was renamed, is indexed under the value it loads with.
A column never reads the `default` that `load` falls back to where the value misses the field (see below).
A field that has no vnode at its name fails to compile as a column:
one that `skip` or `skip_store` never stores, or a flattened one, whose fields merge into the object of the type,
since the index would hold every entity under `Null`.
So does a field whose type is never stored as a scalar other than `Null`:
a struct, a list, a tuple, an array, a map, a set, `()`, an `Option` of one of them, or an enum,
even one of unit variants alone, which its tag stores as an object (`{"Gold": Null}` under external tagging),
and `untagged` as a `Null` leaf.
A `Value` compiles as a column, since it may hold a scalar: a list or an object there is indexed under `Null`.
An untagged enum compiles as one where a newtype variant may hold a scalar, which it stores bare,
a type stored as another one (`into`) where that one may be a scalar, and a pointer where what it holds may be one.
The derive looks no further than that one: where it is stored as another one in its turn,
or is an untagged enum that holds such a type bare, the column compiles, whatever that type is stored as.
A generic type is checked where `create_indexes`, `ensure_indexes` or `delete_indexes` takes its indexes,
once its type parameters are known: `cargo build` refuses such a column there, but `cargo check` does not.
The derive checks neither a field that a function of its own stores (`with`, `store_with`), which may store anything,
nor a type whose `AData` impl is written by hand.
To index a field by the variant of an enum, store the enum as a string, with `into` and `try_from`,
or the field, with `with`.
An `IndexDef` built by hand can index any vnode, at its path in the value (`IndexColumn::asc`),
and gives a column its aliases with `IndexColumn::with_alias`.
The registry records the path of each column, and each of its aliases, as its text:
a table refuses to create an index whose column reads a name that this text cannot carry (`AdbError::InvalidPath`),
an empty one, or one with a `/`, a `[` or a `]`, which `VPath::child_name` takes as it comes,
or the name `.` or `..`, which the path of the entry of a map at such a key holds.

A column may also name a field of the struct that a field holds, at any depth, each by its identifier:

```rust
#[derive(AData)]
struct Order {
    id:  String,
    qty: f64,
}

#[derive(AData)]
#[arbor(index(name = "by_order", columns(order.id), unique))]
#[arbor(index(name = "by_symbol", columns(symbol, order.qty desc)))]
struct Trade {
    order:  Order,
    symbol: String,
}
```

Such a column reads the vnode that the accessor of the type reaches through the same fields (`trade.order().id()`).
It reads each field on the way as `load` does, at its name, else at the first of its aliases present,
and goes through a flattened one, whose fields it finds in the object of the type.
It reads `Null` where the value misses one of them, or holds `None` there.
Each field on the way holds a derived struct or a range (`columns(period.start)`), an `Option` or a `Cow` of one,
or, once in a column, a type stored as one (`into`) or a pointer to one (`Box`, `Rc`, `Arc`):
the derive knows the fields of no other type.
So a column that goes through a scalar, a list, a tuple, an array, a map, an enum, a `Value`,
a type whose `AData` impl is written by hand, or a field that a function of its own stores, fails to compile,
and so does one that names no field that the struct there stores.

An index has one column at least: an `index(...)` whose `columns()` names none fails to compile,
and a table refuses to create an index whose `IndexDef`, built by hand, has none (`AdbError::SchemaMismatch`),
since it would key every entity by no value: it would order none of them,
and a unique one would admit a single entity of its pattern, whatever its value.
An index already registered with no column stays as it is: `ensure_index` keeps it,
and `create_index` refuses the definition it holds. Delete it, and create it again with the columns it lacks.

Each column of an index names a field of its own: a field named in two columns of one `index(...)` fails to compile,
whatever their directions, since the entries that the later one compares already share the value of the field,
so it would order nothing, and only key each entry by that value again.
A table refuses to create an index whose `IndexDef`, built by hand, has two columns at one path,
whatever their directions and aliases (`AdbError::SchemaMismatch`).
An index already registered with two such columns stays as it is: declared again without the repeated one,
it is another schema, which `create_indexes` refuses and `ensure_indexes` keeps as it is.
Delete it and create it again.

A column reads an alias only where no vnode stands at any of the paths before it: its own, and the earlier aliases.
A table refuses to create an index whose `IndexDef`, built by hand, has an alias that its column would never read
(`AdbError::SchemaMismatch`), since a vnode stands at one of those paths wherever one stands at the alias:
that path given again, one below it (`stats/sum` after `stats`),
or one that goes through a later element of a list (`tags[1]` after `tags[0]`).
The derive refuses such an alias on the field itself.

The encoding is order-preserving across types, byte lengths and sign,
so a prefix on a composite index returns every match ordered by the trailing columns,
and reversing a query walks the index backward.
Maintenance is bracketed around every mutation (delete affected entries → apply → re-insert),
so a whole-value replace stays consistent even under a unique index.
A mutation that a unique index refuses is taken back whole, the entries it took out included:
it fails with `AdbError::UniqueViolation`, and its transaction reads as before it.

A value stored before its field existed, or whose field `skip_store_if` left out,
loads with the field's `default`, but is indexed under `Null`, since a column reads what the value stores.
A query for the default misses it, so query `Scalar::Null` as well to find every value that loads with the default,
and a unique index never takes it for a duplicate of the default, so it may hold several values that load alike.
A `load` followed by a `store` writes the default, unless `skip_store_if` leaves it out:
the value then moves from `Null` to the default, and a unique index refuses the store where another value holds it.

A unique index treats `Null`s as distinct, as SQL does.
A column missing at its name and at each of its aliases, or that holds `None` or no scalar, reads as `Null`,
and a column tuple holding a `Null` never counts as a duplicate:
an `Option<T>` field can carry a unique index with any number of `None`s,
and a unique index can be created over values stored before its field existed.
Those entities are still indexed, under `Null` (first in ascending order),
so a query for `Scalar::Null` lists them.
To admit a single `Null` instead, as SQL's `NULLS NOT DISTINCT` does,
declare the index `unique(nulls-not-distinct)`, or chain `.with_nulls(Nulls::NotDistinct)` onto its `IndexDef`.

ArborDb 1.0.0, whose unique indexes all admitted a single `Null`, can safely maintain neither.
A database records that it requires the `unique-nulls-distinct` feature once a unique index keeps a `Null` distinct,
and the `unique-nulls-not-distinct` feature once it registers an index whose `Null`s are not distinct,
so ArborDb 1.0.0 refuses to open it (`AdbError::FeatureRequired`) rather than corrupt its indexes.

ArborDb 1.0.0 read no alias in a column, and cannot decode the registry of an index whose column reads one:
a database records that it requires the `index-column-aliases` feature once it registers such an index.
An index that 1.0.0 registered over a field with an alias reads the field at its name alone:
declared again, it is another schema, which `create_indexes` refuses (`AdbError::SchemaMismatch`)
and `ensure_indexes` keeps as it is. Delete it and create it again, so that it reads the alias.

### Ranges and limits

A `query` matches the first columns of an index by their values (`prefixed`), and the next one by a range (`range`).
Of the values that it finds, it takes as many as you ask for (`limit`):
the first ones, or the last ones where it is `reversed`.

```rust
use arbordb::{data::Scalar, AData, ArborDb};

#[derive(AData)]
#[arbor(index(name = "by_author", columns(author, year)))]
struct Book {
    author: String,
    year:   i64,
    title:  String,
}

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let library = db.open_table("library")?;
    library.create_indexes::<Book>("books/*")?;

    // …

    let r = library.read()?;
    let verne = [Scalar::Str(String::from("Verne"))];
    let by_verne = || r.query("by_author").prefixed(&verne);

    // His books of the 1870s, in the order of their years.
    for book in by_verne().range(Scalar::I64(1870)..Scalar::I64(1880)).run::<Book>()? {
        println!("{}: {}", book.year, book.title);
    }

    // His three latest ones.
    for book in by_verne().reversed().limit(3).run::<Book>()? {
        println!("{}: {}", book.year, book.title);
    }

    // Whether he wrote one before 1860: the query ends at the first that it finds.
    let wrote_early = by_verne().range(..Scalar::I64(1860)).limit(1).count()? > 0;
    println!("before 1860: {wrote_early}");

    Ok(())
}
```

`range` takes any range of Rust between two `Scalar`s, or a pair of `Bound`s,
and compares values, whatever the direction of the column.
Give its bounds the type of the field, such as `Scalar::I64` for an `i64`:
it finds the scalars of that type alone, even on a side that it leaves open.
So it leaves out a value whose column reads as `Null`, for want of the field or for a `None`,
unless it begins or ends at `Null`, which is below the scalars of every type:
`(Bound::Excluded(Scalar::Null), Bound::Unbounded)` finds every value but those.
A range between two types fails (`AdbError::TypeMismatch`),
as does one that finds no column left to bound (`AdbError::IndexArity`).
An address is of one type, whatever its version: a range goes from those of IPv4 on to those of IPv6.

What a query costs depends on how many values it finds, never on how many the index covers,
nor on how large the others are. It still goes over the entries of those that it leaves out on its way,
such as the values out of its scope (`under`).
An index that ArborDb 1.0.0 created is an exception, until it is repaired: a query that needs the paths of its values
looks for those of its whole range first, whatever its limit (see [below](#queries-that-load-no-value)).

### Queries that load no value

`find` loads each value that it finds, whole, and so does the `run` of a `query`.
To list the values, to count them, or to read a field or two of large ones, run the query in another way:

```rust
use arbordb::{data::Scalar, AData, ArborDb};

#[derive(AData)]
#[arbor(index(name = "by_author", columns(author, year desc)))]
struct Book {
    author: String,
    year:   i64,
    title:  String,
    text:   String, // the whole of it
}

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let library = db.open_table("library")?;
    library.create_indexes::<Book>("books/*")?;

    // …

    let r = library.read()?;
    let verne = [Scalar::Str(String::from("Verne"))];

    // How many there are.
    println!("{} books by Verne", r.query("by_author").prefixed(&verne).count()?);

    // Where each stands, the latest first: any call of the transaction takes such a path.
    for path in r.query("by_author").prefixed(&verne).run_paths()? {
        println!("{path}: {:?}", r.get_as::<String>(&path, "title")?);
    }

    // Which ones they are: a read takes the key of a book in place of its path, wherever the book is moved meanwhile.
    for key in r.query("by_author").prefixed(&verne).run_keys()? {
        println!("{key}: {:?}", r.get_as::<String>(key, "title")?);
    }

    // The key and the path of each, with the values of the columns: here, an author and a year.
    for entry in r.query("by_author").run_entries()? {
        println!("{} at {}: {:?}", entry.key(), entry.path(), entry.columns());
    }

    Ok(())
}
```

`count`, `run_paths`, `run_keys` and `run_entries` find the same values as `run`, in the same order,
and answer from the index: what they cost depends on how many values they find, never on how large these are.
Where an index is out of step with the data (see [Check and repair](#check-and-repair)),
they may find a value that is gone, which `run` leaves out.

An index that ArborDb 1.0.0 created does not hold the paths of its values, and answers every query all the same:
one that returns paths, or that has a scope (`under`, or a [rooted view](#rooted-views)),
looks for its values down the directories that the pattern of the index matches,
which takes longer as these hold more of them.
On a protected database, so does every query of a user other than the master, `find` included,
since it checks whether the user may reach each value. There, `run_keys` does so for the master too.
`repair_index` writes the paths into such an index, and so does creating it again, once it is deleted.
Each index that this release creates, or repairs, holds them. 1.0.0 would not keep them right:
a database that holds such an index records that it requires the `index-entry-names` feature,
so 1.0.0 refuses to open it (`AdbError::FeatureRequired`).

On a protected database (`permissions`), each value and each directory carries a seal, and no entry of an index does.
So a query that returns keys or paths checks each directory that leads to the values,
and `run_entries` reads the columns in the values, whose integrity it checks:
there, it takes longer as these are larger.

### Check and repair

ArborDb 1.0.0 could leave an index out of step with the data:
a write that a unique index refused stayed in its transaction, with no entry, for a commit to persist,
a directory that `mkdir` created had none, the values of a removed user left their entries behind,
and a write that began just as another thread registered the first index of the database could miss that index.
This release does no such damage, but leaves in place the one that it finds.
**Once upgraded, check each database that 1.0.0 wrote.** Do so as well wherever a query misses a value,
or a unique index refuses a key that no value seems to hold:

```rust
use arbordb::{AdbError, AdbResult, Table};

fn repair(table: &Table) -> AdbResult<()> {
    for found in table.check_indexes()? {
        if found.is_sound() {
            continue;
        }

        match table.repair_index(found.index()) {
            // Several values hold one key of a unique index: which one keeps it is for you to tell.
            Err(AdbError::SharedKeys { report }) => {
                for key in report.shared() {
                    println!("{}: {:?} hold one key", report.index(), key.entities());
                }
            }
            repaired => drop(repaired?),
        }
    }

    Ok(())
}
```

`check_index` checks one index, by its name, and `check_indexes` every index of the table, as of one snapshot.
They only read, wait for no writer, and compare the entries of an index with those that the data implies,
one for each entity that its pattern selects. A report (`IndexReport`) names each entity by its path:

- `missing()`: the entities with no entry.
  Queries miss them, and a unique index may let another entity take their key.
- `stale()`: the entries that no entity implies, whose entity is gone, holds other values now, or stands elsewhere.
  Queries find such an entity where it no longer belongs, and a unique index refuses the key to every other one.
- `shared()`: the keys that several entities hold under a unique index, which leads to one of them at most.

`repair_index` gives each entity its entry, and takes out the stale ones, in one transaction:
the index then holds what its creation over the same data would give it, and keeps its definition.
It cannot tell which entity should keep a key that several hold: it refuses such an index (`AdbError::SharedKeys`),
and changes nothing. Change these entities, or remove them, until one alone holds each key, then repair the index.

The entry that ArborDb 1.0.0 wrote for a `Null` under a unique index, in a form of its own, is no damage:
the check reports none, and a repair writes it in the form of this release.
Nor is it damage that an index of that release does not hold the paths of its values: a repair writes them there,
even where the check finds nothing, and 1.0.0 then refuses to open the database.

Under `permissions`, only the master user and the members of the master group check or repair an index,
since a report names entities of every owner, whatever their rights.

---

## Keys

A path tells where a value stands, and its key which one it is: a move changes the path, and leaves the key.
So an application that keeps track of a value keeps its key, and finds the value wherever it was moved.

```rust
use arbordb::ArborDb;

fn main() -> arbordb::AdbResult<()> {
    let articles = ArborDb::create_in_memory()?.open_table("articles")?;

    let w = articles.write()?;
    w.store("drafts/hello", &String::from("Hello!"))?;
    let hello = w.key_of("drafts/hello")?.expect("the article was just stored");
    w.mv("drafts/hello", "2026/12/hello")?;

    // Each read takes a key in place of a path.
    assert_eq!(w.load::<String>(hello)?.as_deref(), Some("Hello!"));

    // A write takes a path alone: ask for that of the key.
    let path = w.path_of(hello)?.expect("the article was moved, not removed");
    assert_eq!(path.to_string(), "2026/12/hello");
    w.store(&path, &String::from("Hello, world!"))?;

    w.commit()
}
```

- **Where a key comes from.** `key_of` tells that of the file or of the directory at a path,
  `ls` that of each child that it lists (`Entry::key`),
  and [an index query](#queries-that-load-no-value) that of each value that it finds (`run_keys`).
  The other way round, `path_of` tells the path of a key.
- **Each read takes a path or a key,** or a [link](#links): `load`, `fetch`, `get`, `kind`, `exists`, `ls`,
  the exports, `times`, `get_acl`, `owner` and `groups`,
  through a snapshot, a write transaction or a [view](#rooted-views).
- **A key lasts as long as what has it.** A `mv` keeps it, as do a `store` over a file and each write of an accessor.
  A copy has a key of its own, and so has a value stored where another one was removed, or in place of a directory.
- **A key that nothing has** is as a path where nothing stands: the read answers `None`,
  or fails (`AdbError::KeyNotFound`) where it needs something there, as an `ls` or an export does.
- **It means something in its table alone.** Where your application has several, keep a [link](#links) instead,
  which tells the table too, whatever name that one takes.
- **A value may hold one** in a link, or alone, as a `Uuid`,
  which an `AKey` turns into (`Uuid::from(key)`), and comes from (`AKey::from`).
- **Its text** is `key:` and its UUID: a key prints so, and `AKey::from_str` reads that text, or the UUID alone.
- **It is no secret, and gives no right:** whoever knows a key may compute others.
  On a [protected database](#permissions--integrity), a read by a key asks for the rights that the path asks for,
  on what it reads and on each directory that leads there, and fails without them (`AdbError::PermissionDenied`).

A read by a key, or by a link, goes straight to what it reads, and spares the walk of the path.
Three others find the directories that lead there: `path_of`, a read through a view,
and one by a user of a protected database, the master excepted.
They go up from one directory to the next, in some microseconds.
In a [database of ArborDb 1.0](#databases-of-arbordb-10), nothing tells which directory holds a value:
they go over the whole table to find it, which takes some 90 ms for a million values.

---

## Tables

The first write through a handle creates its table, where the database has none of that name.
`rename_table` gives a table another name, and `delete_table` takes one away, whatever it holds:

```rust
use arbordb::{AdbError, ArborDb};

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let users = db.open_table("users")?;
    let w = users.write()?;
    w.store("alice", &30_i64)?;
    w.commit()?;

    // The handles opened on the table follow it.
    db.rename_table("users", "people")?;
    assert_eq!(users.name(), "people");
    assert_eq!(users.read()?.load::<i64>("alice")?, Some(30));

    // Its former name is free, for a table that shares nothing with it.
    assert!(!db.open_table("users")?.read()?.exists("alice")?);

    // Once the table is deleted, no handle brings it back.
    assert!(db.delete_table("people")?);
    assert!(matches!(users.write(), Err(AdbError::TableNotFound { .. })));
    assert!(db.list_tables()?.is_empty());

    Ok(())
}
```

- **A rename writes one short record,** however large the table: the values, their keys, their times and their rights
  stay as they are, and so do the indexes, and the [links](#links) that lead to these values.
  It fails where no table has the first name (`AdbError::TableNotFound`),
  or where one has the second (`AdbError::TableExists`).
- **A deletion takes all that the file holds of the table,** its indexes included, in one transaction,
  and returns `false` where no table has the name. It reads no value, so a damaged table goes as any other does.
  The file keeps the space, for later writes to fill, until [`compact`](#the-size-of-the-file) gives it back.
- **A handle leads to one table for as long as it lives,** under whatever name.
  Once that table is deleted, each call of the handle fails (`AdbError::TableNotFound`),
  even where another table took the name since: open the name again to reach that one.
- **A handle may be opened on a name that no table has.** It reads an empty table,
  and leads to the first one that takes the name, created there or renamed so.
- **Each of the two is a write transaction:** it waits for the one that lives to end,
  and a snapshot begun before it reads on.
- **On a [protected database](#permissions--integrity),** only the master user and the members of the master group
  rename or delete a table, which holds the values of every owner. Any user who may write still creates one.

A database where a table was renamed, or deleted, records that it requires the `table-names` feature,
and ArborDb 1.0, which would follow neither, refuses to open it (`AdbError::FeatureRequired`).

---

## Links

A value may hold a link to another one, of its table or of any other: a foreign key, `FKey<T>`,
where `T` is the type of the value that it leads to.
The link finds that value wherever it was moved, and whatever name its table took:

```rust
use arbordb::{data::AValue, AData, ArborDb, FKey};

#[derive(AData)]
struct User {
    name: String,
}

#[derive(AData)]
#[arbor(index(name = "by_owner", columns(owner)))]
struct Dog {
    name:  String,
    owner: FKey<User>,
    vet:   Option<FKey<User>>,
}

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let users = db.open_table("users")?;
    let dogs = db.open_table("dogs")?;
    dogs.create_indexes::<Dog>("*")?;

    let w = users.write()?;
    w.store("bob", &User { name: String::from("Bob") })?;
    let bob = w.link("bob")?.expect("the user was just stored");
    w.commit()?;

    let w = dogs.write()?;
    w.store("rex", &Dog { name: String::from("Rex"), owner: bob.clone(), vet: None })?;
    w.commit()?;

    // From one value to the other, whatever the table of the transaction.
    let r = dogs.read()?;
    let rex: Dog = r.load("rex")?.expect("the dog was just stored");
    assert_eq!(r.follow(&rex.owner)?.name, "Bob");

    // Each read takes a link in place of a path, as to load one field alone.
    assert_eq!(r.get_as::<String>(&rex.owner, "name")?.as_deref(), Some("Bob"));

    // And back: an index finds the values that hold a link.
    for dog in r.find::<Dog>("by_owner", &[bob.to_scalar()])? {
        println!("{}", dog.name);
    }

    Ok(())
}
```

- **Where a link comes from.** `link` makes one of the file at a path, or of that of a [key](#keys):
  it answers `None` where nothing is there, and fails for a directory, which holds no value (`AdbError::CannotAccess`).
  The type of the link is that of the field which takes it, or the one that you write: `let bob: FKey<User>`.
- **It lasts as long as its value,** through a move, a `store` over that value, or a [rename](#tables) of its table.
  Once the value is removed, or its table deleted, the link is dead for good:
  it never leads to what takes the place of either.
- **Each read takes it in place of a path,** as it takes a [key](#keys), but whichever table it leads to:
  `get` reads one field of the value, `fetch` opens an accessor over it, and `exists` tells whether it is still there.
- **A dead link fails once it is followed** (`AdbError::LinkedValueNotFound`), and not before:
  neither the write that stores a link, nor the removal of a value, checks anything.
  Any other read finds nothing by it: `load` answers `None`, and `exists` `false`,
  but one that needs something there, as an `ls` or an export does, fails as well.
  To know whether a value is still linked to before you remove it, ask an index such as `by_owner`.
- **To follow a link is to load its value.** On a [protected database](#permissions--integrity),
  it asks for the same rights, and under [`entry-timestamps`](#entry-timestamps), it makes the same access.
  It loads that value alone: each link that this one holds is for you to follow in turn.
- **A link may load another type:** `rex.owner.cast::<Named>()` is the same link to a struct `Named`,
  which has only some of the fields of a `User`. An `FKey` with no type loads a `Value`, whatever stands there.
  The type counts for `follow` alone: a `load` is told its own.
- **Each transaction finds what a link leads to in the version that it reads.** A snapshot finds each table
  as it stood when the snapshot began. A write transaction finds its own table as it has left it so far,
  and any other as the last commit left it.
- **A write takes a path alone:** `path_of` tells that of what a link leads to, as it does for a key.
  It fails for a link to another table (`AdbError::CannotAccess`), which the transaction does not write,
  and where the path would lead to something else.
- **A copy holds the links of what it was made of:** they lead to the same values,
  even where the `cp` of a directory copies these values too.
- **Its text** is `fkey:<table>:<UUID>`: a link prints so, `FKey::from_str` reads it,
  and [an export](#json--yaml-export) shows it. What stands there for the table never changes: it is the name
  that the table was created under, or a number (`$table-3`) where another one had been renamed or deleted before.
  `store_serde_value` stores a link as this text, which an index finds as a `Scalar::Str`, and not by the link.

The first commit that stores a link records that the database requires the `foreign-keys` feature:
ArborDb 1.0, which would take the link for damage, refuses to open it from then on (`AdbError::FeatureRequired`).

---

## Rooted views

`txn.rooted(root)` returns a view that interprets every path relative to a fixed root,
and scopes index queries to that subtree: the scope given to one (`under`), and the paths that it returns,
are relative to the root too. So is a path that starts with a `/`: none leads out of the view. Views nest.
By a [key](#keys) or a [link](#links), a view finds what stands at its root, or below it, and nothing else:
a link to another table leads to nothing there.
It makes links to what it finds, and follows none, since a link may lead out of it: its transaction does.

```rust
# use arbordb::ArborDb;
# fn main() -> arbordb::AdbResult<()> {
# let db = ArborDb::create_in_memory()?;
# let table = db.open_table("t")?;
let r = table.read()?;
let alice = r.rooted("users/alice")?;
let age: Option<i64> = alice.get_as("", "age")?; // reads users/alice's `age`
# let _ = age;
# Ok(())
# }
```

---

## JSON / YAML export

ArborDb renders a stored value — or an in-memory `Value` subtree — to **JSON or YAML** with a hand-written,
dependency-free writer (no `serde_json` / `serde_yaml`, mirroring the bespoke value codec).
It is **read-only and one-directional**: there is no import path, and no cargo feature is required.

The `JsonExporter` / `YamlExporter` traits are implemented for the transactions and their rooted views,
which render the `Value` stored at an `APath`, that of an `AKey`, or the one that an `FKey` leads to
(a directory has no value of its own, so it is refused),
and for `Value`, which renders the in-memory subtree at a `VPath`. Object fields come out in sorted order;
JSON takes an optional indent (`None` compact, `Some(n)` pretty). Scalars with no native JSON/YAML form take a
textual one — Base64 for raw bytes, ISO 8601 / RFC 3339 for dates and times, decimal seconds for a duration,
what an address prints (`[::1]:80`), `fkey:<table>:<UUID>` for a [link](#links), `null` for a non-finite float.

```rust
use std::collections::BTreeMap;

use arbordb::{data::Scalar, export::{JsonExporter, YamlExporter}, ArborDb, Value};

fn main() -> arbordb::AdbResult<()> {
    let db = ArborDb::create_in_memory()?;
    let table = db.open_table("people")?;

    let w = table.write()?;
    w.store_value(
        "users/alice",
        &Value::Node(BTreeMap::from([
            (String::from("name"), Value::Leaf(Scalar::Str(String::from("Alice")))),
            (String::from("age"),  Value::Leaf(Scalar::U32(30))),
        ])),
    )?;
    w.commit()?;

    let r = table.read()?;

    // Compact JSON, pretty JSON, and YAML for the value stored at an access path.
    assert_eq!(r.export_to_json("users/alice", None)?, r#"{"age":30,"name":"Alice"}"#);
    println!("{}", r.export_to_json("users/alice", Some(2))?);
    print!("{}", r.export_to_yaml("users/alice")?);

    // An in-memory `Value` renders a subtree navigated by a `VPath`.
    let value = r.load_value("users/alice")?.unwrap();
    assert_eq!(value.export_to_json("name", None)?, r#""Alice""#);
    Ok(())
}
```

See [`examples/export.rs`](crates/arbordb/examples/export.rs).

---

## Entry timestamps

With the `entry-timestamps` feature,
every file and directory carries `created` / `modified` / `accessed` datetimes (POSIX ctime/mtime/atime style).
They live **out-of-band** in a reserved side table,
so the data-table format is unchanged — a binary built *without* the feature opens the same database
and simply ignores them. Access times are **deferred**: a read buffers the time in memory,
and it becomes durable on the next committed write or an explicit `flush_access_times()`,
so a read burst never turns into a write burst.
A read of a file's value or of a directory's listing is an access, by its path, by its key or by a [link](#links),
even through `cp`, which reads its source:
the copy records one of each file and directory it reads, those it read before a failure included.
An index query records one of each value that it loads, or whose columns it returns (`run_entries`).
A write records none, nor does a read of a kind, of the times or of an ACL,
nor a query of keys, of paths, or of their number, nor `key_of`, `path_of` or `link`.
A read-only handle — on a database opened read-only, or, under `permissions`, the guest of a protected database —
records no access time on a read, and `flush_access_times` refuses it (`AdbError::PermissionDenied`),
as `Table::write` does: it leaves no trace of its reads in the file.

```rust
let r = table.read()?;
if let Some(times) = r.times("users/alice")? {
    println!("created {}, modified {}", times.created(), times.modified());
}
```

See [`examples/timestamps.rs`](crates/arbordb/examples/timestamps.rs).

---

## Permissions & integrity

The `permissions` feature (which turns on `entry-timestamps`) adds user/password authentication,
per-a-node access control, and tamper detection. A database starts unprotected;
`change_password` on an unprotected handle **promotes** it — minting the master user, a per-user keyring, 
a random database integrity key, and an Ed25519 signing keypair — and authenticates the caller as master.

- **Authentication.** Passwords are never stored.
  The database secrets (the integrity key `K`
  and the private signing seed) are wrapped together (XChaCha20-Poly1305)
  under an Argon2id key derived from each user's password; authenticating *is* unwrapping them,
  so a wrong password fails the AEAD tag.
  `open_with_authentication(path, user, password)` opens and authenticates in one step;
  opening a protected database without credentials, through `open` or `create`, yields a read-only **guest**
  (`is_readonly` reports whether a handle can write).
  A file that the process may not write opens read-only, for a user as for the guest,
  so that guests read a database published on a read-only mount or medium.
- **Access control.** Every a-node has an owner, any number of groups, and a single *graded* right —
  `None` ⊂ `Access` ⊂ `Modify` ⊂ `Delete` — for its owner, for each of its groups, and for everyone else.
  `Access` reads a file / lists a directory / traverses a directory (there is no separate `walk` right),
  whether the read takes a path, a [key](#keys) or a [link](#links);
  `Modify` adds overwriting a value or an ACL and adding/removing/renaming directory children;
  `Delete` adds removing the a-node (a cascade needs `Delete` on every descendant). A caller in several of an a-node's
  groups gets the strongest grade any of them is granted. Read a class's grade with `get_acl(path, class)`
  (`class` being `AclClass::{User, Group(name), Other}`) and set it with `set_acl(path, class, rights)`;
  `add_group` / `del_group` manage which groups an a-node is in, and `owner` / `groups` report its identity.
  Changing an ACL needs `Modify` on the a-node — there is no separate admin right.
  The **master user** bypasses all ACLs;
  the **master group** administers users and groups (without bypassing value ACLs);
  only the master user and the master group register, drop, check or repair an index,
  which spans the values of every owner (see [Secondary indexes](#secondary-indexes)),
  [rename or delete a table](#tables), which holds them, and [compact the file](#the-size-of-the-file);
  the **guest** is strictly read-only (it may only `Access`):
  `Table::write` and the calls that manage the tables and their indexes refuse it (`AdbError::PermissionDenied`),
  as `compact` and `flush_access_times` do, and its reads record no access time.
- **Integrity.** Every value carries two tamper tags over the same bytes — the value *and* its ACL:
  a keyed BLAKE3 MAC an authenticated reader verifies (fast, unforgeable without `K`),
  and an Ed25519 signature a keyless **guest** verifies with the public key (stored in the clear).
  So even an unauthenticated read detects a value edited by a program that bypasses ArborDb to touch the raw file,
  returning `AdbError::Tampered`; only an authenticated user holds the private seed,
  so only it can seal (write) a value.
  The user/group store carries a MAC bound to a monotonic epoch *and* the public key,
  catching rollback or a key swap at authentication.
  It binds as well the names of the tables, once one was [renamed](#tables), which a guest verifies by a signature:
  a guest alone misses names put back as they stood earlier, or erased altogether.
  Writes verify before they trust or re-seal,
  so tampering cannot be laundered into a fresh valid tag. One limit: a guest holds no secret,
  so on its own it cannot detect an attacker that swaps the public key
  *and* re-signs a value — its check then covers only accidental corruption and naive tampering,
  while an authenticated user is covered fully. **A default guest read is therefore not trustworthy.**
  To read as a guest safely, save the public key while the database is trusted (`db.pubkey()?.write_key(path)`)
  and later **pin** it with `with_pubkey`, so verification uses the trusted key instead of the stored one
  and a swap is caught (`PublicKey` is also `AData` / `AValue` / Serde,
  so it can be stored or transmitted however you like).
  Pinning is optional: a database that never exports its key is still fully write-protected (a guest cannot write),
  but its guest reads should be treated as untrusted — reading as a guest is recommended only with a pinned key.
- **Administration.** `add_user` / `add_group` / `rename_user` / `rename_group` / `assign_user_to_group`
  / `remove_user` (cascades the values it owns, which leave the indexes)
  / `remove_group` (unassigns it and strips it from every ACL, then seals again each a-node it strips,
  which it verifies first);
  per-a-node `chown` / `set_acl` / `add_group` / `del_group` / `get_acl` / `owner` / `groups`.
  Each change reaches the handles already open on the database, and the tables they opened, at their next transaction:
  a handle loses a group that its user leaves, gains one it joins,
  and reports the new name of its user (`current_user`). Once its user is removed,
  each call that acts as that user fails (`AdbError::PermissionDenied`), and the handle is read-only,
  though it may still authenticate as another user (`with_authentication`).
  A handle kept across the promotion of its database acts as its guest.
  A transaction keeps the principal it began with,
  and a change of password leaves the other handles of the user as they are,
  as a process keeps running once its user changed its password.
- **Parallel sealing.** A write transaction seals the a-nodes it writes when it commits, not as it writes them:
  the ACL of each lands at once, but both its tags wait for the commit,
  which seals an a-node written several times only once, over its final value and ACL.
  The `parallel` feature spreads a batch of seals across threads.
  A commit seals in batches the values its transaction stored, copied or edited, and the directories it changed;
  a promotion seals every a-node written before it, one batch per table,
  and the removal of a group each a-node whose ACL named it.
  On a 16-core machine, a transaction storing or copying a thousand values runs more than twice as fast,
  and a commit of a thousand edits, like a promotion of ten thousand values, about 3× faster.
  A batch of fewer than 32 seals stays on the calling thread.
  Each batch runs on threads of its own rather than on a pool shared with the application,
  whose writers, waiting on the write lock, could otherwise keep it from ever running.
- **Checks remembered per transaction.** A write transaction, like a read transaction,
  remembers for its whole life each a-node whose integrity it verified and the strongest right it was granted on each:
  editing, overwriting or reading many values under one directory verifies that directory once, not on every operation,
  so the cost of an operation stays flat however many values the directory holds.
  `fetch_mut` checks the path to the value as a read does, when it opens its accessor,
  and that accessor reads and writes without walking the path again,
  until the transaction relinks an a-node or changes an ACL.
  Each read through it checks `Access` on the value, as a `load` does, and each write checks `Modify`.
  What a write transaction changes, it forgets: an ACL it sets is enforced on every later operation of it,
  through an accessor opened before the change too. A fresh transaction remembers nothing,
  so a blob altered at rest is caught by its first read.

A binary built *without* `permissions` refuses to open a protected database (`AdbError::DatabaseProtected`);
one built without `entry-timestamps` opens a timestamped database and ignores the timestamps.

See [`examples/permissions.rs`](crates/arbordb/examples/permissions.rs).

---

## Values of another type

The types of an application change from one version to the next, and the values that it stored stay as they are.
A `load`, or a read through an accessor, that finds a value of another type fails,
and its error tells what stands there:

| Error                       | What the read finds                                                                      |
|-----------------------------|------------------------------------------------------------------------------------------|
| `AdbError::UnexpectedNode`  | a vnode of another kind: a list in place of a map, say, or a scalar in place of a struct |
| `AdbError::TypeMismatch`    | a scalar of another type                                                                 |
| `AdbError::PathNotFound`    | nothing: an object lacks the field, or a list ends before the element                    |
| `AdbError::UnexpectedKey`   | an entry of a map whose name is that of no key: `abc`, where the keys are integers       |
| `AdbError::VariantNotFound` | a value that no variant of the enum takes, told with its tag, if it has one              |
| `AdbError::Conversion`      | what the `try_from` of the type refuses, or a time or a `usize` that the platform lacks  |

All but `TypeMismatch` and `Conversion` name the path at which the value parts from the type, as in
`unexpected vnode at 'pages[1]/size': expected object, found list`.
A type that tells how many elements its list holds — a tuple, an array, a positional struct, or a tuple variant —
fails so on a longer one, at the first element past its own:
`unexpected vnode at 'range[2]': expected the end of the list, found leaf`.

A field added to a type is missing from the values stored before. It loads all the same if it is an `Option`,
if it has a `default`, or if it holds a struct whose own fields may all be missing.
In a positional struct, [it comes after the others](#positional-structs).
A field that is no longer an `Option` finds a scalar where a `None` was stored: the `Null` that stands for it.

The value is sound: another error, `AdbError::Corrupt`, tells of damage.
So is one that `AdbError::TooDeep` refuses, nested deeper than [the limit](#the-data-model) of the database.

---

## When a database fails

An open that fails tells why, and so does a call that the file of the database fails later.
Your application acts on the variant of the error, whatever its text, which changes with the language of the system:

| Error                         | What happened to the database                     | What to do                      |
|-------------------------------|---------------------------------------------------|---------------------------------|
| `AdbError::AlreadyOpen`       | this program, or another one, has it open         | wait, then open it again        |
| `AdbError::Io`                | the system failed an access to its file           | create the file, free some room |
| `AdbError::NotADatabase`      | its file is empty, or of another kind             | choose another file             |
| `AdbError::SchemaMismatch`    | a later release, or a wider platform, wrote it    | open it there                   |
| `AdbError::FeatureRequired`   | it needs a feature that this build lacks          | turn it on, or upgrade ArborDb  |
| `AdbError::DatabaseProtected` | it needs the feature `permissions`                | turn it on                      |
| `AdbError::RepairRequired`    | a program left it open, this one may not write it | open it once with that right    |
| `AdbError::Corrupt`           | its file is damaged, or was cut short             | restore a backup                |
| `AdbError::ReopenRequired`    | an earlier failure stopped it                     | drop its handles, open it again |

`AdbError::Io` holds the error of the system, whose `kind()` tells a missing file from a refused access or a full disk:

```rust
use std::{io::ErrorKind, path::Path, thread, time::Duration};

use arbordb::{AdbError, AdbResult, ArborDb};

/// Opens the database at `path`, once no other program has it open, or returns `None` where there is none.
fn open_in_turn(path: &Path) -> AdbResult<Option<ArborDb>> {
    loop {
        match ArborDb::open(path) {
            Err(AdbError::AlreadyOpen) => thread::sleep(Duration::from_millis(100)),
            Err(AdbError::Io(error)) if error.kind() == ErrorKind::NotFound => return Ok(None),
            opened => return opened.map(Some),
        }
    }
}
```

**A failure of the file stops a database that is open.** A full disk, say, fails the commit that needs more room,
then each call that needs the file, whatever room the disk has again: a read too, unless it finds all in memory.
Drop every handle, table and transaction, then open the database again: it holds every commit that succeeded,
but may lack the last ones made with `Durability::None`, as after a crash.
The one that failed may be there too, whole: look for what it wrote before you make it again.

---

## Corrupted files

A read ends with a value or an error, never with the process, whatever the bytes that the entries of a file hold:
a disk may have changed them, and an application may open a file that anyone made.
`AdbError::Corrupt` stands for those that cannot be decoded.

- **Checked as they are read.** An ordinary open checks no entry.
  A read trusts no count and no offset that it finds in one: the memory that it takes, and the time,
  grow no faster than the size of the entries that it reads.
- **An accessor checks what it reads.** It may read a sound field of a value that is corrupted elsewhere.
  Once its reads have taken several times the bytes of the value, it checks the whole of it,
  and each of its reads fails from then on where the value is corrupted.
- **Directories that make no tree** — one that holds itself, or two that hold the same one —
  are listed and read a step at a time, but nothing goes down the whole of them:
  an `rm`, a `cp`, or the creation, the check or the repair of an index whose pattern does fails, and changes nothing.
  So does `path_of` where they do not lead to what has the key.
- **As deep as your application allows.** A read goes no deeper into a value, sound or not,
  than [the limit](#the-data-model) that your application sets: the stack of its thread must hold it.
- **What still decodes goes unnoticed:** another letter in a text, or another number.
  Under `permissions`, each a-node is sealed, and any change of it is detected (`AdbError::Tampered`).

This holds for the entries of ArborDb. The pages in which the storage engine keeps them are the engine's to check:
a damaged one is an `AdbError::Corrupt` too, as is a file that was cut short. But no error tells of two cases:

- the engine may panic on a damaged page, or even end the process;
- a program that stops with the database open leaves a file to repair: where a page of the last commit is damaged too,
  the repair takes that commit for an interrupted one, and goes back to the one before.

---

## Dates and times

A value holds the dates and the times of [`jiff`](https://crates.io/crates/jiff), and those of the standard library,
to the nanosecond. Each is one scalar, which the indexes order as time does:

| Type                    | `Scalar`      | What it is                                                               |
|-------------------------|---------------|--------------------------------------------------------------------------|
| `jiff::civil::Date`     | `Date`        | a calendar date, with no time zone, from the year -9999 to the year 9999 |
| `jiff::civil::Time`     | `Time`        | a time of the day, with no time zone                                     |
| `jiff::Timestamp`       | `DateTime`    | an instant, up to 30 December 9999, 22:00 UTC                            |
| `std::time::SystemTime` | `SystemTime`  | an instant, of any year that the platform holds                          |
| `jiff::SignedDuration`  | `Duration`    | a length of time, which may be negative                                  |
| `std::time::Duration`   | `StdDuration` | a length of time, which is never negative                                |

To name those of `jiff`, depend on `jiff` 1.x yourself.

**Those of the standard library stand apart,** since each holds times that `jiff` does not:
a `SystemTime` never loads as a `Timestamp`, nor a `Duration` as a `SignedDuration`, nor the other way round
(`AdbError::TypeMismatch`).
A store takes any of them, but a load of a `SystemTime` needs a platform that holds it (`AdbError::Conversion`):
those of Windows begin in 1601, and count by 100 nanoseconds, where the last two digits of a finer one are lost.

ArborDb 1.0 took its dates and its times from `chrono`, which is no longer maintained, and stored them in the same form:
a value that it stored loads as the types above, but for what `jiff` does not hold.
That is a year past 9999 or before -9999, a leap second (`23:59:60`), or an instant past the last `Timestamp`,
such as `9999-12-31T23:59:59Z`, which often stands for "never".
A read of one fails (`AdbError::Corrupt`), while the other fields of its value still read.

---

## Big numbers

The optional `bignum` features add arbitrary-precision `BigInt`, fixed-precision `BigFloat`,
and rational `BigRational` support. Each type can be stored either as a native `Scalar` variant (`*-as-scalar`)
or as composite data via a `Bytes` leaf (`*-as-data`); the index encoding orders them correctly,
including across byte-length and sign boundaries.

---

## 32 and 64 bits

ArborDb stores a `usize` as a `u64`, and an `isize` as an `i64`, whatever the platform.
One of 32 bits, such as WASI, holds the smaller ones alone, and never takes a larger one for another number:

- **A database created on 64 bits opens on 64 bits alone.** It records the platform that created it,
  and a program of 32 bits refuses it (`AdbError::SchemaMismatch`).
- **A database created on 32 bits opens on both,** whatever a program of 64 bits stores there since:
  to share one between the two, create it on 32 bits. One of ArborDb 1.0, which records nothing, opens on both too.
- **An integer too large for the platform fails to load** as a `usize` or an `isize` (`AdbError::Conversion`).
  It still loads as a `u64` or an `i64`.
- **An index too large for the platform leads to no element,** as any other past the end of its list.

---

## Databases of ArborDb 1.0

This release opens a database that ArborDb 1.0 created, and reads and writes there as in a new one,
but for two kinds of values: a few [dates](#dates-and-times) that 1.0 stored no longer read,
and a value that it nested past the limit of your database reads [down to that limit](#the-data-model) alone.
The database keeps its format, so that 1.0 may open it again, unless it comes to hold what 1.0 would not keep right,
such as a new index, a [renamed table](#tables), a [link](#links),
or a duration, a time or an address [of the standard library](#types-of-the-standard-library):
it then records what it requires, and 1.0 refuses it (`AdbError::FeatureRequired`).

A new database is of a later format, which ArborDb 1.0 refuses to open (`AdbError::SchemaMismatch`):

- **A [key](#keys) leads to its path at once,** since the entry of each file, and of each directory,
  records which one holds it: in a database of 1.0, a pass over the whole table finds that path.
- **A value takes less room,** since its objects share the names of their fields, where each has its own in one of 1.0:
  a list of a thousand structs of five numbers takes 50 KB, rather than 160.

Once you have upgraded, [check the indexes](#check-and-repair) that 1.0 maintained.

---

## Cargo features

| Feature              | Pulls in                                                                                 | Effect                                                                                                                                |
|----------------------|------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------------------------------|
| `derive`             | `arbordb-derive`                                                                         | `#[derive(AData)]` and the `#[arbor(...)]` attributes                                                                                 |
| `parallel`           | nothing                                                                                  | with `permissions`, seal what a commit writes and a promotion's back-fill across threads                                              |
| `serde`              | `serde`                                                                                  | `Serialize` / `Deserialize` for public types and `Value`; `store_serde_value` / `load_serde_value` (straight to/from the value codec) |
| `entry-timestamps`   | nothing                                                                                  | per-a-node `created` / `modified` / `accessed` datetimes (out-of-band, ignorable)                                                     |
| `permissions`        | `entry-timestamps`, `argon2`, `chacha20poly1305`, `blake3`, `ed25519-dalek`, `getrandom` | user/password auth, per-a-node ACLs, MAC + signature tamper detection                                                                 |
| `bignum`             | both umbrellas below                                                                     | every big-number type, as scalar **and** data                                                                                         |
| `bignum-as-scalar`   | the three `*-as-scalar`                                                                  | big-number `Scalar` variants + `AValue`                                                                                               |
| `bignum-as-data`     | the three `*-as-data`                                                                    | big-number `AData` impls (a `Bytes` leaf when not also a scalar)                                                                      |
| `bigint-as-scalar`   | the matching `num-*` crate                                                               | one type as a `Scalar`                                                                                                                |
| `bigfloat-as-scalar` | the matching `num-*` crate                                                               | one type as a `Scalar`                                                                                                                |
| `rational-as-scalar` | the matching `num-*` crate                                                               | one type as a `Scalar`                                                                                                                |
| `bigint-as-data`     | the matching `num-*` crate                                                               | one type as `AData`                                                                                                                   |
| `bigfloat-as-data`   | the matching `num-*` crate                                                               | one type as `AData`                                                                                                                   |
| `rational-as-data`   | the matching `num-*` crate                                                               | one type as `AData`                                                                                                                   |

Nothing is on by default.

Reach the derive through its feature, rather than depend on `arbordb-derive` yourself:
the code that it writes names hidden items of `arbordb`, which change from one release to the next,
so each release of `arbordb` requires the derive at its own version, and at no other.

---

## Transactions & concurrency

- `table.read()` opens a snapshot-consistent read transaction; many may run concurrently
  with each other and with a writer.
- `table.write()` opens the single active write transaction; changes are visible to that transaction immediately
  and become durable — and visible to new readers — only on `commit()`. Dropping it discards them.
- A transaction keeps its database open for as long as it lives, as a handle does: a function may hand out a snapshot,
  and a thread read on, once every `ArborDb` and every `Table` of the database is dropped.
  The last of them all to be dropped closes the database, whose file is locked until then.
- A commit returns once its writes are on the disk, which takes most of the time of a small one.
  With `table.write()?.with_durability(Durability::None)`, it does not wait for that:
  a crash may then lose the last commits, but never damages the database.
  It suits data that can be built again, and a database in memory, which no crash spares.
  Each such commit leaves about 40 bytes in memory until the next durable one,
  so a process that makes millions of them should make a durable one from time to time, such as one in a thousand.
- A write transaction reads with the same methods as a read transaction, over its own uncommitted state.
  It never uses the caches, yet copies no more than a reader: each read borrows the entries it walks in place,
  so a partial read stays flat as the value grows, and only `fetch` copies the entry its accessor keeps.
  A mutable accessor from `fetch_mut` reads the same way, and a structural write through it that changes nothing —
  a container already in place, a vnode put in place of an equal one, a removal of nothing — writes nothing.
- A mutable accessor from `fetch_mut` works on the file that its path names when each of its operations runs,
  whatever the transaction stores, removes or moves beside it.
  Once no file is there — removed, or moved away —, each read and each write through it fails,
  with `AdbError::ValueNotFound`, as `fetch_mut` answers `None` for a missing file: no write recreates the file.
  A write that the value has no room for — through a leaf, or a container of the other kind, or past the end of a list —
  writes nothing, and fails with `AdbError::UnexpectedNode` or `AdbError::IndexOutOfRange`.
- Index maintenance is bracketed around every mutation, so a whole-value replace is safe even under unique indexes.
  A mutation refused before it changes anything, for a right its principal lacks or a write its value has no room for,
  leaves every entity indexed as it was.
  One that a unique index refuses once applied — a `store`, a `cp`, a `mv` or a write through a mutable accessor —
  is taken back whole, with the entries it took out: it writes nothing, and fails with `AdbError::UniqueViolation`.
  Each operation of a mutable accessor is one mutation, whatever the shape of the value it stores:
  a `MapMut::insert`, a `SetMut::insert`, an `OptMut::set`, a `DocumentMut::set`, an `IntervalMut::set`,
  a `TaggedMut::set` or a `SeqMut::push` puts the whole value in place, in one write,
  so that a refused one leaves the value as it was, and the index sees no state halfway through it.
  So does `access::store`, which stores a value through the writer of an accessor of the caller's own:
  `AData::store` through that writer makes one mutation per vnode it writes, each judged alone.

---

## The size of the file

The space of a value that is removed, or replaced, stays in the file, for later writes to fill,
and a bulk load leaves some free too: the file seldom gets shorter on its own.
`compact` packs what the file holds at the start of it, gives the space that this frees back to the system,
and returns whether the file is now shorter.
Call it after a bulk load or a large deletion, or before a copy of the file:

```rust
let w = table.write()?;
w.rm("drafts")?;
w.commit()?;

let shorter = db.compact()?;
```

Once 50 000 values of some 200 bytes are loaded,
`compact` takes their file from 36 MB down to 15 in a tenth of a second;
once four of five of them are removed, it takes it from 71 MB down to 6.

- **It needs the database to itself.** While a transaction is open, a snapshot or a write,
  it fails (`AdbError::TransactionInProgress`), and changes nothing: it waits for none of them to end.
  The handles and the tables may stay open, and a transaction that would begin meanwhile waits for its end:
  some milliseconds for a small file, and seconds for one of several gigabytes.
- **It may need room on the disk.** A large deletion leaves free space enough in the file for the compaction to work in.
  Where there is little, as after a bulk load, the file first grows, to about twice its length at most.
  On a disk that has no room for it, the call fails and loses nothing,
  but the database refuses every write [until it is opened again](#when-a-database-fails).
- **It suits a database that is then read more than it is written.** A compact file has hardly any free space,
  so that one of the next writes may double its length, as happens each time that the file is full.
- A process that ends in the middle of a compaction loses nothing.
  Once the call returns, each commit made before it is on the disk, even with `Durability::None`.
- A database in memory has no file, and gives no memory back: the call returns `false`.

---

## Benchmarks

ArborDb is measured against the databases in its own class — typed, indexed document stores
(**native_db**, its predecessor **StratoDb**, **PoloDB**) — and against the bare key-value engines it is
built on or compared to (**redb** + `bincode`/`rkyv`, **sled**, **fjall**, **persy**, **jammdb**, **canopydb**,
**heed**/LMDB). Every backend runs the *same* operations on the *same* record with the same harness.
The short version: **among document stores ArborDb leads, or is level with the leader, on nearly every operation.
It reads a whole record as fast as the engine it is built on,
and beats the bare engines outright the moment a read is partial.**

The record shared by every backend:

```rust
struct User { name: String, age: u32, email: String, score: i64, active: bool }
```

### The headline — partial reads don't scale with the value

This is the design's whole point. A value is one blob with offset tables, so reaching **one field** or **one
list element** is a jump straight to it (an O(log n) field lookup, an O(1) element jump) that reads it in
place. A flat-blob store has no partial decode: to read one field it must deserialize the *whole* record. So
ArborDb stays **flat as the value grows** while the flat blob grows linearly.

**Read one field of an *N*-field record** (`wide`):

| Fields in record | ArborDb    | redb + bincode | StratoDb |
|------------------|------------|----------------|----------|
| 8                | **389 ns** | 1.04 µs        | 1.51 µs  |
| 32               | **397 ns** | 1.86 µs        | 1.54 µs  |
| 128              | **405 ns** | 5.92 µs        | 1.69 µs  |

**Read one element of an *N*-element list** (`lists`, one `Vec` field):

| List length | ArborDb     | StratoDb | redb + bincode |
|-------------|-------------|----------|----------------|
| 256         | **399 ns**  | 1.82 µs  | 10.2 µs        |
| 1 024       | **397 ns**  | 2.13 µs  | 36.2 µs        |
| 10 240      | **1.05 µs** | 4.67 µs  | 347 µs         |

ArborDb's cost barely moves across a 40× range of data, while decoding the whole blob costs more
the bigger the value gets — **about 14× behind at 128 fields, and over 300× behind at 10 240 list elements**.
Its one step, at 10 240 elements, is that of an entry too large for the cache,
which each read takes from the engine's page instead (see [Warm and cold reads](#warm-and-cold-reads)).
(`redb + rkyv`, also zero-copy, jumps in place too but must first copy the whole unaligned engine blob into an
aligned buffer on every read, where ArborDb reads the bytes where they lie — the engine's page, or its cached copy
of a small value — so it lands between ArborDb and `redb + bincode`.)

### Warm and cold reads

Each table caches the paths it has resolved and the entries it has read up to a size limit — by default 64 KiB per
entry, 32 MiB in all — and the commit of any write transaction, to any table, empties those caches. A read is
**warm** when the cache already holds what it needs: the same value read again with no commit in between. It is
**cold** on the first read of a value after a commit: it walks the path's directories again and reads each entry
from the engine's page, copying it into the cache if it is within the limit. A larger entry is never cached: every
read of one, warm or cold, borrows the engine's page in place. Nothing is ever decoded, so a partial read stays flat
as the value grows; a cold one adds the engine lookups the cache saves, plus the copy of each entry it caches — a
cost that grows with the entry up to the limit, and stops there.

A read that needs only the kind of an a-node — `kind`, `exists`, and each child of an `ls` —
takes it from the tag at the head of the entry, then caches that kind alone until the next commit, never the entry:
a cold listing copies none of the children, however large they are,
and leaves the entry cache to the values actually read.
On a protected database, `kind` and `exists` still read the whole entry, to check its integrity tag.

A write transaction reads its own uncommitted state, which no cache holds:
each of its reads walks the path again and borrows every entry in place from the engine's page, copying none of them.
A mutable accessor from `fetch_mut` reads the same way, but takes its file by the key `fetch_mut` resolved:
it walks the path again only once a relink or an ACL change in the transaction may have changed what it reaches.

The in-repo benches time all four — warm on a long-lived snapshot, cold on a new snapshot right after a commit,
through a long-lived write transaction, and through a mutable accessor opened on it
(in-memory, `cargo bench -p arbordb --bench scaling -- read_one`):

| List length | Entry size | Warm   | Cold    | Write txn | Mutable accessor |
|-------------|------------|--------|---------|-----------|------------------|
| 16          | 0.2 KiB    | 112 ns | 1.21 µs | 763 ns    | 634 ns           |
| 256         | 2.8 KiB    | 112 ns | 1.26 µs | 765 ns    | 634 ns           |
| 4 096       | 44 KiB     | 112 ns | 2.28 µs | 840 ns    | 674 ns           |
| 8 192       | 96 KiB     | 167 ns | 1.24 µs | 836 ns    | 672 ns           |

Within the limit, a warm read stays flat and the cold one pays for the copy;
past it, the cold read stays flat and every warm one pays for the engine lookup instead.
A read through a write transaction stays flat at every size: it pays for the engine lookups, but never for a copy.
So does a read through a mutable accessor, which spares the walk of the path as well.
On the `User` record (`cargo bench -p arbordb --features derive --bench reads -- get_one_field`),
one field reads in 139 ns warm, 348 ns on a new snapshot with warm caches, 2.70 µs cold —
a cold read that also copies the `users` directory its path walks through (2 000 children, 54 KiB),
sparing the next reads of other users an engine lookup — and 1.14 µs through a write transaction,
which reads that directory in place. Every comparison table in this README measures warm reads:
each backend reads the same value in a loop, with no commit in between.

Listing those 2 000 users (`cargo bench -p arbordb --features derive --bench reads -- ls`)
takes 101 µs warm, 525 µs cold and 466 µs through a write transaction:
a cold listing reads each child's tag in place, as a write transaction does, and caches its kind,
which spares the next listings an engine lookup per child.

Both bounds of the entry cache are set per database, through `ArborDb::builder()`:
a higher limit trades slower first reads for faster later ones, and a limit of `0` turns the entry cache off.

```rust
# use arbordb::ArborDb;
# fn main() -> arbordb::AdbResult<()> {
let db = ArborDb::builder()
    .blob_cache_max_entry_size(256 * 1024) // cache entries of up to 256 KiB…
    .blob_cache_size(128 * 1024 * 1024) // …within 128 MiB per table
    .create_in_memory()?;
# let _ = db;
# Ok(())
# }
```

### Among document stores, ArborDb leads

The `typed` axis runs every redb-backed layer **in-memory**, isolating what each typed layer adds over the raw
engine (one `User` record):

| Operation                        | ArborDb     | StratoDb | native_db   | raw redb + bincode\* |
|----------------------------------|-------------|----------|-------------|----------------------|
| `get` (read + full decode)       | **626 ns**  | 876 ns   | 1.05 µs     | 650 ns               |
| `insert`                         | **8.58 µs** | 19.3 µs  | 16.2 µs     | 6.50 µs              |
| `update_score` (one field)       | **9.44 µs** | 17.7 µs  | 17.1 µs     | 6.70 µs              |
| `remove`                         | 11.5 µs     | 15.8 µs  | **11.2 µs** | 7.00 µs              |
| `bulk_insert` (1 000 in one txn) | **2.28 ms** | 2.32 ms  | 5.76 ms     | 325 µs               |

\* raw redb is the bare engine ArborDb is built on, with no typed / indexed / document layer — the *floor*,
not a competing product.

ArborDb's full-decode read is **level with that of the raw engine**, and beats native_db by 1.7× and StratoDb by 1.4×.
Its `bulk_insert` is **2.5× faster than native_db**, the closest similar project, and level with StratoDb.
An `insert` or an `update_score` takes about half the time of either, and a `remove` is level with native_db:
these three commit with no durability, which neither of the two others offers,
and ArborDb is behind both at its default one (see [How to read these numbers](#how-to-read-these-numbers)).

### Partial writes — the same-width leaf patch

Overwriting a scalar with one of the same byte width patches the blob's bytes **in place** — no decode, no
re-encode —, as `update_score` does above with a fixed-width `i64`. This is a *targeted* win: a variable-width or
structural edit re-encodes the one blob, so updating one element of a large packed list trades write cost for
the read speed above — a deliberate design tradeoff, not a free lunch.

### Secondary-index queries

The `indexed` axis, in-memory, on a 1 000-row dataset:

| Query                           | ArborDb | native_db | StratoDb | redb hand-rolled\* |
|---------------------------------|---------|-----------|----------|--------------------|
| `find_by_age` (point, 10 hits)  | 5.96 µs | 5.99 µs   | 9.48 µs  | 3.38 µs            |
| `find_by_email` (point, 1 hit)  | 2.28 µs | 2.42 µs   | 2.91 µs  | 1.06 µs            |
| `scan_by_age_desc` (1 000 rows) | 373 µs  | 385 µs    | 746 µs   | 230 µs             |

\* a secondary index maintained by hand directly on redb — no query abstraction; the floor.

ArborDb **matches native_db** on all three (within ~6 %), and beats StratoDb by up to 2×.

### How to read these numbers

- **They are indicative medians from a single machine.** Treat the *ratios* and the *scaling shape*
  (flat vs linear) as the durable signal, not the absolute times.
- **Reads are measured warm.** Every backend reads the same value repeatedly with no commit in between; see
  [Warm and cold reads](#warm-and-cold-reads) for a read right after a commit.
- **Every table is measured in memory,** so that no disk hides the rest:
  a durable commit to a file takes about half a millisecond on this machine, nearly all of it to flush its writes.
- **ArborDb and raw redb commit with `Durability::None`,** which suits a database that no crash spares.
  StratoDb and native_db have no such setting: each of their commits also writes down what only a crash would call for.
  ArborDb does so too at its default durability, and takes about 16 µs more for each commit,
  which puts it behind them: an `insert`, an `update_score` or a `remove` then takes 25 to 28 µs.
- **Compare within a table.** Each has records and operations of its own.
- **The bulk-insert cost is ~O(N²) by design.** Inserting N files under one directory re-links each into that
  directory's blob, which grows; this is a real property of the filesystem model, not a harness artifact.

---

## Project status

| Area                                                                        | State |
|-----------------------------------------------------------------------------|:-----:|
| Core store (virtual FS, zero-copy value codec, paths, transactions, caches) |   ✅   |
| `AData` trait, accessors, container types                                   |   ✅   |
| `#[derive(AData)]` + the full `#[arbor(...)]` attribute set                 |   ✅   |
| Secondary indexes (composite, unique, ordered, back-filled, queryable)      |   ✅   |
| Links between values, across tables (`FKey`)                                |   ✅   |
| Big-number scalar/data feature matrix (`bignum`)                            |   ✅   |
| Rooted views                                                                |   ✅   |
| Dynamic `Value` document type                                               |   ✅   |
| Entry timestamps (`entry-timestamps`)                                       |   ✅   |
| Permissions, ACLs, MAC + signature integrity (`permissions`)                |   ✅   |
| Documentation, runnable examples                                            |   ✅   |
| Criterion benchmark suite                                                   |   ✅   |
| Continuous integration                                                      |   ✅   |
| JSON / YAML export (read-only)                                              |   ✅   |

ArborDb has reached its 1.0 milestone:
every capability marked ✅ is implemented and tested, and the public API and on-disk format are stable.
A release opens the [databases of those before it](#databases-of-arbordb-10).
Release 1.0.0 is on crates.io. The next one, 2.1, is not there yet: depend on it by git until it lands.

---

## License

Licensed under the [MIT License](LICENSE).


[Crates.io]: https://img.shields.io/crates/v/arbordb?style=for-the-badge
[CircleCI]: https://img.shields.io/circleci/build/github/corebreaker/arbordb/main?style=for-the-badge
[Coverage Status]: https://img.shields.io/coveralls/github/corebreaker/arbordb/main?style=for-the-badge
[Docs.rs]: https://img.shields.io/docsrs/arbordb?style=for-the-badge
