//! [`AMapKey`]: the key of a map, and the name at which an object holds its entry.
//!
//! An object names each of its fields by a text. A key that is a text is its own name.
//! Any other key has one that it reads back from, which ArborDb writes itself for the types below:
//! that of a date or a time is the text that an export writes for it, as is that of an address,
//! and those of the integers, of `bool`, of `char` and of the IP addresses are the ones that Serde has,
//! so that a map stored through the one loads through the other.
//!
//! A map looks for the entry of a key at the name of that key, and nowhere else.
//! So each key has one name alone: a text that a key reads from, but which is not its name, as `07` for the key 7,
//! names no key ([`AMapKey::from_stored`]), rather than an entry that a `load` gives, and that no look-up finds.

use std::{
    borrow::{Borrow, Cow},
    cmp::Reverse,
    convert::identity,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    num::{NonZero, Saturating, Wrapping},
    rc::Rc,
    sync::Arc,
};

use jiff::{
    civil::{Date, Time},
    Timestamp,
};

use uuid::Uuid;

use crate::{
    net::{parse_socket_addr_v6, socket_addr_v6_text},
    time::{instant_text, time_text},
    AKey,
    FKey,
};

/// A type whose values are the keys of a map: a `BTreeMap<K, T>` or a `HashMap<K, T>` is stored as an object,
/// which holds the entry of each key at the [name](Self::name) of that key.
///
/// These types have an impl:
///
/// | Key                                                         | Name                                          |
/// |-------------------------------------------------------------|-----------------------------------------------|
/// | `String`, `Box<str>`, `Rc<str>`, `Arc<str>`, `Cow<'_, str>` | the text itself, whatever it is               |
/// | an integer, or a `NonZero` of one                           | its decimal digits: `42`, `-7`                |
/// | `bool`                                                      | `true` or `false`                             |
/// | `char`                                                      | the character                                 |
/// | `Uuid`, [`AKey`]                                            | `67e55044-10b1-426f-9247-bb680e5fe0c8`        |
/// | [`Date`]                                                    | `2026-06-28`                                  |
/// | [`Time`]                                                    | `08:30:00`, `08:30:00.250`                    |
/// | [`Timestamp`]                                               | `2026-06-28T08:30:00+00:00`, always in UTC    |
/// | `Ipv4Addr`, `Ipv6Addr`, `IpAddr`                            | the address: `192.168.0.1`, `fe80::1`         |
/// | `SocketAddrV4`, `SocketAddrV6`, `SocketAddr`                | the address: `192.168.0.1:80`, `[fe80::1]:80` |
/// | [`FKey<T>`](FKey)                                           | `fkey:<table>:<UUID>`, as it prints           |
/// | `Reverse<K>`, `Wrapping<K>`, `Saturating<K>`                | that of the key that it holds                 |
///
/// The name of a `SocketAddrV6` tells its flow information too, where it has one: `[fe80::1]:80?flowinfo=7`.
/// Two of them may differ by it alone, and the standard library prints none.
///
/// The object holds its entries in the order of their names, and so does an export: `10` comes before `2`.
/// A `BTreeMap` has them in the order of its keys again once it is loaded, as have the keys that
/// [`Map::keys`](super::Map::keys) gives.
///
/// A map is loaded whole, or not at all: an object that holds a field whose name is that of no key fails to load
/// ([`UnexpectedKey`](crate::AdbError::UnexpectedKey)), rather than lose that field.
///
/// # A key of your own
///
/// Its names tell its values apart: no two of them may have the same one.
/// A map that holds two such keys is not stored ([`NodeWrittenTwice`](crate::AdbError::NodeWrittenTwice)).
/// A name is for good: once the one of a key changes, the maps stored before hold its entry at the old one,
/// where no look-up finds it, and which a `load` refuses.
///
/// ```
/// use std::{borrow::Cow, collections::HashMap};
///
/// use arbordb::{data::AMapKey, ArborDb};
///
/// /// The number of a user, which no other number is taken for.
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// struct UserId(u64);
///
/// impl AMapKey for UserId {
///     type Borrowed = Self;
///
///     fn name(key: &Self) -> Cow<'_, str> {
///         u64::name(&key.0)
///     }
///
///     fn from_name(name: &str) -> Option<Self> {
///         u64::from_name(name).map(Self)
///     }
/// }
///
/// # fn main() -> arbordb::AdbResult<()> {
/// let table = ArborDb::create_in_memory()?.open_table("t")?;
/// let logins = HashMap::from([(UserId(7), 3_i64), (UserId(12), 1)]);
///
/// let w = table.write()?;
/// w.store("logins", &logins)?;
/// w.commit()?;
///
/// let r = table.read()?;
/// assert_eq!(r.get_as::<i64>("logins", "12")?, Some(1));
/// assert_eq!(r.load("logins")?, Some(logins));
/// # Ok(())
/// # }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be the key of a map: no name stands for it in the object that the map is stored as",
    label = "the key `{Self}` has no name",
    note = "a string, an integer, a `bool`, a `char`, a `Uuid`, an `AKey`, an `FKey`, a date, a time or an address \
            may be one, and so may a type of your own that implements `AMapKey`"
)]
pub trait AMapKey: Borrow<<Self as AMapKey>::Borrowed> + Ord + Sized {
    /// How to borrow the text that a key is, where it is one, and so its own name:
    /// the names of a `BTreeMap` then stand in the order of its keys, and need no sort.
    ///
    /// Public only so that the types below may tell it; it is **not** part of the stable API.
    #[doc(hidden)]
    const TEXT: Option<fn(&Self) -> &str> = None;

    /// What a key is looked up by: `str` for a `String`, so that a map is asked for `"alice"`,
    /// and the type itself for one that is its own.
    type Borrowed: ?Sized;

    /// The name of `key`, which is that of no other key.
    ///
    /// Any text may be one, the empty one included. The text of a [`VPath`](crate::path::VPath) carries neither
    /// that one, nor `.`, `..`, or a name with a `/`, a `[` or a `]`: only the accessors of the map,
    /// and the paths that they give, reach the entry then.
    fn name(key: &Self::Borrowed) -> Cow<'_, str>;

    /// The key whose [name](Self::name) is `name`, or `None` where no key has it.
    ///
    /// It may read a key from a text that is not its name, as `7` from `07`:
    /// a map then compares the name of that key with the text, and refuses the entry.
    fn from_name(name: &str) -> Option<Self>;

    /// The key of the entry that an object holds at `name`, or `name` back where it is that of no key.
    ///
    /// Public only so that a type whose every text is a name may keep the one that it is given;
    /// it is **not** part of the stable API.
    #[doc(hidden)]
    fn from_stored(name: String) -> Result<Self, String> {
        match Self::from_name(&name) {
            Some(key) if name_of(&key) == name => Ok(key),
            _ => Err(name),
        }
    }
}

/// The name of `key`.
pub(super) fn name_of<K: AMapKey>(key: &K) -> Cow<'_, str> {
    K::name(key.borrow())
}

/// Implements [`AMapKey`] for texts, each of which is its own name.
macro_rules! text_keys {
    ($($key:ty: $keep:expr;)+) => {$(
        impl AMapKey for $key {
            const TEXT: Option<fn(&Self) -> &str> = Some(<Self as Borrow<str>>::borrow);

            type Borrowed = str;

            fn name(key: &str) -> Cow<'_, str> {
                Cow::Borrowed(key)
            }

            fn from_name(name: &str) -> Option<Self> {
                Some($keep(String::from(name)))
            }

            fn from_stored(name: String) -> Result<Self, String> {
                Ok($keep(name))
            }
        }
    )+};
}

text_keys! {
    String: identity;
    Box<str>: Self::from;
    Rc<str>: Self::from;
    Arc<str>: Self::from;
    Cow<'_, str>: Self::Owned;
}

/// Implements [`AMapKey`] for types that each read from the text that they print.
macro_rules! printed_keys {
    ($($key:ty),+) => {$(
        impl AMapKey for $key {
            type Borrowed = Self;

            fn name(key: &Self) -> Cow<'_, str> {
                Cow::Owned(key.to_string())
            }

            fn from_name(name: &str) -> Option<Self> {
                name.parse().ok()
            }
        }
    )+};
}

printed_keys!(bool, char, Uuid, Date);
printed_keys!(IpAddr, Ipv4Addr, Ipv6Addr, SocketAddrV4);

/// Implements [`AMapKey`] for each `$integer`, and for its `NonZero`.
macro_rules! integer_keys {
    ($($integer:ident),+) => {
        printed_keys!($($integer, NonZero<$integer>),+);
    };
}

integer_keys!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize);

// Its scalar is a `Uuid`, whose text is its name too: the one that it prints, `key:` first, is for a message.
impl AMapKey for AKey {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        Cow::Owned(Uuid::from(*key).to_string())
    }

    fn from_name(name: &str) -> Option<Self> {
        name.parse().ok()
    }
}

// As in an export, its name is the text that it prints, which tells the table.
impl<T> AMapKey for FKey<T> {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        Cow::Owned(key.to_string())
    }

    fn from_name(name: &str) -> Option<Self> {
        name.parse().ok()
    }
}

/// Implements [`AMapKey`] for types that each hold a key of any type in their field `0`, whose name is theirs.
///
/// None tells its [text](AMapKey::TEXT), even where that key is one:
/// the keys of a `BTreeMap<Reverse<String>, T>` do not stand in the order of their names.
macro_rules! wrapped_keys {
    ($($wrapper:ident),+) => {$(
        impl<K: AMapKey> AMapKey for $wrapper<K> {
            type Borrowed = Self;

            fn name(key: &Self) -> Cow<'_, str> {
                name_of(&key.0)
            }

            fn from_name(name: &str) -> Option<Self> {
                K::from_name(name).map(Self)
            }

            fn from_stored(name: String) -> Result<Self, String> {
                K::from_stored(name).map(Self)
            }
        }
    )+};
}

wrapped_keys!(Reverse, Wrapping, Saturating);

// The address of a socket prints no flow information, which its name tells: no other address has it.
impl AMapKey for SocketAddrV6 {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        Cow::Owned(socket_addr_v6_text(key))
    }

    fn from_name(name: &str) -> Option<Self> {
        parse_socket_addr_v6(name)
    }
}

impl AMapKey for SocketAddr {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        match key {
            Self::V4(addr) => SocketAddrV4::name(addr),
            Self::V6(addr) => SocketAddrV6::name(addr),
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        SocketAddrV4::from_name(name)
            .map(Self::V4)
            .or_else(|| SocketAddrV6::from_name(name).map(Self::V6))
    }
}

// A time, and an instant, are written with the digits of an export, rather than with those that `jiff` prints.
impl AMapKey for Time {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        Cow::Owned(time_text(*key))
    }

    fn from_name(name: &str) -> Option<Self> {
        name.parse().ok()
    }
}

impl AMapKey for Timestamp {
    type Borrowed = Self;

    fn name(key: &Self) -> Cow<'_, str> {
        Cow::Owned(instant_text(*key))
    }

    fn from_name(name: &str) -> Option<Self> {
        name.parse().ok()
    }
}
