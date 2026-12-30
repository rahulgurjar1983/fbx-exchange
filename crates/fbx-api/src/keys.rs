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
    /// The scope change waiting for archival, if any: the permissions and ranges it installs.
    pub pending: Option<(Permissions, Vec<IpNet>)>,
}

fn read_ranges(ranges: &[String]) -> Result<Vec<IpNet>, KeyError> {
    ranges
        .iter()
        .map(|r| {
            r.parse()
                .map_err(|_e| KeyError::Other(format!("a bad range {r}")))
        })
        .collect()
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

impl Keys {
    /// Creates the key table in an identity database, or brings it up to this release; a key
    /// store the next release migrated is taken as it is (plan 1zn). Answers how its schema
    /// stands.
    ///
    /// # Errors
    ///
    /// Fails on a database error, or as [`Keys::schema`] refuses.
    pub async fn install(admin: &mut Client) -> Result<fbx_io::Schema, KeyError> {
        fbx_io::migrate(admin, embedded::migrations::runner())
            .await
            .map_err(KeyError::Other)
    }

    /// Installs the schema needed to reconcile and fence keys during recovery. The
    /// daily-count and feedback migration can wait until the recovery gate opens.
    ///
    /// # Errors
    ///
    /// As [`Self::install`].
    pub async fn install_for_recovery(admin: &mut Client) -> Result<fbx_io::Schema, KeyError> {
        fbx_io::migrate(
            admin,
            embedded::migrations::runner().set_target(refinery::Target::Version(9)),
        )
        .await
        .map_err(KeyError::Other)
    }

    /// How the key store's schema stands against this release, read only (plan 1zn).
    ///
    /// # Errors
    ///
    /// Refuses a migration this release knows that was changed, or is missing below the key
    /// store's newest; fails on a database error.
    pub async fn schema(client: &Client) -> Result<fbx_io::Schema, KeyError> {
        fbx_io::schema_against(client, embedded::migrations::runner().get_migrations())
            .await
            .map_err(KeyError::Other)
    }

    pub(crate) const fn store(&self) -> &Mutex<Client> {
        &self.client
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

    pub(crate) async fn finish(&self, tx: Transaction<'_>) -> Result<(), KeyError> {
        if let Some(fence) = self.fence {
            if let Some(hook) = &self.hook {
                hook(FencePoint::Before).await;
            }
            let row = tx
                .query_opt(
                    "SELECT 1 FROM key_fence WHERE generation = $1 AND epoch = $2 FOR SHARE",
                    &[&fence.generation.to_be_bytes().as_slice(), &fence.epoch],
                )
                .await?;
            if row.is_none() {
                return Err(KeyError::Stopped);
            }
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
        self.insert(account, permissions.into(), ranges, Made::Creating)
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
        permissions.validate_ranges(ranges)?;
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
             wrapped_key, secret_nonce, secret, state, origin, creation_permissions, creation_ranges) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'creating','production',$4,$5) \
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
                    "SELECT id, state, creation_permissions, creation_ranges FROM api_key \
                 WHERE account = $1 AND operation_id = $2 FOR UPDATE",
                    &[
                        &account.get().to_be_bytes().as_slice(),
                        &operation_id.as_slice(),
                    ],
                )
                .await?;
            let existing_permissions: Vec<String> = row.get(2);
            let existing_ranges: Vec<String> = row.get(3);
            if read_permissions(&existing_permissions)? != permissions || existing_ranges != ranges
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
        self.insert(account, permissions.into(), ranges, Made::Active)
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

    /// Clears pending revocations absent from the journal, and revokes a row the journal revoked
    /// while the row, restored from an older backup, still holds it (plan 1zp). Returns live
    /// journal keys whose rows are missing or revoked without a pending revocation, ordered by id. Pending revocations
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
            if pending.is_none()
                && row.get::<_, &str>(1) != "revoked"
                && journal
                    .iter()
                    .any(|key| key.revoked && key.id.as_slice() == id)
            {
                tx.execute("UPDATE api_key SET state = 'revoked' WHERE id = $1", &[&id])
                    .await?;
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

    /// Suspends every live key for `generation` at a recovery (plan 1zp): a key `active` or
    /// already `suspended` becomes `suspended` for it, so it authenticates again only once its
    /// owner, signed in with password and second factor, confirms it ([`Keys::confirm`]). The key
    /// store is restored from a backup that may miss the last changes, a revocation among them, so
    /// no key that existed at the backup is trusted. An unfinished creation stays unfinished
    /// until replay confirms it, then becomes suspended. Returns the live keys suspended.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn suspend_for_recovery(&self, generation: u128) -> Result<u64, KeyError> {
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let n = tx
            .execute(
                "UPDATE api_key SET state = 'suspended', suspended_for = $1 \
                 WHERE state IN ('active', 'suspended')",
                &[&generation.to_be_bytes().as_slice()],
            )
            .await?;
        tx.execute(
            "UPDATE api_key SET suspended_for = $1 WHERE state = 'creating'",
            &[&generation.to_be_bytes().as_slice()],
        )
        .await?;
        self.finish(tx).await?;
        Ok(n)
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
    ) -> Result<([u8; 16], [u8; 32]), KeyError> {
        permissions.validate_ranges(ranges)?;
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
                 secret_nonce, secret, state) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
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
                "UPDATE api_key SET permissions = $3, ranges = $4 \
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
            "UPDATE api_key SET permissions = $2, ranges = $3, pending_kind = 'scopes', pending_permissions = $4, pending_ranges = $5 WHERE id = $1",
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
                 CASE WHEN k.pending_kind = 'scopes' THEN k.pending_permissions END, \
                 CASE WHEN k.pending_kind = 'scopes' THEN k.pending_ranges END \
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
                let pending_permissions: Option<Vec<String>> = row.get(5);
                let pending_ranges: Option<Vec<String>> = row.get(6);
                Ok(Listed {
                    id: id
                        .try_into()
                        .map_err(|_e| KeyError::Other("an id of the wrong length".into()))?,
                    permissions: read_permissions(&permissions)?,
                    ranges: read_ranges(&ranges)?,
                    state: state.parse()?,
                    addresses: row.get(4),
                    pending: match (pending_permissions, pending_ranges) {
                        (Some(permissions), Some(ranges)) => {
                            Some((read_permissions(&permissions)?, read_ranges(&ranges)?))
                        }
                        _ => None,
                    },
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
        self.admit_request(id, nonce, need, ip, false).await
    }

    pub(crate) async fn admit_request(
        &self,
        id: [u8; 16],
        nonce: u64,
        need: Scope,
        ip: IpAddr,
        competition: bool,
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
                let permissions: Vec<String> = row.get(1);
                let ranges: Vec<String> = row.get(2);
                let ranges: Vec<IpNet> = ranges
                    .iter()
                    .map(|r| {
                        r.parse()
                            .map_err(|_e| KeyError::Other(format!("a bad range {r}")))
                    })
                    .collect::<Result<_, _>>()?;
                let matched = ranges
                    .iter()
                    .filter(|range| range.contains(&ip))
                    .max_by_key(|range| range.prefix_len());
                let answer = if !read_permissions(&permissions)?.allows(need) {
                    Admission::Permission
                } else if !ranges.is_empty() && matched.is_none() {
                    Admission::Address
                } else {
                    Admission::Admitted {
                        open: ranges.is_empty(),
                    }
                };
                let network =
                    if competition && matches!(answer, Admission::Admitted { open: false }) {
                        matched
                            .and_then(|range| {
                                let floor = if ip.is_ipv4() { 24 } else { 64 };
                                IpNet::new(ip, range.prefix_len().max(floor)).ok()
                            })
                            .map(|network| network.trunc().to_string())
                    } else {
                        None
                    };
                if let Some(network) = network {
                    tx.execute(
                        "WITH used AS (UPDATE api_key SET last_nonce = $2 WHERE id = $1 RETURNING account)                          INSERT INTO competition_key_range (account, network)                          SELECT account, $3::text::inet FROM used WHERE true ON CONFLICT DO NOTHING",
                        &[&id.as_slice(), &nonce, &network],
                    ).await?;
                } else {
                    tx.execute(
                        "UPDATE api_key SET last_nonce = $2 WHERE id = $1",
                        &[&id.as_slice(), &nonce],
                    )
                    .await?;
                }
                answer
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
