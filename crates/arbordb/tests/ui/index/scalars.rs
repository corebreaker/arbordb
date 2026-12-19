//! Index columns on fields whose types are never stored as a scalar other than `Null`:
//! a struct, a list, a map, an option of a struct, and an enum, of unit variants alone included,
//! which a tag stores as an object (`{"Gold": Null}` under external tagging), and no tag as a `Null` leaf.
//! An index would read `Null` there for every entity: each such column is refused where it is written,
//! all of them at once, one whose type names its struct as `Self` included.
//! A column on a field that may hold a scalar compiles: an option of a scalar,
//! an untagged enum whose newtype variant stores a scalar bare, a type stored as a string,
//! a type whose `AData` impl is written by hand, and a field that a function of its own stores,
//! which may store anything.

use arbordb::{
    access::{Reader, Writer},
    data::{Leaf, LeafMut},
    path::VPath,
    AData,
    AdbResult,
};

use std::{collections::BTreeMap, marker::PhantomData};

/// A struct, stored as an object.
#[derive(AData)]
struct Address {
    city: String,
}

/// Unit variants alone, externally tagged: each is stored as an object, `{"Gold": Null}`.
#[derive(AData)]
enum Tier {
    Gold,
    Silver,
}

/// The issue's type: a struct, a list, and an enum of unit variants alone (#82).
#[derive(AData)]
#[arbor(index(name = "by_name", columns(name)))]
#[arbor(index(name = "by_address", columns(address)))]
#[arbor(index(name = "by_tags", columns(tags)))]
#[arbor(index(name = "by_tier", columns(tier)))]
struct Person {
    name:    String,
    address: Address,
    tags:    Vec<String>,
    tier:    Tier,
}

/// The issue's unique index whose `Null`s are not distinct, which would refuse every resident after the first,
/// on a field stored as an object, then the same field in a composite index, after a scalar.
#[derive(AData)]
#[arbor(index(name = "by_home", columns(home), unique(nulls-not-distinct)))]
#[arbor(index(name = "by_name_home", columns(name, home desc)))]
struct Resident {
    name: String,
    home: Address,
}

/// Unit variants alone, internally tagged: each is stored as an object that holds its tag.
#[derive(AData)]
#[arbor(tag = "kind")]
enum Kind {
    Plain,
    Fancy,
}

/// Adjacently tagged: an object that holds the tag, and the payload of a newtype variant beside it.
#[derive(AData)]
#[arbor(tag = "t", content = "c")]
enum Amount {
    Unknown,
    Exact(i64),
}

/// Unit variants alone, untagged: each is stored as a `Null` leaf.
#[derive(AData)]
#[arbor(untagged)]
enum Blank {
    Empty,
    Void,
}

/// Untagged, with no variant that stores a scalar:
/// a list, an object, a struct in a newtype variant, and a newtype variant whose element is never stored.
#[derive(AData)]
#[arbor(untagged)]
enum Figure {
    Point(i64, i64),
    Circle { r: i64 },
    Place(Address),
    Hidden(#[arbor(skip)] i64),
}

/// The other types never stored as a scalar: a map, an option of a struct, and enums under each other tagging.
#[derive(AData)]
#[arbor(index(name = "by_labels", columns(labels)))]
#[arbor(index(name = "by_home", columns(home)))]
#[arbor(index(name = "by_kind", columns(kind)))]
#[arbor(index(name = "by_amount", columns(amount)))]
#[arbor(index(name = "by_blank", columns(blank)))]
#[arbor(index(name = "by_figure", columns(figure)))]
struct Holder {
    labels: BTreeMap<String, String>,
    home:   Option<Address>,
    kind:   Kind,
    amount: Amount,
    blank:  Blank,
    figure: Figure,
}

/// A typed key, written by hand: an `i64` that names a value of `T`, stored as a scalar, whatever `T`.
struct Key<T> {
    id:      i64,
    _marker: PhantomData<fn() -> T>,
}

impl<T> AData for Key<T> {
    type Mut<'t> = LeafMut<'t, i64>;
    type Ref<'t> = Leaf<'t, i64>;

    fn store<W: Writer>(&self, writer: &W, at: &VPath) -> AdbResult<()> {
        self.id.store(writer, at)
    }

    fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Self> {
        Ok(Self {
            id:      i64::load(reader, at)?,
            _marker: PhantomData,
        })
    }
}

/// Columns on fields whose types name the struct as `Self`, checked as any other:
/// the key of the parent compiles, and the list of the keys of the children is refused.
#[derive(AData)]
#[arbor(index(name = "by_parent", columns(parent)))]
#[arbor(index(name = "by_children", columns(children)))]
struct Folder {
    parent:   Key<Self>,
    children: Vec<Key<Self>>,
}

/// Untagged, with a newtype variant that stores a scalar bare, beside one that stores a list.
#[derive(AData)]
#[arbor(untagged)]
enum Handle {
    Id(i64),
    Pair(i64, i64),
}

/// Stored as a string: `into` and `try_from` take a `String`.
#[derive(AData, Clone)]
#[arbor(into = "String", try_from = "String")]
enum Level {
    Low,
    High,
}

impl From<Level> for String {
    fn from(level: Level) -> Self {
        let name = match level {
            Level::Low => "low",
            Level::High => "high",
        };

        String::from(name)
    }
}

impl TryFrom<String> for Level {
    type Error = String;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        match name.as_str() {
            "low" => Ok(Self::Low),
            "high" => Ok(Self::High),
            _ => Err(name),
        }
    }
}

/// Stores a tier as its name: the module of `with`.
mod tier_name {
    use super::Tier;

    use arbordb::{
        access::{Reader, Writer},
        path::VPath,
        AData,
        AdbResult,
    };

    /// Stores the name of `tier`.
    pub fn store<W: Writer>(tier: &Tier, writer: &W, at: &VPath) -> AdbResult<()> {
        let name = match tier {
            Tier::Gold => "Gold",
            Tier::Silver => "Silver",
        };

        String::from(name).store(writer, at)
    }

    /// Loads a tier from its name.
    pub fn load<R: Reader>(reader: &R, at: &VPath) -> AdbResult<Tier> {
        match String::load(reader, at)?.as_str() {
            "Gold" => Ok(Tier::Gold),
            _ => Ok(Tier::Silver),
        }
    }
}

/// Columns on fields that may hold a scalar: none is refused,
/// though the type of `rank` is never stored as one, since a function of its own stores it, as a string.
#[derive(AData)]
#[arbor(index(name = "by_scalars", columns(nick, handle, level, rank)))]
struct Accepted {
    nick:   Option<String>,
    handle: Handle,
    level:  Level,
    #[arbor(with = "tier_name")]
    rank:   Tier,
}

fn main() {}
