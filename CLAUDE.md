# CLAUDE.md — ArborDb developer guide

## Language

All communication with the user, in the conversation, is in **French**.
Code, identifiers, comments, doc-strings, commit messages, and test names stay in **English**,
and so does everything written on GitHub: issues, pull requests, reviews, and every comment on them,
the review bot's progress comment included.

---

## Project overview

ArborDb is a typed, transactional, indexed document store written in Rust, layered over **redb** (kept fully opaque —
no redb type ever surfaces in the public API).
It is the successor to StratoDb (`W:\projects\development\rust\stratodb`, https://github.com/corebreaker/stratodb).

**The core idea.** Each stored value is **one `Value`** (a dynamic tree of objects, lists and scalar leaves)
serialized into a **single blob in one redb entry**, navigated **zero-copy** by a dedicated codec —
ArborDb's own "rkyv", written to exploit redb's copy-on-write B-trees and borrow the page bytes directly.
This is the deliberate departure from StratoDb, which fully *shredded* every scalar into its own keyed node.

Repository: https://github.com/corebreaker/arbordb

---

## Workspace layout

```
arbordb/
├── Cargo.toml                  workspace root (resolver = 3, edition = 2024)
├── .rustfmt.toml               nightly-only fmt config (see Style section)
├── crates/
│   ├── arbordb/                runtime crate
│   │   ├── src/
│   │   ├── tests/
│   │   ├── examples/           runnable examples
│   │   ├── benches/            criterion benches (common/ fixtures + one file per feature area)
│   │   └── Cargo.toml
│   └── derive/                 proc-macro crate arbordb-derive (#[derive(AData)]) — lands in phase 2
```

The workspace is `members = ["crates/*"]`. The out-of-tree benchmark-comparison tool
(`support/`, currently git-ignored) is deferred to the very end of the project.

---

## Build and test — the full gate

Run these before every commit. All must be green:

```sh
cargo test --all-features --all-targets          # tests (lib + integration + benches in test mode)
cargo test --all-features --doc                  # doctests (--all-targets skips them)
RUSTFLAGS="--cfg arbordb_format_1" cargo test -p arbordb --all-features --lib --tests   # tests — databases of format 1
cargo clippy --all-targets -- -D warnings        # lint — default features
cargo clippy --all-targets --features derive -- -D warnings   # lint — with derive (once it exists)
RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps   # docs — public items
RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps --document-private-items   # docs — private items
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items   # docs — private items, default features
cargo +nightly fmt --check                        # formatter (nightly ONLY)
cargo +nightly rustc -p arbordb --lib --all-features -- \
    -Zunstable-options --extern priv:redb -D exported-private-dependencies   # no type of redb in the public API
```

Big-number spot-check (once bignum lands): `--all-features` turns every `*-as-scalar` on,
which compiles out the `*-as-data`-only path;
exercise it with `cargo test -p arbordb --features bignum-as-data` and the matching clippy.

**Rust version.** The workspace requires Rust 1.100 (`rust-version`), the one that the CI runs:
what a later one adds waits until the requirement rises, and the images of the CI with it.
A later compiler may word an error otherwise, where a case of `tests/ui` records its text:
such a case then asks for its error in a way that both versions report alike, rather than record the words of one.

**32 bits.** The CI runs the tests on a platform of 32 bits too, where a `usize` is half as wide.
A change to how a number becomes a `usize`, or to what a file records of one, calls for that run before its push:
`cargo test -p arbordb --all-features --lib --tests --target i686-unknown-linux-gnu`,
in the image `cimg/rust` of the CI, with `gcc-multilib` installed, and the target added.

Before a release, one more, which asks crates.io (the CI runs it too):
`cargo test --all-features --test releases -- --ignored` checks that a project which stays on the release before
keeps the derive of that one.

Convenience scripts (`cargo do <name>`, needs `cargo-run-script`; `gc` needs `cargo-sweep`):
`fmt`, `gc`, `bench`, `bench-reports`.

---

## Code style

The style is **hand-formatted and airy**; `cargo +nightly fmt` is the only formatter (never stable `cargo fmt` —
it would silently undo alignment and struct-literal expansion). The nightly formatter expands every struct literal,
one field per line, even a short one (`struct_lit_single_line = false`, `struct_lit_width = 0`).
Rules rustfmt alone does not enforce:

- **Field alignment:** in struct/enum definitions, struct-variant literals, and constructor calls with ≥ 2 named fields,
  pad names so types/values form a column (`path:     VPath`, `expected: &'static str`).
  A literal that holds a shorthand field (`depth,`) stays unaligned: the formatter takes the padding out.
- **Statement groups:** separate logical groups with a blank line — after a guard/early-return,
  before a trailing `Ok(…)` or a final expression inside a long match arm,
  between a "header" block and a following loop.
- **Import order:** four groups, with a blank line between two of them:
  the standard library (`std`, `core`, `alloc`, `proc_macro`), the external crates,
  the crates of the project (`arbordb`, `arbordb_derive`),
  then what is local (`crate::…`, `super::…`, a module that the file declares).
  Order within a group is semantic, not alphabetical. An import behind a `#[cfg(…)]` ends its group, after a blank line,
  and a `pub use` stays where it is. rustfmt cannot hold these groups: `tests/imports.rs` does.
- **One concept per file.** Large modules become a directory + `mod.rs` that only declares sub-mods and re-exports.
- **Doc-comments:** `//!` on every file; `///` on every public item and every enum/struct field.
  Comments in code only when the *why* is non-obvious.
- **Error type:** `AdbError` / `AdbResult<T>` everywhere (never `anyhow`, never raw `Box<dyn Error>`).
- **Features:** one `cfg_select!` where the features choose between expressions or statements,
  rather than an attribute on each, whose conditions would have to exclude one another.
- **Patterns in tests:** `assert_matches!(value, pattern)`, from `std`, never `assert!(matches!(…))`:
  it prints the value that does not match, so its message, if any, tells the case alone.
  A value with no `Debug` is dropped first: `assert_matches!(db.open_table("").map(drop), Err(…))`.
- **Benches:** a database in memory, each write of which commits with `Durability::None` (`begin_write`):
  the engine writes down, at each durable commit, what only a crash would call for, and none of it outlives the process.

---

## Commit messages

Each paragraph is **one physical line**; blank lines separate paragraphs. No column wrapping (no 72-char margin).
Subject line is the first paragraph; optional body follows after a blank line.

---

## Bug issues

A bug is filed, and fixed, by the rule it breaks, so that a fix leaves no neighbor behind it:

- **One issue per rule, not per case.** Its title states the rule that the defect breaks;
  its body lists every case (a checklist), the cases left alone on purpose, and the fixes for the whole class.
- **Sweep before the fix.** A fix starts by listing and reproducing every case of its rule, and completes the issue;
  one PR then fixes the class, through one central check where it can (a table of attributes × shapes in the derive,
  one validation of `IndexDef`), which leaves no neighbor.
- **A case found on the way** goes into the current PR when it breaks the same rule,
  else into the open issue of its rule (search the open issues, and read their bodies, first):
  a new issue only for a new rule, swept before it is filed.
- **What a rule leaves alone is decided once,** and written down (in its issue, the docs or this file),
  so that no later sweep files it again.
- **Reproduce every suspicion before judging it,** on `main`, after reading the README and the tests:
  a suspicion dismissed unchecked once hid a serious bug (#59).

---

## Architecture — locked decisions

**Storage model — a virtual filesystem of Dir/File nodes.** A table is a tree of **directories** and **files**,
each a redb entry keyed by an opaque `AKey`. A *file* is one `Value` serialized as the zero-copy codec blob;
a *directory* is a blob holding a name-sorted `Name→AKey` map of its children (read zero-copy).
The root is `AKey::ROOT`. A file's value is never shredded — it is one blob. redb stays fully opaque.

**On-disk formats.** A database keeps the format that it was created with.
`engine::Format` has one implementation for each, which the open picks, and no other code asks which one it is.
In format 2, that of the new databases, each entry records its parent, the directory that holds its a-node:
a read goes so from a key up to the root. In format 1, that of ArborDb 1.0, none does,
and a pass over the table finds the way. `--cfg arbordb_format_1` has the tests create databases of format 1,
and `tests/databases` holds two that ArborDb 1.0.0 wrote.
Format 2 also has the metadata record the platform that creates the database,
by how many bits a `usize` has there (`engine/platform.rs`).
A program of 32 bits refuses to open a database created on 64 (`SchemaMismatch`), never the reverse.
Nothing changes that record: a database created on 32 bits opens on both, whichever platform writes there since,
and so does one of format 1, which records nothing.
Each format tells too in which version of their layout it writes the values (`Format::value_layout`):
the first one in format 1, for ArborDb 1.0.0 to read them, and the second one in format 2.
A read takes both, in any database, and a value takes the version of its database each time it is encoded.

**Tables — an identifier and a name.** In the file, a table keeps for life the name that it was created under,
its identifier: the engine holds the table by it, and the keys of `$inodes`, the index registry and the seals name it.
So `rename_table` writes one record of `$metadata` (`tables::TableNames`), and no row of a table.
No identifier is given twice, so that nothing that still tells of a deleted table ever leads to another one:
once a table was renamed or deleted, each new one takes a number (`$table-<n>`),
and the database requires `table-names`, a feature ArborDb 1.0.0 lacks.
Until then, it records nothing of all this, and holds, to the byte, what it would hold without it.
Whatever the file records of a table so takes its identifier,
and whatever an application reads, an error included, its name: `TableState` holds both, and `TableRef` lends them.
A `Table` holds the `Binding` of the name that it was opened on, which leads to the table that has the name,
or to the first one that takes it, and to that one alone from then on.
Under `permissions`, only an administrator renames or deletes a table (`Principal::require_table_manager`),
but any user who may write creates one. The names are sealed (`perm::store::seal_table_names`):
the control MAC binds them for a user, and a signature for the guest, which verifies them as it opens a table.

**Links between values.** An `FKey<T>` leads to one value of its database: it holds the identifier of a table,
and the `AKey` of a file there. It is stored as one scalar (`Scalar::FKey`), which the column of an index reads,
and has one text (`fkey:<identifier>:<UUID>`), in an export, in Serde and as the key of a map.
Its type `T`, which `follow` loads, is recorded nowhere.
The links that a thread makes share the identifier of the last tables that they lead to (`tables::TableId`):
one takes the room of a key and of a pointer, and a load of many of them makes no allocation for each.
Nothing checks a link before it is followed, neither a store nor a removal:
a dead one fails then (`LinkedValueNotFound`), and never leads to another value,
since no identifier is given twice, and no key.
Each read takes a link in place of a path, as it takes a key, and goes to the table that the link leads to:
`read_at` of its transaction finds that table, and hands the read an `At`, which tells it what to look for there.
So it asks for the same rights, and records the same access, as the read by the path does; `follow` is such a `load`.
By a dead link, it answers as by a dead key, and only one that needs something there fails, as `follow` does.
Through a view, a link leads to what stands at the root of the view, or below it, alone,
and one to another table leads to nothing.
`path_of` fails for a link to another table (`CannotAccess`): a write would take the path for one of its own table.
A transaction goes by a link in the version that it reads, whatever the table.
So a snapshot holds its state in two parts (`txn/snapshot/`): what its tables share (`SnapshotState`),
and what it keeps of each (`TableReads`). Each read borrows both in a `SnapshotTable`,
over which the primitives are written once, as a read of a writer goes through an `OwnState`.
It is a type, and no trait that each transaction implements: a program that uses the library
would compile again all that is written over one, and take half as long again to build.
A `WriteTxn` reads its own table alone in what it wrote: the engine would create any other that it opened.
It goes by a link to another one in a snapshot of the last commit (`WriteTxn::committed`), begun at the first such read:
it reads there through the caches of that table, which is no table that it writes,
and the version stays the latest one for as long as the transaction holds the write lock.

**Keys & paths — three distinct notions:**
- `AKey` — opaque 16-byte identity of a file or directory node,
  **stable across renames and moves** (a `mv` relinks a name; the key is unchanged).
  Never a `Scalar` or a node inside a file's value.
  Each read takes one, or a link to it, in place of a path (`IntoLocation`), and a write takes a path alone.
  A read by a key asks for the rights on the whole path of the a-node, and fails where one is missing,
  rather than find nothing, which would pass for a dead key.
- `APath` — a filesystem-like access path (names only, no list index).
  It resolves by walking the directory tree from `AKey::ROOT`
  (load parent dir blob → binary-search the name → child `AKey` → repeat), amortized by the caches.
  Its text may start with a `/`, which changes nothing; that of a `VPath` may not, which tells the two apart.
  `IndexDef::new` takes it out of a pattern, so that the registry never records it: ArborDb 1.0.0 cannot parse it.
- `VPath` — an intra-value path (`Name` + `Index [i]` segments) that navigates WITHIN a file's `Value` to a `Scalar`.
  It is the successor to StratoDb's `SPath`.
  `child_name` takes `.` and `..` for steps; a map reaches each entry at its key whole, through `child_key`,
  `.` and `..` included (see the invariant on keys below).
  Past 16 segments, it shares those of the path that it goes on from, rather than copy them (`path/steps.rs`),
  and remembers where its vnode stands (see the invariant on what depth costs below).

**Filesystem API + caching.** Public ops `ls` /
`mv` (relink, identity preserved; to another directory, it writes the entry again for its parent) /
`cp` (deep copy under fresh AKeys) / `mkdir` / `rm` (cascade), plus value ops `store` / `load` / `get` / `kind`.
A per-table `PathCache` — a path LRU (`APath → AKey`),
a blob LRU (`AKey →` a private `Arc<[u8]>` copy of an entry within a size limit:
by default ≤ 64 KiB each and 32 MiB per table, counting a fixed bookkeeping cost per entry,
both set through `ArborDb::builder()`) and a kind LRU (`AKey → EntryKind`) — amortizes resolution and hot reads,
kept coherent by a DB-wide generation counter + a version lock (StratoDb-style).
Each LRU holds a **single** generation: a commit bumps the generation and retires every table's caches at once,
and a snapshot older than the caches neither reads nor fills them.
A miss (or a larger entry) borrows the redb page in place for the span of the read (`engine::EntryBlob`).
A read that needs nothing but a kind — `kind`, `exists`, each child of an `ls` —
reads the entry's tag in place on a miss and caches the kind alone: a listing never copies a child into the blob cache.
Writers never use the caches:
each read through a `WriteTxn` runs over an `OwnState` (`txn/own_state.rs`) that opens the data table once for its span
and borrows the pages in place too,
except for the entries the write-back cache holds (a buffered file is shared, a buffered directory encoded).

**The codec (ArborDb's own "rkyv").**
`Value` (`Node(BTreeMap)` / `List(Vec)` / `Leaf(Scalar)`) ⟷ a byte blob laid out with offset tables:
a leaf is a scalar; a list tells where each of its elements stands (O(1) element jump);
an object tells, in the order of the names, where the name and the vnode of each field stand.
An `ArchivedValue<'a>` borrows the entry bytes — the redb page, or the cached copy of a small entry —
and reads scalars in place — no decode into an owned tree,
no alignment requirement (all reads are explicit `from_be_bytes` over unaligned slices).
Every blob is written through one `NodeEncoder`, whatever it comes from (a `Value`, a `Tree`, a typed value,
a Serde one): the children of a container before it, the root last, and no vnode deeper than the database takes a value,
where no read of it would go (see the invariant on the depth of a value below).
A text, or bytes, of a typed value or of a Serde one goes there from where it stands
(`NodeEncoder::text`, `bytes`): a `Scalar` would take a copy of it first.

The layout has two versions (`codec::Layout`), and each vnode tells its own by its first byte.
In the first one, that of ArborDb 1.0.0, each object holds the names of its fields, and each position takes 4 bytes.
In the second one:
- **objects that have the same fields share one list of them,** whatever writes the two, a struct, a map
  or a Serde value: each tells where that list stands. A list holds its names,
  or borrows those that stand already, where that takes fewer bytes. `codec/shared.rs` finds both again;
- a list of 62 fields at most holds a print of each name, one byte long, by which a read finds its own
  (`codec/fields.rs`), and a longer one, most often that of a map, is searched by halves;
- each number takes 1 to 4 bytes, as many for all those of a container (`codec/numbers.rs`),
  and a leaf tells its scalar in its first byte (`codec/leaf.rs`).

**Flows.** *Read:* APath → (walk dirs, cache-amortized) `AKey` →
borrowed file blob (the redb page, or the cached copy of a small entry) → `ArchivedValue` →
an `ArborXxx` accessor whose `get()` methods walk the bytes zero-copy → `Scalar`/typed field.
An `ArborXxxMut` accessor from `fetch_mut` reads the same way, borrowing its transaction's own entry for each read.
It follows its `APath`, not the `AKey` it was opened on: once no file is there (removed, moved away),
each of its reads and writes fails with `ValueNotFound`, and none recreates the file.
*Write:* `store(apath, &T)` has `AData::encode_node` write the value into one blob,
writes the file node and links it into its parent directory.
The scalars, the containers and the derived types write their bytes straight away.
By default, `encode_node` drives `AData::store` into a builder in memory, then encodes what it built
(`data::encode_built`).
In a derived type, what only a `Writer` takes is built so, and that alone:
a field that a function of the user's own stores (`store_with`, `with`), or a flattened type written by hand.
The struct that holds it, or the payload of the variant, tells its parts to a `data::Parts`,
in the order of its `store`, and that one writes the bytes of them all once they have come.
A function may go anywhere in that container, from which its path starts:
where it asks for a part told before its own, all those are built, and it finds there what `store` would have left.
`tests/functions_of_fields.rs` compares what it is answered, and what is stored, with what a `MemTree` gives.
A packed struct, whose fields no reference may point at, and an untagged newtype variant, which no container holds,
are built whole where one of their parts is flattened, or stored by a function.
`tests/written_bytes.rs` holds the two ways to the same bytes, and tells which parts are built:
a new form of the derive goes there.
A struct stored as an object tells its fields in one place (`AFlatten::tell_parts`, hidden),
for its `store` and for whatever flattens it, and for its `encode_node` where it holds such a part.
The crate of the user compiles this code, once for each variant,
so one that holds nothing takes a single call of the library (`encode_unit`, `encode_tag`),
and so does one that holds a single value under external tagging (`AData::encode_variant`).
A struct that leaves none of its fields out gives their names in one constant (`NodeEncoder::object_named`),
whose address tells the encoder the list of fields that the last struct of that type took.
The builder (a new `MemTree`, over a `Tree`) refuses a write the value has no room for,
and one that would replace a vnode an earlier write placed
(a container, or a leaf: a second scalar there is `NodeWrittenTwice`):
the store then fails, and writes nothing, rather than drop what other fields wrote.
The derive refuses at compile time two fields of a struct or of a struct variant stored at one name
— a field of a flattened struct included, at any depth, through the names its `AFlatten` impl declares —,
a field or an element of an internally tagged variant stored at the name of the tag,
whether the variant holds it or flattens a struct that does, an adjacent `content` named like the `tag`,
and an alias at the name of another field of its object, or of the tag, through the aliases `AFlatten` declares too:
where its field is missing, the field would load that value as its own.
It refuses as well an alias at a name that its field reads before it, which would read nothing else:
the name at which the field is stored, or an alias given to it before (`fields::aliases_apart`).
It refuses two variants of an enum that take one tag, as the tag that one stores or as an alias (`enums/tags.rs`),
under any tagging but `untagged`, the catch-all `other` included: the tag that a value holds loads one variant alone.
It refuses there as well an alias at a tag that its own variant takes already, which would load nothing else.
It refuses as well a name that a path cannot carry as one name (`path_name`): the empty name, `.` and `..`,
or one with a `/`, a `[` or a `]`, given to a field (`rename`, `alias`), as a `tag` or a `content`,
or to a variant under external tagging, which stores the variant at the name of its tag:
`child_name` takes `.` and `..` for steps, and the text of a path, as the index registry records it,
reads the others as no name, as two names, or as a list index.
A field of a struct variant takes the attributes of a field of a struct; an element of a tuple variant,
or a field of a `positional` struct, stored at its position among those stored there,
takes all but `rename`, `alias` and `flatten`, and `skip_store_if` only as the last one stored.
An attribute that does nothing where it is written fails to compile, pointing at its key (`attr::table`):
one that the expansion of that shape never reads, as the `tag` of a struct, the `rename_all` of an untagged enum,
or the `alias` of a field that `skip` leaves out, or one that only repeats what another one there already does,
as `skip_load` beside `skip`. It would compile, and read as one that applies, a path to no function included.
The table is a `match` on the key and on the shape of each site: a type, a variant, a field or an element.
No arm catches a key, or a shape, that it does not name, but those that hold whatever the other is:
a new attribute, or a new shape, needs its cells before the derive compiles, and a UI case of each refusal
(under `tests/ui/unused`, but for those that `delegated`, `elements` and `skipped` hold).
It leaves alone what the expansion reads, though it may change nothing (listed in `attr::table`,
with a test of each in `tests/unused_attributes.rs`): an attribute that states what the derive does without it,
one that waits for what it applies to (a `content` where every variant is a unit),
a `default` that the type of its field makes useless (a bare one on an `Option`), and an empty `#[arbor()]`.
Two fields may share an alias, for a field that the two replace, and a variant of an untagged enum may stand
after one that takes its values: the first that loads wins, as in Serde.
A type stored as another one (`from` / `into` / `try_from`) takes no other attribute but `bound`,
and its variants and fields take none: the other type is stored and loaded in its place.
A type, a variant, a field, an element and an `index(...)` take each key once, a flag included,
but `alias` and `index(...)`, each of which adds a name to load from or an index:
a key given twice fails to compile (`attr::keys::Keys`), where a parser would keep the last value alone.
A partial write that overwrites a scalar with one of the same byte width patches the blob's bytes in place
(no decode, no re-encode); any other partial write re-encodes and rewrites the file blob,
unless it would change nothing (a container already in place, a vnode put in place of an equal one,
a removal of nothing), and then writes nothing.
A partial write the value has no room for (through a leaf or a container of the other kind, past the end of a list)
fails with `UnexpectedNode` or `IndexOutOfRange` (`Value::try_set_value`), and writes nothing.
The large zero-copy win remains on reads.

**Typed model reused from StratoDb (rename `S→A`, `Strato→Arbor`).** `Scalar` (+ the bignum feature matrix), `Value`,
`AValue` (was `SValue`), `AData` (was `SData`), the entire `arbordb-derive` macro with all `#[arbor(...)]` attributes,
the containers (`Leaf`/`Seq`/`Map`/`Opt`/`Bytes`), the accessors (`ArborXxx`/`ArborXxxMut`/`ArborXxxDesc`),
`ARef`/`AMut`/`AIdentifiable`/`AIndexed`, `NodeKind`. The `Reader`/`Writer` traits are reused,
but their internal node locator changes from `Skey` to an **offset into the blob** (`NodeRef`) —
since an `AKey` does not address a scalar.
The accessor exposes the `VPath` of its vnode (`AIdentifiable`), and no `AKey`: `key_of` tells that of its file.

**Types of the standard library.** Each is stored as its shape alone: a collection as a list, a map as an object,
a pointer or a wrapper (`Reverse`, `Wrapping`, `Saturating`) as what it holds, a `NonZero` as its integer,
a path as its text, `()` as a `Null` leaf.
So a field may take another type of the same shape, and load the values stored before.
A range is stored as the derive stores a struct whose fields are its bounds, and a `Result` or a `Bound`
as it stores an enum with external tagging. Each does all that such a type does:
`tests/ranges.rs` and `tests/tagged.rs` compare them, to the byte.
So a change of what the derive makes of such a type goes into `data/ranges.rs`, or into `data/tagged.rs`, as well.
A path that is not UTF-8 has no text, and its store is refused (`NotUtf8`), with nothing written:
so a path is no `AValue`, whose `to_scalar` never fails.
Two that hold the same are stored as the same bytes, whatever their hashers: a set from its least element,
a heap from its greatest, a map in the order of the names of its keys.
A key has one name (`AMapKey`), where alone a look-up finds its entry:
a `load` refuses any other, as `07` for the key 7 (`UnexpectedKey`).
A `Box`, an `Rc` and an `Arc` have the constants of a type stored as another one,
since what they hold may hold them in turn (E0391): a column of an index goes through one of them at most.
A wrapper, as a `Cow`, holds its value in place, which cannot hold it in turn: it has the constants of that value.

**Parts of any type.** A `Scalar` and a `Value` are `AData`, for a part whose type is known only once the program runs.
A `Value` is stored as what it holds, so a field may become one, and load the values stored before.
It loads by one read of the whole vnode, `Reader::value_at`, which goes through its bytes once.
By default, that read looks for each vnode below at its own path: a reader that wraps another one passes it on.
An `AKey` is no `AData`, on purpose: it reads a `Null` leaf as `AKey::ROOT`,
so a field of that type would load a `None` stored before as the key of the root, with no error.
Nor does it tell its table, where a link does.
A `Value` is no `AFlatten` either: its `store` would take the place of the object that its parent writes into.

**Dates and times.** They are those of `jiff`, whose types stand in the public API
(`Scalar`, `AValue`, `NodeTimestamps`): a new major of `jiff` makes one of ArborDb.
`time.rs` alone turns them into the parts that storage and the index keys hold,
which are those that ArborDb 1.0 wrote from `chrono`, to the byte, and into the texts of an export and of Serde,
which are its own but for a year before 0 (`-000044-03-15`) and a duration of zero (`PT0S`).
What `chrono` held and `jiff` does not (a year past 9999, a leap second) fails to be read (`Corrupt`),
and is never rounded to what `jiff` holds: a write would then take out the index entry of the rounded value,
and leave that of the stored one behind.

A `Duration`, a `SystemTime` and the addresses of the standard library have scalars of their own
(`data/standard.rs`), since `jiff` does not hold each of these times: no store refuses one.
So no type of `jiff` loads from them, nor they from a scalar of `jiff`, whatever it holds (`TypeMismatch`).
A `SystemTime` is stored as its nanoseconds since 1970, which hold that of any platform.
One that the platform of a reader lacks fails to load there (`Conversion`), and stays in the file as it is.
Windows counts by 100 nanoseconds: a load drops the last two digits there,
where the index holds them, since it reads the scalar.
An `IpAddr` and a `SocketAddr` are stored as the address that they hold, and load from either version of it.

**Index model (later phase).** Named, composite (ordered columns), per-column ASC/DESC, optional uniqueness,
order-preserving key encoding, pattern scope, query builder, back-fill — as in StratoDb,
but a scope is a pattern over APaths, a column is a `VPath` into each value,
and an index entry's entity identity is the value's `AKey`.
A table registers one index per name: the derive refuses two `index(...)` of one name on a type,
and `create_indexes` / `ensure_indexes` refuse (`SchemaMismatch`) an `AIndexed` impl written by hand that declares two,
before they register any of its indexes (`index::declared_indexes`).
They register every index of the type, then back-fill those they registered, in one write transaction
(`Table::register_all`; `delete_indexes` drops them in one too, `Table::unregister`):
a failure on one of them registers none, nor records the requirements of any.
Both refuse a read-only handle (`PermissionDenied`) before anything else, as `Table::write` does
(`Table::require_writer`): a guest, or any handle on a database opened read-only, registers and drops no index.
Under `permissions`, only the master user and the members of the master group register or drop an index,
which spans the values of every owner: `register_all` and `unregister` refuse any other user (`PermissionDenied`)
at the first index they would register or drop (`Principal::require_index_manager`), before any back-fill or purge,
and their transaction, dropped, takes back what it wrote.
A call that changes no index (an identical definition, an index that `ensure` finds, a name that no index takes)
succeeds for any user, so that an application may create its indexes at each start, whoever it authenticates as.
A unique index still judges every entity of its pattern, whoever may read it:
where its pattern spans what a user may write and what it may not read,
its `UniqueViolation` tells that user which values are taken, as the README and the `index` module docs warn.
A column of a derived index names a field that the struct stores at its name, or at its position (`positional`),
or, through the fields that lead to it, one of a struct further down (`order.id`):
the derive refuses one that `skip` or `skip_store` never stores, and one that ends on a flattened field,
since the index would hold every entity under `Null`.
It refuses as well one whose type is never stored as a scalar other than `Null`, which the index would read as `Null`.
It asks each `AData` type how its `store` writes a value (`AData::STORED`, hidden, a `data::Stored`):
a derived struct tells its fields, and where it stores each, as a range does its bounds (`period.start`),
so that a column goes through no other type;
a list, a tuple, an array, a map, a `Result`, a `Bound` and a derived enum,
but an untagged one whose newtype variant may be a scalar,
tell `Container`, as a new container type must, or a column on it would compile, and read `Null` alone;
a scalar, a `Value`, and a type written by hand, tell nothing (`Any`, the default), and may so end a column.
An `Option` and a type stored as another one tell what the type they store does.
The latter takes it through `AData::STORED_OR_DELEGATED` (hidden), which looks into no type stored as another one:
the type it is stored as may hold it in turn, bare in an untagged enum, or in a field of a struct,
and two constants that read each other fail to compile (E0391).
So a column goes through one such type at most.
Each column is checked in a constant of its own: a free one for a type that is not generic,
an inline one in `index_defs` for a generic one, evaluated once its parameters are known (`cargo build`);
a field that `with` or `store_with` stores tells nothing, since its function may store anything.
It reads the field there, else at the first of the aliases present from which the field loads, as `load` does,
and so each field on the way (`Stored::paths`): with an alias `purchase` on `order`,
it reads `order/id`, `order`, then `purchase/id`, since a `load` that finds a vnode at `order` looks at no other name.
It carries these paths as aliases (`IndexColumn::of_field`), and the registry records them,
which makes the database require `index-column-aliases`, a feature ArborDb 1.0.0 lacks.
It never reads the field's `default`, which `load` falls back to where the value misses the field:
a value stored before the field existed, or whose field `skip_store_if` left out, is indexed under `Null`,
so that a unique index, whose `Null`s are distinct by default, holds any number of them, as it does `None`s,
where the default would make them collide.
Each column of an index reads a path of its own: the derive refuses one that names the field of an earlier column,
whatever their directions (`distinct_columns`), and `create_index` refuses (`SchemaMismatch`)
an `IndexDef` built by hand with two columns at one path, whatever their aliases (`IndexDef::check_distinct_columns`):
wherever a vnode stands there, the later column would order nothing, and only key each entry by its value again.
An index has one column at least: the derive refuses an empty `columns()`, and `create_index` refuses (`SchemaMismatch`)
an `IndexDef` built by hand with none (`IndexDef::check_has_columns`),
which would key every entity by no value: a unique one would admit a single entity of its pattern.
The registry records the path of each column, and each of its aliases, as its text:
`create_index` refuses (`InvalidPath`) a column of an `IndexDef` built by hand that would not read back as itself
(`IndexDef::check_recordable`), as a name that `child_name` keeps whole, or a key `.` or `..` of a map,
which the path of its entry holds, though its text cannot carry it.
An index has no part that reads nothing, whatever the values of its table.
`create_index` refuses (`InvalidPath`, `IndexDef::check_pattern`) a pattern that can select no value:
the empty one, since no value is ever stored at the root, or one with a segment `.` or `..`,
which a path resolves, and never holds as a name.
It refuses (`SchemaMismatch`, `IndexDef::check_aliases`) an alias that its column would never read:
a vnode stands at a path that the column reads before it wherever one stands at the alias (`VPath::stands_wherever`).
`Pattern::parse` takes both patterns all the same, since every mutation parses the pattern of each index of its table:
a refusal there would fail every write on a table that holds such an index, which ArborDb 1.0.0 took.
The name of an index is any text, which is never read as a path.
Every check of a definition, a new one included, runs from `IndexDef::validate` (`index/definitions/validation.rs`),
before the registry registers anything: an index registered already is never validated, and stays until it is deleted.

**Check and repair of an index.** `check_index` and `check_indexes` compare the rows of an index
with the entries that the data implies (`index/check/`), found as its back-fill finds them:
by the walk of its pattern (`Pattern::walk`), and by `maintenance::physical_entry`.
So what an index holds is told in one place, and a repair leaves what `create_index` would build.
`PhysicalEntry::held_at` tells the row that holds an entry: a new form of entry goes there.
The legacy form of 1.0.0 is no damage, nor is a row with no names, though a repair writes both anew.
A check reads one snapshot, whatever its principal may read, checks no seal, and records no access time.
`repair_index` writes the differences alone, or every row of an index that holds no names, in one transaction,
and keeps the id and the definition of the index.
It refuses a unique index of which several entities hold one key (`SharedKeys`, with the report), and changes nothing.
Both require an index manager (`Principal::require_index_manager`) before they look for the index:
a report names entities that a user may not read.
The tests make each kind of damage through redb, since no operation is meant to (`tests/index_check.rs`).

**Rows of an index.** The key of a row orders an entity by its columns, and is read back (`index/ordered`):
a new scalar needs a decoder beside its encoder.
Its value tells the names that the wildcards of the pattern take on the way to the entity,
and whether that one holds a value (`index/row.rs`): a query so tells the keys, the paths, the columns or the number
of what it finds, and loads none of it (`txn/query/search.rs`).
Each new index does so, and makes the database require `index-entry-names`, a feature ArborDb 1.0.0 lacks.
One that 1.0.0 registered holds no names (`IndexEntry::holds_names`):
a query walks down its pattern for them, until a repair writes its rows anew.
However it runs, a query finds what its principal may `load` at its path, and no other value.
No row carries a seal: on a protected database, a query resolves the path of each entity that it tells,
even where it tells the key alone, and reads the columns in the value, once verified.

**Ranges and limits.** A query reads one block of the rows of its index (`index/span.rs`),
in the order of its results, and stops at its limit.
A range keeps to the type of its bounds, even on a side that it leaves open:
`ordered::reach` tells which tags begin the encodings of a type, so a scalar that takes several tags goes there,
and so do several scalars that one type holds, as an address of either version, which one range goes through.
A limit counts what the query returns alone, and nothing that it leaves out:
a directory, an entity out of its scope, closed to its principal, or gone.
So a new way to run a query tells `Search::each_match` how many entities it took so far.

**Export (JSON/YAML).** A read-only, hand-written renderer (the `export` module — no external JSON/YAML crate,
mirroring the hand-rolled codec) turns a stored value into text.
The `JsonExporter` / `YamlExporter` traits (each generic over its path type)
are implemented for `ReadTxn` and `RootedRead` — which render the `Value` stored at an `APath`
(a directory is refused, since it has no value of its own) —
and for `Value`, which renders the in-memory subtree at a `VPath`.
It is export-only and one-directional; scalars with no native JSON/YAML form take a textual one
(Base64 for bytes, ISO 8601 / RFC 3339 for dates, decimal seconds for a duration, its text for an address,
`null` for a non-finite float).

**Deferred (do not implement until requested):** the benchmark-comparison tool.

---

## Roadmap

1. **Foundations** — `AdbError`/`AdbResult`, `Scalar` + byte codec, `Value` tree, `AKey`, `APath`/`VPath`/`Segment`,
   the zero-copy codec (`Value` → blob + `ArchivedValue`), `ArborDb`/`Table`/`ReadTxn`/`WriteTxn`,
   dynamic `store_value`/`load_value` round-trip on redb, `get`/`put`/`remove`/`kind`.
2. **Typed data** — `AValue`/`AData`, containers, accessors, `fetch`/`fetch_mut`/`store`/`load`,
   `#[derive(AData)]` for structs and enums, `Desc`.
3. **Derive attribute parity** (7 phases) + the **bignum** feature matrix.
4. **Secondary indexes**.
5. **Docs & polish** — rooted views, README, rustdoc, examples, cross-feature tests, benches,
   CI (CircleCI + GitHub Actions).

Deferred to the end: the benchmark-comparison tool.

---

## Key invariants to preserve

- **redb stays opaque.** Never let a `redb::` type appear in the public API,
  so that a release may take another version of redb with no change for those who use ArborDb.
  An impl of a public trait for a public type is public wherever it stands, even in a private module:
  so `AdbError` implements `From` for no error of redb, and each call to redb takes `.engine()?` instead
  (`engine::EngineResult`). A new kind of error of redb goes into `engine/errors.rs`.
  The compiler holds the rule, in nightly alone, where a dependency may be told private (`--extern priv:redb`).
  The loops that go through the rows of an index, or of a data table, read each one by reference,
  where redb left it (`index/scan.rs`, `engine/directories.rs`):
  a `?` would move it, and so copy each row, which costs a scan up to a third of its time.
  Left alone: the error that `AdbError::Engine` holds in its box, which a program that names redb may downcast.
- **An application tells what failed by a variant of `AdbError`, never by an error of redb, nor by a text.**
  `engine/errors.rs` alone translates the errors of redb on which it can act:
  `AlreadyOpen`, `Io`, which holds the error of the system, `NotADatabase`,
  `RepairRequired`, where a process that may not write the file finds it as a program that stopped left it,
  `ReopenRequired`, for each call that an earlier failure keeps from the file,
  and `Corrupt`, for a damaged page, or a file cut short, as for an entry.
  A wrong translation is worse than none: an application may restore a backup over what it is told is corrupted.
  redb takes for a damage two things that are none, and its text alone tells them apart:
  a file in a later version of its format (`SchemaMismatch`), and its own state, lost in a commit that panicked
  (`ReopenRequired`). It also makes two errors that look like those of the system:
  `InvalidData`, for a file that holds no database, and `UnexpectedEof`, for one that ends too early.
  Tests have the engine itself make each of the four, so that they fail where another version of redb does otherwise.
  What fails outside redb is told alike. A lock of ArborDb that a panic left poisoned,
  as the version lock by a commit, fails each call that needs it by a `ReopenRequired` (`AdbError::poisoned`),
  and a file that ArborDb reads or writes itself, as that of a `PublicKey`, fails by an `Io`.
  But `AdbError` has no `From<io::Error>`:
  a `?` would take a failure of any file of the application for one of its database.
  These are left alone, as an `Engine`, but for the last two, which no error tells:
  - a value of more than 3 GiB, and a table whose types are not those that ArborDb gives it;
  - a transaction that redb refuses to commit once one of its operations failed, whose own error told why;
  - a damaged page on which redb panics, or ends the process, by a second panic in a destructor;
  - one of the last commit, where a program stopped with the database open:
    the repair takes that commit for an interrupted one, and goes back to the one before.
- **`cargo +nightly fmt` only.** The `.rustfmt.toml` uses nightly-only keys that stable fmt silently ignores.
- **`AKey` addresses a node (file or directory), not a scalar.**
  Navigation inside a file's value is always by `VPath` over the `ArchivedValue`, never by key.
- **An entry records the directory that holds its a-node, wherever it goes** (format 2).
  Each entry is built with the parent that `Context::recorded_parent` tells,
  and a move to another directory has it record that one (`Context::put_in_parent`).
  A new operation that links an a-node must do so too: its key would lead nowhere otherwise,
  with every path as right as before. It goes into `tests/recorded_parents.rs`,
  which compares each entry with the directories after each kind of change.
- **Directory child maps are indexed by name, never by position.**
  A create/delete/rename rewrites only the one parent dir blob — never a cascade.
  StratoDb's dropped flat `SPath→Skey` index blew up on list-index shifts;
  ArborDb has no positional index at the FS level (lists live only inside files, addressed by `VPath`),
  so that pitfall cannot recur.
- **A key is data, never a step.** A name that the value holds, rather than the type declares — a key of a map —
  reaches its vnode through `VPath::child_key`, which keeps it whole, whatever it is.
  `child_name` takes `.` and `..` for steps, to the vnode itself and to its parent:
  through it, a `remove` at the key `..` of a map in a field would drop the whole value, and report success.
  The text of such a path reads back as another path, as it does for a name with a `/`, a `[` or a `]`:
  only the index registry, which records a column as its text, needs to refuse one (`IndexDef::check_recordable`).
- **Caches are generation-keyed; writers never use them.**
  A read snapshot's `(begin_read, generation)` is captured atomically
  against a commit's `(commit, generation bump)` via the version lock,
  so a snapshot never borrows another version's resolution.
  A commit that changes a data table or `$inodes` must go through `DbInner::commit_changing`,
  as each `commit` of `DbInner` does, which bumps the generation and retires the caches (outside the lock);
  one that skips it leaves the caches serving the pre-commit state.
- **In-memory state that a writer relies on is set before the commit, never after it.**
  The commit releases the write lock, so the next writer may begin before the line after it runs.
  The mark that the database holds an index was once set there:
  a writer that came in between maintained no index, and left the first one out of step with the data (#161).
  `DbInner::mark_has_index` now comes before the commit, as the new epoch of `DbInner::commit_principals` does.
  A commit that fails leaves them set, so a state set for nothing must cost time alone.
  Left alone: `Requirement::mark`, called after the commit that recorded a feature in the file,
  since a writer that misses it only records the same requirement again.
  What the name of a table leads to changes after the commit too, since one that fails must leave it as it was:
  the commit changes it under the version lock, which a writer takes in turn before it reads it (`DbInner::target`).
- **A handle leads to one table for as long as it lives, and none brings back a table that was deleted.**
  Each call of a `Table` finds its table through its `Binding`, under the version lock:
  `DbInner::begin_read_of` for a read, and `Table::require_writer` then `DbInner::target` for a write.
  A new one goes there too, and into `calls` of `tests/deleted_tables.rs`, which makes each one on a deleted table.
  The engine creates each table that a write transaction opens, even to read it:
  so one opens its data table through `Target::open` alone, which tells its commit to record the name of the table,
  and to lead the handles that waited for it there. A table opened otherwise would be created with no name.
- **A link leads to its value, or to nothing, whatever took the place of that value, or of its table, since.**
  It finds its table by identifier, never by name, in the version that its transaction reads (`DbInner::linked_table`):
  the `TableState` that the handles share, with its caches, or, in a snapshot older than a rename or a deletion,
  one apart, with caches of its own. `TableMap` remembers the table of each link, and forgets it as it is deleted:
  whatever takes a table from its handles goes through `HeldNames`, which takes it from the links too.
  `tests/followed_links.rs` follows links from a snapshot and from a writer of each table, after each kind of change:
  a new operation on a table, or on what holds a value, goes there.
  A new read goes through `read_at` of both transactions, and into `answers!` of `tests/keys.rs`,
  which makes each read by the path, by the key and by the link, from the table of the value and from another one.
  What a read finds by a link depends on the version that it reads alone, whatever other transactions read before:
  once a link led to a table, `DbInner::linked_table` tells it to an older snapshot too, which may not hold it.
  So a link leads to what has an entry alone, and not to the root of a table where nothing was stored,
  which a path or a key finds there all the same (`At::is_root`).
- **The commit that stores the first scalar of a kind that ArborDb 1.0.0 lacks records what the database requires.**
  That is `foreign-keys` for a link, and `standard-scalars` for a time or an address of the standard library:
  ArborDb 1.0.0 would take a sound value for a damaged one there.
  `Scalar::needs` tells which one a scalar needs, if any (`data/needs.rs`): a new kind of scalar goes there.
  Each write that puts a scalar in a value notes it once it has succeeded (`WriteTxn::note_needs`):
  the encoder tells what the scalars of a blob need (`codec::ValueBlob`), and a `Draft` those that it patched in place.
  A copy notes none, since what it copies was stored before.
  A new way to store a scalar goes there, and into `stores` of `tests/scalar_stores/mod.rs`,
  which the tests of each of these features go through.
- **A transaction keeps its database open for as long as it lives, and lets it go last.**
  The engine closes a database once its last `Arc<DbInner>` is dropped. It waits for a live writer, but for no snapshot:
  each read that one then asks of the engine fails (`DatabaseClosed`),
  and the file keeps the room of every value removed since the snapshot began.
  So a `ReadTxn` holds an `Arc<DbInner>` whatever the features, as a `WriteTxn` does, and lets it go last,
  since fields are dropped in the order of their declaration:
  it is the last field of `SnapshotState`, itself the last one of a `ReadTxn`.
  A new field that reads the snapshot, as a table that it opened does, goes before it.
  A `WriteTxn` that read by a link to another table holds such a snapshot too, which its commit drops first.
  `tests/outliving_transactions.rs` asks for no feature, and must ask for none:
  a snapshot once held its database under `entry-timestamps` alone, which every test run of the CI but one turns on.
- **The engine's database is reached through the version lock alone, and nothing waits for a transaction under it.**
  `ArborDb::compact` needs the database to itself: it holds the lock from the check of its principal to its end,
  and refuses (`TransactionInProgress`) while a transaction lives, rather than wait for it.
  So a transaction begins through `DbInner::begin_read` or `DbInner::begin_write`, and the latter lets the lock go
  before it waits for another writer, whose commit takes it.
  Left alone: a database in memory gives no memory back, since the engine's storage keeps it.
- **A change to the users, the groups or the protection reaches what depends on it before it returns.**
  Each administration commits through `ArborDb::administer`, and the promotion through `change_password`,
  with `DbInner::commit_principals`, which retires the caches, as `DbInner::commit` does,
  and first moves the database on to a new epoch of its principals, under the version lock.
  A handle, its clones and the tables they open share a `PrincipalCell` (`perm/cell.rs`),
  which loads its principal again from the `$metadata` of the first transaction that begins at a later epoch:
  a read at the epoch of its snapshot (`DbInner::begin_read`), a write once it holds the write lock
  (`PrincipalCell::within`). A transaction keeps the principal it began with.
  A call that checks its principal before `begin_write`, so that a refusal never waits for the lock,
  confirms it after; one that skips the confirmation acts as a principal that a change may have demoted, or removed.
  A change that commits through `DbInner::commit` alone reaches no handle already open.
  An administration that strips an ACL verifies each a-node, then seals it again (`remove_group`),
  and one that removes values takes them out of the indexes, as `rm` does (`remove_user`).
  A change of password moves no epoch: the other handles of the user go on as they were.
- **A protected write transaction remembers its checks; its own writes forget them.**
  A `WriteTxn`'s `CheckMemo` keeps each a-node it verified and the strongest grade granted on each, for its whole life:
  sound because it holds the write lock, so that only its own writes change what a mark covers.
  Every write of an entry or an ACL inside it must go through `Context`, which forgets the marks the write covers,
  and every relink or ACL change bumps the resolution epoch a `fetch_mut` cursor's key hint is trusted against;
  a write that bypasses them leaves a stale verification, grant or hint, and so a check skipped.
- **A read of an a-node's content is an access of it; a read of its kind, times or ACL is none, nor is a write.**
  Under `entry-timestamps`, each path that reads the value of a file or the children of a directory —
  `load`, `get`, `fetch`, `ls`, by a path, a key or a link, whatever the table that it leads to,
  a read through an accessor,
  each value that an index query recomposes, or whose columns it returns,
  each a-node of the source of a `cp` — records the access once its principal may read it,
  through a `WriteTxn` as through a `ReadTxn`: through `Grab::record_access` (`record_accesses` for a batch),
  or, inside a mutation, through `Context::record_access`, whose accesses `WriteTxn::cp` records once the copy is over,
  those it read before a failure included; a read of a kind alone records none:
  `kind`, `exists`, each child of an `ls`, a directory that an index query skips,
  a query of keys, of paths or of their number, `key_of`, `path_of` and `link`.
  A new read path that skips the record leaves `accessed` stale.
- **A read-only handle begins no write transaction, and its reads record no access time.**
  A handle is read-only (`is_readonly`) as the guest of a protected database,
  or, whatever its principal, on a database that `open` opened read-only,
  where the system refuses to let the process write the file (`EngineDb::ReadOnly`, a redb `ReadOnlyDatabase`).
  Every call of a `Table` that begins one calls `Table::require_writer` first,
  which refuses both (`PermissionDenied`), even where the call would change nothing:
  `write`, and the registration or the deletion of indexes (`Table::register_all`, `Table::unregister`).
  So does `ArborDb::flush_access_times`, through `DbInner::require_writable` and `Principal::require_writer`,
  before it drains the access times buffered for the database: those of another handle stay buffered.
  So do `ArborDb::rename_table` and `delete_table`, through `ArborDb::require_table_manager`.
  A new one that calls `DbInner::begin_write` directly is refused on a database opened read-only,
  but lets the guest write, whatever `is_readonly` reports.
  No open begins one on an existing database: `bootstrap_metadata` reads its format version and the features
  it requires, and writes only on a fresh database, which a database opened read-only cannot be.
  A `ReadTxn` of a read-only handle buffers no access time (`ReadTxn::buffer_access`): such a handle can persist none,
  and an authenticated handle that shares the database of a guest would persist them, with its own,
  at its next commit or flush.
- **A refused mutation leaves the index as it found it; one that a unique index refuses writes nothing.**
  `WriteTxn::reindex_around` takes the affected entities' entries out, applies the mutation,
  then puts back the entries the data implies even when the mutation failed, since the transaction may still commit:
  a write refused before it changed anything (a right its principal lacks, a value with no room for it)
  so keeps every entity indexed. An early return between the removal and the re-insertion drops them for good.
  A unique index refuses only once the mutation applied:
  when one may refuse what the mutation lands (`maintenance::may_refuse`), a `Journal` of the a-nodes it writes
  and an `IndexJournal` of the index rows it changes record what each held first,
  and a refusal or any failure takes them all back.
  redb takes back no part of a transaction: a savepoint can be taken only before the transaction opens a table,
  so restoring one would take back every write the transaction made.
  Each mutation is taken back alone, so an accessor operation must be one mutation (see the next invariant).
  Under a journal, every a-node write must go through `Context::put_entry`, `Context::put_in_parent`
  or `Context::remove_entry`, which record it: one that bypasses them escapes the undo.
- **An accessor operation that stores a value is one write.**
  `MapMut::insert`, `OptMut::set`, `DocumentMut::set`, `TaggedMut::set` and `SeqMut::push` replace a vnode,
  which takes several calls of the public `Writer` trait: a removal, the container, each value in it.
  Through `access::replace` (`access::append` for a push), the operation builds the vnode in a `MemTree`,
  as `store` builds a value, and offers it, in a thread-local slot that names the writer by its address,
  with the write it asks for to vacate its place: a removal, or a `Null` leaf in place of an element of a list.
  A `MutCursor` takes it there and grafts it into the value of its file (`Tree::graft`), in one write,
  refused or failed whole; any other writer leaves it, makes that write, and has the value stored through it.
  A new accessor operation that makes several writes must go through `replace`,
  or through `in_one_write` where it has no single vnode to put in place, as `SetMut::insert`,
  or as the `set` of an `IntervalMut`, which leaves the other fields of its object:
  a refusal would keep the earlier ones otherwise;
  `Writer` stays as it is: a crate-only channel is no change of the public API.
  It looks there for what to write, too, and one that makes many reads alone goes through `read_many`,
  as `SetMut::contains` or `IntervalMut::get`: with no draft open, each read of a cursor opens the data table again,
  which takes thirty times as long as the read.
  These reads are an access of the file, as any read is, where those of `in_one_write`, for what to write, are none:
  so each of the two opens its draft by an errand of its own (`Errand::OpenToRead`, `OpenToSearch`).
  The public `access::store` does as much for a caller's own accessor, but writes into what is there,
  as `AData::store` does: it sends the writer errands on a read (`exists_at` at the root),
  for a `MutCursor` to open a `Draft` of its file's entry (`txn/draft.rs`), then to write it, or to drop it.
  In between, the value is stored through the cursor write by write, but each write edits the draft
  as it would edit the file, and each read reads it: a same-width scalar is patched in place, in the bytes of the entry,
  until a write of any other kind decodes them into a `Tree`, which that write and those after it edit;
  the draft is then encoded once, and written in one mutation, unless its writes left it as it was,
  and only over the entry it was taken from: a change made to the file meanwhile refuses it.
  Any other writer answers the read, and has the value stored through it one write at a time.
- **A vnode put in place of an element of a list keeps its index.**
  `Writer::remove` at an element of a list removes it from the list: the elements after it shift,
  and a value stored at its index lands on the next one.
  So whatever clears a vnode before it writes another there — `access::replace`, the `store` of a derived enum,
  that of a `Result` or of a `Bound` — puts a `Null` leaf in place of an element of a list,
  and removes only a field or the root.
- **A flattened field's type is `AFlatten`: an object whose fields merge into its parent's.**
  `#[arbor(flatten)]` stores and loads the field at its parent's vnode, so its type must write its fields
  into the object there, without clearing or replacing it, and read back only its own.
  The derive implements `AFlatten` for the structs that it stores as objects alone, as ArborDb does for the ranges,
  and its `AData` impl requires it of each flattened type, so a misuse fails to compile.
  A scalar, a list, an `Option` (`None` is a `Null` leaf),
  an enum (its store clears the vnode) or a map (its load takes every field) given `AFlatten`
  would let `store` drop the parent's other fields again.
  The derived impl declares the names at which the struct stores its fields, and the aliases from which they load,
  those of its flattened fields included (`AFlatten::NAMES`, hidden, a tree of `FieldNames`),
  each list sorted, so that a constant compares two of them in one pass:
  the compiler refuses one that takes too many steps (`long_running_const_eval`),
  as one that compared each name of a struct with each of another did for two wide structs.
  The derive checks that no two names clash, nor an alias meets a name,
  each check in a constant of its own, so that every clash is reported: beside the impl, evaluated at once,
  or, for a generic struct, hidden in an impl of its own, whose constants what stores it and what loads it evaluate
  once its parameters are known (`flatten::names_checked`; `cargo build`, not `cargo check`).
  The derived impl tells the fields of the struct one by one too (`AFlatten::tell_parts`, hidden),
  so that they are written straight away among those of the parent.
  A hand-written impl declares no name: only the builder's refusals catch a field it shadows,
  and two containers of one kind merge there.
  Nor does it tell its fields: its `store` has them built in memory first, as that of a packed struct does.
- **A read ends with a value or an error, never with the process, whatever the bytes that the entries hold.**
  `AdbError::Corrupt` stands for those that cannot be decoded: an ordinary open checks none of them,
  and a file may come from anyone. What a read would trust in them is checked in one place,
  which each new reader must go through:
  - a **count** sizes nothing until the bytes after it could hold as many entries (`codec::bounds::room`):
    `read_table` and `Numbers::read` read that of an offset table, and `Reader::count` that of records read in order,
    given the fewest bytes that one of them takes.
    Where an element takes more room in memory than in its entry, `capacity` makes 1 MiB of it at once at most;
  - an **offset** leads to a vnode that stands before the one that holds it, as the encoder lays them out:
    `ArchivedNode::step`, `step_back` and `child` take every step down a value,
    and a walk that calls itself at each goes no deeper than the database takes a value (see the next invariant);
  - a walk over a whole value reads each byte of its blob **once** (`codec::bounds::Unread`),
    and so does one over the keys of an object, or the names of a directory:
    where several offsets lead to one vnode, a few hundred bytes would make billions of them;
  - the **names** alone are read several times, once for each object that shares them: those of a whole value
    take 16 times the bytes of its blob at most (`codec::bounds::NAME_TIMES`).
    A walk refuses more, and the encoder writes a name again rather than go past that;
  - a **cursor** (`ArchivedReader`, `MutCursor`), whose reads tell nothing of the `load` that they belong to,
    counts the bytes that they take (`access::meter::Meter`): once they pass eight times those of the value,
    and 64 KiB, it checks the value whole, and each of its reads fails from then on where the value is corrupted.
    Until then, an accessor may read a sound field of it;
  - a walk down **directories** goes down each of them once (`engine::Reached`), and never calls itself,
    since nothing limits how deep they are nested (`txn/context/subtree.rs`, `Pattern::affected_entities`).
    One that removes them reads the whole subtree first: a failure leaves every a-node where it was.

  A type that reads its scalar, or its object, in a way of its own goes into `Standard`
  of `tests/corrupted_entries.rs`, where each load ends, whichever bit of the entry flips.

  On the hot reads, a check stands before the bytes that it guards are decoded, and its refusal
  in a function of its own, `#[cold]`: a check after the decoding of a scalar has it copied,
  which cost a load through Serde 6 to 15 %.
  Nor is a vnode handed back whole through memory there, or its address given to a cold path:
  the walk of `ArchivedNode::follow` returns an offset and a count of steps alone,
  which spares a read through an accessor a tenth of its time.
  These are left alone:
  - the pages of redb, and the bytes that still decode once changed, which `permissions` alone detects;
  - an untagged enum whose variants all take the same values, whose `load` takes a time exponential in the depth;
  - a name that leads to what another directory holds, where a walk goes down one of the two alone:
    an `rm` of the one takes what the other holds;
  - a value whose indexed column cannot be read: no write replaces it, nor removes it, until its index is deleted;
  - a count that sizes nothing, and ends with the bytes, read as any `u32`
    (`IndexDef::decode_name`, the aliases of a column, the groups of an ACL).
- **What the bytes of a stored value mean never changes.**
  Each later release reads them: the first byte of a vnode, the print of a name, the head of a list of fields.
  The tests of `codec` hold each of them to literal bytes: one that fails tells of values that would no longer read.
  Any other form is another version of the layout, which the readers take beside the earlier ones,
  and which no database that an earlier release opens may hold.
  Nor may `NAME_TIMES` ever decrease, since a walk would then refuse sound values.
- **A database takes a value as deep as its application allows, for a store and a read alike.**
  The code that stores a value, loads it or drops it calls itself at each step down, and the application alone knows
  what the stacks of its threads hold: it sets the limit each time it opens the database
  (`ArborDbBuilder::max_depth`), to any number, and the file records none.
  The 128 steps that it has by default fit in 1 MiB, the stack of a main thread on Windows,
  in a build that is not optimized: the heaviest shape measured there,
  the Serde `load` of a chain of structs in options, would go 140 steps deep, and an optimized build six times further.
  `tests/max_depth.rs` stores and loads such values on a stack of that size. What a walk that calls itself holds there
  counts once for each step down, and so does, in a build that is not optimized, each function that is always in line.
  `codec::Depth` carries the limit with the steps taken so far, from `DbInner::root_depth` down to each check:
  `ArchivedNode::child` for a walk over a stored value, `ArchivedNode::is_within_reach` for the vnode at the end
  of a path, which `follow` reaches whatever the limit, `NodeEncoder` for a store,
  and `Value::try_set_value` and `Tree::put` for a write at a path.
  Each function of the codec takes it from its caller, so that none goes by the default limit unawares:
  only `Value::from_serde_value` and `to_serde_value`, which belong to no database, choose it.
  `Reader::max_depth` tells the limit to a type written by hand, and a reader that wraps another one passes it on.
  A vnode past the limit fails with `TooDeep`, never with `Corrupt`: the value may be sound,
  stored where the limit was higher, or by ArborDb 1.0.0, which had none.
  Such a value is read down to the limit, is copied, moved, replaced and removed, but no `load` takes it whole.
  So whatever a write or an accessor does on the way takes one of any depth, and calls itself at no step down:
  the column of an index is read under no limit (`index::maintenance::column_scalar`), since a refusal there
  would keep the value from being replaced, or removed; and the check of a whole value (`ArchivedNode::check`)
  keeps the containers that it goes through in a list, and leaves the vnodes past the limit, which no read reaches.
  These are left alone:
  - a limit past what the stack of a thread holds, which brings the overflow back, on a sound value
    as on a corrupted one, and a type of a user whose code takes more of it at each step than those measured:
    the docs of the setting tell how deep each size of stack goes;
  - a Serde type that holds itself bare in an untagged enum, which calls itself inside the code of Serde;
  - a `Value` in memory deeper than the stack of its thread, which its owner drops, clones, compares, exports,
    or turns into a `MemTree`.
- **A value costs what its size does, however deep it goes, and a path remembers a place only while it holds.**
  A typed `load` reaches each vnode by its path from the root, and so does a `store` that builds a value:
  were each path copied whole, or followed whole, both would take a time that grows with the square of the depth.
  So a `VPath` past 16 segments holds its last one alone, beside the path above it, which it shares (`path/step.rs`).
  Each path above remembers where its vnode stands, once a longer one was followed through it (`path/place.rs`),
  and the next one starts from there (`VPath::follow`).
  It remembers one place, in the last tree of vnodes that it was followed down, and in one state of that tree.
  A `TreeId` tells both, and whatever may have a path lead elsewhere than to the place that it remembers
  moves the tree on to another state:
  - the bytes of a snapshot, or of a draft that is patched in place, have one state, since no vnode moves there;
  - those that a `MutCursor` reads are in another one after each mutation of its transaction
    (`WriteTxn::mutations`), which `reindex_around` counts: every write of an entry must go through it;
  - a `Tree` (`access/tree.rs`) numbers its containers, and never gives a number twice: one that is replaced,
    or removed, stands no more (`Vnodes::stands`), nor does what it held.
    Its state changes (`shifts`) where a removal or an insertion shifts the elements of a list,
    and where a removal has the numbers begin again.

  A place that holds no more raises no error: the read answers for another vnode, and the write lands on it.
  So a new edit of a `Tree`, or a new way to change the bytes that a cursor reads, goes into `access/edits.rs`:
  the tests compare each edit, and long runs of them, with those of a `Value`, down which no path remembers anything.
  A single read (`get`, the column of an index) passes no id (`ArchivedNode::navigate`), and remembers nothing.
  `tests/cost_of_depth.rs` holds each shape of type to a memory that grows as the depth does, no faster:
  a new container, or a new form of the derive, goes there.
  These are left alone:
  - the `store` of a type stored as another one (`into`) that holds values of itself, each of which is copied,
    with all that it holds, for `into` to take: so does Serde;
  - `AData::store` straight through a mutable accessor, each write of which is one mutation of the transaction,
    where `access::store` makes one of them all;
  - the text of a path, and the indentation of a pretty export, which are as long as the path is;
  - a path of more than 16 segments read from a text, which each one a step below it copies,
    and one whose `segments()` are asked for, which gathers them: `len` and `last` gather nothing.
- **A read that finds a sound value of another type tells what it finds, never that the value is damaged.**
  An application acts on `AdbError::Corrupt`, as by restoring a backup: it stands for bytes that cannot be decoded.
  A read that needs a vnode of a given kind (`Reader::leaf_at`, `len_at`, `keys_at`) fails with `UnexpectedNode`
  where one of another kind stands, at its path or on the way there, and with `PathNotFound` where none does.
  So does `value_at`, which takes a vnode of any kind at its path.
  `access/unexpected.rs` answers for each reader: `stopped` for those of this crate, whose `read_at`
  (`access/in_place.rs`, `access/tree.rs`) goes down the value once, whether the read passes or fails,
  and `unexpected` for any other.
  A type that one scalar holds loads through `leaf_at`, never through `scalar_at`,
  whose `None` does not tell a container from nothing.
  So does a sound scalar that the type asked for does not hold: a 0 loads as no `NonZero` (`TypeMismatch`),
  nor a time that the platform lacks as a `SystemTime`, nor an integer that it lacks as a `usize` (`Conversion`).
  An enum none of whose variants takes the value fails with `VariantNotFound`.
  An untagged one hands the error of each variant that it tries to `data::Attempts` (hidden),
  which keeps the first that tells that the value cannot be read, whatever its type (`tells_of_the_read`):
  a new variant of `AdbError` that tells so goes there.
  These are left alone:
  - a `PublicKey`, or a big number stored as data, read from bytes that are none (`Corrupt`);
  - `variant()` of an untagged enum, a `load` that comes back to its own type,
    and a file read as a directory, or a directory as a file (`CannotAccess`);
  - a tag that the object lacks, and the export of a `Value` at a path that goes through a leaf (`PathNotFound`).
- **A number that the `usize` of the platform does not hold is never taken for another one.**
  A `usize` is stored in 64 bits, and a path holds the index of a list in as many, whatever the platform:
  on 32 bits, an `as` would drop the upper half of either, and tell nothing.
  So a stored integer becomes a `usize`, or an `isize`, through `of_platform` (`data/value.rs`),
  which fails where the platform has none for it (`Conversion`), and an index through `path::position`,
  which then leads past the end of every list.
  A new read of either goes through them, and into `tests/platforms.rs`, which the CI runs on 64 bits, then on 32.
  Two lengths that a file tells are added, or multiplied, by a checked operation, as in `codec::bounds::room`:
  each takes 32 bits, so that only a `usize` of 64 holds the result whatever they are.
  These are left alone:
  - a `usize` made of a `u32`, as an offset or a count of a blob is, since 32 bits hold it;
  - the `count()` of a query that finds more than four billion entities on 32 bits.
- **A type whose parts may all be missing needs a vnode of its own kind, and loads by default where nothing stands.**
  Its parts are the fields of a struct or of a struct variant, the elements of a tuple one, or the bounds of a range.
  None of them would tell of a leaf or of a list in place of what holds them, below which each is merely missing:
  the type would load by default there, and an untagged enum that tries it first would lose its other values.
  So its `load`, and that of a tagged variant, looks at its vnode first (`data::object_or_nothing`).
  A type with one part that must be there does not: that part fails already, and the look would cost for nothing.
  One that is stored as a list looks at it in any case, for its length (see the next invariant).
  A part may be missing by its attributes: one with a `default`, one never loaded,
  and one that a function of the user's own loads;
  or by its type (`AData::MAY_BE_MISSING`, hidden, with a twin for a type stored as another one, as `STORED` has):
  an `Option`, a pointer to one, or a type written by hand.
  Where nothing stands, each part takes its own default: a later version may add a field of such a type to another one.
  A `None` is a leaf: a field that is no longer an `Option` refuses the one stored there.
  These are left alone:
  - an object of another type, which such a struct takes, as with Serde: an untagged enum declares it last;
  - a unit variant, and a newtype one whose element is never loaded, which read their tag alone,
    whatever stands in place of their payload;
  - a newtype variant of an untagged enum whose element is stored but never loaded (`skip_load`): it takes any vnode;
  - a list too short for a tuple variant, where the elements that it lacks may be missing;
  - an accessor of an option or of a map, which finds nothing below a leaf.
- **A type that tells how many elements its list holds loads from no longer one.**
  Nothing names an element: one past its own would be lost with no error,
  and an untagged enum would take the list of a longer variant for that of a shorter one.
  So a tuple, an array, a positional struct and a tuple variant look at the length first (`data/elements.rs`),
  and a `store` clears a longer list (`list_for`).
  A tuple and an array refuse a shorter one too; the others load each part that it lacks by its default,
  so that a positional struct may take a new field, at its end alone.
  Left alone: a tuple variant under internal tagging, whose elements stand beside the tag, each at its number.
- **A `load` never comes back to its own type at the vnode it was given.**
  It goes down into the value, and ends with it, but where nothing stands (see the next one),
  and for what the derive loads at the vnode of the type itself:
  the element of a newtype variant of an untagged enum, a flattened field — of a struct,
  or of a struct variant under internal tagging or under none —, and the type that another one is stored as (`from`).
  Each may lead back to the type there, through a `Box`, or a type stored as another one:
  the `load` would overflow the stack, which ends the process, where its caller expects an error.
  So the derive notes such a `load` for as long as it runs (`data::Loading`, hidden: its type, its reader and its path),
  and the same one, asked for meanwhile, fails at once: an untagged enum then tries its next variant,
  and any other type fails with `CannotAccess`.
  A variant that holds its enum bare so never loads: its value is stored as the one it holds, and loads as it.
  `AData::COMES_BACK` (hidden) spares any other type the note, which costs about 15 ns:
  it is `false` for a type that reads a leaf, or that goes down into the value,
  and a derived type takes that of each type it loads at its own vnode.
  It stays `true`, its default, for a type written by hand, and for one stored as another one, whatever the other is:
  the other may hold it in turn, and two constants that read each other fail to compile (E0391).
  The impls for `Box`, `Rc` and `Arc` keep it so, rather than take that of `T`.
  A new place where the derive loads a type at its own vnode goes into that constant, and through `loading.rs`.
  These are left to their author: a `load` written by hand that comes back to itself through no derived type,
  that reads through a new reader at each turn, or that leaves its vnode for one above it, or beside it;
  and an `into` that yields a value holding the same one again, whose `store` never ends.
  The compiler refuses two types stored as each other, and one stored as itself (E0275).
- **A `load` ends where nothing stands, too.**
  No read stops there a type that leads back to itself further down.
  An untagged enum around structs that hold it in turn, as the nodes of a formula, tried each of them on a leaf,
  then each again below it, until the stack overflowed.
  The derive does not see through what holds such a struct behind a pointer: a `Box`, a type written by hand,
  one stored as another one (`from`), or a function of the user's own.
  `AData::MAY_NOT_END` (hidden) is `true` for them, and for a struct that loads one of them with no `default`,
  or a range whose bounds are of such a type.
  So, where nothing stands, an untagged enum tries no variant whose element has it:
  it looks there once, before the first of them (`data::Attempts::on_nothing`),
  and a missing field of such an enum is an error, unless it has a `default`.
  A struct has no other variant to try: its `load` fails at a path longer than any in a value of the database
  (`data::within_reach`).
  A limit of that kind would not do for the enum, which tries each of its variants again at each step down.
- **A definition compiles under the derive, or fails with an error about the definition.**
  An error about the code that the derive writes tells its user nothing: an enum with no variant once failed
  at a `match self {}`, which its definition does not hold.
  What the derive can tell, it refuses with an error of its own, which points at it (`refusal.rs`).
  What depends on what a name stands for, the compiler alone can tell — a type that is not `AData`,
  or has no `Default`, a function of an attribute with another signature, a conversion that `from` or `into` lacks —,
  so the derive places the code that asks for it at the part of the definition that it is about,
  the type of the field, or the path or the type that the attribute gives (`place.rs`):
  a new use of either goes through `as_trait`, `over_type`, `on_type` or `on`,
  and takes a case under `tests/ui/definitions`.
  The code that names the type of a field as `AData` goes through every token of the type, and serves nine times or so:
  a new use takes it from `FieldType::data`, which builds it once.
  A default stands before the load that it stands in for: as a second arm, one of another type would be reported
  as an arm that the first does not match.
  Code that stands in the definition as if its user had written it, as an assertion that refuses it does,
  calls the macros of `::std`, never those of `::core`, which the edition 2015 looks for at the root of the crate.
  An enum with no variant has no value: its `store` matches `*self` with no arm, which a reference would not take,
  and its `load` fails, whatever the value found.
  A packed struct has each field that it stores read through a copy (`packed.rs`), as the derives of `std` and Serde do:
  each must be `Copy`, even one that stands where a reference may point, which the derive cannot tell.
  A parameter takes no `#[arbor(...)]`, and a type parameter has neither the name of the type,
  nor that of one of its accessors, which it would hide in their impls (`parameters.rs`).
  These are left to the compiler, or to `syn`:
  two items of one name in a module, as the accessors of a `Foo` and of a `FooMut` are (E0428);
  an `into` type less visible than the type, whose accessors are its own (E0446); an `unsafe` function (E0133);
  a name that `syn` reads as a keyword, where the edition of the crate does not (`async` in 2015), to write raw;
  a path that starts with a type (`default = "<T as Make>::make"`); an `#[arbor(...)]` inside a type;
  a struct that flattens itself behind a `Box`, an `Rc` or an `Arc` (E0391);
  a last field with no size; and a crate where `::arbordb` or `::std` is not found:
  one that renames the dependency declares `extern crate db as arbordb`, and a `#![no_std]` one, `extern crate std`.
- **A where-clause that the derive writes asks about the type parameters alone.**
  A type may hold values of itself, through a list, a map or an option, whether it flattens the field
  that leads to them or not: a `Doc` may flatten a `History<Doc>`, whose impls ask `Doc` to be `AData`.
  A where-clause that asked about the type of a field would so ask for the impl it stands on, without end (E0275).
  One that asks about the parameters alone goes down into the arguments of the type, each smaller than the type.
  So the impls ask there `AData` of each parameter, or what `bound` says instead,
  and `AFlatten` of one that is flattened itself (`Generics::adata_where_flattening`).
  They ask it of any other flattened type in their bodies, where they already hold:
  in `AFlatten::NAMES`, where they tell its fields (`tell_parts`),
  and in the `store` of an enum, or of a packed struct (`flatten::merge_checked`).
  One that depends on a parameter must then be `AFlatten` by the bounds of the definition alone,
  or the definition fails to compile, whatever the parameter is where the type is used.
  Those that the derive adds are enough for a `History<T>`. A type that is `AFlatten` where `T` is needs `T: AFlatten`,
  as does an alias of `T`, or a macro that writes it, which the derive cannot tell from another type.
  An associated type needs `type Meta: AFlatten` in its trait: the derive adds no `K::Meta: AFlatten`,
  which would overflow where that type leads back to the type that flattens it, as it does where the user writes it.
- **The derive never copies a `Self` out of the impls of the type.**
  `expand` first puts the name of the type, with its parameters, in place of each `Self` of the types of the fields
  and of the bounds, those of `bound` included (`self_type::name_self`), before anything else reads the definition:
  on an accessor, `Self` would be the accessor, and in a free constant, no type.
  An item declared in a constant, in the type of a field, keeps its own `Self`.
  A path or a type that an attribute gives (`default`, `with`, `from`) keeps its `Self` too,
  since the derive writes it in the impls of the type alone: name the type there first, to write it anywhere else.
  A `Self` that a macro writes on its own is left alone: a derive never sees what a macro expands to.
- **The names that the derive adds beside those of a definition start with `__`, and it takes none from around it.**
  The lifetime of the accessors is `'__t`, as the type parameters of `store` and `load` are `__W` and `__R`:
  a definition may declare a lifetime `'t`, or bind one (`for<'t>`), wherever the derive copies it,
  the type of `into` included, and so may a macro there, whose names the derive never sees:
  it could not pick a free name from the definition alone. A definition that takes a `__` name itself is left alone.
  The parameters of its functions, its locals and its labels are named so too (`__writer`, `__at`):
  where the crate has a constant, a static or a unit struct `at`, or the type a constant parameter of that name,
  a `let at` binds nothing, but matches that value.
  It names all else by its whole path, from `::core`, `::std` or `::arbordb` — a primitive type
  from `::core::primitive` —, and calls a method by the path of its trait, or of its type:
  the crate may have a type `str` or `Option`, a module that leaves the prelude out,
  or a trait that gives every type a method of the same name.
  A constant parameter stands in a block among the arguments of the type (`{ N }`),
  where a type `N` of the module would take its place.
  `bare_names.rs` expands definitions of every shape, with every attribute, and refuses a name that breaks this:
  a new shape, or a new attribute, goes into its `DEFINITIONS`.
  The accessors hold each lifetime and each type parameter of the type in their `__marker`,
  since only their getters name them.
- **The derive reports nothing in the crate of its user about the code that it writes.**
  The compiler and clippy tell that code by the context of its spans,
  so a name that the derive takes from the definition never goes into it as it comes, but through `derived_name.rs`,
  which gives it the context of the expansion, as the derives of the standard library do:
  `derived` for a name at its place in the definition, where an error then points:
  one that the derive declares (an accessor, a getter),
  or a field in an expression that stands there as a whole (`data::borrowed`);
  `used` for a field or a variant in any other expression, or in a pattern, at the place of the derive,
  where an error about the expression points; `derived_vis` for the visibility, which opens an item;
  and `derived_everywhere` for the name of a type marked `#[deprecated]`, wherever its definition writes it.
  The other tokens of the definition keep their own context,
  since that of the expansion carries the edition of the derive:
  a field `gen`, a name in the edition 2021, would no longer parse there (`derived_name.rs` writes it raw).
  What the definition allows on them (`allow`, `expect`, on the type, a parameter, a variant or a field)
  is allowed on every item that the derive writes, in one place (`AllowedLints::on_each_item`).
  The derive writes no `#[allow(...)]` of its own, which fails to compile in a crate that forbids the lint (E0453),
  and documents each public item that it adds (`missing_docs`).
  Two reports are left alone: that of a deprecated item that an attribute names (`default`, `with`, `from`),
  which the definition uses, and nothing else in it would report;
  and that of a lint off by default other than `missing_docs`, which an `#[allow(...)]` on the type silences.
  So is a type that a `macro` of `decl_macro`, an unstable feature, writes with names of its caller, which fails
  to compile: a name of the derive's own resolves where the derive stands, in that macro.
  And so is another deprecated type that an attribute of a deprecated one names, where both have one name
  (`from = "v1::Config"`, on a deprecated `Config`), which nothing reports: `derived_everywhere` tells the type
  by its name alone, which a derive cannot resolve.
- **A release of `arbordb` takes the derive made for it, and no other.**
  The code of the derive names hidden items of `arbordb` (`AData::STORED`, `FieldNames`, `Loading`),
  which change from one release to the next, with no change of the public API:
  with the derive of another release, a project fails to compile, on code that its author never wrote,
  or compiles, and fails when it runs: under the derive 1.0, whose code never calls `NodeEncoder::begin`,
  `arbordb` 2.1 panics at the first struct that it stores.
  So the two crates share the version of the workspace, and `arbordb` requires its derive at that version exactly (`=`),
  twice, both inherited from the workspace: behind the `derive` feature, and under `cfg(any())`, for no target,
  as serde does, so that a project that depends on the derive directly, the feature off, gets the same one.
  A release raises two numbers in the root `Cargo.toml`, the version and the one required of the derive:
  Cargo builds nothing where they differ, and `tests/releases.rs` refuses a requirement that is not exact.
  `arbordb` 1.0.0, published with `^1.0`, would take any later derive 1.x: the release that follows it is 2.1.0,
  and no derive 1.x is ever to be published.
  Left alone: a project that depends on both directly, against the docs of the derive,
  and requires two majors that do not go together, as `arbordb` 2 with the derive 1.0.
- **`AData::store` takes the place of what it finds, but a struct stored as an object writes into it.**
  A scalar, `None` and an enum replace the vnode at their path, and so do a list, a positional struct and a map:
  `ensure_container` keeps a container of their kind, with what it holds,
  so one that holds more than they store — elements past their length, fields they do not hold — is cleared first
  (`data/clear.rs`: a `Null` leaf, then an empty container), which the builder refuses where an earlier write placed it.
  Any other derived struct writes its fields into the object there, and leaves the others, as a range does its bounds,
  since the fields of a flattened struct merge into its parent's object.
  A new container type's `store` must clear what it would not write over; only an `AFlatten` type may merge.
  A set and a heap clear any list that they find (`store_anew`),
  since none of their elements has a place of its own.
- **The error of a refused store tells the path from the root of the value.**
  A vnode may be built apart from what holds it, and its error then tells a path that starts at that vnode.
  So an `encode_node`, which is given no path, refuses its vnode (`NodeEncoder::refuse`) rather than fail:
  the containers that hold it add their steps (`codec/refused.rs`).
  An accessor knows the path of the vnode that it stores, and puts it before that of the error (`AdbError::below`).
  Left alone: an `encode_node` written by hand that fails, whose error is passed on as it is.
- **A test on a `MemTree` proves what a database does.**
  It is public for the tests of an `AData` written by hand,
  and `WriteTxn::store` builds in one, with no wrapper, each value whose type has no `encode_node` of its own.
  A function that stores a field of a derived type writes through a `data::Parts` there (see the "Write" flow),
  which must answer as a `MemTree` would.
  A new `MemTree` refuses a second write at a vnode, as that store does;
  one made from a `Value` replaces what is there, as a `MutCursor` does in its file:
  a change to how either answers goes into the other, and the tests of `mut_cursor.rs` compare the two.
  `data::encodes_as_stored` tells whether an `encode_node` writes the bytes that the `store` of its type comes to:
  a new one, or a new form of the derive, takes a test that asks it.
- **The zero-copy win is on reads; a same-width scalar overwrite skips re-encoding.**
  A one-shot read, through a `ReadTxn`, a `WriteTxn` or a mutable accessor alike, borrows the redb page in place;
  only `fetch` (whose accessor outlives the transaction), `read_many` (where the copy takes less time than its reads)
  and the blob cache (entries within its size limit only) copy an entry.
  A borrowed page must never outlive its read transaction — redb recycles it once no snapshot can see it —
  so the cross-transaction cache holds copies, never page guards.
  A writer's read borrows from a data table it opens for that read alone (`OwnState`):
  redb allows one open handle per table in a write transaction and every mutation opens its own,
  so a read never holds one across a mutation (an `IndexQuery` opens it only when it runs).
  Overwriting a scalar with one of the same byte width patches those bytes in place — no decode, no re-encode —
  though redb still rewrites the value entry whole
  (it writes values whole and stays opaque, so persistence is never sub-`O(blob)`).
  Any other write re-encodes one blob.
- **Edition 2024 let-chains** are used freely; do not downgrade to nested `match`/`if let`.
