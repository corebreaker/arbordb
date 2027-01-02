use std::{collections::BTreeMap, sync::Arc};

use redb::ReadableTable;
use smol_str::SmolStr;

use crate::{
    codec::{ArchivedDir, Layout},
    engine::{entry_split, read_entry, with_parent, EngineResult, EntryBytes, EntryKind, Format},
    error::{AdbError, AdbResult},
    path::APath,
    AKey,
};

use super::{
    journal::{Held, Journal},
    Directory,
    WriteBuffer,
};

#[cfg(feature = "entry-timestamps")]
use crate::{
    inode::{self, InodeTable},
    tables::TableRef,
    time::timestamp_now,
};

#[cfg(feature = "permissions")]
use super::{
    subtree::{owned_by, remove_all, whole},
    table::unlink_child,
    CheckMemo,
    Owned,
};

#[cfg(feature = "permissions")]
use crate::{
    acl::Rights,
    inode::{read_acl, read_meta, seal_mac, seal_sig, set_acl, set_default_acl, Acl},
    perm::{self, seal::Sealable, Principal, Session},
};

/// The per-transaction data table (borrows the write transaction).
pub(in super::super) type DataTable<'txn> = redb::Table<'txn, u128, EntryBytes>;

/// The failure of a mutation on an a-node that a directory leads to, and that has no entry.
pub(super) fn missing_entry() -> AdbError {
    AdbError::Corrupt("a directory entry points at a missing a-node".into())
}

/// The tables a mutation writes through. Bundling the data table with the
/// (optional) per-a-node metadata table lets every a-node write keep that a-node's
/// `$inodes` entry — its timestamps — in step within the same transaction.
pub(in super::super) struct Context<'txn, 'a> {
    /// The data table this mutation writes a-node entries through.
    data: &'a mut DataTable<'txn>,

    /// The on-disk format of the database: what the entry of an a-node records, and how its value is laid out.
    format: &'static dyn Format,

    /// The per-a-node metadata table, kept in step with `data`.
    #[cfg(feature = "entry-timestamps")]
    inodes: &'a mut InodeTable<'txn>,

    /// The table, whose identifier is part of every `$inodes` key.
    #[cfg(feature = "entry-timestamps")]
    table: TableRef<'a>,

    /// One timestamp shared by every a-node this mutation touches.
    #[cfg(feature = "entry-timestamps")]
    now: i64,

    /// The a-nodes whose content this mutation read, the source of a copy, each once its principal may read it:
    /// accesses of them, which its transaction records once the mutation is over
    /// (see [`take_accesses`](Self::take_accesses)).
    #[cfg(feature = "entry-timestamps")]
    read: Vec<AKey>,

    /// The transaction's write-back cache of dirty directories. Directory reads
    /// consult it first and directory writes buffer into it (flushed, and — under
    /// `permissions` — sealed, once at commit), turning a bulk load under one parent
    /// from O(N²) into O(N). Under `permissions` a buffered directory is the
    /// transaction's own uncommitted state, so it is trusted without an integrity
    /// re-check; a new directory's ACL is still stamped eagerly (see
    /// [`table::put_dir`](super::table::put_dir)) so a mid-transaction access check sees it.
    /// Under `permissions` it also records the a-nodes written straight through, trusted the same way,
    /// whose seals wait for the commit.
    dirs: &'a WriteBuffer,

    /// The identity performing the mutation; drives ACL enforcement.
    #[cfg(feature = "permissions")]
    principal: &'a Principal,

    /// The checks the transaction has passed, remembered for its whole life and shared by every mutation
    /// and every read of it (see [`CheckMemo`]): an a-node verified earlier, even by another operation,
    /// is not verified again, nor a grade granted earlier checked again,
    /// until a write of the a-node's entry or ACL forgets it.
    #[cfg(feature = "permissions")]
    checks: &'a CheckMemo,

    /// The journal of the mutation, when one is open (see [`journaled`](Self::journaled)):
    /// [`put_entry`](Self::put_entry) and [`remove_entry`](Self::remove_entry) record in it
    /// what each a-node held before its first write, so that the mutation can be taken back.
    journal: Option<&'a mut Journal>,
}

impl<'txn, 'a> Context<'txn, 'a> {
    /// Bundles the data table with the per-a-node metadata table and one
    /// timestamp shared by every a-node this mutation touches.
    #[cfg(feature = "permissions")]
    pub(in super::super) fn new(
        data: &'a mut DataTable<'txn>,
        inodes: &'a mut InodeTable<'txn>,
        table: TableRef<'a>,
        format: &'static dyn Format,
        principal: &'a Principal,
        dirs: &'a WriteBuffer,
        checks: &'a CheckMemo,
    ) -> Self {
        Self {
            data,
            format,
            inodes,
            table,
            now: timestamp_now(),
            read: Vec::new(),
            principal,
            dirs,
            checks,
            journal: None,
        }
    }

    #[cfg(feature = "permissions")]
    pub(super) fn principal(&self) -> &'a Principal {
        self.principal
    }

    /// Bundles the data table with the per-a-node metadata table and the directory
    /// write-back cache (this build has timestamps but no permission system).
    #[cfg(all(feature = "entry-timestamps", not(feature = "permissions")))]
    pub(in super::super) fn new(
        data: &'a mut DataTable<'txn>,
        inodes: &'a mut InodeTable<'txn>,
        table: TableRef<'a>,
        format: &'static dyn Format,
        dirs: &'a WriteBuffer,
    ) -> Self {
        Self {
            data,
            format,
            inodes,
            table,
            now: timestamp_now(),
            read: Vec::new(),
            dirs,
            journal: None,
        }
    }

    /// Bundles the data table with the directory write-back cache (the metadata table
    /// exists only under the `entry-timestamps` feature).
    #[cfg(not(feature = "entry-timestamps"))]
    pub(in super::super) fn new(
        data: &'a mut DataTable<'txn>,
        format: &'static dyn Format,
        dirs: &'a WriteBuffer,
    ) -> Self {
        Self {
            data,
            format,
            dirs,
            journal: None,
        }
    }

    /// Records the writes of this context in `journal`, when one is open, so that they can be taken back.
    ///
    /// Only a context that writes straight to the engine takes a journal:
    /// with its transaction's write-back cache off, as for a mutation of an indexed table,
    /// every a-node it writes or removes goes through [`put_entry`](Self::put_entry)
    /// or [`remove_entry`](Self::remove_entry), which record it.
    pub(in super::super) fn journaled(mut self, journal: Option<&'a mut Journal>) -> Self {
        debug_assert!(
            journal.is_none() || !self.buffering(),
            "a journal records only the writes that reach the engine"
        );

        self.journal = journal;

        self
    }

    /// Records in the journal, when one is open, what a-node `akey` holds before this mutation's first write of it:
    /// its entry, its inode, and whether it awaits its seal. A later write of the a-node records nothing more.
    fn hold(&mut self, akey: AKey) -> AdbResult<()> {
        let Some(journal) = self.journal.as_deref_mut() else {
            return Ok(());
        };

        if journal.holds(akey) {
            return Ok(());
        }

        let entry = read_entry(&*self.data, akey)?;

        #[cfg(feature = "entry-timestamps")]
        let inode = inode::read_inode_bytes(&*self.inodes, self.table.id, akey)?;

        #[cfg(feature = "permissions")]
        let unsealed = self.dirs.unsealed_contains(akey);

        journal.hold(
            akey,
            Held {
                entry,
                #[cfg(feature = "entry-timestamps")]
                inode,
                #[cfg(feature = "permissions")]
                unsealed,
            },
        );

        Ok(())
    }

    /// The data table this context writes, for the index maintenance to read the state a mutation leaves.
    pub(in super::super) fn data(&self) -> &DataTable<'txn> {
        self.data
    }

    /// What the entry of an a-node records of `parent`, the directory that holds it (see [`Format`]).
    pub(super) fn recorded_parent(&self, parent: AKey) -> Option<AKey> {
        self.format.recorded_parent(parent)
    }

    /// The version of the layout that each value is written in (see [`Format`]).
    pub(super) fn value_layout(&self) -> Layout {
        self.format.value_layout()
    }

    /// Records this mutation's read of the content of a-node `akey`, a file's value or a directory's children,
    /// as an access of it, as a `load` of the file or an `ls` of the directory records one:
    /// once its principal may read the a-node, before the read.
    /// Its transaction records the access once the mutation is over, with the others it read
    /// (see [`take_accesses`](Self::take_accesses)).
    #[cfg(feature = "entry-timestamps")]
    pub(super) fn record_access(&mut self, akey: AKey) {
        self.read.push(akey);
    }

    /// Takes the a-nodes whose content this mutation has read, for its transaction to record their accesses,
    /// all at one time.
    #[cfg(feature = "entry-timestamps")]
    pub(in super::super) fn take_accesses(&mut self) -> Vec<AKey> {
        std::mem::take(&mut self.read)
    }

    /// Takes back every write the journal recorded, when one is open, and closes it:
    /// puts back what each a-node written or removed since it opened held before, straight to the engine.
    /// A child linked into a directory, or unlinked from it,
    /// goes back with the directory's entry, which holds the link.
    pub(in super::super) fn undo(&mut self) -> AdbResult<()> {
        for (akey, held) in self.journal.take().into_iter().flat_map(Journal::take) {
            self.put_back(akey, held)?;
        }

        Ok(())
    }

    /// Puts back what a-node `akey` held before the first write a journal recorded — its entry, its inode,
    /// and whether it awaited its seal —, straight to the engine, recorded nowhere:
    /// taking back the writes of the a-node since. Under `permissions`, it forgets every check the a-node passed,
    /// as a change of its ACL does.
    fn put_back(&mut self, akey: AKey, held: Held) -> AdbResult<()> {
        let key = u128::from(akey);

        // Unlike `write_entry`, this forgets no buffered copy of the a-node, for there is none to forget:
        // a journal opens only once the write-back cache is off, for the rest of the transaction (see `journaled`).
        debug_assert!(
            !self.buffering(),
            "a journal takes back only the writes that reached the engine"
        );

        match held.entry {
            Some(entry) => self.data.insert(key, entry.as_slice()).engine()?,
            None => self.data.remove(key).engine()?,
        };

        #[cfg(feature = "entry-timestamps")]
        inode::restore_inode_bytes(self.inodes, self.table.id, akey, held.inode.as_deref())?;

        #[cfg(feature = "permissions")]
        {
            if held.unsealed {
                self.dirs.unsealed_put(akey);
            } else {
                self.dirs.unsealed_forget(akey);
            }

            self.checks.forget(akey);
        }

        Ok(())
    }

    /// Writes an a-node's entry blob to the engine, leaving its inode to the caller.
    fn write_entry(&mut self, akey: AKey, entry: &[u8]) -> AdbResult<()> {
        self.data.insert(u128::from(akey), entry).engine()?;

        // A direct engine write supersedes any buffered edit of this a-node, so a
        // later buffer-first read does not return the stale buffered bytes. Lock-free
        // and a no-op when no file is buffered (a fresh bulk load never buffers one).
        self.dirs.file_forget(akey);

        // The blob (and, once the caller seals it, its tags) changed; a later read in
        // this transaction must re-verify rather than trust the pre-write memo.
        #[cfg(feature = "permissions")]
        self.checks.forget_verified(akey);

        Ok(())
    }

    /// Writes an a-node's entry blob and refreshes its inode — on creation all
    /// three times are set; on overwrite only `modified` moves.
    ///
    /// Under `permissions`, an authenticated user also stamps a fresh a-node's default ACL at once,
    /// for an access check later in the transaction to see, but leaves both its integrity tags to the commit,
    /// which seals every a-node written this way in batches (see `seal_unsealed`).
    pub(super) fn put_entry(&mut self, akey: AKey, entry: &[u8]) -> AdbResult<()> {
        self.hold(akey)?;
        self.write_entry(akey, entry)?;

        cfg_select! {
            // Protected build: an authenticated user stamps the timestamps and the default ACL,
            // in one read-modify-write of the inode, and records the a-node as unsealed, for the commit to seal;
            // an unrestricted handle (an unprotected database) only records the write time.
            feature = "permissions" => {
                match self.principal {
                    Principal::User(session) => {
                        // The root carries no ACL; every other fresh a-node is owned by the writer.
                        let owner = (akey != AKey::ROOT).then_some(session.uid());

                        inode::stamp(self.inodes, self.table.id, akey, self.now, owner)?;
                        self.dirs.unsealed_put(akey);
                    }
                    _ => inode::touch(self.inodes, self.table.id, akey, self.now)?,
                }
            }
            // Timestamps-only build: record the write time in the inode.
            feature = "entry-timestamps" => {
                inode::touch(self.inodes, self.table.id, akey, self.now)?;
            }
            _ => {}
        }

        Ok(())
    }

    /// Writes a batch of a-node entries and refreshes their inodes, as [`put_entry`](Self::put_entry) does for each,
    /// except that an authenticated user's batch is sealed at once, across threads under the `parallel` feature,
    /// rather than left for the commit.
    pub(super) fn put_entries(&mut self, entries: &[(AKey, &[u8])]) -> AdbResult<()> {
        #[cfg(feature = "permissions")]
        if let Principal::User(session) = self.principal {
            return self.put_sealed_entries(session, entries);
        }

        for &(akey, entry) in entries {
            self.put_entry(akey, entry)?;
        }

        Ok(())
    }

    /// Writes an authenticated user's batch of a-node entries: stamps each inode as [`put_entry`](Self::put_entry)
    /// does, seals every a-node at once, then writes each inode back with its tags.
    #[cfg(feature = "permissions")]
    fn put_sealed_entries(&mut self, session: &Session, entries: &[(AKey, &[u8])]) -> AdbResult<()> {
        let mut pending = Vec::with_capacity(entries.len());
        let mut batch = Vec::with_capacity(entries.len());

        for &(akey, entry) in entries {
            self.write_entry(akey, entry)?;

            // These bytes supersede any written straight through before them, and are sealed below:
            // the commit's seal of the unsealed a-nodes must not seal this one again.
            self.dirs.unsealed_forget(akey);

            // The root carries no ACL; every other fresh a-node is owned by the writer.
            let owner = (akey != AKey::ROOT).then_some(session.uid());
            let mut unsealed = inode::read_for_seal(self.inodes, self.table.id, akey, owner)?;
            unsealed.touch(self.now);

            batch.push(Sealable {
                akey,
                entry,
                acl: unsealed.acl(),
            });

            pending.push(unsealed);
        }

        let seals = perm::seal::seal_all(session.key(), session.signer(), self.table.id, &batch);
        for (unsealed, seal) in pending.into_iter().zip(seals) {
            unsealed.seal(self.inodes, seal.mac, seal.sig)?;
        }

        Ok(())
    }

    /// Seals every a-node the writes of this transaction left unsealed, before it commits,
    /// in batches of at most [`MAX_BATCH`](perm::seal::MAX_BATCH) a-nodes spread across threads under `parallel`.
    ///
    /// Each a-node is sealed over the entry and the ACL it holds now, so one written several times,
    /// or whose ACL changed since, is sealed once, over its final state.
    /// A no-op unless this handle is an authenticated user, the only one that leaves an a-node unsealed.
    #[cfg(feature = "permissions")]
    pub(in super::super) fn seal_unsealed(&mut self) -> AdbResult<()> {
        let Principal::User(session) = self.principal else {
            return Ok(());
        };

        for akeys in self.dirs.take_unsealed().chunks(perm::seal::MAX_BATCH) {
            self.seal_written(session, akeys)?;
        }

        Ok(())
    }

    /// Seals one batch of a-nodes written straight to the engine, their inodes already stamped:
    /// reads each inode, borrows each entry in place, out of the engine's page, seals them all at once,
    /// then writes each inode back with its tags.
    #[cfg(feature = "permissions")]
    fn seal_written(&mut self, session: &Session, akeys: &[AKey]) -> AdbResult<()> {
        // Each inode was stamped as its a-node was written, its ACL included: only its tags are left.
        let mut pending = Vec::with_capacity(akeys.len());
        for &akey in akeys {
            pending.push(inode::read_for_seal(self.inodes, self.table.id, akey, None)?);
        }

        // The entries are borrowed for the seal alone, and released before the inodes are written back.
        let seals = {
            let mut pages = Vec::with_capacity(akeys.len());
            for &akey in akeys {
                // A removed a-node leaves the unsealed set, so each one sealed here has an entry.
                let Some(page) = self.data.get(u128::from(akey)).engine()? else {
                    // no-coverage:start
                    return Err(AdbError::Corrupt(String::from("sealing an a-node with no entry")));
                    // no-coverage:stop
                };

                pages.push(page);
            }

            let batch: Vec<Sealable<'_>> = akeys
                .iter()
                .zip(&pages)
                .zip(&pending)
                .map(|((akey, page), unsealed)| Sealable {
                    akey:  *akey,
                    entry: page.value(),
                    acl:   unsealed.acl(),
                })
                .collect();

            perm::seal::seal_all(session.key(), session.signer(), self.table.id, &batch)
        };

        for (unsealed, seal) in pending.into_iter().zip(seals) {
            unsealed.seal(self.inodes, seal.mac, seal.sig)?;
        }

        Ok(())
    }

    /// Writes an **existing** file's edited entry bytes.
    /// With the write-back cache active the bytes are buffered (and written — and, under `permissions`, sealed —
    /// once at the commit-time flush), so a burst of edits to one value pays a single re-encode and signature;
    /// without it (an indexed database) the entry is written straight through, and its seal waits for the commit.
    /// Only an existing file — whose inode and ACL are already in place — edits this way;
    /// a fresh `store` writes through so its ACL lands at once.
    pub(super) fn put_file_edit(&mut self, akey: AKey, entry: Vec<u8>) -> AdbResult<()> {
        if self.buffering() {
            // The buffered bytes are read back (buffer-first) as this a-node's state; a
            // later engine read would trust its pre-edit memo, so drop that mark.
            #[cfg(feature = "permissions")]
            self.checks.forget_verified(akey);

            self.dirs.file_put(akey, entry);

            return Ok(());
        }

        self.put_entry(akey, entry.as_slice())
    }

    /// Has the entry of a-node `akey`, which a move has just taken into directory `parent`, record it.
    ///
    /// The a-node holds what it did, so its times stay as they are. Its seal covers its whole entry,
    /// and so waits for the commit, as that of an a-node written with [`put_entry`](Self::put_entry) does.
    /// One that the write-back cache holds changes there, for the commit-time flush to write.
    pub(super) fn put_in_parent(&mut self, akey: AKey, parent: AKey) -> AdbResult<()> {
        let recorded = self.recorded_parent(parent);
        if self.dirs.dirty()
            && self
                .dirs
                .write(|dirs| dirs.get_mut(&akey).map(|dir| dir.parent = recorded))
                .is_some()
        {
            return Ok(());
        }

        let entry = self.entry_in(akey, parent)?.ok_or_else(missing_entry)?;
        if self.dirs.file_get(akey).is_some() {
            self.dirs.file_put(akey, entry);

            return Ok(());
        }

        self.hold(akey)?;
        self.write_entry(akey, &entry)?;

        #[cfg(feature = "permissions")]
        if let Principal::User(_) = self.principal {
            self.dirs.unsealed_put(akey);
        }

        Ok(())
    }

    /// Removes an a-node's entry blob together with its inode.
    pub(super) fn remove_entry(&mut self, akey: AKey) -> AdbResult<()> {
        self.hold(akey)?;
        self.data.remove(u128::from(akey)).engine()?;

        // The a-node is gone, its inode and ACL with it: nothing it passed holds any longer.
        #[cfg(feature = "permissions")]
        self.checks.forget(akey);

        #[cfg(feature = "entry-timestamps")]
        inode::forget(self.inodes, self.table.id, akey)?;

        // Drop any buffered copy so the commit-time flush never resurrects it.
        self.dirs.forget(akey);

        Ok(())
    }

    /// Reads `akey`'s entry, first verifying its integrity tag (for a keyed
    /// principal), so a writer never trusts — nor launders into a fresh tag —
    /// a blob altered outside the library. `None` if the a-node is absent.
    pub(super) fn read_verified(&self, akey: AKey) -> AdbResult<Option<Vec<u8>>> {
        // A file edited earlier in this transaction lives in the buffer — our own
        // trusted state (sealed only at the commit-time flush), so return it without
        // an integrity re-check, copied for the caller to edit.
        if let Some(entry) = self.dirs.file_get(akey) {
            return Ok(Some(Vec::clone(&entry)));
        }

        let entry = read_entry(&*self.data, akey)?;

        #[cfg(feature = "permissions")]
        if let Some(ref bytes) = entry {
            self.verify_integrity(akey, bytes)?;
        }

        Ok(entry)
    }

    /// Whether the entry of a-node `akey` holds `expected`, `false` when it has none.
    /// The entry is read as [`read_verified`](Self::read_verified) reads it — the write-back cache's trusted,
    /// any other verified — but compared where it lives, uncopied:
    /// one the cache shares with `expected` holds it at once.
    pub(super) fn holds_entry(&self, akey: AKey, expected: &Arc<Vec<u8>>) -> AdbResult<bool> {
        if let Some(entry) = self.dirs.file_get(akey)
            && Arc::ptr_eq(&entry, expected)
        {
            return Ok(true);
        }

        Ok(self
            .with_entry(akey, |entry| Ok(entry == expected.as_slice()))?
            .unwrap_or(false))
    }

    /// Whether a-node `akey` exists — a bare presence probe that neither copies the
    /// entry nor verifies it (any actual read of its bytes still verifies). Lets a
    /// caller that only needs "is it there?" skip materializing a whole blob.
    pub(super) fn has_entry(&self, akey: AKey) -> AdbResult<bool> {
        // A directory mutated in this transaction lives in the write-back cache, which
        // is authoritative until the commit-time flush.
        if self.dirs.dirty() && self.dirs.read(|dirs| dirs.contains_key(&akey)) {
            return Ok(true);
        }

        Ok(self.data.get(u128::from(akey)).engine()?.is_some())
    }

    /// Fetches `akey`'s entry, verifies its integrity tag (for a keyed principal),
    /// and hands the **borrowed** entry bytes to `f`. Unlike [`read_verified`], it
    /// never copies the blob into an owned buffer — a read-only navigation (a child
    /// lookup, a kind probe, a directory listing) reads what it needs straight out
    /// of the engine page and drops the guard. `None` if the a-node is absent.
    ///
    /// [`read_verified`]: Self::read_verified
    fn with_entry<R>(&self, akey: AKey, f: impl FnOnce(&[u8]) -> AdbResult<R>) -> AdbResult<Option<R>> {
        // A file edited in this transaction is authoritative and trusted; read it from
        // the buffer, past the engine and its integrity check (it is sealed only at the
        // commit-time flush).
        if let Some(entry) = self.dirs.file_get(akey) {
            return f(&entry).map(Some);
        }

        let Some(guard) = self.data.get(u128::from(akey)).engine()? else {
            return Ok(None);
        };

        let entry = guard.value();

        #[cfg(feature = "permissions")]
        self.verify_integrity(akey, entry)?;

        f(entry).map(Some)
    }

    /// The entry that holds what that of a-node `akey` does, for an a-node in directory `parent`.
    /// That of `akey` is read, and verified, as [`with_entry`](Self::with_entry) does: `None` if the a-node is absent.
    pub(super) fn entry_in(&self, akey: AKey, parent: AKey) -> AdbResult<Option<Vec<u8>>> {
        let recorded = self.recorded_parent(parent);

        self.with_entry(akey, |entry| with_parent(entry, recorded))
    }

    /// The child of directory `parent` named `name`, verifying `parent`'s
    /// integrity first. `None` if `parent` is absent, is a file, or has no such child.
    pub(super) fn child(&self, parent: AKey, name: &str) -> AdbResult<Option<AKey>> {
        // A directory buffered in this transaction is authoritative; read it there.
        if self.dirs.dirty()
            && let Some(found) = self
                .dirs
                .read(|dirs| dirs.get(&parent).map(|dir| dir.children.get(name).copied()))
        {
            return Ok(found);
        }

        Ok(self
            .with_entry(parent, |entry| {
                let (kind, payload) = entry_split(entry)?;
                if kind != EntryKind::Dir {
                    return Ok(None);
                }

                ArchivedDir::new(payload)?.get(name)
            })?
            .flatten())
    }

    /// The filesystem kind of `akey`, verifying its integrity first. `None` if
    /// the a-node is absent.
    pub(super) fn kind(&self, akey: AKey) -> AdbResult<Option<EntryKind>> {
        // A buffered a-node is always a directory (only directories buffer).
        if self.dirs.dirty() && self.dirs.read(|dirs| dirs.contains_key(&akey)) {
            return Ok(Some(EntryKind::Dir));
        }

        self.with_entry(akey, |entry| Ok(entry_split(entry)?.0))
    }

    /// Directory `akey`, decoded for its caller to edit, verifying its integrity first.
    /// `None` if the a-node is absent. Errors if `akey` is a file.
    fn dir(&self, akey: AKey) -> AdbResult<Option<Directory>> {
        // A directory buffered in this transaction is authoritative.
        if self.dirs.dirty()
            && let Some(dir) = self.dirs.read(|dirs| dirs.get(&akey).cloned())
        {
            return Ok(Some(dir));
        }

        self.with_entry(akey, Directory::read)
    }

    /// Directory `akey`, as [`dir`](Self::dir) decodes it, for a link to be added to it or removed from it:
    /// a directory that a path goes through, so that one with no entry is a corrupted one.
    pub(super) fn dir_to_link(&self, akey: AKey) -> AdbResult<Directory> {
        self.dir(akey)?.ok_or_else(missing_entry)
    }

    /// Directory `akey`'s children as an owned map, verifying its integrity first
    /// (empty if the a-node is absent). Errors if `akey` is a file.
    pub(super) fn dir_children(&self, akey: AKey) -> AdbResult<BTreeMap<SmolStr, AKey>> {
        Ok(self.dir(akey)?.map_or_default(|dir| dir.children))
    }

    /// The child keys that a removal of `akey` goes down to, read borrowed
    /// (and verified) in one shot: `None` if the a-node is absent, an empty vec for a
    /// file, and its children for a directory. Deleting a file therefore never copies
    /// its (possibly large) blob just to learn it has no children.
    pub(super) fn cascade_children(&self, akey: AKey) -> AdbResult<Option<Vec<AKey>>> {
        // A buffered directory is authoritative: yield its cached children.
        if self.dirs.dirty()
            && let Some(children) = self.dirs.read(|dirs| {
                dirs.get(&akey)
                    .map(|dir| dir.children.values().copied().collect::<Vec<_>>())
            })
        {
            return Ok(Some(children));
        }

        self.with_entry(akey, |entry| {
            let (kind, payload) = entry_split(entry)?;
            match kind {
                EntryKind::File => Ok(Vec::new()),
                EntryKind::Dir => Ok(ArchivedDir::new(payload)?
                    .entries()?
                    .into_iter()
                    .map(|(_, child)| child)
                    .collect()),
            }
        })
    }

    /// Whether directory writes should buffer in the write-back cache (an index-free
    /// database) rather than re-encode and write the blob on every link.
    pub(super) fn buffering(&self) -> bool {
        self.dirs.active()
    }

    /// The transaction's resolution epoch (see [`WriteBuffer::resolution_epoch`]).
    /// A mutable cursor's key hint is trusted only while it is unchanged, so an
    /// interleaved relink or ACL change invalidates the hint (see [`resolve_target`]).
    ///
    /// [`resolve_target`]: super::table::resolve_target
    pub(super) fn resolution_epoch(&self) -> u64 {
        self.dirs.resolution_epoch()
    }

    /// Bumps the resolution epoch after a `name → child` relink or an ACL change,
    /// invalidating any cursor hint captured before it.
    pub(super) fn bump_resolution(&self) {
        self.dirs.bump_resolution();
    }

    /// Buffers `dir` as directory `akey` (a fresh or replaced one),
    /// to be encoded and written once at commit.
    pub(super) fn buffer_dir(&self, akey: AKey, dir: Directory) {
        self.dirs.write(|dirs| {
            dirs.insert(akey, dir);
        });
    }

    /// Adds a `name → child` link to directory `parent` in the write-back cache,
    /// seeding it from the engine on first touch. A bulk of links then mutates one
    /// in-memory map (O(1) each) instead of re-encoding the directory blob per link.
    pub(super) fn dir_link(&self, parent: AKey, name: &str, child: AKey) -> AdbResult<()> {
        // Load the parent as it stands on its first touch this transaction.
        let seed = if self.dirs.dirty() && self.dirs.read(|dirs| dirs.contains_key(&parent)) {
            None
        } else {
            Some(self.dir_to_link(parent)?)
        };

        self.dirs.write(|dirs| {
            let dir = match seed {
                Some(loaded) => dirs.entry(parent).or_insert(loaded),
                None => dirs.get_mut(&parent).expect("the parent is buffered"),
            };

            dir.children.insert(SmolStr::from(name), child);
        });

        Ok(())
    }

    /// Removes a `name` link from directory `parent` in the write-back cache, seeding
    /// it from the engine on first touch.
    pub(super) fn dir_unlink(&self, parent: AKey, name: &str) -> AdbResult<()> {
        let seed = if self.dirs.dirty() && self.dirs.read(|dirs| dirs.contains_key(&parent)) {
            None
        } else {
            Some(self.dir_to_link(parent)?)
        };

        self.dirs.write(|dirs| {
            let dir = match seed {
                Some(loaded) => dirs.entry(parent).or_insert(loaded),
                None => dirs.get_mut(&parent).expect("the parent is buffered"),
            };

            dir.children.remove(name);
        });

        Ok(())
    }

    /// Eagerly stamps a freshly created directory's default ACL (owned by the writing
    /// user) so an access check *later in this same transaction* sees it — the
    /// directory's blob is buffered and its integrity tags are not sealed until commit,
    /// but its ACL governs traversal and must be visible at once. The root carries no
    /// ACL; an unrestricted handle stamps none.
    #[cfg(feature = "permissions")]
    pub(super) fn stamp_new_dir_acl(&mut self, akey: AKey) -> AdbResult<()> {
        if akey != AKey::ROOT
            && let Principal::User(session) = self.principal
        {
            set_default_acl(self.inodes, self.table.id, akey, session.uid())?;
        }

        Ok(())
    }

    /// Verifies `akey`'s integrity tag over `entry` and its current ACL, erroring
    /// with [`AdbError::Tampered`] on a mismatch. A no-op for an unrestricted
    /// handle or the keyless guest (a non-protected database has no integrity key).
    #[cfg(feature = "permissions")]
    fn verify_integrity(&self, akey: AKey, entry: &[u8]) -> AdbResult<()> {
        let Principal::User(session) = self.principal else {
            return Ok(());
        };

        // Skip a repeat verification of an a-node this transaction verified already, in this operation or another.
        // The mark is forgotten whenever the a-node's entry or ACL is written (see `CheckMemo`),
        // so it never masks a change this transaction makes, and an external tamper is still
        // caught on the first read (a fresh transaction starts with an empty memo).
        if self.checks.verified(akey) {
            return Ok(());
        }

        // An a-node this transaction wrote straight through holds its own write, trusted as a buffered entry is:
        // its tags are sealed only at commit, so the ones it holds do not cover its entry yet.
        if self.dirs.unsealed_contains(akey) {
            return Ok(());
        }

        // The ACL and MAC come from one inode decode (the tag binds both).
        let (acl, mac, _sig) = read_meta(&*self.inodes, self.table.id, akey)?;
        let acl = acl.map_or_default(|acl| acl.encode());
        let expected = perm::integrity::mac_value(session.key(), self.table.id, akey, entry, &acl);

        match mac {
            Some(mac) if perm::integrity::ct_eq(&mac, &expected) => {
                self.checks.mark_verified(akey);

                Ok(())
            }
            _ => Err(AdbError::Tampered(format!(
                "integrity check failed for an a-node in table '{}'",
                self.table.name
            ))),
        }
    }

    /// Reads `akey`'s ACL — a missing one (e.g. an a-node predating protection)
    /// defaults to master-owned — and checks the principal holds the `needed` grade.
    /// A grade granted earlier in the transaction answers the check of any weaker one without reading the ACL again,
    /// until a change of that ACL forgets it.
    #[cfg(feature = "permissions")]
    pub(super) fn check(&self, akey: AKey, needed: Rights) -> AdbResult<()> {
        if self.checks.granted(akey, needed) {
            return Ok(());
        }

        let acl = read_acl(&*self.inodes, self.table.id, akey)?;
        perm::access::authorize(self.principal, akey, acl.as_ref(), needed)?;

        self.checks.grant(akey, needed);

        Ok(())
    }

    /// Resolves `path` to an a-node key, checking `Access` on every directory
    /// traversed. `None` if a component along the way is missing.
    #[cfg(feature = "permissions")]
    pub(super) fn resolve(&self, path: &APath) -> AdbResult<Option<AKey>> {
        let mut akey = AKey::ROOT;
        for name in path.names() {
            self.check(akey, Rights::Access)?;
            match self.child(akey, name.as_str())? {
                Some(child) => akey = child,
                None => return Ok(None),
            }
        }

        Ok(Some(akey))
    }

    /// Resolves `path` with no access checks (this build has no permission system),
    /// walking through [`child`](Self::child) so buffered directories are honoured.
    #[cfg(not(feature = "permissions"))]
    pub(super) fn resolve(&self, path: &APath) -> AdbResult<Option<AKey>> {
        let mut akey = AKey::ROOT;
        for name in path.names() {
            match self.child(akey, name.as_str())? {
                Some(child) => akey = child,
                None => return Ok(None),
            }
        }

        Ok(Some(akey))
    }

    /// Reads `akey`'s ACL, if it has one.
    #[cfg(feature = "permissions")]
    pub(super) fn acl(&self, akey: AKey) -> AdbResult<Option<Acl>> {
        read_acl(&*self.inodes, self.table.id, akey)
    }

    /// Replaces `akey`'s ACL.
    #[cfg(feature = "permissions")]
    pub(super) fn write_acl(&mut self, akey: AKey, acl: Acl) -> AdbResult<()> {
        // The integrity tags bind the ACL, and the ACL decides every grade:
        // a later read re-verifies the a-node, and a later check reads its new ACL.
        self.checks.forget(akey);

        // The new ACL may deny the traversal of a directory a mutable cursor's path runs through,
        // so no key hint resolved before it is trusted after it.
        self.bump_resolution();

        set_acl(self.inodes, self.table.id, akey, acl)
    }

    /// Re-seals `akey`'s integrity tags after an ACL change: the entry bytes are
    /// unchanged, but both tags also bind the ACL, so each must be recomputed.
    /// An a-node whose seal waits for the commit is left to it, sealed there over its final entry and ACL.
    #[cfg(feature = "permissions")]
    pub(super) fn reseal_integrity(&mut self, akey: AKey) -> AdbResult<()> {
        if let Principal::User(session) = self.principal
            && !self.seal_waits(akey)
        {
            // The engine holds the current entry:
            // the commit seals instead any a-node this transaction buffered or wrote straight through.
            // No integrity re-check here: the stored tags are exactly what this call is about to recompute,
            // and they no longer match the just-changed ACL.
            let Some(entry) = read_entry(&*self.data, akey)? else {
                // A resolved a-node the transaction neither buffered nor wrote has an entry in the engine.
                // no-coverage:start
                return Ok(());
                // no-coverage:stop
            };

            let acl = read_acl(&*self.inodes, self.table.id, akey)?.map_or_default(|acl| acl.encode());

            let mac = perm::integrity::mac_value(session.key(), self.table.id, akey, &entry, &acl);
            seal_mac(self.inodes, self.table.id, akey, mac)?;

            let sig = perm::integrity::sign_value(session.signer(), self.table.id, akey, &entry, &acl);
            seal_sig(self.inodes, self.table.id, akey, sig)?;
        }

        Ok(())
    }

    /// Whether `akey`'s seal waits for the commit: this transaction wrote it straight through, or buffered it.
    #[cfg(feature = "permissions")]
    fn seal_waits(&self, akey: AKey) -> bool {
        self.dirs.unsealed_contains(akey)
            || self.dirs.file_contains(akey)
            || (self.dirs.dirty() && self.dirs.read(|dirs| dirs.contains_key(&akey)))
    }

    /// The top-most a-nodes that `uid` owns in this table, which the removal of the user reaps:
    /// an owned directory stands for its whole subtree, whoever owns what it holds.
    /// Read bypassing ACL checks (the caller must already be an authorized administrator).
    #[cfg(feature = "permissions")]
    pub(in super::super) fn owned_by(&self, uid: u32) -> AdbResult<Vec<Owned>> {
        owned_by(self, uid)
    }

    /// Deletes each a-node of `owned` with its whole subtree, bypassing ACL checks
    /// (the caller must already be an authorized administrator).
    #[cfg(feature = "permissions")]
    pub(in super::super) fn reap(&mut self, owned: &[Owned]) -> AdbResult<()> {
        for value in owned {
            let Some(child) = self.child(value.parent, &value.name)? else {
                // no-coverage:start — each one is a top-most owned a-node, inside no other one
                continue;
                // no-coverage:stop
            };

            let reaped = whole(self, child)?;

            remove_all(self, reaped)?;
            unlink_child(self, value.parent, &value.name)?;
        }

        Ok(())
    }
}
