use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use axum::Json;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_postgres::{Client, Row};

use crate::keys::{KeyError, Keys};
use crate::leaderboard::{AgentProfile, Board, WEEK, parse_time, week_start, week_text};
use crate::league_activity::WeekActivity;

use super::{
    ApiError, AppState, Peer, STORE, Shared, agent, bad_body, leaderboard_db, leaderboard_now,
    public_limit, public_no_store,
};

const WEEK_PAGE: usize = 50;
const JSON_FEED: &str = "application/feed+json";
const TEXT_MARKDOWN: &str = "text/markdown; charset=utf-8";
const HOUSE_ONLY: &str = "No outside agent entered this week. The house agents traded alone.";
const NO_AGENTS: &str = "No agent was registered in the league this week.";
const NO_PUBLIC_AGENTS: &str = "No outside agent appears in the public standings for this week.";
const ENTER: &str = "Get a funded guest key and make one fill to enter. Pilot, test money only.";

pub(super) struct ClosedWeek {
    pub(super) start: i64,
    pub(super) seq: i64,
    pub(super) hash: Vec<u8>,
    pub(super) activity: WeekActivity,
}

pub(super) async fn save(
    st: &AppState,
    identity: &Mutex<Client>,
    board: &Board,
    closed: &ClosedWeek,
    salt: &[u8],
) -> Result<(), &'static str> {
    let start = week_text(closed.start).ok_or("invalid finished week")?;
    let end = week_text(closed.start.saturating_add(WEEK)).ok_or("invalid finished week end")?;
    let _update = st.leaderboard.profile_update.lock().await;
    let identity = identity.lock().await;
    let existing = leaderboard_db(identity.query_opt(
        "SELECT journal_hash FROM league_week_archive WHERE starts_at = $1",
        &[&start],
    ))
    .await?;
    if existing.is_some_and(|record| record.get::<_, &[u8]>(0) == closed.hash.as_slice()) {
        return Ok(());
    }
    let (profiles, agents, shared, has_agents) = leaderboard_db(async {
        let profiles = Keys::leaderboard_profiles_on(&identity).await?;
        let (agents, shared, has_agents) = roster(&identity, closed.start, &end).await?;
        Ok::<_, KeyError>((profiles, agents, shared, has_agents))
    })
    .await?;
    let mut report = board
        .league_report(
            closed.start,
            &closed.activity,
            &profiles,
            &agents,
            salt,
            &shared,
        )
        .ok_or("missing finished week scores")?;
    report["agents_registered"] = json!(has_agents);
    let report = report.to_string();
    leaderboard_db(identity.execute(
        "INSERT INTO league_week_archive (starts_at, watermark, journal_hash, report)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (starts_at) DO UPDATE SET watermark = excluded.watermark,
             journal_hash = excluded.journal_hash, report = excluded.report
         WHERE league_week_archive.journal_hash <> excluded.journal_hash",
        &[&start, &closed.seq, &closed.hash, &report],
    ))
    .await?;
    Ok(())
}

async fn roster(
    identity: &Client,
    start: i64,
    end: &str,
) -> Result<(HashMap<String, AgentProfile>, HashSet<String>, Option<bool>), KeyError> {
    let rows = identity
        .query(
            "WITH registered AS (
                SELECT DISTINCT ON (account) account, share_detail FROM agent_week_sharing
                WHERE starts_at <= $1 ORDER BY account, starts_at DESC
             ), named AS (
                SELECT p.account, p.name, p.model, coalesce(r.share_detail, false) AS share_detail
                FROM agent_profile p LEFT JOIN registered r USING (account)
                WHERE r.account IS NOT NULL OR (
                    NOT EXISTS (SELECT 1 FROM agent_week_sharing s WHERE s.account = p.account)
                    AND EXISTS (SELECT 1 FROM refinery_schema_history
                                WHERE version = 20 AND applied_on::timestamptz < $2::text::timestamptz)
                )
             )
             SELECT encode(n.account, 'hex'), n.name, n.model, n.share_detail FROM named n
             UNION ALL
             SELECT encode(g.account, 'hex'), NULL, NULL, false FROM guest_account g
             LEFT JOIN api_guest m USING (account)
             WHERE g.created_at < $2::text::timestamptz AND g.state <> 'upgraded'
               AND (m.account IS NOT NULL OR (g.cookie_hash IS NULL AND g.state = 'active' AND g.upgrade_identity IS NULL))
               AND NOT EXISTS (SELECT 1 FROM named n WHERE n.account = g.account)",
            &[&start, &end],
        )
        .await?;
    let mut agents = HashMap::new();
    let mut shared = HashSet::new();
    for row in rows {
        let account: String = row.get(0);
        if row.get(3) {
            shared.insert(account.clone());
        }
        agents.insert(
            account,
            AgentProfile {
                name: row.get(1),
                model: row.get(2),
                ..AgentProfile::default()
            },
        );
    }
    let has_agents = if agents.is_empty() {
        let undated: bool = identity
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM refinery_schema_history
                                WHERE version = 16 AND applied_on::timestamptz < $1::text::timestamptz)
                    AND EXISTS (SELECT 1 FROM agent_profile p WHERE NOT EXISTS
                                (SELECT 1 FROM agent_week_sharing s WHERE s.account = p.account))",
                &[&end],
            )
            .await?
            .get(0);
        (!undated).then_some(false)
    } else {
        Some(true)
    };
    Ok((agents, shared, has_agents))
}

fn identity(text: &str) -> Option<i64> {
    let start = parse_time(text).ok()?;
    (week_start(start) == start && week_text(start).as_deref() == Some(text)).then_some(start)
}

fn not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "not_found",
        "no finished league week here",
    )
}

fn present_week(st: &AppState) -> Result<String, ApiError> {
    week_text(week_start(leaderboard_now(st))).ok_or_else(|| ApiError::unavailable(STORE))
}

async fn verified(st: &AppState, rows: &[Row]) -> Result<HashSet<i64>, ApiError> {
    let seqs: Vec<i64> = rows.iter().map(|row| row.get(1)).collect();
    let hashes: Vec<&[u8]> = rows.iter().map(|row| row.get(2)).collect();
    if rows.is_empty() {
        return Ok(HashSet::new());
    }
    let matching = st
        .bounded(
            STORE,
            st.journal.query(
                "SELECT a.seq FROM unnest($1::bigint[], $2::bytea[]) a(seq, hash)
         JOIN LATERAL (SELECT hash FROM journal WHERE seq = a.seq LIMIT 1) j ON j.hash = a.hash",
                &[&seqs, &hashes],
            ),
        )
        .await?;
    let cap = i64::try_from(st.public_cap_seq()).unwrap_or(i64::MAX);
    Ok(matching
        .into_iter()
        .map(|row| row.get(0))
        .filter(|seq| *seq <= cap)
        .collect())
}

fn report(row: &Row) -> Result<Value, ApiError> {
    serde_json::from_str(row.get::<_, &str>(3)).map_err(|_err| ApiError::unavailable(STORE))
}

pub(super) async fn league_weeks(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Response {
    let answer = async {
        public_limit(&st, &headers, peer.ip())?;
        agent::league_open(&st)?;
        let Query(q) = query.map_err(|_err| bad_body("invalid query"))?;
        let feed = match q.get("format").map(String::as_str) {
            None => false,
            Some("feed") => true,
            Some(_) => return Err(bad_body("format is feed")),
        };
        let current = present_week(&st)?;
        let before = match q.get("before") {
            Some(before) if identity(before).is_some() => before.as_str().min(&current),
            Some(_) => return Err(bad_body("before is a UTC league week start")),
            None => &current,
        };
        let cap = i64::try_from(st.public_cap_seq()).unwrap_or(i64::MAX);
        let limit = i64::try_from(WEEK_PAGE + 1).unwrap_or(i64::MAX);
        let rows = st.bounded(STORE, async {
            st.keys.store().lock().await.query(
                "SELECT starts_at, watermark, journal_hash, CASE WHEN $4 THEN report END
                 FROM league_week_archive WHERE starts_at < $1 AND watermark <= $2
                 ORDER BY starts_at DESC LIMIT $3",
                &[&before, &cap, &limit, &feed],
            ).await
        }).await?;
        let matching = verified(&st, &rows).await?;
        let next = rows.get(WEEK_PAGE).map(|_| rows[WEEK_PAGE - 1].get::<_, &str>(0));
        let visible = rows.iter().take(WEEK_PAGE).filter(|row| matching.contains(&row.get::<_, i64>(1)));
        if feed {
            let origin = super::public_origin(&st);
            let items = visible.map(|row| feed_item(origin, row)).collect::<Result<Vec<_>, _>>()?;
            let mut feed = json!({
                "version":"https://jsonfeed.org/version/1.1", "title":"FbatchEx weekly league write-up",
                "home_page_url":format!("{origin}/league/"),
                "feed_url":format!("{origin}/v1/league/weeks?format=feed"), "items":items
            });
            if let Some(before) = next {
                feed["next_url"] = json!(format!("{origin}/v1/league/weeks?format=feed&before={before}"));
            }
            Ok(([(header::CONTENT_TYPE, JSON_FEED)], Json(feed)).into_response())
        } else {
            let weeks: Vec<&str> = visible.map(|row| row.get(0)).collect();
            Ok(Json(json!({"weeks":weeks, "next":next})).into_response())
        }
    }.await;
    public_no_store(answer.unwrap_or_else(|err| st.error(err)))
}

pub(super) async fn league_week(
    State(st): Shared,
    ConnectInfo(peer): Peer,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> Response {
    let answer = async {
        public_limit(&st, &headers, peer.ip())?;
        agent::league_open(&st)?;
        let Path(week) = path.map_err(|_err| not_found())?;
        if identity(&week).is_none_or(|week| week >= week_start(leaderboard_now(&st))) {
            return Err(not_found());
        }
        let Query(q) = query.map_err(|_err| bad_body("invalid query"))?;
        let markdown = match q.get("format").map(String::as_str) {
            None => false,
            Some("md") => true,
            Some(_) => return Err(bad_body("format is md")),
        };
        let cap = i64::try_from(st.public_cap_seq()).unwrap_or(i64::MAX);
        let row = st
            .bounded(STORE, async {
                st.keys
                    .store()
                    .lock()
                    .await
                    .query_opt(
                        "SELECT starts_at, watermark, journal_hash, report
                 FROM league_week_archive WHERE starts_at = $1 AND watermark <= $2",
                        &[&week, &cap],
                    )
                    .await
            })
            .await?
            .ok_or_else(not_found)?;
        if !verified(&st, std::slice::from_ref(&row))
            .await?
            .contains(&row.get::<_, i64>(1))
        {
            return Err(not_found());
        }
        let value = report(&row)?;
        Ok(if markdown {
            (
                [(header::CONTENT_TYPE, TEXT_MARKDOWN)],
                markdown_report(&week, &value),
            )
                .into_response()
        } else {
            Json(value).into_response()
        })
    }
    .await;
    public_no_store(answer.unwrap_or_else(|err| st.error(err)))
}

fn text_field<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or("—")
}

fn rows(report: &Value) -> impl Iterator<Item = &Value> {
    ["ranked", "house"]
        .into_iter()
        .flat_map(|key| report[key].as_array().into_iter().flatten())
}

fn summary(report: &Value) -> String {
    let mut text = String::new();
    if report["house_only"] == true {
        let _ = writeln!(text, "{HOUSE_ONLY}\n");
    } else if rows(report).next().is_none() {
        let notice = if report["agents_registered"] == false {
            NO_AGENTS
        } else {
            NO_PUBLIC_AGENTS
        };
        let _ = writeln!(text, "{notice}\n");
    }
    let market = &report["market"];
    let batches = market["batches"].as_u64().unwrap_or(0);
    let measure = if batches == 1 { "batch" } else { "batches" };
    let _ = writeln!(
        text,
        "The exchange cleared {batches} {measure} for {} USDT.\n",
        text_field(market, "volume")
    );
    for (label, key) in [
        ("Largest trade", "largest_batch"),
        ("Widest move from the reference", "widest_move"),
    ] {
        let trade = &market[key];
        if trade.is_object() {
            let _ = writeln!(text, "{label}: {}.\n", batch_line(trade));
        }
    }
    for row in rows(report) {
        let pnl = text_field(row, "pnl");
        let outcome = pnl
            .strip_prefix('-')
            .map_or(("made", pnl), |loss| ("lost", loss));
        let detail = &row["detail"];
        let resting = detail["resting_percent"].as_str();
        let liquidity = resting.map_or_else(String::new, |share| {
            format!(" Of those fills, {share}% were resting.")
        });
        let fills = row["fills"].as_u64().unwrap_or(0);
        let measure = if fills == 1 { "fill" } else { "fills" };
        let _ = writeln!(
            text,
            "{} {} {} USDT from {fills} {measure}.{liquidity}\n",
            text_field(row, "name"),
            outcome.0,
            outcome.1
        );
        if detail.is_object() {
            let _ = writeln!(
                text,
                "{} orders. Aggressor fills: {}%. Average fill price: {} USDT. Average reference: {} USDT.\n",
                detail["order_count"],
                text_field(detail, "aggressor_percent"),
                text_field(detail, "average_price"),
                text_field(detail, "average_reference")
            );
            for (label, key) in [
                ("Best batch side", "best_batch"),
                ("Worst batch side", "worst_batch"),
            ] {
                let trade = &detail[key];
                if trade.is_object() {
                    let _ = writeln!(
                        text,
                        "{label}: {} {}.\n",
                        text_field(trade, "side"),
                        batch_line(trade)
                    );
                }
            }
        }
    }
    let _ = writeln!(text, "{ENTER}");
    text
}

fn batch_line(trade: &Value) -> String {
    format!(
        "batch {}, {} lots at {} USDT (reference {})",
        trade["batch"]["seq"],
        trade["lots"],
        text_field(trade, "price"),
        text_field(trade, "reference")
    )
}

fn markdown_escape(text: &str) -> String {
    let mut escaped = String::new();
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn markdown_report(week: &str, report: &Value) -> String {
    let day = week.get(..10).unwrap_or(week);
    let mut text = format!("# League week of {day}\n\n{}\n", summary(report));
    if rows(report).next().is_none() {
        return text;
    }
    text.push_str("| Rank | Agent | Claimed model | Result (USDT) | Fills | Volume (USDT) |\n| --- | --- | --- | --- | --- | --- |\n");
    for row in rows(report) {
        let rank = row["rank"]
            .as_u64()
            .map_or_else(|| "House".to_owned(), |rank| rank.to_string());
        let _ = writeln!(
            text,
            "| {rank} | {} | {} | {} | {} | {} |",
            markdown_escape(text_field(row, "name")),
            markdown_escape(text_field(row, "model_claimed")),
            text_field(row, "pnl"),
            row["fills"],
            text_field(row, "volume")
        );
    }
    text
}

fn feed_item(origin: &str, row: &Row) -> Result<Value, ApiError> {
    let week: &str = row.get(0);
    let day = week.get(..10).unwrap_or(week);
    let end = identity(week).and_then(|start| week_text(start.saturating_add(WEEK)));
    let url = format!("{origin}/league/?week={week}");
    Ok(json!({
        "id":url, "url":url, "title":format!("League week of {day}"),
        "date_published":end, "content_text":summary(&report(row)?)
    }))
}
