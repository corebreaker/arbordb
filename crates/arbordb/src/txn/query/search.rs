//! [`Search`] — the run of an index query: what each way to run it makes of the rows that it matches.

use super::{super::grab::Grab, IndexQuery};

use crate::{
    access::ArchivedReader,
    data::{AData, Scalar},
    engine::{get_entry_kind, EntryBlob, EntryKind},
    error::{AdbError, AdbResult},
    index::{registry::IndexEntry, Names, Pattern, Row},
    path::{APath, VPath},
    AKey,
};

use std::collections::{HashMap, HashSet};

#[cfg(feature = "permissions")]
use crate::{acl::Rights, engine::entry_split, index::maintenance};

/// An index query under way over the read primitives of its transaction.
///
/// Each way to run it goes over the rows that it matches in one scan of the index ([`each_match`](Self::each_match)),
/// and takes the same entities: those that hold a value, at or under its scope,
/// which its principal may read, and reach by their path.
pub(super) struct Search<'q> {
    /// The read primitives of the transaction.
    src:     &'q dyn Grab,
    /// The index.
    entry:   IndexEntry,
    /// The pattern of the index.
    pattern: Pattern,
    /// What the encoded columns of each row that the query matches begin with.
    cols:    Vec<u8>,
    /// Whether the results come in the reverse order of the index.
    reverse: bool,
    /// The root to which the paths that the query returns are relative.
    view:    &'q APath,
    /// The scope of the query, from the root of the table.
    scope:   APath,
}

impl<'q> Search<'q> {
    /// The run of `query` over the read primitives `src`.
    /// It fails where no index of that name exists, or where the query gives more values than the index has columns.
    pub(super) fn new(src: &'q dyn Grab, query: &'q IndexQuery<'_>) -> AdbResult<Self> {
        let entry = src.lookup_index(&query.index)?.ok_or_else(|| AdbError::IndexNotFound {
            index: query.index.clone(),
        })?;

        let def = entry.def();
        if query.prefix.len() > def.columns().len() {
            return Err(AdbError::IndexArity {
                index:    query.index.clone(),
                expected: def.columns().len(),
                got:      query.prefix.len(),
            });
        }

        Ok(Self {
            src,
            pattern: Pattern::parse(def.pattern())?,
            // `encode_columns` zips with the columns, so a short prefix encodes only its
            // leading columns — exactly the byte prefix a prefix scan needs.
            cols: def.encode_columns(&query.prefix),
            entry,
            reverse: query.reverse,
            view: &query.view,
            scope: query.view.join(&query.scope),
        })
    }

    /// Each entity that the query matches, recomposed as a `T`.
    pub(super) fn values<T: AData>(&self) -> AdbResult<Vec<T>> {
        // Where a right may be missing, to read an entity or to go down to it, its path tells.
        let is_bound = self.is_bound_by_rights();

        let mut entities = Vec::new();
        self.each_match(is_bound, &mut |row, names| {
            if !is_bound || self.path_of(row.entity(), names)?.is_some() {
                entities.push(row.entity());
            }

            Ok(())
        })?;

        // Under `entry-timestamps`, the read of each file is an access of it, as a `load` is:
        // the query records them together, once it has read them all, or as many as it read before a failure.
        #[cfg(feature = "entry-timestamps")]
        let mut read = Vec::with_capacity(entities.len());

        // Each match is addressed by its stable key; recompose it from its own blob.
        let recompose = || -> AdbResult<Vec<T>> {
            let mut out = Vec::with_capacity(entities.len());
            for entity in self.in_order(entities) {
                let Some(blob) = self.file(entity)? else {
                    continue;
                };

                #[cfg(feature = "entry-timestamps")]
                read.push(entity);

                let reader = ArchivedReader::new(blob, 1, self.src.root_depth())?;
                out.push(T::load(&reader, &VPath::root())?);
            }

            Ok(out)
        };

        let recomposed = recompose();

        #[cfg(feature = "entry-timestamps")]
        self.src.record_accesses(&read);

        recomposed
    }

    /// The path of each entity that the query matches, relative to its view.
    pub(super) fn paths(&self) -> AdbResult<Vec<APath>> {
        let mut paths = Vec::new();

        self.each_match(true, &mut |row, names| {
            if self.holds_value(row)?
                && let Some(path) = self.path_of(row.entity(), names)?
            {
                paths.push(self.in_view(path));
            }

            Ok(())
        })?;

        Ok(self.in_order(paths))
    }

    /// The path of each entity that the query matches, relative to its view, with the values of its columns.
    pub(super) fn entries(&self) -> AdbResult<Vec<(APath, Vec<Scalar>)>> {
        let mut entries = Vec::new();

        // Under `entry-timestamps`, the read of the columns of a file is an access of it, as a `get` is.
        #[cfg(feature = "entry-timestamps")]
        let mut read = Vec::new();

        let searched = self.each_match(true, &mut |row, names| {
            if self.holds_value(row)?
                && let Some(path) = self.path_of(row.entity(), names)?
                && let Some(columns) = self.columns(row)?
            {
                #[cfg(feature = "entry-timestamps")]
                read.push(row.entity());

                entries.push((self.in_view(path), columns));
            }

            Ok(())
        });

        #[cfg(feature = "entry-timestamps")]
        self.src.record_accesses(&read);

        searched?;

        Ok(self.in_order(entries))
    }

    /// How many entities the query matches.
    pub(super) fn count(&self) -> AdbResult<usize> {
        let is_bound = self.is_bound_by_rights();
        let mut count = 0;

        self.each_match(is_bound, &mut |row, names| {
            if self.holds_value(row)? && (!is_bound || self.path_of(row.entity(), names)?.is_some()) {
                count += 1;
            }

            Ok(())
        })?;

        Ok(count)
    }

    /// Hands `visit` each row that the query matches in its scope, in ascending order of the index,
    /// with the names that lead to its entity, of which it makes use where the match is `named`.
    ///
    /// The rows of an older index hold no names ([`IndexEntry::holds_names`]).
    /// Where `visit` or the scope calls for them, a walk down the directories finds them first,
    /// and leaves out an entity that it does not reach: one that is out of the scope, or gone.
    /// Where neither does, `visit` gets none.
    fn each_match(&self, named: bool, visit: &mut dyn FnMut(&Row<'_>, &[u8]) -> AdbResult<()>) -> AdbResult<()> {
        // No entity of the pattern stands at or under the scope.
        let Some(within) = self.pattern.names_within(&self.scope) else {
            return Ok(());
        };

        let walked = if !self.entry.holds_names() && (named || !self.scope.is_root()) {
            Some(self.walk()?)
        } else {
            None
        };

        self.src.scan_index(&self.entry, &self.cols, &mut |key, value| {
            let row = Row::read(&self.entry, key, value)?;

            let names = match &walked {
                None => row.names().unwrap_or_default(),
                Some(walked) => match walked.get(&row.entity()) {
                    Some(names) => names.as_bytes(),
                    None => return Ok(()),
                },
            };

            if names.starts_with(within.as_bytes()) {
                visit(&row, names)?;
            }

            Ok(())
        })
    }

    /// The names that lead to each entity that the query matches in its scope, found down the directories.
    fn walk(&self) -> AdbResult<HashMap<AKey, Names>> {
        let mut wanted = HashSet::new();
        self.src.scan_index(&self.entry, &self.cols, &mut |key, value| {
            wanted.insert(Row::read(&self.entry, key, value)?.entity());

            Ok(())
        })?;

        self.src.names_of(&self.pattern, &self.scope, wanted)
    }

    /// The path of `entity`, to which `names` lead, from the root of the table,
    /// or `None` where its principal may not read the entity, or may not go down that path.
    ///
    /// On a protected database, it resolves the path, which checks the rights to go down each directory on the way,
    /// and their integrity, and leaves out an entity to which the path does not lead:
    /// neither the names that a row holds nor those that a walk finds were checked.
    fn path_of(&self, entity: AKey, names: &[u8]) -> AdbResult<Option<APath>> {
        // The right to read the entity comes first: where it is missing, the way there matters no more.
        if !self.may_read(entity)? {
            return Ok(None);
        }

        let path = self.pattern.path(names)?;

        #[cfg(feature = "permissions")]
        if self.src.principal().is_of_protected() {
            match self.src.resolve(&path) {
                Ok(Some(reached)) if reached == entity => {}
                Ok(_) | Err(AdbError::PermissionDenied(_)) => return Ok(None),
                Err(error) => return Err(error),
            }
        }

        Ok(Some(path))
    }

    /// The value of each column of the index for the entity of `row`, which tells that it holds a value.
    ///
    /// They are those of the row, but on a protected database, whose rows carry no seal:
    /// they are read there from the value of the entity, once it is verified,
    /// and `None` comes for an entity that holds none after all.
    fn columns(&self, row: &Row<'_>) -> AdbResult<Option<Vec<Scalar>>> {
        #[cfg(feature = "permissions")]
        if self.src.principal().is_of_protected() {
            let Some(blob) = self.file(row.entity())? else {
                return Ok(None);
            };

            let (_, payload) = entry_split(&blob)?;

            return maintenance::column_scalars(self.entry.def(), payload).map(Some);
        }

        row.columns(self.entry.def()).map(Some)
    }

    /// Whether the entity of `row` holds a value, rather than being a directory.
    fn holds_value(&self, row: &Row<'_>) -> AdbResult<bool> {
        match row.holds_value(self.entry.def()) {
            Some(holds_value) => Ok(holds_value),
            None => Ok(self.src.entry_kind(row.entity())? == Some(EntryKind::File)),
        }
    }

    /// The verified entry of the file stored under `entity`, borrowed for the read,
    /// or `None` when the entity is absent, or is a directory (not a decodable value).
    ///
    /// Its principal may read it: wherever a right may be missing, [`path_of`](Self::path_of) told so first.
    ///
    /// The query reads the value of a file alone: a directory that the pattern of the index matches
    /// is skipped once its kind is read, as `kind` reads it, which is no access of it.
    fn file(&self, entity: AKey) -> AdbResult<Option<EntryBlob<'q>>> {
        // A writer expects the verification of an a-node right after its authorization,
        // and `path_of` authorized other ones since that of this entity:
        // authorize it again, which the transaction answers from memory.
        #[cfg(feature = "permissions")]
        if self.is_bound_by_rights() {
            self.src.authorize(entity, Rights::Access)?;
        }

        // Index maintenance drops the entries of an entity with its a-node:
        // only an index out of step, which a check tells, leads to one that is gone.
        let Some(blob) = self.src.entry_blob(entity)? else {
            return Ok(None);
        };

        #[cfg(feature = "permissions")]
        self.src.verify(entity, &blob)?;

        match get_entry_kind(&blob)? {
            EntryKind::File => Ok(Some(blob)),
            EntryKind::Dir => Ok(None),
        }
    }

    /// Whether the rights of its principal on `entity` let it read it.
    fn may_read(&self, entity: AKey) -> AdbResult<bool> {
        if !self.is_bound_by_rights() {
            return Ok(true);
        }

        cfg_select! {
            feature = "permissions" => match self.src.authorize(entity, Rights::Access) {
                Ok(()) => Ok(true),
                Err(AdbError::PermissionDenied(_)) => Ok(false),
                // no-coverage:start — short of a corrupted inode, a check fails with a denial alone
                Err(error) => Err(error),
                // no-coverage:stop
            },
            _ => {
                let _ = entity;

                Ok(true)
            }
        }
    }

    /// Whether its principal reads what its rights let it read alone (see `Principal::is_bound_by_rights`).
    fn is_bound_by_rights(&self) -> bool {
        cfg_select! {
            feature = "permissions" => self.src.principal().is_bound_by_rights(),
            _ => false,
        }
    }

    /// `path`, that of an entity in the scope of the query, relative to its view.
    fn in_view(&self, path: APath) -> APath {
        if self.view.is_root() {
            return path;
        }

        path.below(self.view.len())
    }

    /// `found`, what the query found in the ascending order of the index, in the order that it asks for.
    fn in_order<T>(&self, mut found: Vec<T>) -> Vec<T> {
        if self.reverse {
            found.reverse();
        }

        found
    }
}
