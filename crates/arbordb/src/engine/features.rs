//! The set of on-disk features a database file requires a reader to understand.
//!
//! A file records a feature name here only when opening it *without* that feature
//! would be unsafe — for example `permissions`, which access-controls the file, or
//! `unique-nulls-distinct`, `unique-nulls-not-distinct`, `index-column-aliases` and `index-entry-names`,
//! index formats ArborDb 1.0.0 cannot maintain, or `table-names`, the names of tables that it would not follow,
//! or `foreign-keys` and `standard-scalars`, the scalars that values hold, a link or an address, which it cannot read.
//! Features that degrade gracefully (a reader can simply ignore their data, as
//! with `entry-timestamps`) are never recorded, so an unaware binary opens the
//! file and quietly ignores them.
//!
//! The record is one metadata blob under [`META_REQUIRED_FEATURES_KEY`]: a `u32`
//! count followed by that many length-prefixed UTF-8 feature names.

use redb::{ReadableTable, Table};

use super::errors::EngineResult;
use crate::{
    codec::{self, Reader},
    constants::{
        FOREIGN_KEYS_FEATURE,
        INDEX_COLUMN_ALIASES_FEATURE,
        INDEX_ENTRY_NAMES_FEATURE,
        META_REQUIRED_FEATURES_KEY,
        STANDARD_SCALARS_FEATURE,
        TABLE_NAMES_FEATURE,
        UNIQUE_NULLS_DISTINCT_FEATURE,
        UNIQUE_NULLS_NOT_DISTINCT_FEATURE,
    },
    error::{AdbError, AdbResult},
};

/// Whether this build understands the named feature: an optional cargo feature it
/// was compiled with, or a format extension every build since its introduction
/// maintains.
fn is_supported(name: &str) -> bool {
    let permissions = cfg!(feature = "permissions");
    let timestamps = cfg!(feature = "entry-timestamps");

    match name {
        "permissions" => permissions,
        "entry-timestamps" => timestamps,
        UNIQUE_NULLS_DISTINCT_FEATURE
        | UNIQUE_NULLS_NOT_DISTINCT_FEATURE
        | INDEX_COLUMN_ALIASES_FEATURE
        | INDEX_ENTRY_NAMES_FEATURE
        | TABLE_NAMES_FEATURE
        | FOREIGN_KEYS_FEATURE
        | STANDARD_SCALARS_FEATURE => true,
        _ => false,
    }
}

/// Decodes the recorded feature names (a `u32` count then that many
/// length-prefixed UTF-8 strings).
fn decode(bytes: &[u8]) -> AdbResult<Vec<String>> {
    let mut r = Reader::new(bytes);
    // A name takes the four bytes of its length at least.
    let count = r.count(4)?;

    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let name = std::str::from_utf8(r.bytes()?)
            .map(str::to_string)
            .map_err(|_| AdbError::Corrupt("invalid utf-8 in the required-features record".into()))?;

        names.push(name);
    }

    Ok(names)
}

/// The feature names `meta` records as required (empty when the key is absent).
pub(crate) fn list<T>(meta: &T) -> AdbResult<Vec<String>>
where
    T: ReadableTable<&'static str, &'static [u8]>, {
    match meta.get(META_REQUIRED_FEATURES_KEY).engine()? {
        Some(guard) => decode(guard.value()),
        None => Ok(Vec::new()),
    }
}

/// Rejects the database when it requires a feature this build lacks.
///
/// A missing `permissions` feature surfaces as [`AdbError::DatabaseProtected`]
/// (the file is protected and cannot be opened); any other missing feature as
/// [`AdbError::FeatureRequired`].
pub(crate) fn check<T>(meta: &T) -> AdbResult<()>
where
    T: ReadableTable<&'static str, &'static [u8]>, {
    for name in list(meta)? {
        if !is_supported(&name) {
            // no-coverage:start — only a build lacking a required feature reaches this
            if name == "permissions" {
                return Err(AdbError::DatabaseProtected);
            }

            return Err(AdbError::FeatureRequired {
                feature: name,
            });
            // no-coverage:stop
        }
    }

    Ok(())
}

/// Records `name` as a required feature (idempotent) — used when a feature first
/// makes a database unreadable by binaries built without it.
pub(crate) fn require(meta: &mut Table<'_, &'static str, &'static [u8]>, name: &str) -> AdbResult<()> {
    let mut names = list(&*meta)?;
    if names.iter().any(|existing| existing == name) {
        return Ok(());
    }

    names.push(name.to_string());

    let mut buf = Vec::new();
    codec::put_u32(&mut buf, names.len() as u32);
    for feature in &names {
        codec::put_bytes(&mut buf, feature.as_bytes());
    }

    meta.insert(META_REQUIRED_FEATURES_KEY, buf.as_slice()).engine()?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use redb::{Database, backends::InMemoryBackend};

    use super::*;
    use crate::{codec::flipped, engine::META_TABLE};

    #[test]
    fn is_supported_maps_each_known_feature_and_rejects_the_rest() {
        // The cargo features return this build's `cfg!` value, a format extension is
        // always understood, and anything else is unknown and therefore unsupported.
        assert_eq!(is_supported("permissions"), cfg!(feature = "permissions"));
        assert_eq!(is_supported("entry-timestamps"), cfg!(feature = "entry-timestamps"));
        assert!(is_supported(UNIQUE_NULLS_DISTINCT_FEATURE));
        assert!(is_supported(UNIQUE_NULLS_NOT_DISTINCT_FEATURE));
        assert!(is_supported(INDEX_COLUMN_ALIASES_FEATURE));
        assert!(is_supported(INDEX_ENTRY_NAMES_FEATURE));
        assert!(is_supported(TABLE_NAMES_FEATURE));
        assert!(is_supported(FOREIGN_KEYS_FEATURE));
        assert!(is_supported(STANDARD_SCALARS_FEATURE));
        assert!(!is_supported("some-unknown-feature"));
    }

    #[test]
    fn require_records_each_feature_once() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();
        assert!(list(&meta).unwrap().is_empty());

        require(&mut meta, UNIQUE_NULLS_DISTINCT_FEATURE).unwrap();
        require(&mut meta, "some-other-feature").unwrap();
        require(&mut meta, UNIQUE_NULLS_DISTINCT_FEATURE).unwrap();

        assert_eq!(
            list(&meta).unwrap(),
            [UNIQUE_NULLS_DISTINCT_FEATURE, "some-other-feature"]
        );
        assert_matches!(check(&meta), Err(AdbError::FeatureRequired { feature }) if feature == "some-other-feature");
    }

    #[test]
    fn a_read_of_the_features_ends_whichever_bit_of_their_record_flips() {
        let db = Database::builder().create_with_backend(InMemoryBackend::new()).unwrap();
        let txn = db.begin_write().unwrap();
        let mut meta = txn.open_table(META_TABLE).unwrap();
        require(&mut meta, UNIQUE_NULLS_DISTINCT_FEATURE).unwrap();
        require(&mut meta, INDEX_COLUMN_ALIASES_FEATURE).unwrap();

        let record = meta.get(META_REQUIRED_FEATURES_KEY).unwrap().unwrap().value().to_vec();
        for record in flipped(&record) {
            let names = decode(&record);

            assert_matches!(names, Ok(_) | Err(AdbError::Corrupt(_)));
        }
    }
}
