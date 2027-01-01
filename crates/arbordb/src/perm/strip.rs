//! The removal of a group from the ACL of every a-node that names it.
//!
//! Both integrity tags of an a-node bind its ACL, so each one that loses the group is sealed again,
//! or every read would find it tampered with. It is verified first, as a change of its ACL through a transaction
//! verifies it: a seal over an entry altered outside the library would make the alteration pass for a write of its own.

use redb::{ReadableTable, WriteTransaction};

use super::{
    integrity,
    seal::{seal_all, Sealable, MAX_BATCH},
};
use crate::{
    crypto::Signer,
    engine::{data_def, EngineResult, META_TABLE},
    error::{AdbError, AdbResult},
    inode::{naming_group, read_for_seal, INODES_TABLE},
    tables::TableNames,
};

/// Takes group `gid` out of the ACL of every a-node that names it, in every table that `txn` writes,
/// and seals each one again under the integrity `key` and `signer`: one write of its inode per a-node,
/// in batches of at most [`MAX_BATCH`] a-nodes, spread across threads under `parallel`.
///
/// It verifies each a-node first, over the entry and the ACL its keyed MAC binds:
/// one altered outside the library fails it with [`Tampered`](AdbError::Tampered),
/// and the caller then drops `txn`, which takes back every ACL it changed.
pub(crate) fn strip_group(txn: &WriteTransaction, key: &[u8], signer: &Signer, gid: u32) -> AdbResult<()> {
    let mut inodes = txn.open_table(INODES_TABLE).engine()?;

    for (table, akeys) in naming_group(&inodes, gid)? {
        let data = txn.open_table(data_def(&table)).engine()?;

        for akeys in akeys.chunks(MAX_BATCH) {
            let mut pending = Vec::with_capacity(akeys.len());
            for &akey in akeys {
                pending.push(read_for_seal(&inodes, &table, akey, None)?);
            }

            // The entries are borrowed in place, out of the engine's pages, for the verification and the seal alone,
            // and released before the inodes are written back.
            let seals = {
                let mut pages = Vec::with_capacity(akeys.len());
                for &akey in akeys {
                    let Some(page) = data.get(u128::from(akey)).engine()? else {
                        // no-coverage:start — an a-node's inode goes with its entry, so only a corrupted store fails
                        // this
                        return Err(AdbError::Corrupt(String::from(
                            "an ACL names a group for an a-node with no entry",
                        )));
                        // no-coverage:stop
                    };

                    pages.push(page);
                }

                let mut batch = Vec::with_capacity(akeys.len());
                for ((&akey, page), unsealed) in akeys.iter().zip(&pages).zip(&mut pending) {
                    let expected = integrity::mac_value(key, &table, akey, page.value(), &unsealed.acl());
                    if !unsealed.mac().is_some_and(|mac| integrity::ct_eq(&mac, &expected)) {
                        return Err(tampered(txn, &table)?);
                    }

                    unsealed.strip_group(gid);

                    batch.push(Sealable {
                        akey,
                        entry: page.value(),
                        acl: unsealed.acl(),
                    });
                }

                seal_all(key, signer, &table, &batch)
            };

            for (unsealed, seal) in pending.into_iter().zip(seals) {
                unsealed.seal(&mut inodes, seal.mac, seal.sig)?;
            }
        }
    }

    Ok(())
}

/// The tamper error naming the table whose identifier is `table`, as `txn` reads the names of the tables.
fn tampered(txn: &WriteTransaction, table: &str) -> AdbResult<AdbError> {
    let names = TableNames::load(&txn.open_table(META_TABLE).engine()?)?;

    Ok(AdbError::Tampered(format!(
        "integrity check failed for an a-node in table '{}'",
        names.name_of(table)
    )))
}
