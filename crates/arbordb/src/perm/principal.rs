//! The identity a database handle acts as.

use std::sync::atomic::{AtomicBool, Ordering};

use super::constants::{GUEST_USER, MASTER_UID, MASTER_GID, SUPER_GID};
use crate::{
    crypto::{Signer, KEY_LEN, PUBKEY_LEN, SEED_LEN},
    error::{AdbError, AdbResult},
};

/// The identity a database handle acts as.
pub(crate) enum Principal {
    /// The `permissions` feature is compiled in, but this database has no
    /// permission system — every operation is unrestricted.
    Unrestricted,

    /// Anonymous, read-only access to a protected database. Holds the public
    /// verification key so a guest read still checks each value's signature, even
    /// though the guest has no private key to seal (write) one.
    Guest {
        /// The database's public verification key, read in the clear at open.
        pubkey:   [u8; PUBKEY_LEN],
        /// Whether the guest verified the names of the tables with that key
        /// (see [`verify_table_names`](Self::verify_table_names)).
        verified: AtomicBool,
    },

    /// An authenticated user of a protected database. Boxed because a [`Session`]
    /// (with its expanded signer) is far larger than the other variants.
    User(Box<Session>),
}

impl Principal {
    /// The guest of a protected database, which verifies what it reads with the public key `pubkey`.
    pub(crate) fn guest(pubkey: [u8; PUBKEY_LEN]) -> Self {
        Self::Guest {
            pubkey,
            verified: AtomicBool::new(false),
        }
    }

    /// Has a guest verify the names that its database records of the tables, through `verify`,
    /// which is handed the public key that the guest trusts. It does it once: only what it verified itself counts,
    /// since another guest of the database may trust another key.
    /// Any other principal has nothing to verify: a user checked them as it authenticated, with its integrity key.
    pub(crate) fn verify_table_names(&self, verify: impl FnOnce(&[u8; PUBKEY_LEN]) -> AdbResult<()>) -> AdbResult<()> {
        if let Self::Guest {
            pubkey,
            verified,
        } = self
            && !verified.load(Ordering::Relaxed)
        {
            verify(pubkey)?;
            verified.store(true, Ordering::Relaxed);
        }

        Ok(())
    }

    /// The name of the user this principal acts as: the authenticated user, `"guest"` for the guest
    /// of a protected database, or `None` for a database that has no permission system.
    pub(crate) fn name(&self) -> Option<&str> {
        match self {
            Self::Unrestricted => None,
            Self::Guest {
                ..
            } => Some(GUEST_USER),
            Self::User(session) => Some(session.name()),
        }
    }

    /// Whether this is the guest of a protected database, which is read-only:
    /// it begins no write transaction ([`require_writer`](Self::require_writer)), and its reads record no access time.
    pub(crate) fn is_guest(&self) -> bool {
        matches!(self, Self::Guest { .. })
    }

    /// Whether this is a principal of a protected database, whatever its rights:
    /// each a-node that it reads carries an integrity tag, which it verifies.
    pub(crate) fn is_of_protected(&self) -> bool {
        !matches!(self, Self::Unrestricted)
    }

    /// Whether an ACL may refuse this principal anything: not on an unprotected database, which has none,
    /// nor for the master user of a protected one, which bypasses them.
    pub(crate) fn is_bound_by_rights(&self) -> bool {
        match self {
            Self::Unrestricted => false,
            Self::Guest {
                ..
            } => true,
            Self::User(session) => !session.is_master(),
        }
    }

    /// Requires a principal that may write: fails with [`PermissionDenied`](AdbError::PermissionDenied)
    /// for the guest of a protected database, which is read-only.
    /// Every call that begins a write transaction makes this check first, even where it would change nothing:
    /// those of a [`Table`](crate::Table), through its own `require_writer`,
    /// and [`ArborDb::flush_access_times`](crate::ArborDb::flush_access_times).
    /// So does a compaction, which writes the file ([`require_compactor`](Self::require_compactor)).
    pub(crate) fn require_writer(&self) -> AdbResult<()> {
        if self.is_guest() {
            return Err(AdbError::PermissionDenied(String::from("the guest user is read-only")));
        }

        Ok(())
    }

    /// The session of a principal that administers users and groups — the master user, or a member of the master
    /// group —, whose secrets seal each change it makes: [`PermissionDenied`](AdbError::PermissionDenied) for any
    /// other principal.
    pub(crate) fn administrator(&self) -> AdbResult<&Session> {
        match self {
            Self::User(session) if session.is_master() || session.in_master_group() => Ok(session),
            _ => Err(AdbError::PermissionDenied(String::from(
                "administration requires the master user or a master-group member",
            ))),
        }
    }

    /// Requires a principal that may list users and groups — an administrator or a member of the super group:
    /// [`PermissionDenied`](AdbError::PermissionDenied) for any other principal.
    pub(crate) fn require_lister(&self) -> AdbResult<()> {
        match self {
            Self::User(session) if session.is_master() || session.in_master_group() || session.in_super_group() => {
                Ok(())
            }
            _ => Err(AdbError::PermissionDenied(String::from(
                "listing users and groups requires an administrator or a super-group member",
            ))),
        }
    }

    /// Requires a principal that may manage the indexes of a table, which span the values of every owner:
    /// any principal of an unprotected database, the master user, or a member of the master group,
    /// as the administration of users and groups requires.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) for any other user, and for the guest,
    /// which [`require_writer`](Self::require_writer) refuses before any call that may write.
    /// A [`Table`](crate::Table) makes this check where a call would register or drop an index, and only there,
    /// so that any user may make a call that changes no index, such as the creation of an index registered already.
    /// It makes it before it checks or repairs an index, whatever it would find:
    /// the report names entities of every owner.
    pub(crate) fn require_index_manager(&self) -> AdbResult<()> {
        self.require_manager("managing indexes")
    }

    /// Requires a principal that may compact the database, whose file holds the values of every owner,
    /// and which keeps every transaction waiting meanwhile: one that may manage its indexes.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) for any other user,
    /// and for the guest, as a write does ([`require_writer`](Self::require_writer)).
    pub(crate) fn require_compactor(&self) -> AdbResult<()> {
        self.require_writer()?;

        self.require_manager("compacting a database")
    }

    /// Requires a principal that may rename a table or delete it, which holds the values of every owner:
    /// one that may manage its indexes.
    /// It fails with [`PermissionDenied`](AdbError::PermissionDenied) for any other user,
    /// and for the guest, as a write does ([`require_writer`](Self::require_writer)).
    pub(crate) fn require_table_manager(&self) -> AdbResult<()> {
        self.require_writer()?;

        self.require_manager("renaming or deleting a table")
    }

    /// Requires a principal that may do `task`, which concerns every owner of the database at once:
    /// any principal of an unprotected database, the master user, or a member of the master group.
    fn require_manager(&self, task: &str) -> AdbResult<()> {
        match self {
            Self::Unrestricted => Ok(()),
            Self::User(session) if session.is_master() || session.in_master_group() => Ok(()),
            _ => Err(AdbError::PermissionDenied(format!(
                "{task} requires the master user or a master-group member"
            ))),
        }
    }
}

/// An authenticated session: who the caller is and the secrets they unlocked — the
/// integrity key `K` (keys the value MAC) and the Ed25519 signing seed (signs values).
pub(crate) struct Session {
    /// The authenticated user's name.
    name:      String,
    /// The user's id.
    uid:       u32,
    /// The ids of the groups the user belongs to.
    gids:      Vec<u32>,
    /// The database integrity key this session unlocked.
    key:       [u8; KEY_LEN],
    /// The database signing seed this session unlocked (kept for re-wrapping the
    /// secret bundle into another user's keyring).
    sign_seed: [u8; SEED_LEN],
    /// The expanded signer over `sign_seed`, so a protected write never re-derives
    /// the signing key from the seed.
    signer:    Signer,
}

impl Session {
    /// Assembles a session from a decoded user record and its unlocked secrets.
    pub(crate) fn new(name: String, uid: u32, gids: Vec<u32>, key: [u8; KEY_LEN], sign_seed: [u8; SEED_LEN]) -> Self {
        Self {
            name,
            uid,
            gids,
            key,
            sign_seed,
            signer: Signer::new(&sign_seed),
        }
    }

    /// The user's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The user's id.
    pub(crate) fn uid(&self) -> u32 {
        self.uid
    }

    /// The ids of the groups the user belongs to.
    pub(crate) fn gids(&self) -> &[u32] {
        &self.gids
    }

    /// The unlocked database integrity key (keys the value MAC).
    pub(crate) fn key(&self) -> &[u8; KEY_LEN] {
        &self.key
    }

    /// The unlocked database signing seed (for re-wrapping into another keyring).
    pub(crate) fn sign_seed(&self) -> &[u8; SEED_LEN] {
        &self.sign_seed
    }

    /// The session's reusable value signer (keeps the expanded signing key).
    pub(crate) fn signer(&self) -> &Signer {
        &self.signer
    }

    // The predicates below are consumed by ACL enforcement (a later permissions
    // increment); they are defined here with the rest of the identity.

    /// Whether this is the master user, which bypasses ACLs entirely.
    pub(crate) fn is_master(&self) -> bool {
        self.uid == MASTER_UID
    }

    /// Whether the user belongs to the master group, which administers users and
    /// groups, manages tables and indexes, and compacts the database (but does not bypass ACLs).
    pub(crate) fn in_master_group(&self) -> bool {
        self.gids.contains(&MASTER_GID)
    }

    /// Whether the user belongs to the super group, which may list users and
    /// groups read-only.
    pub(crate) fn in_super_group(&self) -> bool {
        self.gids.contains(&SUPER_GID)
    }
}
