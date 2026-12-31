//! Reserved names and on-disk format constants.

/// The reserved metadata table name (rejected as a user table name).
pub(crate) const METADATA_TABLE_NAME: &str = "$metadata";

/// The reserved secondary-index table name (rejected as a user table name). One
/// table holds every index's entries, keyed by the globally-unique index id.
pub(crate) const INDEX_TABLE_NAME: &str = "$index";

/// The reserved per-a-node metadata table name (created/modified/accessed times and,
/// with `permissions`, ACLs). Keyed by a `(table identifier, AKey)` composite.
#[cfg(any(feature = "entry-timestamps", feature = "permissions"))]
pub(crate) const INODES_TABLE_NAME: &str = "$inodes";

/// What starts the identifier of each table created once a table of its database was renamed or deleted:
/// a number follows it, which no other table ever has (see [`TableNames`](crate::tables::TableNames)).
pub(crate) const TABLE_ID_PREFIX: &str = "$table-";

/// The identifier of no table: what a snapshot reads where no table has the name that its handle was opened on.
pub(crate) const VACANT_TABLE_ID: &str = "$none";

/// The metadata key holding the on-disk format version.
pub(crate) const META_FORMAT_VERSION_KEY: &str = "format_version";

/// The metadata key holding how many bits a `usize` has on the platform that created the database.
pub(crate) const META_USIZE_BITS_KEY: &str = "usize_bits";

/// The metadata key holding the names of the tables, from the first rename or deletion of one on
/// (see [`TableNames`](crate::tables::TableNames)).
pub(crate) const META_TABLE_NAMES_KEY: &str = "table_names";

/// The metadata key holding the serialized secondary-index registry.
pub(crate) const META_INDEX_REGISTRY_KEY: &str = "index_registry";

/// The metadata key holding the list of optional on-disk features a reader must
/// support to open this database (for example `permissions`). Features that
/// degrade gracefully — a reader can ignore their data — are never listed here.
pub(crate) const META_REQUIRED_FEATURES_KEY: &str = "requirements";

/// The required feature recording that a unique index holds an entry keeping its
/// `Null` distinct, keyed by its column tuple *and* its entity. ArborDb 1.0.0 cannot
/// maintain such an entry: it would leave it stale once its entity changed, so the
/// file must be refused by it.
pub(crate) const UNIQUE_NULLS_DISTINCT_FEATURE: &str = "unique-nulls-distinct";

/// The required feature recording that the index registry holds a unique index
/// whose `Null`s are not distinct. ArborDb 1.0.0 would read it as plain unique and
/// record it so whenever it rewrote the registry, which would make its `Null`s
/// distinct, so the file must be refused by it.
pub(crate) const UNIQUE_NULLS_NOT_DISTINCT_FEATURE: &str = "unique-nulls-not-distinct";

/// The required feature recording that the index registry holds a column with aliases,
/// which it reads where no vnode stands at its path. ArborDb 1.0.0 would read such a column
/// as one of an unknown direction, and so could decode no registry that holds it:
/// the file must be refused by it.
pub(crate) const INDEX_COLUMN_ALIASES_FEATURE: &str = "index-column-aliases";

/// The required feature recording that the index registry holds an index whose rows hold
/// the names that lead to their entities. ArborDb 1.0.0 would read the flag that marks such an index
/// as a part of its id, and so find none of its rows, and write others:
/// the file must be refused by it.
pub(crate) const INDEX_ENTRY_NAMES_FEATURE: &str = "index-entry-names";

/// The required feature recording that a table was renamed or deleted, so that a table may go by another name
/// in the file than the one it has. ArborDb 1.0.0 would find a renamed table under its former name,
/// and would list no table created since: the file must be refused by it.
pub(crate) const TABLE_NAMES_FEATURE: &str = "table-names";

/// The required feature recording that a value holds a link to another one ([`FKey`](crate::FKey)).
/// ArborDb 1.0.0 would find a scalar of an unknown type there, and take a sound value for a damaged one:
/// the file must be refused by it.
pub(crate) const FOREIGN_KEYS_FEATURE: &str = "foreign-keys";

/// The required feature recording that a value holds a duration, a time or an address of the standard library,
/// each of which has a scalar of its own type. ArborDb 1.0.0 knows none of these types, as it knows no link:
/// the file must be refused by it.
pub(crate) const STANDARD_SCALARS_FEATURE: &str = "standard-scalars";

/// The metadata key holding the serialized user + keyring store (protected DBs).
#[cfg(feature = "permissions")]
pub(crate) const META_USERS_KEY: &str = "users";

/// The metadata key holding the serialized group store (protected DBs).
#[cfg(feature = "permissions")]
pub(crate) const META_GROUPS_KEY: &str = "groups";

/// The metadata key holding the monotonic integrity epoch (protected DBs). Bumped
/// on every change to the user/group store and bound into the control-plane MAC.
#[cfg(feature = "permissions")]
pub(crate) const META_EPOCH_KEY: &str = "epoch";

/// The metadata key holding the control-plane MAC (protected DBs): a keyed BLAKE3
/// tag binding the epoch to the user and group blobs, the public verification
/// key and the names of the tables, so tampering with any of them — for example via a program that opens the
/// redb file directly — is detected at authentication.
#[cfg(feature = "permissions")]
pub(crate) const META_CONTROL_MAC_KEY: &str = "control_mac";

/// The metadata key holding the Ed25519 signature of the names of the tables (protected DBs),
/// which a keyless guest verifies before it opens a table: it cannot check the control-plane MAC.
#[cfg(feature = "permissions")]
pub(crate) const META_TABLE_NAMES_SIG_KEY: &str = "table_names_sig";

/// The metadata key holding the Ed25519 public verification key (protected DBs),
/// stored in the clear. A keyless guest reads it to verify each value's signature;
/// an authenticated user detects a swap of it because it is bound into the
/// control-plane MAC.
#[cfg(feature = "permissions")]
pub(crate) const META_PUBKEY_KEY: &str = "pubkey";

/// Whether `name` is a reserved (engine-internal) table name. Every reserved
/// table is `$`-prefixed, so a user table simply may not start with `$`.
pub(crate) fn is_reserved_table_name(name: &str) -> bool {
    name.starts_with('$')
}
