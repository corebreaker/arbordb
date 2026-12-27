//! [`IndexReport`] — what the check of an index found: the entities and the entries that are out of step.

use crate::{path::APath, AKey};

/// What the check of an index found, by [`Table::check_index`](crate::Table::check_index):
/// where its entries differ from those that the data implies, one for each entity that its pattern selects.
///
/// An entity is an a-node, a file or a directory, and is named by its path, as of the check.
/// Each list stands on its own: an entity with no entry, since that of another one holds the key that they share,
/// is both among those [`missing`](Self::missing) and among those that [share](Self::shared) the key.
/// The [module docs](crate::index#check-and-repair) tell what may leave an index so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexReport {
    /// The name of the index.
    index:   String,
    /// The entities with no entry, in the order of their paths.
    missing: Vec<APath>,
    /// The entries that no entity implies, in the order of the index.
    stale:   Vec<StaleEntry>,
    /// The keys that several entities hold, in the order of the index.
    shared:  Vec<SharedKey>,
}

impl IndexReport {
    /// The report on index `index`, with what its check found.
    pub(super) fn new(index: &str, missing: Vec<APath>, stale: Vec<StaleEntry>, shared: Vec<SharedKey>) -> Self {
        Self {
            index: index.to_string(),
            missing,
            stale,
            shared,
        }
    }

    /// The name of the index.
    pub fn index(&self) -> &str {
        &self.index
    }

    /// Whether the check found nothing: the index holds the entry of each entity, and no other.
    ///
    /// An entry that ArborDb 1.0.0 wrote for a `Null`, in a form of its own, is no finding: it serves as any other,
    /// until its entity is next written, or its index repaired, which writes it in the form of this release.
    /// Neither is it one that an index created by that release does not hold the names that lead to its entities,
    /// which a repair writes there (see the [module docs](crate::index#queries-that-load-no-value)).
    pub fn is_sound(&self) -> bool {
        self.missing.is_empty() && self.stale.is_empty() && self.shared.is_empty()
    }

    /// The entities with no entry, in the order of their paths.
    ///
    /// A query on the index misses them, and a unique index does not guard their keys:
    /// it takes another entity that holds one of them, unless an entry leads to a third.
    /// [`Table::repair_index`](crate::Table::repair_index) gives each its entry.
    pub fn missing(&self) -> &[APath] {
        &self.missing
    }

    /// The entries that no entity implies, in the order of the index.
    ///
    /// [`Table::repair_index`](crate::Table::repair_index) takes them out.
    pub fn stale(&self) -> &[StaleEntry] {
        &self.stale
    }

    /// The keys that several entities hold under a unique index, in the order of the index.
    /// Any other index has none, and a tuple that holds a `Null` makes one only where the `Null`s are not distinct.
    ///
    /// The data is at fault there, not the index, which can give an entry to one of these entities alone.
    /// [`Table::repair_index`](crate::Table::repair_index) then refuses the index
    /// ([`SharedKeys`](crate::AdbError::SharedKeys)), until each key is left to one entity:
    /// change the others, or remove them.
    pub fn shared(&self) -> &[SharedKey] {
        &self.shared
    }
}

/// An entry that no entity implies: its entity is gone, holds other values than those that the entry orders it by,
/// or stands at another path than the one that the entry tells.
///
/// A query on the index finds such an entity where it no longer belongs, or skips one that is gone,
/// while a unique index refuses the key of the entry to every other entity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleEntry {
    /// The entity that the entry leads to, if it leads to one.
    entity: Option<AKey>,
    /// The path of that entity, if the pattern of the index selects it.
    path:   Option<APath>,
}

impl StaleEntry {
    /// The stale entry that leads to `entity`, which the pattern of the index selects at `path`, if it does.
    pub(super) fn new(entity: Option<AKey>, path: Option<APath>) -> Self {
        Self {
            entity,
            path,
        }
    }

    /// The key of the entity that the entry leads to, or `None` where the bytes of the entry hold none,
    /// as only those of a corrupted file do.
    pub fn entity(&self) -> Option<AKey> {
        self.entity
    }

    /// The path of the entity that the entry leads to, where it stands now:
    /// it holds other values, or the entry tells another path, and it has an entry of its own,
    /// unless it is [`missing`](IndexReport::missing) as well.
    /// `None` where the pattern of the index selects no such entity: it was removed, or moved away.
    pub fn path(&self) -> Option<&APath> {
        self.path.as_ref()
    }
}

/// A key that several entities hold under a unique index: each of its columns orders them by the same value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedKey {
    /// The paths of these entities, in order.
    entities: Vec<APath>,
}

impl SharedKey {
    /// The key that `entities` hold.
    pub(super) fn new(entities: Vec<APath>) -> Self {
        Self {
            entities,
        }
    }

    /// The paths of the entities that hold the key, two at least, in order.
    /// The index leads to one of them at most: the others are [`missing`](IndexReport::missing).
    pub fn entities(&self) -> &[APath] {
        &self.entities
    }
}
