//! The read/modify/write operations over the `$inodes` table: keying, timestamp
//! touches and access bumps, and (with `permissions`) ACL and integrity-tag
//! accessors. Every mutation decodes the whole inode, changes one section, and
//! re-encodes it, so no operation ever drops another feature's metadata.

#[cfg(feature = "permissions")]
use std::collections::BTreeMap;

use redb::ReadableTable;

use super::{node::Inode, datetime::NodeTimestamps, underlying_timestamps::UnderlyingTimestamps, InodeTable};
use crate::{codec::put_bytes, engine::EngineResult, error::AdbResult, AKey};

#[cfg(feature = "permissions")]
use super::{acl::Acl, unsealed::read_for_seal};

#[cfg(feature = "permissions")]
use crate::{codec::Reader, crypto::SIG_LEN, error::AdbError};

/// Encodes the composite `$inodes` key for a-node `akey` in table `table`
/// (length-prefixed name, then the 16-byte key): the inodes of one table so stand side by side,
/// for [`forget_table`] to drop them all.
pub(super) fn inode_key(table: &str, akey: AKey) -> Vec<u8> {
    let mut key = Vec::with_capacity(4 + table.len() + 16);
    put_bytes(&mut key, table.as_bytes());
    key.extend_from_slice(&akey.into_bytes());

    key
}

/// Records that a-node `akey` in `table` was just written at `now`: sets `modified`
/// (and, on first sight, `created` and `accessed`) while preserving every other
/// section.
pub(crate) fn touch(inodes: &mut InodeTable, table: &str, akey: AKey, now: i64) -> AdbResult<()> {
    let key = inode_key(table, akey);

    let mut inode = match inodes.get(key.as_slice()).engine()? {
        Some(guard) => Inode::decode(guard.value())?,
        None => Inode::default(),
    };

    inode.record_write(now);
    inodes.insert(key.as_slice(), inode.encode().as_slice()).engine()?;
    Ok(())
}

/// Records a write of a-node `akey` by an authenticated user, in a single read-modify-write of its inode,
/// and leaves both its integrity tags to a later seal — the protected write hot path.
///
/// It sets `modified` to `now` (and, on first sight, `created` and `accessed`),
/// and stamps the default ACL owned by `owner` when the a-node has none yet and `owner` is `Some`:
/// a non-root a-node, so an overwrite keeps the ACL already there.
/// The ACL lands at once, for an access check later in the transaction to see; the tags bind it with the entry,
/// so they are computed once both are final, when the transaction commits.
#[cfg(feature = "permissions")]
pub(crate) fn stamp(inodes: &mut InodeTable, table: &str, akey: AKey, now: i64, owner: Option<u32>) -> AdbResult<()> {
    let mut inode = read_for_seal(inodes, table, akey, owner)?;
    inode.touch(now);

    inode.write(inodes)
}

/// Drops a-node `akey`'s inode (called when the a-node itself is removed).
pub(crate) fn forget(inodes: &mut InodeTable, table: &str, akey: AKey) -> AdbResult<()> {
    inodes.remove(inode_key(table, akey).as_slice()).engine()?;

    Ok(())
}

/// Drops the inode of every a-node of `table` (called when the table itself is deleted).
pub(crate) fn forget_table(inodes: &mut InodeTable, table: &str) -> AdbResult<()> {
    // The length of its name comes first in each key, so that no key of another table stands between these two.
    let [first, last] = [u128::MIN, u128::MAX].map(|akey| inode_key(table, AKey::from(akey)));
    let rows = first.as_slice()..=last.as_slice();
    inodes.retain_in(rows, |_, _| false).engine()?;

    Ok(())
}

/// Advances a-node `akey`'s access time to `when` (never backwards), leaving every
/// other section intact. An a-node with no inode yet is left untouched — a deferred
/// access flush never resurrects a deleted a-node.
pub(crate) fn bump_access(inodes: &mut InodeTable, table: &str, akey: AKey, when: i64) -> AdbResult<()> {
    let key = inode_key(table, akey);

    let Some(guard) = inodes.get(key.as_slice()).engine()? else {
        return Ok(());
    };

    let mut inode = Inode::decode(guard.value())?;
    drop(guard);

    match inode.timestamps_mut() {
        Some(times) if when > times.accessed() => {
            times.set_accessed(when);
        }
        Some(_) => {
            return Ok(());
        }
        None => {
            inode.set_timestamps(UnderlyingTimestamps::new(when, when, when));
        }
    }

    inodes.insert(key.as_slice(), inode.encode().as_slice()).engine()?;

    Ok(())
}

/// Reads a-node `akey`'s timestamps, or `None` if it has no inode yet.
pub(crate) fn read_timestamps<R>(inodes: &R, table: &str, akey: AKey) -> AdbResult<Option<NodeTimestamps>>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    let Some(guard) = inodes.get(inode_key(table, akey).as_slice()).engine()? else {
        return Ok(None);
    };

    match Inode::decode(guard.value())?.timestamps() {
        Some(times) => Ok(Some(times.into_node_times()?)),
        None => Ok(None),
    }
}

/// Reads a-node `akey`'s ACL, or `None` if it has none yet.
#[cfg(feature = "permissions")]
pub(crate) fn read_acl<R>(inodes: &R, table: &str, akey: AKey) -> AdbResult<Option<Acl>>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    let Some(guard) = inodes.get(inode_key(table, akey).as_slice()).engine()? else {
        return Ok(None);
    };

    Ok(Inode::decode(guard.value())?.acl())
}

/// An a-node's ACL and both integrity tags, decoded together by [`read_meta`]: the
/// ACL authorizes access, and one of the two tags (keyed MAC for a user, signature
/// for a guest) verifies the value.
#[cfg(feature = "permissions")]
pub(crate) type Meta = (Option<Acl>, Option<[u8; 32]>, Option<[u8; SIG_LEN]>);

/// Reads a-node `akey`'s ACL and both integrity tags in a **single** decode of the
/// inode — the read/verify hot path, where authorization needs the ACL and
/// verification needs the ACL plus one of the tags. Returns all-`None` if the a-node
/// has no inode yet.
#[cfg(feature = "permissions")]
pub(crate) fn read_meta<R>(inodes: &R, table: &str, akey: AKey) -> AdbResult<Meta>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    let Some(guard) = inodes.get(inode_key(table, akey).as_slice()).engine()? else {
        return Ok((None, None, None));
    };

    let inode = Inode::decode(guard.value())?;

    Ok((inode.acl(), inode.mac(), inode.sig()))
}

/// Reads a-node `akey`'s raw inode bytes (an owned copy), or `None` if it has no
/// inode yet. Feeds the read-side inode cache, which stores the undecoded blob
/// (principal-independent, so it is safe to share) and decodes it per read — a
/// decode that allocates nothing for the common default ACL — and keeps what a write of the a-node replaces,
/// for [`restore_inode_bytes`] to put it back when the write is taken back.
pub(crate) fn read_inode_bytes<R>(inodes: &R, table: &str, akey: AKey) -> AdbResult<Option<Vec<u8>>>
where
    R: ReadableTable<&'static [u8], &'static [u8]>, {
    Ok(inodes
        .get(inode_key(table, akey).as_slice())
        .engine()?
        .map(|guard| guard.value().to_vec()))
}

/// Puts back a-node `akey`'s raw inode bytes as [`read_inode_bytes`] read them, every section at once,
/// or removes its inode when it had none: taking back the writes of the a-node made since.
pub(crate) fn restore_inode_bytes(
    inodes: &mut InodeTable,
    table: &str,
    akey: AKey,
    bytes: Option<&[u8]>,
) -> AdbResult<()> {
    let key = inode_key(table, akey);

    match bytes {
        Some(bytes) => inodes.insert(key.as_slice(), bytes).engine()?,
        None => inodes.remove(key.as_slice()).engine()?,
    };

    Ok(())
}

/// Decodes a-node metadata (ACL + both integrity tags) from already-fetched inode
/// bytes — the cached-read counterpart of [`read_meta`].
#[cfg(feature = "permissions")]
pub(crate) fn decode_meta(bytes: &[u8]) -> AdbResult<Meta> {
    let inode = Inode::decode(bytes)?;

    Ok((inode.acl(), inode.mac(), inode.sig()))
}

/// Stamps the default ACL on a-node `akey` — `owner`, `group`, and the default
/// mode — but only when it has none yet, so an overwrite preserves the ACL.
#[cfg(feature = "permissions")]
pub(crate) fn set_default_acl(inodes: &mut InodeTable, table: &str, akey: AKey, owner: u32) -> AdbResult<()> {
    let key = inode_key(table, akey);

    let mut inode = match inodes.get(key.as_slice()).engine()? {
        Some(guard) => Inode::decode(guard.value())?,
        None => Inode::default(),
    };

    if inode.acl().is_some() {
        return Ok(());
    }

    inode.set_acl(Acl::default_for(owner));
    inodes.insert(key.as_slice(), inode.encode().as_slice()).engine()?;

    Ok(())
}

/// Replaces a-node `akey`'s ACL wholesale (used by chown/set_acl).
#[cfg(feature = "permissions")]
pub(crate) fn set_acl(inodes: &mut InodeTable, table: &str, akey: AKey, acl: Acl) -> AdbResult<()> {
    let key = inode_key(table, akey);

    let mut inode = match inodes.get(key.as_slice()).engine()? {
        Some(guard) => Inode::decode(guard.value())?,
        None => Inode::default(),
    };

    inode.set_acl(acl);
    inodes.insert(key.as_slice(), inode.encode().as_slice()).engine()?;

    Ok(())
}

/// Stores a-node `akey`'s integrity tag, preserving every other section.
#[cfg(feature = "permissions")]
pub(crate) fn seal_mac(inodes: &mut InodeTable, table: &str, akey: AKey, mac: [u8; 32]) -> AdbResult<()> {
    let key = inode_key(table, akey);

    let mut inode = match inodes.get(key.as_slice()).engine()? {
        Some(guard) => Inode::decode(guard.value())?,
        None => Inode::default(),
    };

    inode.set_mac(mac);
    inodes.insert(key.as_slice(), inode.encode().as_slice()).engine()?;

    Ok(())
}

/// Stores a-node `akey`'s value signature, preserving every other section.
#[cfg(feature = "permissions")]
pub(crate) fn seal_sig(
    inodes: &mut InodeTable,
    table: &str,
    akey: AKey,
    sig: [u8; crate::crypto::SIG_LEN],
) -> AdbResult<()> {
    let key = inode_key(table, akey);

    let mut inode = match inodes.get(key.as_slice()).engine()? {
        Some(guard) => Inode::decode(guard.value())?,
        None => Inode::default(),
    };

    inode.set_sig(sig);
    inodes.insert(key.as_slice(), inode.encode().as_slice()).engine()?;

    Ok(())
}

/// The a-nodes whose ACL names group `gid`, table by table, each table's in the order of their inodes:
/// those that the removal of the group takes it from, to seal each one again.
/// Iterates the whole table, so it is O(number of a-nodes with metadata).
#[cfg(feature = "permissions")]
pub(crate) fn naming_group(inodes: &InodeTable, gid: u32) -> AdbResult<BTreeMap<String, Vec<AKey>>> {
    let mut named: BTreeMap<String, Vec<AKey>> = BTreeMap::new();

    for entry in inodes.iter().engine()? {
        let (key, value) = entry.engine()?;

        if Inode::decode(value.value())?
            .acl()
            .is_some_and(|acl| acl.has_group(gid))
        {
            let (table, akey) = split_inode_key(key.value())?;
            named.entry(table).or_default().push(akey);
        }
    }

    Ok(named)
}

/// The table and the a-node that the `$inodes` key `key` names: the inverse of [`inode_key`].
#[cfg(feature = "permissions")]
fn split_inode_key(key: &[u8]) -> AdbResult<(String, AKey)> {
    let mut reader = Reader::new(key);

    let table = std::str::from_utf8(reader.bytes()?)
        .map(str::to_string)
        // no-coverage:start — only a corrupted store holds a table name that is not UTF-8
        .map_err(|_| AdbError::Corrupt(String::from("an inode key names a table that is not UTF-8")))?;
    // no-coverage:stop

    Ok((table, AKey::from_bytes(reader.array()?)))
}
