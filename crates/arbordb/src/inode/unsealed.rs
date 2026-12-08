//! [`UnsealedInode`] — an a-node's inode read for a protected write and held until both its integrity tags are known,
//! so that a batch can read every inode it writes, seal all its a-nodes at once, then write each inode back.

use super::{acl::Acl, functions::inode_key, node::Inode, InodeTable};
use crate::{crypto::SIG_LEN, error::AdbResult, AKey};
use redb::ReadableTable;

/// An a-node's inode, read for a protected write and held until both its integrity tags are known.
///
/// A write stamps the inode through it and writes it back with [`write`](Self::write), its tags left for later
/// (see [`stamp`](super::stamp)); a batch reads every inode it seals first, seals all the a-nodes at once,
/// then writes each inode back with [`seal`](Self::seal).
pub(crate) struct UnsealedInode {
    /// The inode's `$inodes` key.
    key:   Vec<u8>,
    /// The decoded inode, its ACL settled.
    inode: Inode,
}

impl UnsealedInode {
    /// Records a write at `now`: sets `modified` and, on first sight, `created` and `accessed`.
    pub(crate) fn touch(&mut self, now: i64) {
        self.inode.record_write(now);
    }

    /// The encoded ACL both integrity tags bind, empty when the a-node has none.
    pub(crate) fn acl(&self) -> Vec<u8> {
        self.inode.acl().map(|acl| acl.encode()).unwrap_or_default()
    }

    /// Stores both integrity tags and writes the inode back, every section at once.
    pub(crate) fn seal(mut self, inodes: &mut InodeTable, mac: [u8; 32], sig: [u8; SIG_LEN]) -> AdbResult<()> {
        self.inode.set_mac(mac);
        self.inode.set_sig(sig);

        self.write(inodes)
    }

    /// Writes the inode back as it stands, every section at once.
    /// Tags it held before are kept as they were, until a seal replaces them.
    pub(crate) fn write(self, inodes: &mut InodeTable) -> AdbResult<()> {
        inodes.insert(self.key.as_slice(), self.inode.encode().as_slice())?;

        Ok(())
    }
}

/// Reads a-node `akey`'s inode in table `table` for a seal, writing nothing back until [`UnsealedInode::seal`].
///
/// It stamps the default ACL owned by `owner` when the a-node has none yet and `owner` is `Some`,
/// so an a-node that already has an ACL keeps it.
pub(crate) fn read_for_seal(
    inodes: &InodeTable,
    table: &str,
    akey: AKey,
    owner: Option<u32>,
) -> AdbResult<UnsealedInode> {
    let key = inode_key(table, akey);

    let mut inode = match inodes.get(key.as_slice())? {
        Some(guard) => Inode::decode(guard.value())?,
        None => Inode::default(),
    };

    // A fresh non-root a-node gets its owner's default ACL; an overwrite keeps the
    // ACL already there (so re-storing a file never resets its permissions).
    if let Some(owner) = owner
        && inode.acl().is_none()
    {
        inode.set_acl(Acl::default_for(owner));
    }

    Ok(UnsealedInode {
        key,
        inode,
    })
}
