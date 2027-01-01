use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use fbx_core::AccountId;
use serde_json::{Value, json};
use tokio_postgres::{Client, error::SqlState};

use crate::keys::{KeyError, Keys, Scope};
use crate::leaderboard::{AgentProfile, blocked_text, check_name, week_start};

use super::{
    ApiError, AppState, Peer, STORE, Shared, bad_body, leaderboard_now, number, parse_json,
    public_limit, public_no_store, query_number, word,
};

const NOTE_LIMIT: usize = 500;
const MODEL_LIMIT: usize = 100;
const FEED_LIMIT: u64 = 50;
const NOTES_PER_HOUR: i32 = 10;

const LAST_SETTLED_BATCH: &str = "SELECT s.seq FROM \
    (SELECT seq FROM journal WHERE kind = 'outcome' AND seq <= $1 ORDER BY seq DESC LIMIT 1) o \
    JOIN LATERAL (SELECT seq FROM journal WHERE kind = 'seal' AND seq < o.seq \
    ORDER BY seq DESC LIMIT 1) s ON true";
const NOTE_RESULTS: &str = "SELECT n.id, s.seq, o.gen, o.price, o.cleared_at, \
    CASE WHEN NOT n.order_note THEN NULL WHEN o.price IS NULL THEN false ELSE EXISTS ( \
        SELECT 1 FROM journal f WHERE f.seq > o.seq AND f.seq <= coalesce(next.seq - 1, $6) \
        AND (f.line::jsonb ->> 'account') = n.owner \
        AND f.kind = 'fill' AND f.line::jsonb -> 'body' ->> 'order' = n.anchor::text \
    ) END \
    FROM unnest($1::bigint[], $2::bigint[], $3::bool[], $4::text[], $5::text[]) \
        n(id, anchor, order_note, owner, gen) \
    JOIN journal a ON a.seq = n.anchor AND encode(a.generation, 'hex') = n.gen \
        AND ((n.order_note AND a.kind = 'order_accepted' AND a.line::jsonb ->> 'account' = n.owner) \
            OR (NOT n.order_note AND a.kind = 'seal')) \
    JOIN LATERAL (SELECT seq, generation FROM journal WHERE kind = 'seal' \
        AND seq >= n.anchor + n.order_note::int AND seq <= $6 ORDER BY seq LIMIT 1) s \
        ON n.order_note OR s.seq = n.anchor \
    JOIN LATERAL (SELECT seq, line::jsonb -> 'body' ->> 'batch_gen' AS gen, \
        (line::jsonb -> 'body' ->> 'batch_seq')::bigint AS batch, \
        (line::jsonb -> 'body' ->> 'price')::bigint AS price, \
        (extract(epoch FROM (line::jsonb ->> 'time')::timestamptz) * 1000000)::bigint AS cleared_at \
        FROM journal WHERE kind = 'outcome' AND seq > s.seq AND seq <= $6 ORDER BY seq LIMIT 1) o \
        ON o.batch = s.seq AND o.gen = encode(s.generation, 'hex') \
    LEFT JOIN LATERAL (SELECT seq FROM journal WHERE kind = 'seal' AND seq > o.seq \
        AND seq <= $6 ORDER BY seq LIMIT 1) next ON true";

pub(super) fn league_open(st: &AppState) -> Result<(), ApiError> {
    if st.guests_enabled() {
        st.gate()
    } else {
        Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "no agent league here",
        ))
    }
}

pub(super) fn note_text(text: &str) -> Result<&str, ApiError> {
    let text = text.trim();
    if !public_text(text, NOTE_LIMIT) || blocked_text(text) {
        return Err(bad_body(
            "send 1 to 500 plain-text characters without blocked words or contact details",
        ));
    }
    Ok(text)
}

fn public_text(text: &str, limit: usize) -> bool {
    !text.is_empty()
        && text.chars().count() <= limit
        && !text.chars().any(char::is_control)
        && !text.contains('@')
        && !text.contains("://")
        && !text
            .split(|c: char| !c.is_ascii_hexdigit())
            .any(|part| part.len() >= 32)
}

fn source_url(source: &str) -> Result<String, ApiError> {
    let url = reqwest::Url::parse(source)
        .ok()
        .filter(|url| {
            source.len() <= 200
                && url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
        .ok_or_else(|| {
            bad_body("source is an HTTPS link without credentials, query or fragment")
        })?;
    Ok(url.to_string())
}

impl Keys {
    async fn save_agent(
        &self,
        account: AccountId,
        profile: &AgentProfile,
        start: i64,
        share_detail: bool,
    ) -> Result<bool, KeyError> {
        let bytes = account.get().to_be_bytes();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let saved = tx.execute(
            "INSERT INTO agent_profile (account, name, model, source) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (account) DO UPDATE SET name = EXCLUDED.name, model = EXCLUDED.model, source = EXCLUDED.source",
            &[&bytes.as_slice(), &profile.name, &profile.model, &profile.source],
        ).await;
        if saved
            .as_ref()
            .is_err_and(|error| error.code() == Some(&SqlState::UNIQUE_VIOLATION))
        {
            return Ok(false);
        }
        saved?;
        tx.execute(
            "INSERT INTO agent_week_sharing (account, starts_at, share_detail) VALUES ($1, $2, $3)
             ON CONFLICT (account, starts_at) DO UPDATE SET share_detail = EXCLUDED.share_detail",
            &[&bytes.as_slice(), &start, &share_detail],
        )
        .await?;
        self.finish(tx).await?;
        Ok(true)
    }

    pub(super) async fn agents_on(
        client: &Client,
        week: Option<i64>,
    ) -> Result<HashMap<String, AgentProfile>, KeyError> {
        let rows = client.query(
            "SELECT encode(p.account, 'hex'), p.name, p.model, p.source, coalesce(r.removed, 0) \
             FROM agent_profile p LEFT JOIN agent_note_removals r ON r.account = p.account AND r.week_start = $1 \
             UNION ALL SELECT encode(g.account, 'hex'), NULL, NULL, NULL, 0 FROM guest_account g \
             LEFT JOIN api_guest m USING (account) \
             WHERE (m.account IS NOT NULL OR (g.cookie_hash IS NULL AND g.state = 'active' AND g.upgrade_identity IS NULL)) \
             AND g.state <> 'upgraded' AND NOT EXISTS (SELECT 1 FROM agent_profile a WHERE a.account = g.account)",
            &[&week],
        ).await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                (
                    row.get(0),
                    AgentProfile {
                        name: row.get(1),
                        model: row.get(2),
                        source: row.get(3),
                        notes_removed_this_week: row.get(4),
                    },
                )
            })
            .collect())
    }

    async fn take_note(&self, account: AccountId) -> Result<(bool, bool), KeyError> {
        let bytes = account.get().to_be_bytes();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let row = tx.query_one(
            "WITH agent AS (SELECT account FROM agent_profile WHERE account = $1), taken AS ( \
                INSERT INTO agent_note_quota (account, hour, used) \
                SELECT account, date_trunc('hour', now(), 'UTC'), 1 FROM agent \
                ON CONFLICT (account) DO UPDATE SET hour = EXCLUDED.hour, \
                    used = CASE WHEN agent_note_quota.hour = EXCLUDED.hour THEN agent_note_quota.used + 1 ELSE 1 END \
                WHERE agent_note_quota.hour <> EXCLUDED.hour OR agent_note_quota.used < $2 RETURNING 1 \
             ) SELECT EXISTS (SELECT 1 FROM agent), EXISTS (SELECT 1 FROM taken)",
            &[&bytes.as_slice(), &NOTES_PER_HOUR],
        ).await?;
        self.finish(tx).await?;
        Ok((row.get(0), row.get(1)))
    }

    async fn save_note(
        &self,
        account: AccountId,
        anchor: i64,
        generation: &str,
        order_note: bool,
        note: &str,
    ) -> Result<i64, KeyError> {
        let bytes = account.get().to_be_bytes();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let row = tx.query_one(
            "INSERT INTO agent_note (account, anchor, anchor_gen, order_note, note) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (anchor_gen, order_anchor) DO UPDATE SET note = agent_note.note RETURNING id",
            &[&bytes.as_slice(), &anchor, &generation, &order_note, &note],
        ).await?;
        self.finish(tx).await?;
        Ok(row.get(0))
    }

    async fn delete_note(&self, account: AccountId, id: i64, week: i64) -> Result<bool, KeyError> {
        let bytes = account.get().to_be_bytes();
        let mut db = self.store().lock().await;
        let tx = db.transaction().await?;
        let removed = tx
            .execute(
                "WITH deleted AS (DELETE FROM agent_note WHERE id = $1 AND account = $2 RETURNING account) \
                 INSERT INTO agent_note_removals (account, week_start, removed) \
                 SELECT account, $3, 1 FROM deleted \
                 ON CONFLICT (week_start, account) DO UPDATE SET removed = agent_note_removals.removed + 1",
                &[&id, &bytes.as_slice(), &week],
            )
            .await?;
        self.finish(tx).await?;
        Ok(removed == 1)
    }
}

pub(super) async fn take_note(st: &AppState, account: AccountId) -> Result<(), ApiError> {
    league_open(st)?;
    let (registered, taken) = st.bounded(STORE, st.keys.take_note(account)).await?;
    if !registered {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "agent_required",
            "register the agent to publish notes",
        ));
    }
    if !taken {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "agent_note_rate",
            "too many notes this UTC hour",
        ));
    }
    Ok(())
}

pub(super) async fn note_order(
    st: &AppState,
    account: AccountId,
    order: i64,
    note: &str,
) -> Option<i64> {
    let owner = format!("{:032x}", account.get());
    let row = st.bounded(STORE, st.journal.query_opt(
        "SELECT encode(generation, 'hex') FROM journal WHERE seq = $1 AND kind = 'order_accepted' \
         AND line::jsonb ->> 'account' = $2",
        &[&order, &owner],
    )).await.ok()??;
    let generation: &str = row.get(0);
    st.bounded(
        STORE,
        st.keys.save_note(account, order, generation, true, note),
    )
    .await
    .ok()
}

pub(super) async fn register_agent(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let result = async {
        league_open(&st)?;
        let account = st.auth(&method, &uri, &headers, &body, peer, Scope::Trade).await?;
        let v = parse_json(&body)?;
        let name = word(&v, "name")?;
        check_name(name).map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, "name_unfit", why.words()))?;
        let model = word(&v, "model")?.trim();
        if !public_text(model, MODEL_LIMIT) {
            return Err(bad_body("model is 1 to 100 plain-text characters without contact details"));
        }
        let source = match v.get("source") {
            Some(Value::String(url)) => Some(source_url(url)?),
            None | Some(Value::Null) => None,
            Some(_) => return Err(bad_body("source is text")),
        };
        let share_detail = match v.get("share_detail") {
            None => false,
            Some(Value::Bool(share)) => *share,
            Some(_) => return Err(bad_body("share_detail is a boolean")),
        };
        let profile = AgentProfile {
            name: Some(name.to_owned()), model: Some(model.to_owned()), source,
            ..AgentProfile::default()
        };
        let save = async {
            let _update = st.leaderboard.profile_update.lock().await;
            let start = week_start(leaderboard_now(&st));
            st.keys.save_agent(account, &profile, start, share_detail).await
        };
        match tokio::time::timeout(st.config.lookup_bound, save).await {
            Ok(Ok(true)) => Ok(json!({"agent": {"name": profile.name, "model": profile.model, "source": profile.source, "share_detail": share_detail}})),
            Ok(Ok(false)) =>
                Err(ApiError::new(StatusCode::CONFLICT, "name_taken", "that agent name is taken")),
            _ => Err(ApiError::unavailable(STORE)),
        }
    }.await;
    respond(&st, result)
}

pub(super) async fn post_note(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let result = async {
        league_open(&st)?;
        let account = st
            .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
            .await?;
        let v = parse_json(&body)?;
        let note = note_text(word(&v, "note")?)?;
        let batch = i64::try_from(number(&v, "batch_seq")?)
            .map_err(|_err| bad_body("invalid batch sequence"))?;
        let cap = i64::try_from(st.public_cap_seq()).unwrap_or(i64::MAX);
        let settled = st
            .bounded(
                STORE,
                st.journal.query_opt(
                    "SELECT encode(s.generation, 'hex') FROM journal s \
             JOIN LATERAL (SELECT line FROM journal WHERE kind = 'outcome' AND seq > s.seq \
             AND seq <= $2 ORDER BY seq LIMIT 1) o ON true WHERE s.seq = $1 AND s.kind = 'seal' \
             AND o.line::jsonb -> 'body' ->> 'batch_seq' = s.seq::text \
             AND o.line::jsonb -> 'body' ->> 'batch_gen' = encode(s.generation, 'hex')",
                    &[&batch, &cap],
                ),
            )
            .await?;
        let Some(settled) = settled else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "batch_open",
                "the batch has no public outcome",
            ));
        };
        let generation: &str = settled.get(0);
        take_note(&st, account).await?;
        let id = st
            .bounded(
                STORE,
                st.keys.save_note(account, batch, generation, false, note),
            )
            .await?;
        Ok(json!({"note_id": id}))
    }
    .await;
    respond(&st, result)
}

pub(super) async fn delete_note(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    path: Result<Path<i64>, PathRejection>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let result = async {
        league_open(&st)?;
        let account = st
            .auth(&method, &uri, &headers, &body, peer, Scope::Trade)
            .await?;
        let Path(id) = path.map_err(|_err| bad_body("invalid note id"))?;
        let week = week_start(leaderboard_now(&st));
        if !st
            .bounded(STORE, st.keys.delete_note(account, id, week))
            .await?
        {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "no note here",
            ));
        }
        Ok(json!({"deleted": id}))
    }
    .await;
    respond(&st, result)
}

pub(super) async fn notes(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Response {
    let result = async {
        public_limit(&st, &headers, peer.ip())?;
        league_open(&st)?;
        let Query(q) = query.map_err(|_err| bad_body("invalid query"))?;
        let limit = query_number(&q, "limit")?
            .unwrap_or(FEED_LIMIT)
            .clamp(1, FEED_LIMIT);
        feed(&st, i64::try_from(limit).unwrap_or(i64::MAX)).await
    }
    .await;
    respond(&st, result)
}

fn respond(st: &AppState, result: Result<Value, ApiError>) -> Response {
    public_no_store(match result {
        Ok(body) => Json(body).into_response(),
        Err(error) => st.error(error),
    })
}

async fn feed(st: &AppState, limit: i64) -> Result<Value, ApiError> {
    let cap = i64::try_from(st.public_cap_seq()).unwrap_or(i64::MAX);
    let Some(batch) = st
        .bounded(STORE, st.journal.query_opt(LAST_SETTLED_BATCH, &[&cap]))
        .await?
    else {
        return Ok(json!({"notes": []}));
    };
    let settled: i64 = batch.get(0);
    let week = week_start(leaderboard_now(st));
    let db = st.keys.store();
    let rows = st.bounded(STORE, async {
        db.lock().await.query(
            "SELECT n.id, n.anchor, n.order_note, encode(n.account, 'hex'), n.note, p.name, n.anchor_gen, \
                (extract(epoch FROM n.posted_at) * 1000000)::bigint, coalesce(r.removed, 0) \
             FROM ( \
                (SELECT * FROM agent_note WHERE order_anchor < $1 ORDER BY order_anchor DESC LIMIT $2) \
                UNION ALL \
                (SELECT * FROM agent_note WHERE batch_note_id IS NOT NULL ORDER BY batch_note_id DESC LIMIT $2) \
             ) n JOIN agent_profile p USING (account) LEFT JOIN leaderboard_profile b USING (account) \
             LEFT JOIN agent_note_removals r ON r.account = n.account AND r.week_start = $3 \
             WHERE n.anchor <= $1 AND NOT coalesce(b.hidden, false)",
            &[&settled, &limit, &week],
        ).await
    }).await?;
    if rows.is_empty() {
        return Ok(json!({"notes": []}));
    }
    let ids: Vec<i64> = rows.iter().map(|row| row.get(0)).collect();
    let anchors: Vec<i64> = rows.iter().map(|row| row.get(1)).collect();
    let kinds: Vec<bool> = rows.iter().map(|row| row.get(2)).collect();
    let owners: Vec<String> = rows.iter().map(|row| row.get(3)).collect();
    let generations: Vec<String> = rows.iter().map(|row| row.get(6)).collect();
    let text: HashMap<i64, (String, String, i64, i64)> = rows
        .iter()
        .map(|row| (row.get(0), (row.get(4), row.get(5), row.get(7), row.get(8))))
        .collect();
    let resolved = st
        .bounded(
            STORE,
            st.journal.query(
                NOTE_RESULTS,
                &[&ids, &anchors, &kinds, &owners, &generations, &cap],
            ),
        )
        .await?;
    let mut notes: Vec<_> = resolved.into_iter().filter_map(|row| {
        let id: i64 = row.get(0);
        let batch: i64 = row.get(1);
        let generation: String = row.get(2);
        let price: Option<i64> = row.get(3);
        let cleared_at: i64 = row.get(4);
        let filled: Option<bool> = row.get(5);
        let (note, name, posted_at, notes_removed_this_week) = text.get(&id)?;
        Some((cleared_at.max(*posted_at), id, json!({
            "id": id, "batch": {"gen": generation, "seq": batch}, "name": name, "note": note,
            "filled": filled, "price": if filled == Some(false) { None } else { price },
            "notes_removed_this_week": notes_removed_this_week,
        })))
    }).collect();
    notes.sort_by_key(|(at, id, _)| std::cmp::Reverse((*at, *id)));
    let visible: Vec<_> = notes
        .into_iter()
        .take(usize::try_from(limit).unwrap_or(0))
        .map(|(_, _, note)| note)
        .collect();
    Ok(json!({"notes": visible}))
}

impl Keys {
    /// Lists agent names and linked cluster labels for an operator.
    ///
    /// # Errors
    ///
    /// Returns a key-store error if the cluster evidence or agents cannot be read.
    pub async fn agent_clusters(&self) -> Result<Vec<Value>, KeyError> {
        let db = self.store().lock().await;
        let links = Self::competition_links_on(&db).await?;
        let profiles = Self::leaderboard_profiles_on(&db).await?;
        let agents = Self::agents_on(&db, None).await?;
        let salt: Option<Vec<u8>> = db
            .query_opt("SELECT salt FROM leaderboard_salt WHERE id", &[])
            .await?
            .map(|row| row.get(0));
        let mut rows: Vec<_> = agents
            .into_iter()
            .filter(|(account, _)| {
                !profiles
                    .get(account)
                    .is_some_and(|profile| profile.operator)
            })
            .map(|(account, agent)| {
                let cluster = links
                    .get(&account)
                    .cloned()
                    .unwrap_or_else(|| account.clone());
                let name = agent.name.or_else(|| {
                    salt.as_deref()
                        .map(|salt| crate::leaderboard::default_name(salt, &account))
                });
                (cluster, account, name)
            })
            .collect();
        rows.sort_unstable();
        Ok(rows
            .into_iter()
            .map(|(cluster, account, name)| {
                json!({
                    "cluster": cluster, "account": account, "name": name,
                })
            })
            .collect())
    }
}
