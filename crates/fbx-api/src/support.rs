//! What the identity database keeps beside the keys: the day's counts of what the whole
//! exchange may do, and the feedback testers send. Neither is in the journal.

use tokio_postgres::Client;

use crate::keys::{KeyError, Keys};
use crate::sign_up::Count;

const TODAY: &str = "(now() AT TIME ZONE 'UTC')::date";
const FEEDBACK_COLUMNS: &str = "l.id, to_char(l.received_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), \
     l.identity, encode(a.account, 'hex'), l.view, l.agent, l.message, l.may_reply";

/// A feedback message to store.
#[derive(Debug, Clone, Copy)]
pub struct NewFeedback<'a> {
    /// The Kratos identity of the signed-in tester, if they were signed in.
    pub identity: Option<&'a str>,
    /// The page view the tester was on.
    pub view: &'a str,
    /// The tester's browser, as it named itself.
    pub agent: &'a str,
    /// What the tester wrote.
    pub message: &'a str,
    /// Whether the tester said the operator may reply to their account email.
    pub may_reply: bool,
}

/// A stored feedback message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feedback {
    /// Its number, in the order messages arrived.
    pub id: i64,
    /// When it arrived, in UTC, as `YYYY-MM-DDTHH:MM:SSZ`.
    pub received_at: String,
    /// The Kratos identity of the tester, if they were signed in.
    pub identity: Option<String>,
    /// The tester's exchange account, as 32 hex digits, if they had one.
    pub account: Option<String>,
    /// The page view the tester was on.
    pub view: String,
    /// The tester's browser.
    pub agent: String,
    /// What the tester wrote.
    pub message: String,
    /// Whether the operator may reply to the tester's account email.
    pub may_reply: bool,
}

/// Why a feedback message is not taken, in words for the tester.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfit {
    /// Nothing but white space.
    Empty,
    /// Longer than `FEEDBACK_MAX_CHARS`.
    TooLong,
    /// Markup or control characters.
    Markup,
}

impl Unfit {
    /// What to tell the tester.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Empty => "say something before you send",
            Self::TooLong => "feedback can hold 2,000 characters at most",
            Self::Markup => "feedback cannot contain < or > or control characters",
        }
    }
}

fn unsafe_char(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(
            c,
            '<' | '>'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// The message to store: `raw` without white space at its ends.
///
/// # Errors
///
/// Fails if it is empty, longer than `FEEDBACK_MAX_CHARS` characters, or holds `<`, `>`, or a
/// control, direction or zero-width character other than a new line or a tab.
pub fn clean_message(raw: &str) -> Result<&str, Unfit> {
    let message = raw.trim();
    if message.is_empty() {
        return Err(Unfit::Empty);
    }
    if message.chars().any(unsafe_char) {
        return Err(Unfit::Markup);
    }
    if message.chars().count() > fbx_budget::FEEDBACK_MAX_CHARS {
        return Err(Unfit::TooLong);
    }
    Ok(message)
}

/// A browser's name fit to store: no control characters, at most `FEEDBACK_AGENT_MAX_CHARS`
/// characters, `unknown` if there is none.
#[must_use]
pub fn clean_agent(raw: Option<&str>) -> String {
    let kept: String = raw
        .unwrap_or_default()
        .chars()
        .filter(|c| !unsafe_char(*c) && *c != '\n' && *c != '\t')
        .take(fbx_budget::FEEDBACK_AGENT_MAX_CHARS)
        .collect();
    if kept.trim().is_empty() {
        "unknown".to_owned()
    } else {
        kept
    }
}

/// Whether `view` names a page view: lower-case letters and hyphens, at most
/// `FEEDBACK_VIEW_MAX_CHARS`.
#[must_use]
pub fn view_ok(view: &str) -> bool {
    !view.is_empty()
        && view.len() <= fbx_budget::FEEDBACK_VIEW_MAX_CHARS
        && view.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

async fn take_daily(client: &Client, count: Count, ceiling: u32) -> Result<bool, KeyError> {
    let Ok(ceiling) = i32::try_from(ceiling) else {
        return Err(KeyError::Other("a daily ceiling above 2^31".into()));
    };
    if ceiling == 0 {
        return Ok(false);
    }
    let row = client
        .query_opt(
            &format!(
                "INSERT INTO daily_count (day, kind, n) VALUES ({TODAY}, $1, 1) \
                 ON CONFLICT (day, kind) DO UPDATE SET n = daily_count.n + 1 \
                 WHERE daily_count.n < $2 RETURNING n"
            ),
            &[&count.kind(), &ceiling],
        )
        .await?;
    Ok(row.is_some())
}

impl Keys {
    /// Takes one place of `count` in today's UTC day if fewer than `ceiling` are taken. The take
    /// is one statement, so no two callers take the same last place.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn take_daily(&self, count: Count, ceiling: u32) -> Result<bool, KeyError> {
        take_daily(&*self.store().lock().await, count, ceiling).await
    }

    /// Gives back one place taken today, for work that did not happen; the count never goes
    /// below zero.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn give_back_daily(&self, count: Count) -> Result<(), KeyError> {
        self.store()
            .lock()
            .await
            .execute(
                &format!(
                    "UPDATE daily_count SET n = n - 1 WHERE day = {TODAY} AND kind = $1 AND n > 0"
                ),
                &[&count.kind()],
            )
            .await?;
        Ok(())
    }

    /// Stores one feedback message, and answers its number.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn add_feedback(&self, feedback: &NewFeedback<'_>) -> Result<i64, KeyError> {
        let row = self
            .store()
            .lock()
            .await
            .query_one(
                "INSERT INTO feedback (identity, view, agent, message, may_reply) \
                 VALUES ($1, $2, $3, $4, $5) RETURNING id",
                &[
                    &feedback.identity,
                    &feedback.view,
                    &feedback.agent,
                    &feedback.message,
                    &feedback.may_reply,
                ],
            )
            .await?;
        Ok(row.get(0))
    }

    /// The stored feedback, oldest first: only what no one has listed yet when `unlisted` is set,
    /// which marks it listed in the same statement, else all of it.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn feedback(&self, unlisted: bool) -> Result<Vec<Feedback>, KeyError> {
        let (with, from) = if unlisted {
            (
                "WITH l AS (UPDATE feedback SET listed_at = now() WHERE listed_at IS NULL RETURNING *) ",
                "l",
            )
        } else {
            ("", "feedback l")
        };
        let rows = self
            .store()
            .lock()
            .await
            .query(
                &format!(
                    "{with}SELECT {FEEDBACK_COLUMNS} FROM {from} \
                     LEFT JOIN account a ON a.identity = l.identity ORDER BY l.id"
                ),
                &[],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Feedback {
                id: r.get(0),
                received_at: r.get(1),
                identity: r.get(2),
                account: r.get(3),
                view: r.get(4),
                agent: r.get(5),
                message: r.get(6),
                may_reply: r.get(7),
            })
            .collect())
    }

    /// Deletes at most `batch` feedback rows received `retention` or more ago, oldest first, in
    /// one statement, and answers how many it deleted.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn expire_feedback_batch(
        &self,
        retention: std::time::Duration,
        batch: i64,
    ) -> Result<u64, KeyError> {
        Ok(self
            .store()
            .lock()
            .await
            .execute(
                "DELETE FROM feedback WHERE id IN (SELECT id FROM feedback \
                 WHERE received_at <= now() - make_interval(secs => $1) \
                 ORDER BY id LIMIT $2)",
                &[&retention.as_secs_f64(), &batch],
            )
            .await?)
    }

    /// Deletes all feedback received `retention` or more ago, `batch` rows a statement, and
    /// answers how many it deleted.
    ///
    /// # Errors
    ///
    /// Fails on a database error.
    pub async fn expire_feedback(
        &self,
        retention: std::time::Duration,
        batch: i64,
    ) -> Result<u64, KeyError> {
        let mut total = 0_u64;
        loop {
            let deleted = self.expire_feedback_batch(retention, batch).await?;
            total = total.saturating_add(deleted);
            if i64::try_from(deleted).map_or(true, |d| d < batch) {
                return Ok(total);
            }
        }
    }
}
