//! The users, groups, and key-wrapping keyring of a protected database, persisted
//! as two blobs (`users`, `groups`) in the reserved `$metadata` table,
//! and the seals of what that table holds: theirs, and those of the names of the tables.
//!
//! A user record optionally carries a *keyring entry* — the database secret bundle
//! (`K ‖ sk`: the integrity key and the Ed25519 signing seed) wrapped under that
//! user's password. Authenticating unwraps it; a user with no keyring entry (the
//! guest) simply cannot authenticate, so it can neither seal a value nor forge one.

use redb::{ReadTransaction, ReadableTable, Table, WriteTransaction};

use super::{
    constants::{GUEST_UID, GUEST_USER, MASTER_GID, MASTER_GROUP, MASTER_UID, MASTER_USER, SUPER_GID, SUPER_GROUP},
    principal::{Principal, Session},
    integrity,
    seal::{seal_all, Sealable},
    strip::strip_group,
};

use crate::{
    crypto::{self, Signer, KEY_LEN, NONCE_LEN, PUBKEY_LEN, SALT_LEN, SEED_LEN},
    codec::{put_bytes, put_u32, Reader},
    constants::{
        META_CONTROL_MAC_KEY,
        META_EPOCH_KEY,
        META_GROUPS_KEY,
        META_PUBKEY_KEY,
        META_TABLE_NAMES_KEY,
        META_TABLE_NAMES_SIG_KEY,
        META_USERS_KEY,
    },
    engine::{data_def, required_features, require_feature, EngineResult, META_TABLE},
    error::{AdbError, AdbResult},
    inode::{read_for_seal, INODES_TABLE},
    tables::{self, TableNames},
    AKey,
};

/// The write handle to the metadata table.
type MetaTable<'txn> = Table<'txn, &'static str, &'static [u8]>;

/// The database secret bundle (`K ‖ sk`) wrapped under one user's password.
pub(crate) struct KeyringEntry {
    /// The per-user salt fed to the password key-derivation function.
    salt:    [u8; SALT_LEN],
    /// The AEAD nonce used to wrap the secret bundle.
    nonce:   [u8; NONCE_LEN],
    /// The secret bundle (`K ‖ sk`), encrypted under the password-derived key.
    wrapped: Vec<u8>,
}

impl KeyringEntry {
    /// Wraps the secret bundle — the integrity key `key`, then the signing `seed` — under `password`.
    ///
    /// The key derivation takes a while on purpose: a caller derives the entry before it begins the transaction
    /// that stores it, which would otherwise hold the write lock of the database meanwhile.
    pub(crate) fn wrap(password: &str, key: &[u8], seed: &[u8]) -> AdbResult<Self> {
        let mut secret = [0u8; SECRET_LEN];
        secret[..KEY_LEN].copy_from_slice(key);
        secret[KEY_LEN..].copy_from_slice(seed);

        let (salt, nonce, wrapped) = crypto::wrap_key(password, &secret)?;

        Ok(Self {
            salt,
            nonce,
            wrapped,
        })
    }
}

/// A stored user: identity, group memberships, frozen flag, and (unless the user
/// has no password) its wrapped copy of the database secret bundle.
struct UserRecord {
    /// The user's name.
    name:    String,
    /// The user's id.
    uid:     u32,
    /// Whether the user is frozen (the guest): kept, but unable to authenticate or
    /// be modified.
    frozen:  bool,
    /// The ids of the groups the user belongs to.
    gids:    Vec<u32>,
    /// The user's wrapped secret bundle, or `None` for a passwordless user.
    keyring: Option<KeyringEntry>,
}

/// Every user plus the next id to allocate.
struct Users {
    /// The next user id to allocate.
    next_uid: u32,
    /// Every stored user.
    users:    Vec<UserRecord>,
}

impl Users {
    fn load<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R) -> AdbResult<Self> {
        match meta.get(META_USERS_KEY).engine()? {
            Some(guard) => Self::decode(guard.value()),
            None => Ok(Self {
                next_uid: 2,
                users:    Vec::new(),
            }),
        }
    }

    fn decode(bytes: &[u8]) -> AdbResult<Self> {
        let mut r = Reader::new(bytes);
        let next_uid = r.u32()?;
        // A user takes at least the length of its name, its id, the frozen flag, the count of its groups,
        // and the flag of its keyring entry.
        let count = r.count(4 + 4 + 1 + 4 + 1)?;

        let mut users = Vec::with_capacity(count);
        for _ in 0..count {
            let name = utf8(r.bytes()?)?;
            let uid = r.u32()?;
            let frozen = r.u8()? != 0;

            let gid_count = r.count(4)?;
            let mut gids = Vec::with_capacity(gid_count);
            for _ in 0..gid_count {
                gids.push(r.u32()?);
            }

            let keyring = match r.u8()? {
                0 => None,
                _ => Some(KeyringEntry {
                    salt:    r.array::<SALT_LEN>()?,
                    nonce:   r.array::<NONCE_LEN>()?,
                    wrapped: r.bytes()?.to_vec(),
                }),
            };

            users.push(UserRecord {
                name,
                uid,
                frozen,
                gids,
                keyring,
            });
        }

        Ok(Self {
            next_uid,
            users,
        })
    }

    fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        put_u32(&mut buf, self.next_uid);
        put_u32(&mut buf, self.users.len() as u32);

        for user in &self.users {
            put_bytes(&mut buf, user.name.as_bytes());
            put_u32(&mut buf, user.uid);
            buf.push(user.frozen as u8);

            put_u32(&mut buf, user.gids.len() as u32);
            for gid in &user.gids {
                put_u32(&mut buf, *gid);
            }

            match &user.keyring {
                None => buf.push(0),
                Some(entry) => {
                    buf.push(1);
                    buf.extend_from_slice(&entry.salt);
                    buf.extend_from_slice(&entry.nonce);
                    put_bytes(&mut buf, &entry.wrapped);
                }
            }
        }

        buf
    }

    fn store(&self, meta: &mut MetaTable<'_>) -> AdbResult<()> {
        meta.insert(META_USERS_KEY, self.encode().as_slice()).engine()?;

        Ok(())
    }
}

/// A stored group: a name and its id.
struct GroupRecord {
    /// The group's name.
    name: String,
    /// The group's id.
    gid:  u32,
}

/// Every group plus the next id to allocate.
struct Groups {
    /// The next group id to allocate.
    next_gid: u32,
    /// Every stored group.
    groups:   Vec<GroupRecord>,
}

impl Groups {
    fn load<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R) -> AdbResult<Self> {
        match meta.get(META_GROUPS_KEY).engine()? {
            Some(guard) => Self::decode(guard.value()),
            None => Ok(Self {
                next_gid: 2,
                groups:   Vec::new(),
            }),
        }
    }

    fn decode(bytes: &[u8]) -> AdbResult<Self> {
        let mut r = Reader::new(bytes);
        let next_gid = r.u32()?;
        // A group takes at least the length of its name, and its id.
        let count = r.count(4 + 4)?;

        let mut groups = Vec::with_capacity(count);
        for _ in 0..count {
            let name = utf8(r.bytes()?)?;
            let gid = r.u32()?;
            groups.push(GroupRecord {
                name,
                gid,
            });
        }

        Ok(Self {
            next_gid,
            groups,
        })
    }

    fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        put_u32(&mut buf, self.next_gid);
        put_u32(&mut buf, self.groups.len() as u32);

        for group in &self.groups {
            put_bytes(&mut buf, group.name.as_bytes());
            put_u32(&mut buf, group.gid);
        }

        buf
    }

    fn store(&self, meta: &mut MetaTable<'_>) -> AdbResult<()> {
        meta.insert(META_GROUPS_KEY, self.encode().as_slice()).engine()?;

        Ok(())
    }
}

/// Decodes a UTF-8 string, mapping invalid bytes to a corruption error.
fn utf8(bytes: &[u8]) -> AdbResult<String> {
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| AdbError::Corrupt("invalid utf-8 in the permission store".into()))
}

/// The length of the wrapped secret bundle: the integrity key `K` followed by the
/// Ed25519 signing seed.
const SECRET_LEN: usize = KEY_LEN + SEED_LEN;

/// Splits an unwrapped secret bundle back into the integrity key `K` and the seed.
fn split_secrets(plaintext: &[u8]) -> AdbResult<([u8; KEY_LEN], [u8; SEED_LEN])> {
    if plaintext.len() != SECRET_LEN {
        // no-coverage:start — the AEAD tag authenticates the secrets at the length they were wrapped at
        return Err(AdbError::Corrupt("the wrapped secrets have the wrong length".into()));
        // no-coverage:stop
    }

    let key = plaintext[..KEY_LEN].try_into().expect("the length was just checked");
    let seed = plaintext[KEY_LEN..].try_into().expect("the length was just checked");

    Ok((key, seed))
}

/// The stored public verification key bytes, or empty before the first promotion
/// writes one. Bound into the control-plane MAC so a swap of it is detected at auth.
fn read_pubkey_bytes<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R) -> AdbResult<Vec<u8>> {
    Ok(meta
        .get(META_PUBKEY_KEY)
        .engine()?
        .map_or_default(|guard| guard.value().to_vec()))
}

/// The public verification key of a protected database, which the snapshot `txn` reads in the clear. A
/// guest handle carries it to verify each value's signature.
pub(crate) fn load_pubkey(txn: &ReadTransaction) -> AdbResult<[u8; PUBKEY_LEN]> {
    pubkey_of(&txn.open_table(META_TABLE).engine()?)
}

/// The public verification key that `meta` stores in the clear, which a guest verifies each value's signature with.
fn pubkey_of<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R) -> AdbResult<[u8; PUBKEY_LEN]> {
    let bytes = read_pubkey_bytes(meta)?;
    bytes
        .as_slice()
        .try_into()
        // no-coverage:start — only a corrupted store holds a public key of the wrong length
        .map_err(|_| AdbError::Corrupt("the public verification key is missing or malformed".into()))
    // no-coverage:stop
}

/// The current control-plane epoch (0 when the database has never sealed one).
fn read_epoch<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R) -> AdbResult<u64> {
    match meta.get(META_EPOCH_KEY).engine()? {
        Some(guard) => {
            let bytes: [u8; 8] = guard
                .value()
                .try_into()
                // no-coverage:start — only a corrupted store holds an epoch of the wrong length
                .map_err(|_| AdbError::Corrupt("the control epoch has the wrong length".into()))?;
            // no-coverage:stop

            Ok(u64::from_be_bytes(bytes))
        }
        None => Ok(0),
    }
}

/// The MAC of what `meta` stores of the control plane, at the epoch `epoch`:
/// the user and group blobs, the public verification key, and the names of the tables, where it records some.
fn control_mac<R>(meta: &R, key: &[u8], epoch: u64) -> AdbResult<[u8; integrity::MAC_LEN]>
where
    R: ReadableTable<&'static str, &'static [u8]>, {
    let users = meta
        .get(META_USERS_KEY)
        .engine()?
        .map_or_default(|guard| guard.value().to_vec());
    let groups = meta
        .get(META_GROUPS_KEY)
        .engine()?
        .map_or_default(|guard| guard.value().to_vec());
    let pubkey = read_pubkey_bytes(meta)?;
    let table_names = meta.get(META_TABLE_NAMES_KEY).engine()?;

    Ok(integrity::mac_control(
        key,
        epoch,
        &users,
        &groups,
        &pubkey,
        table_names.as_ref().map(|guard| guard.value()),
    ))
}

/// Re-seals the control plane after a change: bumps the monotonic epoch and rewrites
/// the MAC binding it to the current user and group blobs, and to the names of the tables. Every mutation of the
/// store calls this so the tag always matches what is stored.
fn seal_control(meta: &mut MetaTable<'_>, key: &[u8]) -> AdbResult<()> {
    let epoch = read_epoch(&*meta)? + 1;
    let mac = control_mac(&*meta, key, epoch)?;

    meta.insert(META_EPOCH_KEY, epoch.to_be_bytes().as_slice()).engine()?;
    meta.insert(META_CONTROL_MAC_KEY, mac.as_slice()).engine()?;

    Ok(())
}

/// Verifies the control plane against `key`. A mismatch means the user/group store, or the names of the tables,
/// was altered outside the library — for example by a program that opened the redb
/// file directly — and surfaces as [`AdbError::Tampered`].
fn verify_control<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R, key: &[u8]) -> AdbResult<()> {
    let expected = control_mac(meta, key, read_epoch(meta)?)?;

    match meta.get(META_CONTROL_MAC_KEY).engine()? {
        Some(guard) if integrity::ct_eq(guard.value(), &expected) => Ok(()),
        _ => Err(AdbError::Tampered(String::from(
            "the permission store failed its integrity check",
        ))),
    }
}

/// Signs with `signer` the names that `meta` records of the tables, for a guest to verify them
/// ([`verify_table_names`]). It signs nothing where it records none.
fn sign_table_names(meta: &mut MetaTable<'_>, signer: &Signer) -> AdbResult<()> {
    let signature = meta
        .get(META_TABLE_NAMES_KEY)
        .engine()?
        .map(|names| integrity::sign_table_names(signer, names.value()));

    if let Some(signature) = signature {
        meta.insert(META_TABLE_NAMES_SIG_KEY, signature.as_slice()).engine()?;
    }

    Ok(())
}

/// Seals the names that `meta` records of the tables, once they changed, with the secrets of `session`:
/// their signature, which a guest verifies, and the control plane, which binds them for a user.
/// Any user may seal them, since any one may create a table, which a database that records names adds there.
pub(crate) fn seal_table_names(meta: &mut MetaTable<'_>, session: &Session) -> AdbResult<()> {
    sign_table_names(meta, session.signer())?;
    seal_control(meta, session.key())
}

/// Verifies with `pubkey`, the public key that a guest trusts, the names that `meta` records of the tables:
/// it fails with [`Tampered`](AdbError::Tampered) where they were altered outside the library.
/// A database that records none has nothing to verify, as one whose record was erased with its signature
/// (see [`integrity`]); the library never leaves the one without the other.
pub(crate) fn verify_table_names<R>(meta: &R, pubkey: &[u8; PUBKEY_LEN]) -> AdbResult<()>
where
    R: ReadableTable<&'static str, &'static [u8]>, {
    let names = meta.get(META_TABLE_NAMES_KEY).engine()?;
    let signature = meta.get(META_TABLE_NAMES_SIG_KEY).engine()?;

    let is_sound = match (&names, &signature) {
        (None, None) => true,
        (Some(names), Some(signature)) => signature
            .value()
            .try_into()
            .is_ok_and(|signature| integrity::verify_table_names(pubkey, names.value(), &signature)),
        _ => false,
    };

    if !is_sound {
        return Err(AdbError::Tampered(String::from(
            "the names of the tables failed their integrity check",
        )));
    }

    Ok(())
}

/// Whether the database that the snapshot `txn` reads has a permission system
/// (it records `permissions` as required).
pub(crate) fn is_protected(txn: &ReadTransaction) -> AdbResult<bool> {
    let meta = txn.open_table(META_TABLE).engine()?;

    Ok(required_features(&meta)?.iter().any(|feature| feature == "permissions"))
}

/// Authenticates `user`/`password` against the keyring that `meta` stores, returning the
/// session (which holds the unwrapped integrity key and signing seed). Unknown
/// user, no password, or wrong password all surface as
/// [`AuthenticationFailed`](AdbError::AuthenticationFailed).
pub(crate) fn authenticate<R>(meta: &R, user: &str, password: &str) -> AdbResult<Session>
where
    R: ReadableTable<&'static str, &'static [u8]>, {
    let users = Users::load(meta)?;

    let record = users
        .users
        .iter()
        .find(|candidate| candidate.name == user)
        .ok_or(AdbError::AuthenticationFailed)?;

    let keyring = record.keyring.as_ref().ok_or(AdbError::AuthenticationFailed)?;

    let secret = crypto::unwrap_key(password, &keyring.salt, &keyring.nonce, &keyring.wrapped)?;
    let (key, seed) = split_secrets(&secret)?;

    // With `K` in hand, confirm the user/group store and the public verification key
    // have not been altered under us (a swap of the public key is caught here too).
    verify_control(meta, &key)?;

    Ok(Session::new(
        record.name.clone(),
        record.uid,
        record.gids.clone(),
        key,
        seed,
    ))
}

/// What the changes committed up to the version that `meta` reads made of a principal, which a handle acts as.
pub(crate) enum Reloaded {
    /// The principal is as it was.
    Same,
    /// The principal that the changes made of it: the guest of a database promoted since,
    /// or a user that changed its name or its groups since.
    Changed(Principal),
    /// The user of the principal was removed.
    Removed,
}

/// Loads `principal`, which a handle acts as, again from `meta`, the `$metadata` of a later version of its database:
/// what the changes committed up to that version made of it (see [`PrincipalCell`](super::PrincipalCell)).
///
/// An unrestricted principal becomes the guest of a database promoted since, with the public key stored there.
/// A user keeps its secrets, which the database never changes, and takes the name and the groups that `meta` gives
/// its id, once `meta` verifies under its integrity key, as an authentication verifies it:
/// a store altered outside the library fails with [`Tampered`](AdbError::Tampered).
/// The guest has nothing to follow, and keeps a key it pinned.
pub(crate) fn reload<R>(meta: &R, principal: &Principal) -> AdbResult<Reloaded>
where
    R: ReadableTable<&'static str, &'static [u8]>, {
    match principal {
        Principal::Unrestricted => {
            if !required_features(meta)?.iter().any(|feature| feature == "permissions") {
                // no-coverage:start — only a promotion moves the principals of an unprotected database on,
                // and it protects the database: only one whose commit failed leaves it unprotected
                return Ok(Reloaded::Same);
                // no-coverage:stop
            }

            Ok(Reloaded::Changed(Principal::guest(pubkey_of(meta)?)))
        }
        Principal::Guest {
            ..
        } => Ok(Reloaded::Same),
        Principal::User(session) => {
            verify_control(meta, session.key())?;

            let users = Users::load(meta)?;
            let Some(record) = users.users.iter().find(|user| user.uid == session.uid()) else {
                return Ok(Reloaded::Removed);
            };

            if record.name == session.name() && record.gids == session.gids() {
                return Ok(Reloaded::Same);
            }

            Ok(Reloaded::Changed(Principal::User(Box::new(Session::new(
                record.name.clone(),
                record.uid,
                record.gids.clone(),
                *session.key(),
                *session.sign_seed(),
            )))))
        }
    }
}

/// What the promotion of a database mints before its transaction begins: the integrity key and the signing seed
/// of the database, and the keyring entry of the master user, which wraps them under its password —
/// a key derivation that would otherwise hold the write lock of the database meanwhile.
pub(crate) struct Promotion {
    /// The integrity key `K` of the database.
    key:   [u8; KEY_LEN],
    /// The Ed25519 signing seed of the database.
    seed:  [u8; SEED_LEN],
    /// The master's keyring entry: both secrets, wrapped under the master password.
    entry: KeyringEntry,
}

impl Promotion {
    /// Mints the secrets of a database promoted under the master password `password`.
    pub(crate) fn new(password: &str) -> AdbResult<Self> {
        let key = crypto::random_key()?;
        let seed = crypto::random_seed()?;
        let entry = KeyringEntry::wrap(password, &key, &seed)?;

        Ok(Self {
            key,
            seed,
            entry,
        })
    }

    /// Promotes the non-protected database that `txn` writes to a protected one, and returns the master session.
    ///
    /// It stores the public verification key in the clear, creates the master and guest users and the master and
    /// super groups, records `permissions` as required, then back-fills an ACL and both tags on every a-node
    /// written before — sealing each table's as one batch, across threads under `parallel`.
    /// It refuses a database protected already, which a promotion committed since the caller looked.
    /// The caller commits `txn` through the database, which retires the caches that hold the a-nodes it seals.
    pub(crate) fn apply(self, txn: &WriteTransaction) -> AdbResult<Session> {
        let Self {
            key,
            seed,
            entry,
        } = self;

        let pubkey = crypto::public_key(&seed);
        let signer = Signer::new(&seed);

        // The user tables, as this transaction sees them, so their a-nodes can be back-filled with a
        // default ACL and an integrity tag below (data written before protection).
        let tables;

        {
            let mut meta = txn.open_table(META_TABLE).engine()?;
            tables = tables::list(txn.list_tables().engine()?, &TableNames::load(&meta)?)?;

            if meta.get(META_USERS_KEY).engine()?.is_some() {
                return Err(AdbError::CannotAccess("the database is already protected".into()));
            }

            let users = Users {
                next_uid: 2,
                users:    vec![
                    UserRecord {
                        name:    MASTER_USER.to_string(),
                        uid:     MASTER_UID,
                        frozen:  false,
                        gids:    vec![MASTER_GID],
                        keyring: Some(entry),
                    },
                    UserRecord {
                        name:    GUEST_USER.to_string(),
                        uid:     GUEST_UID,
                        frozen:  true,
                        gids:    Vec::new(),
                        keyring: None,
                    },
                ],
            };

            let groups = Groups {
                next_gid: 2,
                groups:   vec![
                    GroupRecord {
                        name: MASTER_GROUP.to_string(),
                        gid:  MASTER_GID,
                    },
                    GroupRecord {
                        name: SUPER_GROUP.to_string(),
                        gid:  SUPER_GID,
                    },
                ],
            };

            users.store(&mut meta)?;
            groups.store(&mut meta)?;
            require_feature(&mut meta, "permissions")?;

            // Store the public verification key in the clear *before* sealing the control
            // plane, which binds it — a later swap of it then fails verification at auth.
            // It binds as well the names of the tables, which a guest verifies on their own.
            meta.insert(META_PUBKEY_KEY, pubkey.as_slice()).engine()?;
            sign_table_names(&mut meta, &signer)?;
            seal_control(&mut meta, &key)?;
        }

        // Back-fill: stamp a master-owned default ACL and seal both integrity tags on every
        // pre-existing a-node, so authenticated reads verify and non-root data has an owner.
        // Each table's a-nodes are sealed as one batch, across threads under `parallel`.
        {
            let mut inodes = txn.open_table(INODES_TABLE).engine()?;
            for table in tables.keys() {
                let rows: Vec<(AKey, Vec<u8>)> = {
                    let data = txn.open_table(data_def(table)).engine()?;
                    data.iter()
                        .engine()?
                        .map(|row| {
                            let (akey, entry) = row.engine()?;

                            Ok((AKey::from(akey.value()), entry.value().to_vec()))
                        })
                        // no-coverage:start — only an engine (I/O-level) failure fails this
                        .collect::<AdbResult<_>>()?
                    // no-coverage:stop
                };

                let mut pending = Vec::with_capacity(rows.len());
                let mut batch = Vec::with_capacity(rows.len());

                for (akey, entry) in &rows {
                    // The root carries no ACL; every other a-node is owned by the master.
                    let owner = (*akey != AKey::ROOT).then_some(MASTER_UID);
                    let unsealed = read_for_seal(&inodes, table, *akey, owner)?;

                    batch.push(Sealable {
                        akey: *akey,
                        entry,
                        acl: unsealed.acl(),
                    });

                    pending.push(unsealed);
                }

                let seals = seal_all(&key, &signer, table, &batch);
                for (unsealed, seal) in pending.into_iter().zip(seals) {
                    unsealed.seal(&mut inodes, seal.mac, seal.sig)?;
                }
            }
        }

        Ok(Session::new(
            MASTER_USER.to_string(),
            MASTER_UID,
            vec![MASTER_GID],
            key,
            seed,
        ))
    }
}

/// Replaces the keyring entry of the user of `session` with `entry`, which wraps the secrets under its new password,
/// within `txn`.
pub(crate) fn change_user_password(txn: &WriteTransaction, session: &Session, entry: KeyringEntry) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE).engine()?;
    let mut users = Users::load(&meta)?;

    let record = users
        .users
        .iter_mut()
        .find(|candidate| candidate.uid == session.uid())
        // no-coverage:start — the handle of a removed user is refused before, once its transaction holds the write lock
        // (`PrincipalCell::within`): only a corrupted store lacks the user of a session
        .ok_or_else(|| AdbError::Corrupt("the authenticated user is missing from the store".into()))?;
    // no-coverage:stop

    record.keyring = Some(entry);

    users.store(&mut meta)?;
    seal_control(&mut meta, session.key())
}

/// Whether `uid` is a built-in user (master or guest) that cannot be removed or renamed.
fn is_protected_user(uid: u32) -> bool {
    uid == MASTER_UID || uid == GUEST_UID
}

/// Whether `gid` is a built-in group (master or super) that cannot be removed or renamed.
fn is_protected_group(gid: u32) -> bool {
    gid == MASTER_GID || gid == SUPER_GID
}

/// Adds a user `name` within `txn`, whose keyring `entry` wraps the secret bundle of the database
/// under its password; `key` seals the change. When `create_group`, also creates a same-named group
/// and puts the user in it.
pub(crate) fn add_user(
    txn: &WriteTransaction,
    key: &[u8],
    entry: KeyringEntry,
    name: &str,
    create_group: bool,
) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE).engine()?;
    let mut users = Users::load(&meta)?;

    if users.users.iter().any(|candidate| candidate.name == name) {
        return Err(AdbError::CannotAccess(format!("a user named '{name}' already exists")));
    }

    let uid = users.next_uid;
    users.next_uid += 1;

    let mut gids = Vec::new();
    if create_group {
        let mut groups = Groups::load(&meta)?;
        if groups.groups.iter().any(|group| group.name == name) {
            return Err(AdbError::CannotAccess(format!("a group named '{name}' already exists")));
        }

        let gid = groups.next_gid;
        groups.next_gid += 1;
        groups.groups.push(GroupRecord {
            name: name.to_string(),
            gid,
        });
        gids.push(gid);
        groups.store(&mut meta)?;
    }

    users.users.push(UserRecord {
        name: name.to_string(),
        uid,
        frozen: false,
        gids,
        keyring: Some(entry),
    });
    users.store(&mut meta)?;
    seal_control(&mut meta, key)
}

/// Adds an empty group `name` within `txn`; `key` seals the change.
pub(crate) fn add_group(txn: &WriteTransaction, key: &[u8], name: &str) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE).engine()?;
    let mut groups = Groups::load(&meta)?;

    if groups.groups.iter().any(|group| group.name == name) {
        return Err(AdbError::CannotAccess(format!("a group named '{name}' already exists")));
    }

    let gid = groups.next_gid;
    groups.next_gid += 1;
    groups.groups.push(GroupRecord {
        name: name.to_string(),
        gid,
    });
    groups.store(&mut meta)?;
    seal_control(&mut meta, key)
}

/// Renames user `old` to `new` within `txn`; `key` seals the change.
/// The built-in master and guest users cannot be renamed.
pub(crate) fn rename_user(txn: &WriteTransaction, key: &[u8], old: &str, new: &str) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE).engine()?;
    let mut users = Users::load(&meta)?;

    if users.users.iter().any(|candidate| candidate.name == new) {
        return Err(AdbError::CannotAccess(format!("a user named '{new}' already exists")));
    }

    let record = users
        .users
        .iter_mut()
        .find(|candidate| candidate.name == old)
        .ok_or_else(|| AdbError::CannotAccess(format!("no user named '{old}'")))?;

    if is_protected_user(record.uid) {
        return Err(AdbError::PermissionDenied(format!(
            "the built-in user '{old}' cannot be renamed"
        )));
    }

    record.name = new.to_string();
    users.store(&mut meta)?;
    seal_control(&mut meta, key)
}

/// Renames group `old` to `new` within `txn`; `key` seals the change.
/// The built-in master and super groups cannot be renamed.
pub(crate) fn rename_group(txn: &WriteTransaction, key: &[u8], old: &str, new: &str) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE).engine()?;
    let mut groups = Groups::load(&meta)?;

    if groups.groups.iter().any(|group| group.name == new) {
        return Err(AdbError::CannotAccess(format!("a group named '{new}' already exists")));
    }

    let record = groups
        .groups
        .iter_mut()
        .find(|group| group.name == old)
        .ok_or_else(|| AdbError::CannotAccess(format!("no group named '{old}'")))?;

    if is_protected_group(record.gid) {
        return Err(AdbError::PermissionDenied(format!(
            "the built-in group '{old}' cannot be renamed"
        )));
    }

    record.name = new.to_string();
    groups.store(&mut meta)?;
    seal_control(&mut meta, key)
}

/// Adds `user` to `group` within `txn` (idempotent); `key` seals the change.
/// A frozen user (the guest) cannot be assigned.
pub(crate) fn assign(txn: &WriteTransaction, key: &[u8], user: &str, group: &str) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE).engine()?;
    let mut users = Users::load(&meta)?;
    let groups = Groups::load(&meta)?;

    let gid = groups
        .groups
        .iter()
        .find(|candidate| candidate.name == group)
        .map(|candidate| candidate.gid)
        .ok_or_else(|| AdbError::CannotAccess(format!("no group named '{group}'")))?;

    let record = users
        .users
        .iter_mut()
        .find(|candidate| candidate.name == user)
        .ok_or_else(|| AdbError::CannotAccess(format!("no user named '{user}'")))?;

    if record.frozen {
        return Err(AdbError::Frozen(user.to_string()));
    }

    if !record.gids.contains(&gid) {
        record.gids.push(gid);
        users.store(&mut meta)?;
        seal_control(&mut meta, key)?;
    }

    Ok(())
}

/// Removes `user` from `group` within `txn` (idempotent); `key` seals the change.
pub(crate) fn unassign(txn: &WriteTransaction, key: &[u8], user: &str, group: &str) -> AdbResult<()> {
    let mut meta = txn.open_table(META_TABLE).engine()?;
    let mut users = Users::load(&meta)?;
    let groups = Groups::load(&meta)?;

    let gid = groups
        .groups
        .iter()
        .find(|candidate| candidate.name == group)
        .map(|candidate| candidate.gid)
        .ok_or_else(|| AdbError::CannotAccess(format!("no group named '{group}'")))?;

    let record = users
        .users
        .iter_mut()
        .find(|candidate| candidate.name == user)
        .ok_or_else(|| AdbError::CannotAccess(format!("no user named '{user}'")))?;

    if record.gids.contains(&gid) {
        record.gids.retain(|candidate| *candidate != gid);
        users.store(&mut meta)?;
        seal_control(&mut meta, key)?;
    }

    Ok(())
}

/// The names of every user that `meta` stores, sorted.
pub(crate) fn list_users<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R) -> AdbResult<Vec<String>> {
    let mut names: Vec<String> = Users::load(meta)?.users.into_iter().map(|user| user.name).collect();
    names.sort();

    Ok(names)
}

/// The names of every group that `meta` stores, sorted.
pub(crate) fn list_groups<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R) -> AdbResult<Vec<String>> {
    let mut names: Vec<String> = Groups::load(meta)?.groups.into_iter().map(|group| group.name).collect();
    names.sort();

    Ok(names)
}

/// The names of the groups `user` belongs to, as `meta` stores them, sorted.
pub(crate) fn user_groups<R>(meta: &R, user: &str) -> AdbResult<Vec<String>>
where
    R: ReadableTable<&'static str, &'static [u8]>, {
    let users = Users::load(meta)?;
    let groups = Groups::load(meta)?;

    let record = users
        .users
        .iter()
        .find(|candidate| candidate.name == user)
        .ok_or_else(|| AdbError::CannotAccess(format!("no user named '{user}'")))?;

    let mut names: Vec<String> = groups
        .groups
        .iter()
        .filter(|group| record.gids.contains(&group.gid))
        .map(|group| group.name.clone())
        .collect();
    names.sort();

    Ok(names)
}

/// The uid of the user named `name`, if any (resolved within an open transaction).
pub(crate) fn uid_of<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R, name: &str) -> AdbResult<Option<u32>> {
    Ok(Users::load(meta)?
        .users
        .into_iter()
        .find(|user| user.name == name)
        .map(|user| user.uid))
}

/// The gid of the group named `name`, if any (resolved within an open transaction).
pub(crate) fn gid_of<R: ReadableTable<&'static str, &'static [u8]>>(meta: &R, name: &str) -> AdbResult<Option<u32>> {
    Ok(Groups::load(meta)?
        .groups
        .into_iter()
        .find(|group| group.name == name)
        .map(|group| group.gid))
}

/// The name of the user with `uid`, if any.
pub(crate) fn name_of_user<R: ReadableTable<&'static str, &'static [u8]>>(
    meta: &R,
    uid: u32,
) -> AdbResult<Option<String>> {
    Ok(Users::load(meta)?
        .users
        .into_iter()
        .find(|user| user.uid == uid)
        .map(|user| user.name))
}

/// The name of the group with `gid`, if any.
pub(crate) fn name_of_group<R: ReadableTable<&'static str, &'static [u8]>>(
    meta: &R,
    gid: u32,
) -> AdbResult<Option<String>> {
    Ok(Groups::load(meta)?
        .groups
        .into_iter()
        .find(|group| group.gid == gid)
        .map(|group| group.name))
}

/// The names of the users belonging to `group`, as `meta` stores them, sorted.
pub(crate) fn group_members<R>(meta: &R, group: &str) -> AdbResult<Vec<String>>
where
    R: ReadableTable<&'static str, &'static [u8]>, {
    let users = Users::load(meta)?;
    let groups = Groups::load(meta)?;

    let gid = groups
        .groups
        .iter()
        .find(|candidate| candidate.name == group)
        .map(|candidate| candidate.gid)
        .ok_or_else(|| AdbError::CannotAccess(format!("no group named '{group}'")))?;

    let mut names: Vec<String> = users
        .users
        .iter()
        .filter(|user| user.gids.contains(&gid))
        .map(|user| user.name.clone())
        .collect();
    names.sort();

    Ok(names)
}

/// Removes group `name` within `txn`: unassigns it from every user, then takes it out of the ACL of every a-node
/// that names it, and seals each one again with the secrets of `session` (see [`strip_group`]).
/// The built-in master and super groups cannot be removed.
///
/// It fails with [`Tampered`](AdbError::Tampered) where one of those a-nodes was altered outside the library,
/// which the seal would otherwise make pass for a write of its own: the caller then drops `txn`, which changes nothing.
pub(crate) fn remove_group(txn: &WriteTransaction, session: &Session, name: &str) -> AdbResult<()> {
    let gid = {
        let mut meta = txn.open_table(META_TABLE).engine()?;
        let mut groups = Groups::load(&meta)?;

        let gid = groups
            .groups
            .iter()
            .find(|group| group.name == name)
            .map(|group| group.gid)
            .ok_or_else(|| AdbError::CannotAccess(format!("no group named '{name}'")))?;

        if is_protected_group(gid) {
            return Err(AdbError::PermissionDenied(format!(
                "the built-in group '{name}' cannot be removed"
            )));
        }

        let mut users = Users::load(&meta)?;
        for user in &mut users.users {
            user.gids.retain(|candidate| *candidate != gid);
        }
        users.store(&mut meta)?;

        groups.groups.retain(|group| group.gid != gid);
        groups.store(&mut meta)?;
        seal_control(&mut meta, session.key())?;

        gid
    };

    strip_group(txn, session.key(), session.signer(), gid)
}

/// Removes the user record with `uid` (the caller reaps its owned values first).
pub(crate) fn forget_user(meta: &mut MetaTable<'_>, key: &[u8], uid: u32) -> AdbResult<()> {
    let mut users = Users::load(meta)?;
    users.users.retain(|user| user.uid != uid);
    users.store(meta)?;
    seal_control(meta, key)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;
    use crate::{
        codec::flipped,
        engine::{bootstrap_metadata, EngineDb},
    };

    #[test]
    fn a_read_of_the_users_or_of_the_groups_ends_whichever_bit_of_them_flips() {
        let user = |name: &str, keyring| UserRecord {
            name: String::from(name),
            uid: 1,
            frozen: false,
            gids: vec![0, 1],
            keyring,
        };

        let keyring = KeyringEntry {
            salt:    [1; SALT_LEN],
            nonce:   [2; NONCE_LEN],
            wrapped: vec![3; 16],
        };

        let users = Users {
            next_uid: 3,
            users:    vec![user("master", Some(keyring)), user("guest", None)],
        };

        let group = |name: &str| GroupRecord {
            name: String::from(name),
            gid:  1,
        };

        let groups = Groups {
            next_gid: 3,
            groups:   vec![group("master"), group("super")],
        };

        let reads = flipped(&users.encode())
            .map(|bytes| Users::decode(&bytes).map(drop))
            .chain(flipped(&groups.encode()).map(|bytes| Groups::decode(&bytes).map(drop)))
            .collect::<Vec<_>>();

        for read in reads {
            assert_matches!(read, Ok(()) | Err(AdbError::Corrupt(_)));
        }
    }

    #[test]
    fn a_promotion_refuses_a_database_that_another_one_protected_first() {
        let db = EngineDb::create_in_memory().unwrap();
        bootstrap_metadata(&db).unwrap();

        let txn = db.begin_write().unwrap();
        Promotion::new("pw").unwrap().apply(&txn).unwrap();
        txn.commit().unwrap();

        // A handle checks that its database is unprotected before it derives a key and begins the transaction:
        // a promotion that commits meanwhile leaves the second one to find the database protected.
        let txn = db.begin_write().unwrap();
        let refused = Promotion::new("other").unwrap().apply(&txn);

        assert_matches!(
            refused.map(drop),
            Err(AdbError::CannotAccess(message)) if message == "the database is already protected"
        );
    }
}
