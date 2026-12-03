//! API keys in the identity database (spec 1 part 2, "API keys").

use std::fmt;
use std::net::IpAddr;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use fbx_core::AccountId;
use fbx_journal::{Generation, Position};
use fbx_server::KeyView;
use ipnet::IpNet;
use rand::{Rng, RngExt};
use tokio::sync::Mutex;
use tokio_postgres::{Client, Row, Transaction};

mod embedded {
    refinery::embed_migrations!("migrations");
}

/// What a key may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Read the account.
    Read,
    /// Read and trade.
    Trade,
    /// Withdraw funds.
    Withdraw,
}

/// A canonical set of permissions, always including read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    trade: bool,
    withdraw: bool,
}

impl Permissions {
    /// Builds a set, refusing unknown names and adding read.
    ///
    /// # Errors
    ///
    /// Fails if a permission name is unknown.
    pub fn new(names: &[&str]) -> Result<Self, KeyError> {
        let mut permissions = Self {
            trade: false,
            withdraw: false,
        };
        for name in names {
            match *name {
                "read" => (),
                "trade" => permissions.trade = true,
                "withdraw" => permissions.withdraw = true,
                other => return Err(KeyError::InvalidPermission(other.to_owned())),
            }
        }
        Ok(permissions)
    }

    /// Whether trading is permitted.
    #[must_use]
    pub const fn can_trade(self) -> bool {
        self.trade
    }

    /// Whether withdrawals are permitted.
    #[must_use]
    pub const fn can_withdraw(self) -> bool {
        self.withdraw
    }

    /// Whether this set permits the requested scope.
    #[must_use]
    pub const fn allows(self, need: Scope) -> bool {
        match need {
            Scope::Read => true,
            Scope::Trade => self.can_trade(),
            Scope::Withdraw => self.can_withdraw(),
        }
    }

    /// Permission names in canonical sorted order.
    #[must_use]
    pub const fn names(self) -> &'static [&'static str] {
        match (self.trade, self.withdraw) {
            (false, false) => &["read"],
            (true, false) => &["read", "trade"],
            (false, true) => &["read", "withdraw"],
            (true, true) => &["read", "trade", "withdraw"],
        }
    }

    fn validate_ranges(self, ranges: &[IpNet]) -> Result<(), KeyError> {
        if self.withdraw && ranges.is_empty() {
            return Err(KeyError::WithdrawNeedsRange);
        }
        if let Some(range) = ranges
            .iter()
            .map(ToString::to_string)
            .find(|r| !fbx_journal::canonical_ip_range(r))
        {
            return Err(KeyError::InvalidRange(range));
        }
        Ok(())
    }
}

impl From<Scope> for Permissions {
    fn from(scope: Scope) -> Self {
        Self {
            trade: scope == Scope::Trade,
            withdraw: false,
        }
    }
}

fn read_permissions(names: &[String]) -> Result<Permissions, KeyError> {
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    Permissions::new(&names)
}

/// One key as its account's page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Its id.
    pub id: [u8; 16],
    /// What it may do.
    pub permissions: Permissions,
    /// The addresses it works from; empty means any.
    pub ranges: Vec<IpNet>,
    /// Its state.
    pub state: KeyState,
    /// The address units it has been used from, in the order it first was (a key with ranges
    /// remembers none).
    pub addresses: Vec<IpAddr>,
    /// Whether it carries the `cancel_after` option (plan 1zl section 7.1).
    pub cancel_after: bool,
}

/// A key's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    /// Made, waiting for its creation record.
    Creating,
    /// Signs requests.
    Active,
    /// Stopped by a region-loss recovery until its account confirms it.
    Suspended,
    /// Ended for good.
    Revoked,
}

impl FromStr for KeyState {
    type Err = KeyError;

    fn from_str(s: &str) -> Result<Self, KeyError> {
        Ok(match s {
            "creating" => Self::Creating,
            "active" => Self::Active,
            "suspended" => Self::Suspended,
            "revoked" => Self::Revoked,
            other => return Err(KeyError::Other(format!("unknown key state {other}"))),
        })
    }
}

/// The immutable fields needed to journal a production key creation.
#[derive(Debug, Clone)]
pub struct PendingCreation {
    /// The key identifier.
    pub id: [u8; 16],
    /// The account identifier.
    pub account: AccountId,
    /// The idempotency identifier.
    pub operation_id: [u8; 16],
    /// The original permissions.
    pub permissions: Vec<String>,
    /// The original IP ranges.
    pub ranges: Vec<String>,
}

/// A key change awaiting archival.
#[derive(Debug, Clone)]
pub struct PendingChange {
    /// The key identifier.
    pub id: [u8; 16],
    /// The account identifier.
    pub account: AccountId,
    /// The change kind.
    pub kind: String,
    /// The requested permissions.
    pub permissions: Vec<String>,
    /// The requested IP ranges.
    pub ranges: Vec<String>,
    /// The journal position, once recorded.
    pub position: Option<Position>,
}

/// A key as the API checks it. Printing it never shows the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    /// Its id.
    pub id: [u8; 16],
    /// Its account.
    pub account: AccountId,
    /// What it may do.
    pub permissions: Permissions,
    /// The addresses it works from; empty means any.
    pub ranges: Vec<IpNet>,
    /// Its state.
    pub state: KeyState,
    /// The decrypted secret.
    pub secret: [u8; 32],
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("id", &self.id)
            .field("account", &self.account)
            .field("permissions", &self.permissions)
            .field("ranges", &self.ranges)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// The key that wraps every key's own data key: AWS KMS from milestone 3; on one machine, 32
/// bytes from a file named in the config.
#[derive(Clone)]
pub struct MasterKey([u8; 32]);

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(..)")
    }
}

impl MasterKey {
    /// Takes the 32 bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

/// Why a key operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    /// The writer's key fence has moved.
    Stopped,
    /// Withdraw permission requires an IP range.
    WithdrawNeedsRange,
    /// An unknown permission name.
    InvalidPermission(String),
    /// An IP range not in the canonical form the journal takes: host bits set.
    InvalidRange(String),
    /// The operation id names a different request.
    Conflict,
    /// The key is revoked.
    Revoked,
    /// A key change is already pending.
    Pending,
    /// A key store error.
    Other(String),
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Revoked => f.write_str("keys: key is revoked"),
            Self::Pending => f.write_str("keys: change is pending"),
            Self::Stopped => f.write_str("keys: key fence moved"),
            Self::Conflict => f.write_str("keys: operation conflicts with its original request"),
            Self::WithdrawNeedsRange => f.write_str("keys: withdraw requires an IP range"),
            Self::InvalidPermission(name) => write!(f, "keys: unknown permission {name}"),
            Self::InvalidRange(range) => write!(f, "keys: {range} is not a canonical IP range"),
            Self::Other(message) => write!(f, "keys: {message}"),
        }
    }
}

impl std::error::Error for KeyError {}

impl KeyError {
    /// Whether the writer's fence has moved.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        matches!(self, Self::Stopped)
    }
}

/// Identity of the writer holding the key store fence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fence {
    /// Writer generation.
    pub generation: u128,
    /// Journal lease epoch.
    pub epoch: i64,
}

/// A test hook's position relative to the fence lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FencePoint {
    /// Before checking the fence.
    Before,
    /// After acquiring the fence lock.
    Locked,
    /// Before an admission reads its key.
    Admit,
}

/// The outcome of checking a signed request against the current key row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The request is admitted; open keys have no IP ranges.
    Admitted {
        /// Whether the key has no IP ranges.
        open: bool,
    },
    /// The key is absent, inactive, or the nonce was already spent.
    Refused,
    /// The key lacks the requested permission.
    Permission,
    /// The address is outside the key's ranges.
    Address,
}

/// An asynchronous test hook for fence ordering.
pub type FenceHook =
    Arc<dyn Fn(FencePoint) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

impl From<tokio_postgres::Error> for KeyError {
    fn from(e: tokio_postgres::Error) -> Self {
        Self::Other(e.to_string())
    }
}

#[derive(Clone, Copy)]
enum Made {
    Creating,
    Active,
}

/// Result of a production creation. Only the inserting call receives a secret.
pub struct ProductionCreation {
    /// The key id.
    pub id: [u8; 16],
    /// The current state.
    pub state: KeyState,
    /// Whether this call inserted the row.
    pub inserted: bool,
    /// The secret, only when inserted.
    pub secret: Option<[u8; 32]>,
}

impl fmt::Debug for ProductionCreation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProductionCreation")
            .field("id", &self.id)
            .field("state", &self.state)
            .field("inserted", &self.inserted)
            .finish_non_exhaustive()
    }
}

/// The identity database's key table.
pub struct Keys {
    client: Mutex<Client>,
    master: MasterKey,
    fence: Option<Fence>,
    hook: Option<FenceHook>,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys").finish_non_exhaustive()
    }
}

fn seal(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<([u8; 12], Vec<u8>), KeyError> {
    let mut nonce = [0u8; 12];
    rand::rng().fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| KeyError::Other(e.to_string()))?;
    let sealed = cipher
        .encrypt(&Nonce::from(nonce), Payload { msg: plain, aad })
        .map_err(|e| KeyError::Other(e.to_string()))?;
    Ok((nonce, sealed))
}

fn open(key: &[u8], nonce: &[u8], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, KeyError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| KeyError::Other(e.to_string()))?;
    let nonce: [u8; 12] = nonce
        .try_into()
        .map_err(|_e| KeyError::Other("a nonce of the wrong length".into()))?;
    cipher
        .decrypt(&Nonce::from(nonce), Payload { msg: sealed, aad })
        .map_err(|_e| KeyError::Other("a ciphertext that does not open".into()))
}

fn open_secret(master: &[u8; 32], id: &[u8], row: &Row) -> Result<[u8; 32], KeyError> {
    let data_key = open(master, row.get("wrap_nonce"), id, row.get("wrapped_key"))?;
    open(&data_key, row.get("secret_nonce"), id, row.get("secret"))?
        .try_into()
        .map_err(|_error| KeyError::Other("a secret of the wrong length".into()))
}

fn matches_journal(row: &Row, journal: &[KeyView], master: &[u8; 32]) -> bool {
    let id: Vec<u8> = row.get("id");
    let account: Vec<u8> = row.get("account");
    let state: &str = row.get("state");
    let permissions: Vec<String> = row.get(if state == "creating" {
        "creation_permissions"
    } else {
        "permissions"
    });
    let ranges: Vec<String> = row.get(if state == "creating" {
        "creation_ranges"
    } else {
        "ranges"
    });
    let pending: Option<String> = row.get("pending_kind");
    (state == "creating" || pending.is_none())
        && journal.iter().any(|key| {
            key.id.as_slice() == id
                && !key.revoked
                && key.account.get().to_be_bytes().as_slice() == account
                && key.permissions == permissions
                && key.ip_ranges == ranges
        })
        && open_secret(master, &id, row).is_ok()
}

/// Checks, inside `tx`, that the key store's fence still names `fence`, and holds the fence row
/// shared until `tx` ends, so no successor's advance commits in between.
///
/// # Errors
///
/// Fails with [`KeyError::Stopped`] once the fence names another writer, and on a database
/// error.
pub(crate) async fn fenced(tx: &Transaction<'_>, fence: Fence) -> Result<(), KeyError> {
    let row = tx
        .query_opt(
            "SELECT 1 FROM key_fence WHERE generation = $1 AND epoch = $2 FOR SHARE",
            &[&fence.generation.to_be_bytes().as_slice(), &fence.epoch],
        )
        .await?;
    if row.is_none() {
        return Err(KeyError::Stopped);
    }
    Ok(())
}

impl Keys {
    /// Gives or takes the `cancel_after` option of an owned, non-revoked trade key (plan 1zl
    /// section 7.1): a key with it may arm and disarm its account's cancel-after timer. It is a
    /// key-store setting outside the journaled permissions. `false` if the account has no such
    /// key.
    ///
    /// # Errors
    ///
    /// Fails with [`KeyError::InvalidPermission`] when giving it to a key without trade, if
    /// the fence moved, or on a database error.
    pub async fn set_cancel_after(
        &self,
        id: [u8; 16],
        account: AccountId,
        on: bool,
    ) -> Result<bool, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let Some(row) = tx
            .query_opt(
                "SELECT permissions FROM api_key WHERE id = $1 AND account = $2 \
                 AND state <> 'revoked' FOR UPDATE",
                &[&id.as_slice(), &account.get().to_be_bytes().as_slice()],
            )
            .await?
        else {
            self.finish(tx).await?;
            return Ok(false);
        };
        let permissions: Vec<String> = row.get(0);
        if on && !read_permissions(&permissions)?.can_trade() {
            return Err(KeyError::InvalidPermission("cancel_after".to_owned()));
        }
        tx.execute(
            "UPDATE api_key SET cancel_after = $2 WHERE id = $1",
            &[&id.as_slice(), &on],
        )
        .await?;
        self.finish(tx).await?;
        Ok(true)
    }

    /// Creates the key table in an identity database.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn install(admin: &mut Client) -> Result<(), KeyError> {
        embedded::migrations::runner()
            .run_async(admin)
            .await
            .map_err(|e| KeyError::Other(e.to_string()))?;
        Ok(())
    }

    /// Uses `client` with `master` to wrap and unwrap data keys.
    #[must_use]
    pub fn new(client: Client, master: MasterKey) -> Self {
        Self {
            client: Mutex::new(client),
            master,
            fence: None,
            hook: None,
        }
    }

    /// Uses a writer fence for all key mutations.
    #[must_use]
    pub fn with_fence(client: Client, master: MasterKey, fence: Fence) -> Self {
        Self {
            client: Mutex::new(client),
            master,
            fence: Some(fence),
            hook: None,
        }
    }

    /// Uses a fence and an asynchronous hook for ordering tests.
    #[must_use]
    pub fn with_fence_hook(
        client: Client,
        master: MasterKey,
        fence: Fence,
        hook: FenceHook,
    ) -> Self {
        Self {
            client: Mutex::new(client),
            master,
            fence: Some(fence),
            hook: Some(hook),
        }
    }

    /// Advances the fence to this writer's identity.
    ///
    /// # Errors
    ///
    /// Fails on a database error, if this store has no fence, and with [`KeyError::Stopped`]
    /// when the fence already names a newer lease: it never moves back.
    pub async fn advance_fence(&self) -> Result<(), KeyError> {
        let fence = self
            .fence
            .ok_or_else(|| KeyError::Other("no key fence".into()))?;
        let updated = self
            .client
            .lock()
            .await
            .execute(
                "UPDATE key_fence SET generation = $1, epoch = $2 \
                 WHERE id = true AND (epoch < $2 OR (epoch = $2 AND generation = $1))",
                &[&fence.generation.to_be_bytes().as_slice(), &fence.epoch],
            )
            .await?;
        if updated != 1 {
            return Err(KeyError::Stopped);
        }
        Ok(())
    }

    async fn finish(&self, tx: Transaction<'_>) -> Result<(), KeyError> {
        if let Some(fence) = self.fence {
            if let Some(hook) = &self.hook {
                hook(FencePoint::Before).await;
            }
            fenced(&tx, fence).await?;
            if let Some(hook) = &self.hook {
                hook(FencePoint::Locked).await;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Makes a key in state `creating` and returns its id and secret; the secret is never
    /// shown again.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn create(
        &self,
        account: AccountId,
        permissions: impl Into<Permissions>,
        ranges: &[IpNet],
    ) -> Result<([u8; 16], [u8; 32]), KeyError> {
        self.insert(account, permissions.into(), ranges, Made::Creating, false)
            .await
    }

    /// Inserts a production creation or returns the matching existing operation.
    ///
    /// # Errors
    ///
    /// Fails when the request conflicts, the fence moved, or the database fails.
    pub async fn create_production(
        &self,
        account: AccountId,
        operation_id: [u8; 16],
        permissions: Permissions,
        ranges: &[IpNet],
    ) -> Result<ProductionCreation, KeyError> {
        self.create_production_with_cancel_after(account, operation_id, permissions, ranges, false)
            .await
    }

    /// As [`Keys::create_production`], with the `cancel_after` option set to `cancel_after` in
    /// the same insert and kept with the creation request (plan 1zl section 7.1), so a repeat of
    /// the operation with another value conflicts.
    ///
    /// # Errors
    ///
    /// Fails with [`KeyError::InvalidPermission`] when the option is asked for a key without
    /// trade, and as [`Keys::create_production`] does.
    pub async fn create_production_with_cancel_after(
        &self,
        account: AccountId,
        operation_id: [u8; 16],
        permissions: Permissions,
        ranges: &[IpNet],
        cancel_after: bool,
    ) -> Result<ProductionCreation, KeyError> {
        permissions.validate_ranges(ranges)?;
        if cancel_after && !permissions.can_trade() {
            return Err(KeyError::InvalidPermission("cancel_after".to_owned()));
        }
        if self.fence.is_none() {
            return Err(KeyError::Other("no key fence".into()));
        }
        let mut id = [0u8; 16];
        let mut secret = [0u8; 32];
        let mut data_key = [0u8; 32];
        rand::rng().fill_bytes(&mut id);
        rand::rng().fill_bytes(&mut secret);
        rand::rng().fill_bytes(&mut data_key);
        let (wrap_nonce, wrapped) = seal(&self.master.0, &id, &data_key)?;
        let (secret_nonce, sealed) = seal(&data_key, &id, &secret)?;
        let mut ranges: Vec<String> = ranges.iter().map(ToString::to_string).collect();
        ranges.sort_unstable();
        ranges.dedup();
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let inserted = tx
            .execute(
                "INSERT INTO api_key (id, account, operation_id, permissions, ranges, wrap_nonce, \
             wrapped_key, secret_nonce, secret, state, origin, creation_permissions, creation_ranges, \
             cancel_after, creation_cancel_after) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'creating','production',$4,$5,$10,$10) \
             ON CONFLICT (account, operation_id) DO NOTHING",
                &[
                    &id.as_slice(),
                    &account.get().to_be_bytes().as_slice(),
                    &operation_id.as_slice(),
                    &permissions.names(),
                    &ranges,
                    &wrap_nonce.as_slice(),
                    &wrapped,
                    &secret_nonce.as_slice(),
                    &sealed,
                    &cancel_after,
                ],
            )
            .await?
            == 1;
        let result = if inserted {
            ProductionCreation {
                id,
                state: KeyState::Creating,
                inserted: true,
                secret: Some(secret),
            }
        } else {
            let row = tx
                .query_one(
                    "SELECT id, state, creation_permissions, creation_ranges, creation_cancel_after \
                 FROM api_key \
                 WHERE account = $1 AND operation_id = $2 FOR UPDATE",
                    &[
                        &account.get().to_be_bytes().as_slice(),
                        &operation_id.as_slice(),
                    ],
                )
                .await?;
            let existing_permissions: Vec<String> = row.get(2);
            let existing_ranges: Vec<String> = row.get(3);
            let existing_cancel_after: bool = row.get(4);
            if read_permissions(&existing_permissions)? != permissions
                || existing_ranges != ranges
                || existing_cancel_after != cancel_after
            {
                return Err(KeyError::Conflict);
            }
            let existing_id: Vec<u8> = row.get(0);
            let state: String = row.get(1);
            ProductionCreation {
                id: existing_id
                    .try_into()
                    .map_err(|_e| KeyError::Other("an id of the wrong length".into()))?,
                state: state.parse()?,
                inserted: false,
                secret: None,
            }
        };
        self.finish(tx).await?;
        Ok(result)
    }

    /// Makes a key already `active`, in one statement, for `fbx-exchange key` outside
    /// production, where no creation record comes first (spec 1b, section 1).
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn create_active(
        &self,
        account: AccountId,
        permissions: impl Into<Permissions>,
        ranges: &[IpNet],
    ) -> Result<([u8; 16], [u8; 32]), KeyError> {
        self.insert(account, permissions.into(), ranges, Made::Active, false)
            .await
    }

    /// Makes a key already `active`, as [`Keys::create_active`] does, with the `cancel_after`
    /// option set to `cancel_after` in the same statement (plan 1zl section 7.1).
    ///
    /// # Errors
    ///
    /// Fails with [`KeyError::InvalidPermission`] when the option is asked for a key without
    /// trade, and on a database error.
    pub async fn create_active_with_cancel_after(
        &self,
        account: AccountId,
        permissions: impl Into<Permissions>,
        ranges: &[IpNet],
        cancel_after: bool,
    ) -> Result<([u8; 16], [u8; 32]), KeyError> {
        self.insert(
            account,
            permissions.into(),
            ranges,
            Made::Active,
            cancel_after,
        )
        .await
    }

    /// Sweeps once per generation and returns the number of keys suspended or creating keys
    /// marked for that generation. A repeated sweep returns zero.
    ///
    /// # Errors
    /// Fails if the fence moved or the database fails.
    pub async fn recover(&self, generation: u128, journal: &[KeyView]) -> Result<u64, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let generation = generation.to_be_bytes();
        let first = tx
            .execute(
                "INSERT INTO key_sweep (generation) VALUES ($1) ON CONFLICT DO NOTHING",
                &[&generation.as_slice()],
            )
            .await?;
        let mut count = 0_u64;
        if first == 1 {
            let rows = tx.query("SELECT * FROM api_key FOR UPDATE", &[]).await?;
            for row in &rows {
                let id: Vec<u8> = row.get("id");
                let origin: &str = row.get("origin");
                let state: &str = row.get("state");
                if origin == "certification" {
                    if state == "active" || state == "suspended" {
                        tx.execute("UPDATE api_key SET state = 'suspended', suspended_for = $2 WHERE id = $1", &[&id, &generation.as_slice()]).await?;
                        count = count
                            .checked_add(1)
                            .ok_or_else(|| KeyError::Other("sweep count overflow".into()))?;
                    }
                } else {
                    let keep = state != "revoked" && matches_journal(row, journal, &self.master.0);
                    let next = if keep {
                        if state == "creating" {
                            "creating"
                        } else {
                            "suspended"
                        }
                    } else {
                        "revoked"
                    };
                    tx.execute("UPDATE api_key SET state = $2, suspended_for = CASE WHEN $3 THEN $4 ELSE suspended_for END, pending_kind = NULL, pending_permissions = NULL, pending_ranges = NULL, pending_generation = NULL, pending_seq = NULL WHERE id = $1", &[&id, &next, &keep, &generation.as_slice()]).await?;
                    if keep {
                        count = count
                            .checked_add(1)
                            .ok_or_else(|| KeyError::Other("sweep count overflow".into()))?;
                    }
                }
            }
        }
        self.finish(tx).await?;
        Ok(count)
    }

    /// Clears pending revocations absent from the journal. Returns live journal keys whose rows
    /// are missing or revoked without a pending revocation, ordered by id. Pending revocations
    /// for keys present in the journal are left alone and omitted.
    ///
    /// # Errors
    /// Fails if the fence moved or the database fails.
    pub async fn catch_up(
        &self,
        journal: &[KeyView],
    ) -> Result<Vec<([u8; 16], AccountId)>, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let rows = tx
            .query(
                "SELECT id, state, pending_kind FROM api_key FOR UPDATE",
                &[],
            )
            .await?;
        for row in &rows {
            let id: Vec<u8> = row.get(0);
            let pending: Option<String> = row.get(2);
            if pending.as_deref() == Some("revoke")
                && !journal.iter().any(|key| key.id.as_slice() == id)
            {
                tx.execute("UPDATE api_key SET pending_kind = NULL, pending_generation = NULL, pending_seq = NULL WHERE id = $1", &[&id]).await?;
            }
        }
        let mut result = Vec::new();
        for key in journal.iter().filter(|key| !key.revoked) {
            let row = rows.iter().find(|row| row.get::<_, Vec<u8>>(0) == key.id);
            if row.is_none_or(|row| {
                row.get::<_, &str>(1) == "revoked"
                    && row.get::<_, Option<String>>(2).as_deref() != Some("revoke")
            }) {
                result.push((key.id, key.account));
            }
        }
        result.sort_unstable_by_key(|entry| entry.0);
        self.finish(tx).await?;
        Ok(result)
    }

    /// Confirms a key `suspended` for `generation`: `active` again. `false` if the key is in any
    /// other state, or was suspended for another generation (a confirm from before a later
    /// recovery).
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn confirm(&self, id: [u8; 16], generation: u128) -> Result<bool, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE api_key SET state = 'active' \
                 WHERE id = $1 AND state = 'suspended' AND suspended_for = $2",
                &[&id.as_slice(), &generation.to_be_bytes().as_slice()],
            )
            .await?;
        self.finish(tx).await?;
        Ok(n == 1)
    }

    async fn insert(
        &self,
        account: AccountId,
        permissions: Permissions,
        ranges: &[IpNet],
        state: Made,
        cancel_after: bool,
    ) -> Result<([u8; 16], [u8; 32]), KeyError> {
        permissions.validate_ranges(ranges)?;
        if cancel_after && !permissions.can_trade() {
            return Err(KeyError::InvalidPermission("cancel_after".to_owned()));
        }
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let mut id = [0u8; 16];
        let mut secret = [0u8; 32];
        let mut data_key = [0u8; 32];
        rand::rng().fill_bytes(&mut id);
        rand::rng().fill_bytes(&mut secret);
        rand::rng().fill_bytes(&mut data_key);
        let (wrap_nonce, wrapped) = seal(&self.master.0, &id, &data_key)?;
        let (secret_nonce, sealed) = seal(&data_key, &id, &secret)?;
        let ranges: Vec<String> = ranges.iter().map(ToString::to_string).collect();
        tx.execute(
            "INSERT INTO api_key (id, account, permissions, ranges, wrap_nonce, wrapped_key, \
                 secret_nonce, secret, state, cancel_after) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            &[
                &id.as_slice(),
                &account.get().to_be_bytes().as_slice(),
                &permissions.names(),
                &ranges,
                &wrap_nonce.as_slice(),
                &wrapped,
                &secret_nonce.as_slice(),
                &sealed,
                &match state {
                    Made::Creating => "creating",
                    Made::Active => "active",
                },
                &cancel_after,
            ],
        )
        .await?;
        self.finish(tx).await?;
        Ok((id, secret))
    }

    /// Reads production creations still awaiting archival.
    ///
    /// # Errors
    /// Fails if the database or stored identifiers are invalid.
    pub async fn pending_creations(&self) -> Result<Vec<PendingCreation>, KeyError> {
        let client = self.client.lock().await;
        let rows = client
            .query(
                "SELECT id, account, operation_id, creation_permissions, creation_ranges \
             FROM api_key WHERE origin = 'production' AND state = 'creating'",
                &[],
            )
            .await?;
        rows.into_iter()
            .map(|row| {
                let bytes = |index| -> Result<[u8; 16], KeyError> {
                    let value: Vec<u8> = row.get(index);
                    value
                        .try_into()
                        .map_err(|_value| KeyError::Other("invalid creation identifier".into()))
                };
                Ok(PendingCreation {
                    id: bytes(0)?,
                    account: AccountId::new(u128::from_be_bytes(bytes(1)?)),
                    operation_id: bytes(2)?,
                    permissions: row.get(3),
                    ranges: row.get(4),
                })
            })
            .collect()
    }

    /// Makes a `creating` key `active`; the capture worker calls it once the key's creation
    /// record is in the bucket.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a key that is not `creating`.
    pub async fn activate(&self, id: [u8; 16]) -> Result<(), KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE api_key SET state = CASE WHEN suspended_for IS NULL THEN 'active' ELSE 'suspended' END WHERE id = $1 AND state = 'creating'",
                &[&id.as_slice()],
            )
            .await?;
        self.finish(tx).await?;
        if n == 1 {
            Ok(())
        } else {
            Err(KeyError::Other("not a key being created".into()))
        }
    }

    /// Consumes the single delivery opportunity for an active production key.
    ///
    /// # Errors
    ///
    /// Fails if the fence moved or the database fails.
    pub async fn consume_delivery(&self, id: [u8; 16]) -> Result<bool, KeyError> {
        if self.fence.is_none() {
            return Err(KeyError::Other("no key fence".into()));
        }
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE api_key SET delivery_consumed = true WHERE id = $1 \
             AND origin = 'production' AND state = 'active' AND NOT delivery_consumed",
                &[&id.as_slice()],
            )
            .await?;
        self.finish(tx).await?;
        Ok(n == 1)
    }

    /// Replaces the permissions and ranges of an owned, non-revoked key.
    ///
    /// Returns false if the key does not exist, belongs to another account, or is revoked.
    ///
    /// # Errors
    ///
    /// Fails if withdraw has no range, the fence moved, or the database fails.
    pub async fn change_permissions(
        &self,
        id: [u8; 16],
        account: AccountId,
        permissions: Permissions,
        ranges: &[IpNet],
    ) -> Result<bool, KeyError> {
        permissions.validate_ranges(ranges)?;
        let ranges: Vec<String> = ranges.iter().map(ToString::to_string).collect();
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE api_key SET permissions = $3, ranges = $4, \
             cancel_after = cancel_after AND 'trade' = ANY ($3::text[]) \
             WHERE id = $1 AND account = $2 AND state <> 'revoked'",
                &[
                    &id.as_slice(),
                    &account.get().to_be_bytes().as_slice(),
                    &permissions.names(),
                    &ranges,
                ],
            )
            .await?;
        self.finish(tx).await?;
        Ok(n == 1)
    }

    /// Revokes an owned key at once: `Some(true)` when a production key's revocation is now
    /// pending and must be journaled, `Some(false)` when nothing is to be journaled (a
    /// certification key, which no record names, or a key already revoked), `None` when absent.
    ///
    /// # Errors
    /// Fails if the fence moved or the database fails.
    pub async fn begin_revoke(
        &self,
        id: [u8; 16],
        account: AccountId,
    ) -> Result<Option<bool>, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let row = tx
            .query_opt(
                "SELECT state, origin FROM api_key WHERE id = $1 AND account = $2 FOR UPDATE",
                &[&id.as_slice(), &account.get().to_be_bytes().as_slice()],
            )
            .await?;
        let changed = if let Some(row) = row {
            let state: String = row.get(0);
            let origin: String = row.get(1);
            if state == "revoked" {
                Some(false)
            } else if origin == "production" {
                tx.execute("UPDATE api_key SET state = 'revoked', pending_kind = 'revoke', pending_permissions = NULL, pending_ranges = NULL, pending_generation = NULL, pending_seq = NULL WHERE id = $1", &[&id.as_slice()]).await?;
                Some(true)
            } else {
                tx.execute(
                    "UPDATE api_key SET state = 'revoked' WHERE id = $1",
                    &[&id.as_slice()],
                )
                .await?;
                Some(false)
            }
        } else {
            None
        };
        self.finish(tx).await?;
        Ok(changed)
    }

    /// Starts a scope change, applying restrictions immediately.
    ///
    /// # Errors
    /// Fails for invalid ranges, revoked or pending keys, a moved fence, or a database error.
    pub async fn begin_scopes(
        &self,
        id: [u8; 16],
        account: AccountId,
        permissions: Permissions,
        ranges: &[IpNet],
    ) -> Result<bool, KeyError> {
        permissions.validate_ranges(ranges)?;
        let mut target: Vec<String> = ranges.iter().map(ToString::to_string).collect();
        target.sort_unstable();
        target.dedup();
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let row = tx.query_opt(
            "SELECT state, pending_kind, permissions, ranges FROM api_key WHERE id = $1 AND account = $2 FOR UPDATE",
            &[&id.as_slice(), &account.get().to_be_bytes().as_slice()],
        ).await?;
        let Some(row) = row else {
            self.finish(tx).await?;
            return Ok(false);
        };
        let state: String = row.get(0);
        let pending: Option<String> = row.get(1);
        if state == "revoked" {
            return Err(KeyError::Revoked);
        }
        if pending.is_some() || state == "creating" {
            return Err(KeyError::Pending);
        }
        let old: Vec<String> = row.get(2);
        let old_ranges: Vec<String> = row.get(3);
        let effective: Vec<&str> = permissions
            .names()
            .iter()
            .copied()
            .filter(|name| old.iter().any(|v| v == name))
            .collect();
        let effective_ranges = if old_ranges.is_empty()
            || (!target.is_empty() && old_ranges.iter().any(|r| !target.contains(r)))
        {
            &target
        } else {
            &old_ranges
        };
        tx.execute(
            "UPDATE api_key SET permissions = $2, ranges = $3, cancel_after = cancel_after AND 'trade' = ANY ($2::text[]), pending_kind = 'scopes', pending_permissions = $4, pending_ranges = $5 WHERE id = $1",
            &[&id.as_slice(), &effective, &effective_ranges, &permissions.names(), &target],
        ).await?;
        self.finish(tx).await?;
        Ok(true)
    }

    /// Stores the position of a pending change under the current fence.
    /// A crash between append and this update can repeat an identical scope record;
    /// replay accepts the repeated record.
    ///
    /// # Errors
    /// Fails if the position cannot be stored, the fence moved, or the database fails.
    pub async fn mark_journaled(
        &self,
        id: [u8; 16],
        kind: &str,
        position: Position,
    ) -> Result<bool, KeyError> {
        let seq = i64::try_from(position.seq())
            .map_err(|_error| KeyError::Other("invalid change sequence".into()))?;
        let generation = position.generation().get().to_be_bytes();
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let count = tx.execute("UPDATE api_key SET pending_generation = $3, pending_seq = $4 WHERE id = $1 AND pending_kind = $2 AND pending_generation IS NULL", &[&id.as_slice(), &kind, &generation.as_slice(), &seq]).await?;
        self.finish(tx).await?;
        Ok(count == 1)
    }

    /// Clears an archived pending change.
    ///
    /// # Errors
    /// Fails if the fence moved or the database fails.
    pub async fn finish_change(&self, id: [u8; 16]) -> Result<(), KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        tx.execute("UPDATE api_key SET permissions = CASE WHEN pending_kind = 'scopes' THEN pending_permissions ELSE permissions END, ranges = CASE WHEN pending_kind = 'scopes' THEN pending_ranges ELSE ranges END, pending_kind = NULL, pending_permissions = NULL, pending_ranges = NULL, pending_generation = NULL, pending_seq = NULL WHERE id = $1 AND pending_kind IN ('revoke', 'scopes')", &[&id.as_slice()]).await?;
        self.finish(tx).await
    }

    /// Installs an archived scope change if it is still pending.
    ///
    /// # Errors
    /// Fails if the fence moved or the database fails.
    pub async fn finish_scopes(&self, id: [u8; 16]) -> Result<(), KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        tx.execute("UPDATE api_key SET permissions = pending_permissions, ranges = pending_ranges, pending_kind = NULL, pending_permissions = NULL, pending_ranges = NULL, pending_generation = NULL, pending_seq = NULL WHERE id = $1 AND pending_kind = 'scopes'", &[&id.as_slice()]).await?;
        self.finish(tx).await
    }

    /// Lists changes awaiting archival.
    ///
    /// # Errors
    /// Fails if the database or stored identifiers are invalid.
    pub async fn pending_changes(&self) -> Result<Vec<PendingChange>, KeyError> {
        let client = self.client.lock().await;
        let rows = client
            .query(
                "SELECT id, account, pending_kind, pending_permissions, pending_ranges, pending_generation, pending_seq FROM api_key WHERE pending_kind IS NOT NULL",
                &[],
            )
            .await?;
        rows.into_iter()
            .map(|row| {
                let bytes = |index| -> Result<[u8; 16], KeyError> {
                    let value: Vec<u8> = row.get(index);
                    value
                        .try_into()
                        .map_err(|_value| KeyError::Other("invalid change identifier".into()))
                };
                let generation: Option<Vec<u8>> = row.get(5);
                let seq: Option<i64> = row.get(6);
                let position = match (generation, seq) {
                    (None, None) => None,
                    (Some(generation), Some(seq)) => {
                        let generation: [u8; 16] = generation.try_into().map_err(|_error| {
                            KeyError::Other("invalid change generation".into())
                        })?;
                        let seq = u64::try_from(seq)
                            .map_err(|_error| KeyError::Other("invalid change sequence".into()))?;
                        Some(Position::new(
                            Generation::new(u128::from_be_bytes(generation)),
                            seq,
                        ))
                    }
                    _ => return Err(KeyError::Other("invalid change position".into())),
                };
                Ok(PendingChange {
                    id: bytes(0)?,
                    account: AccountId::new(u128::from_be_bytes(bytes(1)?)),
                    kind: row.get(2),
                    permissions: row.get::<_, Option<Vec<String>>>(3).unwrap_or_default(),
                    ranges: row.get::<_, Option<Vec<String>>>(4).unwrap_or_default(),
                    position,
                })
            })
            .collect()
    }

    /// Ends a key for good, without decrypting it; says whether a key had this id.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn revoke(&self, id: [u8; 16]) -> Result<bool, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE api_key SET state = 'revoked' WHERE id = $1",
                &[&id.as_slice()],
            )
            .await?;
        self.finish(tx).await?;
        Ok(n == 1)
    }

    /// The key with this id, its secret decrypted, or `None`.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a row that does not decrypt.
    pub async fn find(&self, id: [u8; 16]) -> Result<Option<Key>, KeyError> {
        let Some(row) = self
            .client.lock().await
            .query_opt(
                "SELECT account, permissions, ranges, wrap_nonce, wrapped_key, secret_nonce, secret, \
                 state FROM api_key WHERE id = $1",
                &[&id.as_slice()],
            )
            .await?
        else {
            return Ok(None);
        };
        let account: Vec<u8> = row.get(0);
        let account: [u8; 16] = account
            .try_into()
            .map_err(|_e| KeyError::Other("an account of the wrong length".into()))?;
        let permissions: Vec<String> = row.get(1);
        let ranges: Vec<String> = row.get(2);
        let secret = open_secret(&self.master.0, &id, &row)?;
        let state: String = row.get(7);
        Ok(Some(Key {
            id,
            account: AccountId::new(u128::from_be_bytes(account)),
            permissions: read_permissions(&permissions)?,
            ranges: ranges
                .iter()
                .map(|r| {
                    r.parse()
                        .map_err(|_e| KeyError::Other(format!("a bad range {r}")))
                })
                .collect::<Result<_, _>>()?,
            state: state.parse()?,
            secret,
        }))
    }

    /// The account of a Kratos identity and whether it is open, without writing anything.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn account_of(&self, identity: &str) -> Result<Option<(AccountId, bool)>, KeyError> {
        let Some(row) = self
            .client
            .lock()
            .await
            .query_opt(
                "SELECT account, state FROM account WHERE identity = $1",
                &[&identity],
            )
            .await?
        else {
            return Ok(None);
        };
        let account: Vec<u8> = row.get(0);
        let account: [u8; 16] = account
            .try_into()
            .map_err(|_e| KeyError::Other("an account of the wrong length".into()))?;
        let state: String = row.get(1);
        Ok(Some((
            AccountId::new(u128::from_be_bytes(account)),
            state == "open",
        )))
    }

    /// The account of a Kratos identity, made in state `opening` with a random id outside `ff` if it has
    /// none; two callers racing for one identity get the same row (spec 1 part 2, "Opening an
    /// account"). The flag is `true` once the account is open.
    ///
    /// # Errors
    ///
    /// Fails on a database error or an identity that is not a lowercase UUID.
    pub async fn account_for(&self, identity: &str) -> Result<(AccountId, bool), KeyError> {
        let drawn = outside_ledgers(|| rand::rng().random());
        self.client
            .lock()
            .await
            .execute(
                "INSERT INTO account (identity, account, state) VALUES ($1, $2, 'opening') \
                 ON CONFLICT (identity) DO NOTHING",
                &[&identity, &drawn.to_be_bytes().as_slice()],
            )
            .await?;
        let row = self
            .client
            .lock()
            .await
            .query_one(
                "SELECT account, state FROM account WHERE identity = $1",
                &[&identity],
            )
            .await?;
        let account: Vec<u8> = row.get(0);
        let account: [u8; 16] = account
            .try_into()
            .map_err(|_e| KeyError::Other("an account of the wrong length".into()))?;
        let state: String = row.get(1);
        Ok((
            AccountId::new(u128::from_be_bytes(account)),
            state == "open",
        ))
    }

    /// Gives the `opening` account of `identity` a new random id outside `ff` in place of
    /// `refused`, an `ff` id the record format 2 writer refused because no account holds it
    /// (spec 1c section 3). A racing caller's new id wins; the id the row holds is returned.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn redraw(&self, identity: &str, refused: AccountId) -> Result<AccountId, KeyError> {
        let drawn = outside_ledgers(|| rand::rng().random());
        self.client
            .lock()
            .await
            .execute(
                "UPDATE account SET account = $3 WHERE identity = $1 AND account = $2 \
                 AND state = 'opening'",
                &[
                    &identity,
                    &refused.get().to_be_bytes().as_slice(),
                    &drawn.to_be_bytes().as_slice(),
                ],
            )
            .await?;
        let row = self
            .client
            .lock()
            .await
            .query_one(
                "SELECT account FROM account WHERE identity = $1",
                &[&identity],
            )
            .await?;
        let account: Vec<u8> = row.get(0);
        let account: [u8; 16] = account
            .try_into()
            .map_err(|_e| KeyError::Other("an account of the wrong length".into()))?;
        Ok(AccountId::new(u128::from_be_bytes(account)))
    }

    /// Marks an identity's account open, once its `account_opened` record is in the bucket.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn mark_open(&self, identity: &str) -> Result<(), KeyError> {
        self.client
            .lock()
            .await
            .execute(
                "UPDATE account SET state = 'open' WHERE identity = $1",
                &[&identity],
            )
            .await?;
        Ok(())
    }

    /// Whether a Kratos identity has an account, opening or open.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn holds_account(&self, identity: &str) -> Result<bool, KeyError> {
        Ok(self
            .client
            .lock()
            .await
            .query_opt("SELECT 1 FROM account WHERE identity = $1", &[&identity])
            .await?
            .is_some())
    }

    /// The account a key belongs to, if the key exists.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn owner(&self, id: [u8; 16]) -> Result<Option<AccountId>, KeyError> {
        let Some(row) = self
            .client
            .lock()
            .await
            .query_opt(
                "SELECT account FROM api_key WHERE id = $1",
                &[&id.as_slice()],
            )
            .await?
        else {
            return Ok(None);
        };
        let account: Vec<u8> = row.get(0);
        let account: [u8; 16] = account
            .try_into()
            .map_err(|_e| KeyError::Other("an account of the wrong length".into()))?;
        Ok(Some(AccountId::new(u128::from_be_bytes(account))))
    }

    /// An account's keys as its page lists them, each with its remembered address units, and no
    /// secret.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn list(&self, account: AccountId) -> Result<Vec<Listed>, KeyError> {
        let rows = self
            .client.lock().await
            .query(
                "SELECT k.id, k.permissions, k.ranges, k.state, \
                 coalesce(array_agg(a.address ORDER BY a.slot) FILTER (WHERE a.address IS NOT NULL), '{}'), \
                 k.cancel_after \
                 FROM api_key k LEFT JOIN api_key_address a ON a.key = k.id \
                 WHERE k.account = $1 GROUP BY k.id ORDER BY k.id",
                &[&account.get().to_be_bytes().as_slice()],
            )
            .await?;
        rows.iter()
            .map(|row| {
                let id: Vec<u8> = row.get(0);
                let permissions: Vec<String> = row.get(1);
                let ranges: Vec<String> = row.get(2);
                let state: String = row.get(3);
                Ok(Listed {
                    id: id
                        .try_into()
                        .map_err(|_e| KeyError::Other("an id of the wrong length".into()))?,
                    permissions: read_permissions(&permissions)?,
                    ranges: ranges
                        .iter()
                        .map(|r| {
                            r.parse()
                                .map_err(|_e| KeyError::Other(format!("a bad range {r}")))
                        })
                        .collect::<Result<_, _>>()?,
                    state: state.parse()?,
                    addresses: row.get(4),
                    cancel_after: row.get(5),
                })
            })
            .collect()
    }

    /// Remembers `unit` for key `id` in the first of its 64 slots that is free, and says whether
    /// the key may be used from it: remembered already, or now (spec 1 part 2, API keys, item 1).
    /// The slots are the table's own bound, so no race makes a 65th; an attempt that loses a
    /// slot to another address tries the next, so it is refused only once all 64 are taken.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn remember(&self, id: [u8; 16], unit: IpAddr) -> Result<bool, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        for _ in 0..=64 {
            tx
                .execute(
                    "INSERT INTO api_key_address (key, slot, address) \
                     SELECT $1, s::smallint, $2 FROM generate_series(1, 64) AS s \
                     WHERE NOT EXISTS (SELECT 1 FROM api_key_address WHERE key = $1 AND address = $2) \
                     AND s NOT IN (SELECT slot FROM api_key_address WHERE key = $1) \
                     ORDER BY s LIMIT 1 ON CONFLICT DO NOTHING",
                    &[&id.as_slice(), &unit],
                )
                .await?;
            let row = tx
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM api_key_address WHERE key = $1 AND address = $2), \
                     (SELECT count(*) FROM api_key_address WHERE key = $1)",
                    &[&id.as_slice(), &unit],
                )
                .await?;
            let present: bool = row.get(0);
            let taken: i64 = row.get(1);
            if present {
                self.finish(tx).await?;
                return Ok(true);
            }
            if taken >= 64 {
                self.finish(tx).await?;
                return Ok(false);
            }
        }
        self.finish(tx).await?;
        Ok(false)
    }

    /// Forgets every address key `id` remembers, so it is served from new ones again.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn clear_addresses(&self, id: [u8; 16]) -> Result<(), KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        tx.execute(
            "DELETE FROM api_key_address WHERE key = $1",
            &[&id.as_slice()],
        )
        .await?;
        self.finish(tx).await?;
        Ok(())
    }

    /// Checks current key state and spends the nonce before checking permission and address.
    ///
    /// # Errors
    ///
    /// Fails on a database error or an invalid stored permission or range.
    pub async fn admit(
        &self,
        id: [u8; 16],
        nonce: u64,
        need: Scope,
        ip: IpAddr,
    ) -> Result<Admission, KeyError> {
        if let Some(hook) = &self.hook {
            hook(FencePoint::Admit).await;
        }
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let nonce = i64::try_from(nonce).map_err(|e| KeyError::Other(e.to_string()))?;
        let row = tx.query_opt(
            "SELECT state, permissions, ranges, last_nonce FROM api_key WHERE id = $1 FOR UPDATE",
            &[&id.as_slice()],
        ).await?;
        let result = if let Some(row) = row {
            let state: String = row.get(0);
            let last_nonce: i64 = row.get(3);
            if state != "active" || nonce <= last_nonce {
                Admission::Refused
            } else {
                tx.execute(
                    "UPDATE api_key SET last_nonce = $2 WHERE id = $1",
                    &[&id.as_slice(), &nonce],
                )
                .await?;
                let permissions: Vec<String> = row.get(1);
                let ranges: Vec<String> = row.get(2);
                let ranges: Vec<IpNet> = ranges
                    .iter()
                    .map(|r| {
                        r.parse()
                            .map_err(|_e| KeyError::Other(format!("a bad range {r}")))
                    })
                    .collect::<Result<_, _>>()?;
                if !read_permissions(&permissions)?.allows(need) {
                    Admission::Permission
                } else if !ranges.is_empty() && !ranges.iter().any(|r| r.contains(&ip)) {
                    Admission::Address
                } else {
                    Admission::Admitted {
                        open: ranges.is_empty(),
                    }
                }
            }
        } else {
            Admission::Refused
        };
        self.finish(tx).await?;
        Ok(result)
    }
}

/// The first id `draw` gives that does not start with `ff`, the ledgers' prefix under record
/// format 2 (spec 1c section 3).
pub fn outside_ledgers(mut draw: impl FnMut() -> u128) -> u128 {
    loop {
        let id = draw();
        if !fbx_journal::is_ledger(AccountId::new(id)) {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_id_is_drawn_again_while_it_starts_with_ff() {
        let mut draws = [u128::MAX, 0xff00_u128 << 112, 0xfe_u128 << 120, 7].into_iter();
        let id = outside_ledgers(|| draws.next().expect("a draw"));
        assert_eq!(id, 0xfe_u128 << 120);
        assert_eq!(draws.next(), Some(7), "the first id outside ff is kept");
    }
}
