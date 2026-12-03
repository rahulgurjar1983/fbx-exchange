//! Cancel-after timers in the key store (plan 1zl section 7.1).
//!
//! One row per account, its audit events and its last operations. Nothing here is journaled; a
//! lapse's only record is the ordinary `cancel_all` the writer journals.

use std::fmt;

use fbx_core::AccountId;
use fbx_journal::{Generation, Position, UtcMicros};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_postgres::{Client, Row, Transaction};

use crate::keys::{Fence, KeyError, fenced};
use crate::timer_protocol::{Commit, Lapse, Reading, commit};

/// Where a timer stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerState {
    /// Not running.
    Disarmed,
    /// Running to its deadline.
    Armed,
    /// Due: the account's places and modifies are refused until its cancel-all is taken.
    Lapsing,
    /// Its cancel-all was taken; the writer holds the account until a new arm or a resume.
    Held,
}

impl TimerState {
    /// The state's name in the store and in answers.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Disarmed => "disarmed",
            Self::Armed => "armed",
            Self::Lapsing => "lapsing",
            Self::Held => "held",
        }
    }

    fn parse(name: &str) -> Result<Self, TimerError> {
        Ok(match name {
            "disarmed" => Self::Disarmed,
            "armed" => Self::Armed,
            "lapsing" => Self::Lapsing,
            "held" => Self::Held,
            other => return Err(TimerError::Other(format!("unknown timer state {other}"))),
        })
    }
}

/// One account's timer as the store holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timer {
    /// The account.
    pub account: AccountId,
    /// The arm number: it rises with every change and every lapse.
    pub arm: u64,
    /// Where it stands.
    pub state: TimerState,
    /// The armed timeout.
    pub timeout_ms: Option<u64>,
    /// The armed deadline on the trusted wall clock.
    pub deadline: Option<UtcMicros>,
    /// The arm number the last lapse took, which is the lapse's id.
    pub lapse: Option<u64>,
    /// The journal head when the last lapse was compared and set.
    pub fence: Option<Position>,
    /// The lease epoch of the process that set the last lapse.
    pub epoch: Option<i64>,
    /// The position of the last lapse's cancel-all, once taken or adopted.
    pub cancel: Option<Position>,
}

impl Timer {
    const fn disarmed(account: AccountId) -> Self {
        Self {
            account,
            arm: 0,
            state: TimerState::Disarmed,
            timeout_ms: None,
            deadline: None,
            lapse: None,
            fence: None,
            epoch: None,
            cancel: None,
        }
    }

    /// The timer as an answer shows it: the deadline in Unix milliseconds.
    #[must_use]
    pub fn json(&self) -> Value {
        json!({
            "arm": self.arm,
            "state": self.state.name(),
            "timeout_ms": self.timeout_ms,
            "deadline": self.deadline.map(|d| d.get().checked_div(1_000).unwrap_or_default()),
            "lapse": self.lapse,
        })
    }

    fn from_row(account: AccountId, row: &Row) -> Result<Self, TimerError> {
        let number = |name: &str| -> Result<Option<u64>, TimerError> {
            row.get::<_, Option<i64>>(name)
                .map(|n| {
                    u64::try_from(n).map_err(|_e| TimerError::Other(format!("a negative {name}")))
                })
                .transpose()
        };
        let position = |generation: &str, seq: &str| -> Result<Option<Position>, TimerError> {
            match (row.get::<_, Option<Vec<u8>>>(generation), number(seq)?) {
                (Some(g), Some(seq)) => {
                    let g: [u8; 16] = g.try_into().map_err(|_e| {
                        TimerError::Other("a generation of the wrong length".into())
                    })?;
                    Ok(Some(Position::new(
                        Generation::new(u128::from_be_bytes(g)),
                        seq,
                    )))
                }
                (None, None) => Ok(None),
                _ => Err(TimerError::Other("half a position".into())),
            }
        };
        Ok(Self {
            account,
            arm: number("arm")?.unwrap_or_default(),
            state: TimerState::parse(row.get("state"))?,
            timeout_ms: number("timeout_ms")?,
            deadline: number("deadline")?.map(UtcMicros::new),
            lapse: number("lapse")?,
            fence: position("fence_generation", "fence_seq")?,
            epoch: row.get("epoch"),
            cancel: position("cancel_generation", "cancel_seq")?,
        })
    }
}

/// A change an account asks of its timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Arm for this many milliseconds from now.
    Arm(u64),
    /// Disarm.
    Disarm,
    /// Leave `held` for `disarmed`, letting places in again.
    Resume,
}

impl Change {
    fn body(self, expect: u64) -> String {
        match self {
            Self::Arm(ms) => format!("arm:{ms}:{expect}"),
            Self::Disarm => format!("disarm:{expect}"),
            Self::Resume => format!("resume:{expect}"),
        }
    }

    const fn how(self) -> &'static str {
        match self {
            Self::Arm(_) => "arm",
            Self::Disarm => "disarm",
            Self::Resume => "resume",
        }
    }
}

/// A client's operation id and its timestamp in Unix milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Op {
    /// The id.
    pub id: [u8; 16],
    /// The client's time.
    pub at: u64,
}

/// When a change is made, and what the service judged of the arm it names (plan 1zl section 7.1,
/// "The protocol", rule (a)).
pub struct At<'a> {
    /// The request's reading, taken before the service's check.
    pub asked: Reading,
    /// Whether the service's check found the `expect` arm passed.
    pub checked: bool,
    /// The clock, read once the row lock is held.
    pub now: &'a (dyn Fn() -> Reading + Sync),
}

impl fmt::Debug for At<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("At")
            .field("asked", &self.asked)
            .field("checked", &self.checked)
            .finish_non_exhaustive()
    }
}

/// Who asks for a change: the account's signed-in session, or one of its keys, which must
/// carry the `cancel_after` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// The account's session.
    Session,
    /// The key with this id.
    Key([u8; 16]),
}

/// What a change did.
#[derive(Debug, Clone, PartialEq)]
pub enum Changed {
    /// The change committed.
    New {
        /// The timer after it.
        timer: Timer,
    },
    /// A known operation: its first answer, and the timer as it is now.
    Repeat {
        /// The first answer.
        answer: Value,
        /// The timer now.
        timer: Timer,
    },
}

/// Why a timer call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimerError {
    /// The key store's fence names another writer.
    Stopped,
    /// The key lacks the `cancel_after` option or trade.
    Scope,
    /// `expect` is not the arm number; the timer as it is.
    Stale(Box<Timer>),
    /// A lapse took the arm `expect` named; the timer as it is.
    Lapsed(Box<Timer>),
    /// The timer is `lapsing`, or `held` for a disarm.
    Held(Box<Timer>),
    /// A resume of a timer that is not `held`.
    NotHeld(Box<Timer>),
    /// The operation id names another change.
    OpConflict,
    /// The wall clock cannot be trusted, at the request or under the row lock.
    Clock,
    /// The service found the arm's deadline passed, but the store has not taken a lapse and its
    /// own reading has not reached the deadline: the fire may yet be superseded. The timer as it
    /// is.
    Undecided(Box<Timer>),
    /// A store error.
    Other(String),
}

impl fmt::Display for TimerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => f.write_str("timers: key fence moved"),
            Self::Scope => f.write_str("timers: the key lacks the cancel_after option"),
            Self::Stale(_) => f.write_str("timers: the arm number is stale"),
            Self::Lapsed(_) => f.write_str("timers: the timer lapsed"),
            Self::Held(_) => f.write_str("timers: the timer has lapsed and holds the account"),
            Self::NotHeld(_) => f.write_str("timers: the timer is not held"),
            Self::OpConflict => f.write_str("timers: the operation names another change"),
            Self::Clock => f.write_str("timers: the clock cannot be trusted"),
            Self::Undecided(_) => f.write_str("timers: the lapse is not decided yet"),
            Self::Other(e) => write!(f, "timers: {e}"),
        }
    }
}

impl std::error::Error for TimerError {}

impl From<tokio_postgres::Error> for TimerError {
    fn from(e: tokio_postgres::Error) -> Self {
        Self::Other(e.to_string())
    }
}

impl From<KeyError> for TimerError {
    fn from(e: KeyError) -> Self {
        match e {
            KeyError::Stopped => Self::Stopped,
            other => Self::Other(other.to_string()),
        }
    }
}

fn bigint(n: u64) -> Result<i64, TimerError> {
    i64::try_from(n).map_err(|_e| TimerError::Other("a number above the store's range".into()))
}

fn account_bytes(account: AccountId) -> [u8; 16] {
    account.get().to_be_bytes()
}

/// The key store's timer tables, on their own connection, fenced as the keys are.
pub struct Timers {
    client: Mutex<Client>,
    fence: Option<Fence>,
}

impl fmt::Debug for Timers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Timers").finish_non_exhaustive()
    }
}

impl Timers {
    /// Uses `client` with no fence, as an unfenced key store does.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client: Mutex::new(client),
            fence: None,
        }
    }

    /// Uses `client` with the writer's fence for every write.
    #[must_use]
    pub fn with_fence(client: Client, fence: Fence) -> Self {
        Self {
            client: Mutex::new(client),
            fence: Some(fence),
        }
    }

    /// The lease epoch this store's writes are fenced by, if any.
    #[must_use]
    pub fn epoch(&self) -> Option<i64> {
        self.fence.map(|f| f.epoch)
    }

    async fn finish(&self, tx: Transaction<'_>) -> Result<(), TimerError> {
        if let Some(fence) = self.fence {
            fenced(&tx, fence).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn locked(tx: &Transaction<'_>, account: AccountId) -> Result<Timer, TimerError> {
        let id = account_bytes(account);
        tx.execute(
            "INSERT INTO cancel_after (account, arm, state) VALUES ($1, 0, 'disarmed') \
             ON CONFLICT (account) DO NOTHING",
            &[&id.as_slice()],
        )
        .await?;
        let row = tx
            .query_one(
                "SELECT * FROM cancel_after WHERE account = $1 FOR UPDATE",
                &[&id.as_slice()],
            )
            .await?;
        Timer::from_row(account, &row)
    }

    /// The account's timer; a disarmed one at arm 0 if it has none.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn read(&self, account: AccountId) -> Result<Timer, TimerError> {
        let row = self
            .client
            .lock()
            .await
            .query_opt(
                "SELECT * FROM cancel_after WHERE account = $1",
                &[&account_bytes(account).as_slice()],
            )
            .await?;
        row.map_or_else(
            || Ok(Timer::disarmed(account)),
            |row| Timer::from_row(account, &row),
        )
    }

    /// Every timer that is not disarmed, read in pages of at most `TIMERS_PAGE` rows by account,
    /// each page its own statement through the live timers' index, so no statement of a start
    /// reads more than a page however many timers there are (plan 1zm slice 2's rule).
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn live(&self) -> Result<Vec<Timer>, TimerError> {
        let page = i64::try_from(fbx_budget::TIMERS_PAGE).unwrap_or(i64::MAX);
        let mut timers = Vec::new();
        let mut after: Vec<u8> = Vec::new();
        loop {
            let rows = self
                .client
                .lock()
                .await
                .query(
                    "SELECT * FROM cancel_after WHERE state <> 'disarmed' AND account > $1 \
                     ORDER BY account LIMIT $2",
                    &[&after.as_slice(), &page],
                )
                .await?;
            let full = rows.len() == fbx_budget::TIMERS_PAGE;
            for row in &rows {
                let id: Vec<u8> = row.get("account");
                let account: [u8; 16] = id
                    .clone()
                    .try_into()
                    .map_err(|_e| TimerError::Other("an account of the wrong length".into()))?;
                timers.push(Timer::from_row(
                    AccountId::new(u128::from_be_bytes(account)),
                    row,
                )?);
                after = id;
            }
            if !full {
                return Ok(timers);
            }
        }
    }

    /// Applies `change` if `expect` is the arm number, at `at` (plan 1zl section 7.1, "Request"),
    /// as operation `op`. The row is locked first, so changes of one account and its lapses are
    /// serialized, and the clock is read then; a known `op` with the same change returns its
    /// first answer and changes nothing; the last `TIMER_OPS_KEPT` operations are kept. The
    /// decision is [`commit`]'s ("The protocol", rule (a)). Answers what was done and what the
    /// store judged it by, which dates the service's message ([`Commit::message`]).
    ///
    /// # Errors
    ///
    /// Fails with the typed refusals of [`TimerError`], changing nothing, and on a database
    /// error or a moved fence.
    pub async fn change(
        &self,
        account: AccountId,
        who: Who,
        change: Change,
        expect: u64,
        op: Op,
        at: At<'_>,
    ) -> Result<(Changed, Commit), TimerError> {
        let id = account_bytes(account);
        let body = change.body(expect);
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let before = Self::locked(&tx, account).await?;
        let judged = Commit {
            asked: at.asked,
            locked: (at.now)(),
            checked: at.checked,
        };
        if let Some(known) = tx
            .query_opt(
                "SELECT body, answer FROM cancel_after_op WHERE account = $1 AND id = $2",
                &[&id.as_slice(), &op.id.as_slice()],
            )
            .await?
        {
            let known_body: String = known.get(0);
            if known_body != body {
                return Err(TimerError::OpConflict);
            }
            let answer: String = known.get(1);
            let answer =
                serde_json::from_str(&answer).map_err(|e| TimerError::Other(e.to_string()))?;
            self.finish(tx).await?;
            return Ok((
                Changed::Repeat {
                    answer,
                    timer: before,
                },
                judged,
            ));
        }
        if let Who::Key(key) = who
            && tx
                .query_opt(
                    "SELECT 1 FROM api_key WHERE id = $1 AND account = $2 AND state = 'active' \
                     AND cancel_after AND 'trade' = ANY (permissions) FOR SHARE",
                    &[&key.as_slice(), &id.as_slice()],
                )
                .await?
                .is_none()
        {
            return Err(TimerError::Scope);
        }
        let after = commit(&before, change, expect, &judged)?;
        Self::record(&tx, &after, who, change, op, &body).await?;
        self.finish(tx).await?;
        Ok((Changed::New { timer: after }, judged))
    }

    /// Moves the account's timer from `armed` at `arm` to `lapsing`, by compare-and-set
    /// (plan 1zl section 7.1, "The rule", items 1 and 2): the arm number rises and becomes the
    /// lapse's id, and `head` is kept as the fence the recovery reads the journal from. `None`
    /// if a change committed first, so the lapse lost. A timer already `lapsing` for this lapse,
    /// as after a commit whose answer was lost, is returned as it is.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a moved fence.
    pub async fn lapse(
        &self,
        account: AccountId,
        arm: u64,
        head: Position,
    ) -> Result<Option<Timer>, TimerError> {
        Ok(match self.lapse_row(account, arm, head).await? {
            Lapse::Taken(row) | Lapse::Again(row) => Some(row),
            Lapse::Superseded(_) => None,
        })
    }

    /// [`Self::lapse`], answering the store's decision with the row: the `lapsing` row when
    /// taken, the row as it is when superseded, so the service can take it (plan 1zl section
    /// 7.1, "The protocol", rule (b)).
    ///
    /// # Errors
    ///
    /// Fails on a database error or a moved fence.
    pub async fn lapse_row(
        &self,
        account: AccountId,
        arm: u64,
        head: Position,
    ) -> Result<Lapse, TimerError> {
        let id = account_bytes(account);
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let before = Self::locked(&tx, account).await?;
        let after = match crate::timer_protocol::lapse(&before, arm, head, self.epoch())? {
            again @ (Lapse::Again(_) | Lapse::Superseded(_)) => {
                self.finish(tx).await?;
                return Ok(again);
            }
            Lapse::Taken(after) => after,
        };
        let lapse = after.arm;
        let generation = head.generation().get().to_be_bytes();
        let seq = bigint(head.seq())?;
        tx.execute(
            "UPDATE cancel_after SET arm = $2, state = 'lapsing', timeout_ms = NULL, deadline = NULL, \
             lapse = $2, epoch = $3, fence_generation = $4, fence_seq = $5, \
             cancel_generation = NULL, cancel_seq = NULL WHERE account = $1",
            &[
                &id.as_slice(),
                &bigint(lapse)?,
                &self.epoch(),
                &generation.as_slice(),
                &seq,
            ],
        )
        .await?;
        tx.execute(
            "INSERT INTO cancel_after_event (account, how, arm, lapse, deadline, fence_generation, \
             fence_seq) VALUES ($1, 'lapse', $2, $2, $3, $4, $5)",
            &[
                &id.as_slice(),
                &bigint(lapse)?,
                &before.deadline.map(|d| bigint(d.get())).transpose()?,
                &generation.as_slice(),
                &seq,
            ],
        )
        .await?;
        self.finish(tx).await?;
        Ok(Lapse::Taken(after))
    }

    /// Records that the lapse `lapse` of the account has its cancel-all at `cancel`: the timer
    /// moves from `lapsing` to `held`, and the event names how, `submit` for one the timer
    /// task sent, `adopt` for one a recovery found. `false` if the timer is no longer lapsing
    /// for that lapse.
    ///
    /// # Errors
    ///
    /// Fails on a database error or a moved fence.
    pub async fn mark_held(
        &self,
        account: AccountId,
        lapse: u64,
        cancel: Position,
        adopted: bool,
    ) -> Result<bool, TimerError> {
        let id = account_bytes(account);
        let generation = cancel.generation().get().to_be_bytes();
        let seq = bigint(cancel.seq())?;
        let mut client = self.client.lock().await;
        let tx = client.transaction().await?;
        let changed = tx
            .execute(
                "UPDATE cancel_after SET state = 'held', cancel_generation = $3, cancel_seq = $4 \
                 WHERE account = $1 AND state = 'lapsing' AND lapse = $2",
                &[
                    &id.as_slice(),
                    &bigint(lapse)?,
                    &generation.as_slice(),
                    &seq,
                ],
            )
            .await?
            == 1;
        if changed {
            tx.execute(
                "INSERT INTO cancel_after_event (account, how, arm, lapse, cancel_generation, \
                 cancel_seq) VALUES ($1, $2, $3, $3, $4, $5)",
                &[
                    &id.as_slice(),
                    &if adopted { "adopt" } else { "submit" },
                    &bigint(lapse)?,
                    &generation.as_slice(),
                    &seq,
                ],
            )
            .await?;
        }
        self.finish(tx).await?;
        Ok(changed)
    }

    async fn record(
        tx: &Transaction<'_>,
        after: &Timer,
        who: Who,
        change: Change,
        op: Op,
        body: &str,
    ) -> Result<(), TimerError> {
        let id = account_bytes(after.account);
        let arm = after.arm;
        let deadline = after.deadline.map(|d| bigint(d.get())).transpose()?;
        let timeout = after.timeout_ms.map(bigint).transpose()?;
        tx.execute(
            "UPDATE cancel_after SET arm = $2, state = $3, timeout_ms = $4, deadline = $5 \
             WHERE account = $1",
            &[
                &id.as_slice(),
                &bigint(arm)?,
                &after.state.name(),
                &timeout,
                &deadline,
            ],
        )
        .await?;
        let key = match who {
            Who::Session => None,
            Who::Key(key) => Some(key.to_vec()),
        };
        tx.execute(
            "INSERT INTO cancel_after_event (account, how, arm, deadline, key) \
             VALUES ($1, $2, $3, $4, $5)",
            &[
                &id.as_slice(),
                &change.how(),
                &bigint(arm)?,
                &deadline,
                &key,
            ],
        )
        .await?;
        tx.execute(
            "INSERT INTO cancel_after_op (account, id, at, body, answer) VALUES ($1, $2, $3, $4, $5)",
            &[
                &id.as_slice(),
                &op.id.as_slice(),
                &bigint(op.at)?,
                &body,
                &after.json().to_string(),
            ],
        )
        .await?;
        tx.execute(
            "DELETE FROM cancel_after_op WHERE account = $1 AND kept NOT IN \
             (SELECT kept FROM cancel_after_op WHERE account = $1 ORDER BY kept DESC LIMIT $2)",
            &[
                &id.as_slice(),
                &i64::try_from(fbx_budget::TIMER_OPS_KEPT).unwrap_or(i64::MAX),
            ],
        )
        .await?;
        Ok(())
    }
}
