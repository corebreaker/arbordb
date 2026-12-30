//! The foreign key: the link that a value holds to another one of its database.

use std::{
    cmp::Ordering,
    fmt::{Debug, Display, Formatter, Result as FmtResult},
    hash::{Hash, Hasher},
    marker::PhantomData,
    str::{from_utf8, FromStr},
};

use uuid::Uuid;

use crate::{
    codec::{put_bytes, Reader},
    error::{AdbError, AdbResult},
    tables::TableId,
    value::Value,
    AKey,
};

/// What the text of a link begins with.
const PREFIX: &str = "fkey:";

/// Prints the link to what has `key` in the table whose identifier is `table`.
pub(crate) fn print(table: &str, key: AKey, f: &mut Formatter<'_>) -> FmtResult {
    write!(f, "{PREFIX}{table}:{}", Uuid::from(key))
}

/// A foreign key: a link to a value of the database, which another value may hold, as a field of a struct does.
///
/// It leads to one value, in the table of the one that holds it or in another, wherever that value is moved,
/// and whatever name its table takes. A transaction makes it ([`link`](crate::txn::ReadTxn::link)),
/// and loads the value that it leads to ([`follow`](crate::txn::ReadTxn::follow)):
///
/// ```
/// use std::collections::BTreeMap;
///
/// use arbordb::{AdbError, ArborDb, FKey};
///
/// # fn main() -> arbordb::AdbResult<()> {
/// let db = ArborDb::create_in_memory()?;
/// let [users, dogs] = [db.open_table("users")?, db.open_table("dogs")?];
///
/// let w = users.write()?;
/// w.store("bob", &String::from("Bob"))?;
/// let bob: FKey<String> = w.link("bob")?.expect("the user was just stored");
/// w.commit()?;
///
/// // Any value may hold it, in any table.
/// let w = dogs.write()?;
/// w.store("rex", &BTreeMap::from([(String::from("owner"), bob)]))?;
/// w.commit()?;
///
/// // It leads to that user still, once moved, in a table that has another name.
/// let w = users.write()?;
/// w.mv("bob", "staff/robert")?;
/// w.commit()?;
/// db.rename_table("users", "people")?;
///
/// let r = dogs.read()?;
/// let rex: BTreeMap<String, FKey<String>> = r.load("rex")?.expect("the dog was just stored");
/// assert_eq!(r.follow(&rex["owner"])?, "Bob");
///
/// // It leads to nothing once the user is removed.
/// let w = users.write()?;
/// w.rm("staff/robert")?;
/// w.commit()?;
///
/// let r = dogs.read()?;
/// assert!(!r.exists(&rex["owner"])?);
/// assert!(matches!(
///     r.follow(&rex["owner"]),
///     Err(AdbError::LinkedValueNotFound { .. })
/// ));
/// # Ok(())
/// # }
/// ```
///
/// **Nothing checks a link before it is followed,** neither the write that stores it, nor the removal of its value.
/// Once that one is removed, or its table deleted, the link is dead for good:
/// it never leads to what takes the place of either.
///
/// **Each read of a transaction takes it,** in place of a path ([`IntoLocation`](crate::path::IntoLocation)),
/// whichever table it leads to: one may read a single field of the value (`get`),
/// open an accessor over it (`fetch`), or tell when it changed (`times`).
/// By a dead link, each answers as it does where nothing stands.
///
/// **Its type `T` is the one that the value is followed as,** and an `FKey` alone loads any, as a [`Value`].
/// Nothing records it, nor checks it before the link is followed:
/// [`cast`](Self::cast) has the same link load another type, such as a struct of fewer fields.
/// It counts there alone: any other read that loads a type is told which one.
///
/// **It is stored as one scalar,** [`Scalar::FKey`](crate::data::Scalar::FKey), as a field, or in an option, a list
/// or a map. So the column of an index may read it, and a query then finds the values that hold a given link.
/// A database that holds one requires a feature that ArborDb 1.0 lacks: that release refuses to open it.
///
/// **It gives no right, and is no secret.** Under `permissions`, a read by a link asks for the rights
/// that the read by the path does.
///
/// **It prints** as `fkey:`, its table and the UUID of its [key](Self::key),
/// as in `fkey:users:00000000-0000-0000-0000-000000000007`, and [`from_str`](Self::from_str) reads that text.
/// The table stands there under the name that it was created under, which no rename changes,
/// or under a number (`$table-3`), where one was renamed or deleted before.
pub struct FKey<T = Value> {
    /// The table that holds the value: the name that it was created under, or a number (see [`tables`](crate::tables)),
    /// which no rename changes.
    table:   TableId,
    /// The key of the file that stores the value there.
    key:     AKey,
    /// Binds the type `T` that the value loads as, without holding one.
    _marker: PhantomData<fn() -> T>,
}

impl<T> FKey<T> {
    /// The link to the file that has `key` in `table`.
    fn to(table: TableId, key: AKey) -> Self {
        Self {
            table,
            key,
            _marker: PhantomData,
        }
    }

    /// The link to the file that has `key`, in the table whose identifier is `table`,
    /// or `None` where no table of the application has such an identifier.
    fn checked(table: &str, key: AKey) -> Option<Self> {
        TableId::of(table).map(|table| Self::to(table, key))
    }

    /// The link to what has `key` in the table whose identifier is `table`, as the file tells both.
    /// It fails with [`Corrupt`](AdbError::Corrupt) where that is the identifier of no table: no link was stored so.
    pub(crate) fn recorded(table: &str, key: AKey) -> AdbResult<Self> {
        Self::checked(table, key).ok_or_else(|| {
            AdbError::Corrupt(format!(
                "a link leads to '{table}', which is no table of the application"
            ))
        })
    }

    /// The link that [`encode`](Self::encode) wrote.
    pub(crate) fn decode(r: &mut Reader<'_>) -> AdbResult<Self> {
        let table = r.bytes()?;
        let key = AKey::from_bytes(r.array()?);

        let table = from_utf8(table).map_err(|_| AdbError::Corrupt("invalid utf-8 in the table of a link".into()))?;

        Self::recorded(table, key)
    }

    /// Appends what storage holds of the link: the identifier of the table, then the key.
    pub(crate) fn encode(&self, buf: &mut Vec<u8>) {
        put_bytes(buf, self.table_id().as_bytes());
        buf.extend_from_slice(self.key.as_bytes());
    }

    /// The table that holds the value, for another link, or a [`Location`](crate::path::Location), to share it.
    pub(crate) fn table(&self) -> &TableId {
        &self.table
    }

    /// The identifier of the table that holds the value: the name that the table was created under, or a number.
    pub(crate) fn table_id(&self) -> &str {
        self.table.as_str()
    }

    /// The key of the file that stores the value that the link leads to, in the table that holds it.
    ///
    /// It is that of one file in that table alone: another table finds nothing by it.
    pub fn key(&self) -> AKey {
        self.key
    }

    /// The same link, which leads to the same value, for it to load as a `U`.
    pub fn cast<U>(&self) -> FKey<U> {
        FKey::to(self.table.clone(), self.key)
    }

    /// The same link, as [`cast`](Self::cast) gives it, in place of this one.
    pub(crate) fn into_cast<U>(self) -> FKey<U> {
        FKey::to(self.table, self.key)
    }
}

// Each is written by hand: a derive would ask as much of `T`, of which a link holds no value.

impl<T> Clone for FKey<T> {
    fn clone(&self) -> Self {
        self.cast()
    }
}

impl<T> PartialEq for FKey<T> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.table == other.table
    }
}

impl<T> Eq for FKey<T> {}

impl<T> PartialOrd for FKey<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for FKey<T> {
    /// The order of an index: by table, then by key.
    fn cmp(&self, other: &Self) -> Ordering {
        self.table.cmp(&other.table).then_with(|| self.key.cmp(&other.key))
    }
}

impl<T> Hash for FKey<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.table.hash(state);
        self.key.hash(state);
    }
}

impl<T> Debug for FKey<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "FKey({}:{})", self.table_id(), Uuid::from(self.key))
    }
}

impl<T> Display for FKey<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        print(self.table_id(), self.key, f)
    }
}

impl<T> FromStr for FKey<T> {
    type Err = AdbError;

    /// Reads a link from the text that it prints, whose UUID may be in upper case, or without its hyphens.
    /// It fails with [`BadKey`](AdbError::BadKey) for a text that is no link.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // The name of a table may hold a `:`, and a UUID holds none.
        text.strip_prefix(PREFIX)
            .and_then(|link| link.rsplit_once(':'))
            .and_then(|(table, key)| Self::checked(table, Uuid::parse_str(key).ok()?.into()))
            .ok_or_else(|| AdbError::BadKey(format!("'{text}' is no link: one reads `{PREFIX}<table>:<UUID>`")))
    }
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, cell::Cell, collections::HashSet, rc::Rc};

    use super::*;

    #[cfg(not(any(
        feature = "bigint-as-scalar",
        feature = "bigfloat-as-scalar",
        feature = "rational-as-scalar"
    )))]
    use crate::data::Scalar;

    /// The text of the UUID of the key 7.
    const SEVEN: &str = "00000000-0000-0000-0000-000000000007";

    /// The link to what has the key `key` in `table`.
    fn link(table: &str, key: u128) -> FKey {
        FKey::recorded(table, AKey::from(key)).unwrap()
    }

    #[test]
    fn a_link_takes_the_room_of_a_key_and_of_a_pointer_and_leaves_a_scalar_as_large_as_a_text_makes_it() {
        assert_eq!(size_of::<FKey<[u64; 8]>>(), size_of::<AKey>() + size_of::<usize>());
        assert_eq!(size_of::<Option<FKey>>(), size_of::<FKey>());

        // A big number stored as a scalar takes more room than a text does.
        #[cfg(not(any(
            feature = "bigint-as-scalar",
            feature = "bigfloat-as-scalar",
            feature = "rational-as-scalar"
        )))]
        assert_eq!(size_of::<Scalar>(), 32);
    }

    #[test]
    fn a_link_crosses_threads_whatever_its_value_loads_as() {
        fn assert_crosses<T: Send + Sync + Unpin + 'static>() {}

        assert_crosses::<FKey>();
        assert_crosses::<FKey<Rc<Cell<u8>>>>();
    }

    #[test]
    fn a_link_reads_from_the_text_that_it_prints() {
        for table in [
            "users",
            "$table-12",
            "a:b",
            ":",
            "fkey:",
            "héllo/[world]",
            "a table of a rather long name",
        ] {
            let link = link(table, 7);

            assert_eq!(link.to_string(), format!("fkey:{table}:{SEVEN}"));
            assert_eq!(format!("{link:?}"), format!("FKey({table}:{SEVEN})"));
            assert_eq!(link.to_string().parse::<FKey>().unwrap(), link);
        }

        // As a key does, it takes a UUID that others wrote in their own way.
        for uuid in [
            "67E55044-10B1-426F-9247-BB680E5FE0C8",
            "67e5504410b1426f9247bb680e5fe0c8",
        ] {
            let link = format!("fkey:users:{uuid}").parse::<FKey>().unwrap();

            assert_eq!(link.to_string(), "fkey:users:67e55044-10b1-426f-9247-bb680e5fe0c8");
        }

        for text in [
            "",
            "fkey:",
            "users",
            SEVEN,
            &format!("key:{SEVEN}"),
            &format!("users:{SEVEN}"),
            &format!("FKEY:users:{SEVEN}"),
            "fkey:users",
            "fkey:users:",
            "fkey:users:not-a-uuid",
            &format!("fkey:users:{SEVEN} "),
            // No table of the application is so named.
            &format!("fkey::{SEVEN}"),
            &format!("fkey:$metadata:{SEVEN}"),
        ] {
            assert_matches!(text.parse::<FKey>(), Err(AdbError::BadKey(_)), "{text}");
        }
    }

    #[test]
    fn a_link_that_leads_to_no_table_of_the_application_is_corrupt() {
        for table in ["", "$metadata", "$index", "$inodes", "$none"] {
            let refused = FKey::<Value>::recorded(table, AKey::from(7_u128));

            assert_matches!(refused, Err(AdbError::Corrupt(_)), "{table}");
        }
    }

    #[test]
    fn two_links_are_one_where_they_lead_to_one_value_whatever_it_loads_as() {
        let bob = link("users", 7);

        assert_eq!(bob.clone(), bob);
        assert_eq!(bob.cast::<u8>().into_cast(), bob);
        assert_eq!(bob, link("users", 7));
        assert_eq!(HashSet::from([bob.clone(), link("users", 7)]).len(), 1);

        assert_ne!(bob, link("users", 8));
        assert_ne!(bob, link("people", 7));
    }

    #[test]
    fn links_go_by_table_then_by_key() {
        let sorted = [
            link("$table-3", 9),
            link("people", 9),
            link("users", 7),
            link("users", 8),
            link("users2", 0),
        ];

        assert!(sorted.is_sorted_by(|a, b| a < b));
    }
}
