//! Sealing a batch of a-nodes at once: both integrity tags of each — the keyed MAC and the Ed25519 signature —
//! computed across threads under the `parallel` feature.
//!
//! An a-node's seal costs a signature (about 12 µs) and two BLAKE3 passes over its entry, and depends on no other
//! a-node, so a batch splits freely. The caller reads every input and writes every tag back on its own thread,
//! where the engine's tables stay; only the sealing itself is shared out. The batches are a commit's flush of its
//! write-back cache, a commit's seal of every a-node its transaction wrote straight to the engine,
//! and a promotion's back-fill of every a-node written before it.

use super::integrity::{self, MAC_LEN};
use crate::{
    crypto::{Signer, SIG_LEN},
    AKey,
};

/// The fewest seals worth a thread of their own: spawning one costs about as much as one or two seals,
/// and this many keep it busy long enough to repay that. Measured on commits of 32 to 256 sealed edits,
/// 16 beat both 8 (more threads than the batch repays) and 32 (fewer than it keeps busy).
#[cfg(feature = "parallel")]
const SEALS_PER_THREAD: usize = 16;

/// The most a-nodes a caller that reads its batch out of the engine hands [`seal_all`] at once.
/// What a batch holds grows with it, some hundreds of bytes per a-node besides its entry, borrowed in place;
/// each batch spawns its threads anew, which this many seals repay many times over.
/// Measured on commits of 65 536 fresh values, 4 096 and an unbounded batch did no better.
#[cfg(not(test))]
pub(crate) const MAX_BATCH: usize = 16_384;

/// The most a-nodes a caller that reads its batch out of the engine hands [`seal_all`] at once:
/// under unit tests, few enough for a commit of some dozens of values to seal several batches,
/// and still enough for each to be spread across threads under `parallel`.
#[cfg(test)]
pub(crate) const MAX_BATCH: usize = 40;

/// What sealing one a-node covers: its key, its stored entry, and its encoded ACL.
pub(crate) struct Sealable<'a> {
    /// The a-node's key.
    pub(crate) akey:  AKey,
    /// The a-node's stored entry, as [`entry_split`](crate::engine::entry_split) reads it:
    /// its kind tag ([`EntryKind`](crate::engine::EntryKind)), then its blob. Both tags cover the whole entry,
    /// so they bind the kind as well as the blob.
    pub(crate) entry: &'a [u8],
    /// The a-node's encoded ACL, empty when it has none.
    pub(crate) acl:   Vec<u8>,
}

/// Both integrity tags of one a-node.
pub(crate) struct Seal {
    /// The keyed MAC an authenticated reader verifies.
    pub(crate) mac: [u8; MAC_LEN],
    /// The signature a keyless guest verifies with the public key.
    pub(crate) sig: [u8; SIG_LEN],
}

/// Seals every a-node of `batch`, in table `table`, under the integrity `key` and `signer`,
/// returning their tags in `batch` order. Under `parallel` a large enough batch is spread across threads.
pub(crate) fn seal_all(key: &[u8], signer: &Signer, table: &str, batch: &[Sealable<'_>]) -> Vec<Seal> {
    let seal = |item: &Sealable<'_>| Seal {
        mac: integrity::mac_value(key, table, item.akey, item.entry, &item.acl),
        sig: integrity::sign_value(signer, table, item.akey, item.entry, &item.acl),
    };

    #[cfg(feature = "parallel")]
    {
        crate::parallel::map(batch, SEALS_PER_THREAD, seal)
    }

    #[cfg(not(feature = "parallel"))]
    {
        batch.iter().map(seal).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto;

    #[test]
    fn a_batch_seals_each_a_node_as_it_would_be_sealed_alone() {
        let key = crypto::random_key().unwrap();
        let signer = Signer::new(&crypto::random_seed().unwrap());

        // A batch too small to share out, and one large enough to be spread across threads under `parallel`.
        for len in [3usize, 200] {
            let entries: Vec<Vec<u8>> = (0..len).map(|i| vec![i as u8; 1 + i % 50]).collect();
            let batch: Vec<Sealable<'_>> = entries
                .iter()
                .enumerate()
                .map(|(i, entry)| Sealable {
                    akey: AKey::from(i as u128 + 1),
                    entry,
                    acl: vec![i as u8; i % 3],
                })
                .collect();

            let seals = seal_all(&key, &signer, "t", &batch);

            // Ed25519 signatures are deterministic, so each tag must match the one the a-node gets sealed alone.
            assert_eq!(seals.len(), batch.len());
            for (item, seal) in batch.iter().zip(&seals) {
                assert_eq!(
                    seal.mac,
                    integrity::mac_value(&key, "t", item.akey, item.entry, &item.acl)
                );
                assert_eq!(
                    seal.sig,
                    integrity::sign_value(&signer, "t", item.akey, item.entry, &item.acl)
                );
            }
        }
    }
}
