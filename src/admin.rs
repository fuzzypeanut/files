//! Browser quota administration on the separately permissioned `administration` route (PRD 0047).
//!
//! Every request is authorized by the Authorization authority for `org.fuzzypeanut.files.administer` on the
//! administrative route; workspace access alone is refused. Administrators see account IDs and storage figures
//! only, never names or content.

use std::sync::Arc;
use axum::{body::Bytes, extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;
use crate::{App, INVALID, Query, Reply, administrator, audit, body, ok, transfer::standing};

/// The largest quota an administrator may set: 1 PiB.
const MAX_QUOTA: i64 = 1 << 50;
const PAGE: i64 = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing { after: Option<Uuid>, member: Option<Uuid> }

/// Members with stored content, reservations or an override, in account ID order, with their usage and limit.
/// `member` looks up one account, including one that has stored nothing yet.
pub async fn quotas(State(app): State<Arc<App>>, headers: HeaderMap, Query(listing): Query<Listing>) -> Reply {
    let who = administrator(&app, &headers).await?;
    let mut conn = app.db.acquire().await?;
    let members: Vec<Uuid> = match listing.member {
        Some(member) => vec![member],
        None => sqlx::query_scalar("SELECT owner FROM (
                SELECT owner FROM blob WHERE organization=$1 AND state='ready' AND purpose='content'
                UNION SELECT owner FROM usage WHERE organization=$1 AND reserved > 0
                UNION SELECT owner FROM quota WHERE organization=$1) m
            WHERE ($2::uuid IS NULL OR owner > $2) AND owner NOT IN (SELECT id FROM external_folder WHERE organization=$1)
            ORDER BY owner LIMIT $3")
            .bind(&who.organization).bind(listing.after).bind(PAGE + 1).fetch_all(&mut *conn).await?,
    };
    let more = members.len() as i64 > PAGE;
    let mut items = Vec::new();
    for member in members.into_iter().take(PAGE as usize) {
        let (used, reserved, quota) = standing(&mut *conn, &who.organization, member, app.quota).await?;
        let custom: Option<i64> = sqlx::query_scalar("SELECT bytes FROM quota WHERE organization=$1 AND owner=$2")
            .bind(&who.organization).bind(member).fetch_optional(&mut *conn).await?;
        items.push(json!({"member": member, "used": used, "reserved": reserved, "quota": quota, "override": custom}));
    }
    let next = more.then(|| items.last().map(|item| item["member"].clone())).flatten();
    let default = crate::retention::limits::load(&mut conn, &who.organization).await?.quota(app.quota, None)?;
    ok(json!({"defaultQuota": default, "items": items, "nextCursor": next}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change { member: Uuid, bytes: Option<i64> }

/// Sets one member's quota, or with `bytes: null` returns them to the storage profile's default. A lower limit
/// never deletes content: it refuses further uploads until usage is below it.
pub async fn set_quota(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = administrator(&app, &headers).await?;
    let change: Change = body(&headers, &bytes)?;
    if change.member.is_nil() || change.bytes.is_some_and(|value| !(1..=MAX_QUOTA).contains(&value)) { return Err(INVALID) }
    let mut tx = app.db.begin().await?;
    crate::retention::limits::share(&mut tx).await?;
    let limits = crate::retention::limits::load(&mut tx, &who.organization).await?;
    if change.bytes.is_some_and(|bytes| limits.server.values.get(crate::retention::limits::DEFAULT_QUOTA)
        .and_then(|v| v.max).is_some_and(|cap| bytes > cap.min(app.quota))) {
        return Err(INVALID)
    }
    match change.bytes {
        Some(value) => sqlx::query("INSERT INTO quota (organization,owner,bytes) VALUES ($1,$2,$3)
                ON CONFLICT (organization,owner) DO UPDATE SET bytes=excluded.bytes")
            .bind(&who.organization).bind(change.member).bind(value).execute(&mut *tx).await?,
        None => sqlx::query("DELETE FROM quota WHERE organization=$1 AND owner=$2")
            .bind(&who.organization).bind(change.member).execute(&mut *tx).await?,
    };
    audit(&mut *tx, &who, if change.bytes.is_some() { "quota.set" } else { "quota.reset" }, Some(change.member), "success").await?;
    let (used, reserved, quota) = standing(&mut *tx, &who.organization, change.member, app.quota).await?;
    tx.commit().await?;
    ok(json!({"member": change.member, "used": used, "reserved": reserved, "quota": quota, "override": change.bytes}))
}
