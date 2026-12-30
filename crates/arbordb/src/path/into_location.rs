//! Conversion into a [`Location`] for the reads that take a path, a key or a link.

use super::{IntoArborPath, Location};
use crate::{error::AdbResult, AKey, FKey};

/// A value accepted where a read is told which a-node it reads:
/// anything that is an access path ([`IntoArborPath`]: an [`APath`](super::APath) or a string), an [`AKey`],
/// an [`FKey`], or a [`Location`], which holds any of them.
///
/// The reads of a transaction (`load` / `fetch` / `get` / `kind` / `exists` / `ls` / the exports, and more)
/// take `impl IntoLocation`, so that the same call reads by a path, by a key or by a link:
///
/// ```
/// use arbordb::{ArborDb, FKey};
///
/// # fn main() -> arbordb::AdbResult<()> {
/// let db = ArborDb::create_in_memory()?;
/// let [users, pets] = [db.open_table("users")?, db.open_table("pets")?];
///
/// let w = users.write()?;
/// w.store("alice", &30i64)?;
/// let key = w.key_of("alice")?.expect("a value was just stored there");
/// let link: FKey<i64> = w.link(key)?.expect("a value was just stored there");
///
/// // The key leads to the same a-node, wherever it is moved.
/// w.mv("alice", "archive/2026/alice")?;
/// assert_eq!(w.load::<i64>(key)?, Some(30));
/// assert_eq!(w.load::<i64>("archive/2026/alice")?, Some(30));
/// assert_eq!(w.load::<i64>("alice")?, None);
/// w.commit()?;
///
/// // So does the link, and from any table, where nothing has the key.
/// let r = pets.read()?;
/// assert_eq!(r.load::<i64>(&link)?, Some(30));
/// assert_eq!(r.load::<i64>(key)?, None);
/// # Ok(())
/// # }
/// ```
///
/// A write takes a path alone: [`path_of`](crate::txn::WriteTxn::path_of) tells that of an a-node known by its key,
/// or by a link.
pub trait IntoLocation {
    /// Converts `self` into a [`Location`], parsing it if it is a string.
    fn into_location(self) -> AdbResult<Location>;
}

impl<P: IntoArborPath> IntoLocation for P {
    fn into_location(self) -> AdbResult<Location> {
        self.into_arbor_path().map(Location::from)
    }
}

impl IntoLocation for AKey {
    fn into_location(self) -> AdbResult<Location> {
        Ok(Location::from(self))
    }
}

impl IntoLocation for &AKey {
    fn into_location(self) -> AdbResult<Location> {
        Ok(Location::from(*self))
    }
}

impl<T> IntoLocation for FKey<T> {
    fn into_location(self) -> AdbResult<Location> {
        Ok(Location::from(self))
    }
}

impl<T> IntoLocation for &FKey<T> {
    fn into_location(self) -> AdbResult<Location> {
        Ok(Location::from(self))
    }
}

impl IntoLocation for Location {
    fn into_location(self) -> AdbResult<Location> {
        Ok(self)
    }
}

impl IntoLocation for &Location {
    fn into_location(self) -> AdbResult<Location> {
        Ok(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::{super::APath, *};
    use crate::error::AdbError;

    #[test]
    fn a_path_and_a_string_are_the_location_of_their_path() {
        let path = APath::parse("users/alice").unwrap();
        let want = Location::from(path.clone());

        assert_eq!("users/alice".into_location().unwrap(), want);
        assert_eq!("/users/alice".into_location().unwrap(), want);
        assert_eq!(String::from("users/alice").into_location().unwrap(), want);
        assert_eq!((&String::from("users/alice")).into_location().unwrap(), want);
        assert_eq!((&path).into_location().unwrap(), want);
        assert_eq!(path.into_location().unwrap(), want);

        assert_matches!("users//alice".into_location(), Err(AdbError::InvalidPath(_)));
    }

    #[test]
    fn a_key_or_a_link_is_the_location_of_its_a_node_and_a_location_is_one_as_it_is() {
        let akey = AKey::generate();
        let want = Location::from(akey);

        assert_eq!(akey.into_location().unwrap(), want);
        assert_eq!((&akey).into_location().unwrap(), want);
        assert_eq!((&want).into_location().unwrap(), want);
        assert_eq!(want.clone().into_location().unwrap(), want);

        // The link tells its table, and nothing of the type that it leads to.
        let link: FKey<i64> = FKey::recorded("users", akey).unwrap();
        let want = Location::from(&link);

        assert_eq!((&link).into_location().unwrap(), want);
        assert_eq!(link.cast::<String>().into_location().unwrap(), want);
        assert_eq!(link.into_location().unwrap(), want);
        assert_ne!(want, Location::from(akey));
    }
}
