//! The Files form and the shared personal settings page edit the same retention row.
//! The row lock covers the revision check, write, audit and idempotency record.
pub(crate) mod limits;
mod sweep;
mod impact;
pub(crate) mod managed;
pub(crate) use sweep::{apply as apply_retention, trash_days};

use std::{collections::BTreeMap, sync::Arc};
use axum::{Json, body::Bytes, extract::State, http::{HeaderMap, StatusCode, header}, response::IntoResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use crate::{Actor, App, Fault, INVALID, Reply, UNAVAILABLE, actor, audit, body, ok};

const TRASH: &str = "org.fuzzypeanut.files.trash-days";
const COUNT: &str = "org.fuzzypeanut.files.keep-revisions";
const AGE: &str = "org.fuzzypeanut.files.revision-days";
const MAX_REVISION: i64 = 9_007_199_254_740_991;

#[derive(Default, sqlx::FromRow)]
struct Personal {
    revision: i64,
    trash: Option<i32>,
    count: Option<i32>,
    age: Option<i32>,
}

impl Personal {
    fn fields(&self) -> [(&'static str, Option<i32>); 3] {
        [(TRASH, self.trash), (COUNT, self.count), (AGE, self.age)]
    }

    fn snapshot(&self) -> Value {
        let values: Map<_, _> = self.fields().into_iter()
            .filter_map(|(id, value)| value.map(|v| (id.into(), json!(v)))).collect();
        json!({"revision": self.revision, "values": values})
    }

    fn form(&self) -> Value {
        json!({"trashDays": self.trash.unwrap_or(30), "keepRevisions": self.count.unwrap_or(25), "revisionDays": self.age})
    }

    fn validate(&self) -> Result<(), Fault> {
        if self.trash.is_some_and(|n| !(1..=365).contains(&n))
            || self.count.is_some_and(|n| !(1..=100).contains(&n))
            || self.age.is_some_and(|n| !(1..=3650).contains(&n)) { return Err(INVALID) }
        Ok(())
    }

    fn apply(&mut self, changes: BTreeMap<String, Option<i32>>) -> Result<(), Fault> {
        if changes.is_empty() { return Err(INVALID) }
        for (id, value) in changes {
            match id.as_str() {
                TRASH => self.trash = value,
                COUNT => self.count = value,
                AGE => self.age = value,
                _ => return Err(INVALID),
            }
        }
        self.validate()
    }
}

async fn read(db: &mut PgConnection, who: &Actor) -> Result<Personal, Fault> {
    Ok(sqlx::query_as("SELECT revision, CASE WHEN trash_selected THEN trash_days END AS trash,
        CASE WHEN count_selected THEN keep_revisions END AS count, revision_days AS age
        FROM retention WHERE organization=$1 AND actor=$2")
        .bind(&who.organization).bind(who.id).fetch_optional(db).await?.unwrap_or_default())
}

async fn lock(db: &mut PgConnection, who: &Actor) -> Result<(), Fault> {
    limits::share(db).await?;
    // A first writer also needs a row to lock. A refused request rolls the insert back.
    sqlx::query("INSERT INTO retention (organization,actor,revision,trash_selected,count_selected)
        VALUES ($1,$2,0,false,false) ON CONFLICT DO NOTHING")
        .bind(&who.organization).bind(who.id).execute(&mut *db).await?;
    sqlx::query("SELECT revision FROM retention WHERE organization=$1 AND actor=$2 FOR UPDATE")
        .bind(&who.organization).bind(who.id).fetch_one(db).await?;
    Ok(())
}

async fn save(db: &mut PgConnection, who: &Actor, values: &mut Personal) -> Result<(), Fault> {
    values.revision = sqlx::query_scalar("UPDATE retention SET revision=revision+1, trash_days=coalesce($3,30),
        keep_revisions=coalesce($4,25), revision_days=$5, trash_selected=$3 IS NOT NULL, count_selected=$4 IS NOT NULL
        WHERE organization=$1 AND actor=$2 AND revision < $6 RETURNING revision")
        .bind(&who.organization).bind(who.id).bind(values.trash).bind(values.count).bind(values.age).bind(MAX_REVISION)
        .fetch_one(&mut *db).await?;
    audit(db, who, "settings.retention", None, "success").await
}

pub async fn personal(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    ok(read(&mut *app.db.acquire().await?, &who).await?.snapshot())
}

// Read personal choices, the two levels and notices at a single MVCC
// snapshot without waiting for writers or a pruning pass to finish.
async fn snapshot(db: &mut PgConnection) -> Result<(), Fault> {
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(db).await?;
    Ok(())
}

pub async fn effective(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    ok(member_settings(&app, &who, View::Personal).await?)
}

enum View { Personal, Diagnosis }

// Read one consistent snapshot without loading names, paths, record IDs,
// access lists or storage destinations.
async fn member_settings(app: &App, who: &Actor, view: View) -> Result<Value, Fault> {
    let mut tx = app.db.begin().await?;
    snapshot(&mut tx).await?;
    let own = read(&mut tx, who).await?;
    let (used, _, member, external) = crate::transfer::totals(&mut tx, &who.organization, who.id).await?;
    if external.is_some() { return Err(crate::DENIED) }
    let policy = limits::load(&mut tx, &who.organization).await?;
    let mut response = policy.response(&own, app.quota, member, used)?;
    if let View::Diagnosis = view {
        // The quota may be capped. Report whether the stored override exists
        // independently of the source of the member's effective quota.
        let folders: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM external_folder WHERE organization=$1)")
            .bind(&who.organization).fetch_one(&mut *tx).await?;
        let values = &mut response["values"];
        values["org.fuzzypeanut.files.member-quota"] = json!({"private":true, "set":member.is_some()});
        values["org.fuzzypeanut.files.external-folders"] = json!({"private":true, "set":folders});
    }
    Ok(response)
}

// A map must not silently choose the last of two changes to the same setting.
fn unique_changes<'de, D, T>(input: D) -> Result<BTreeMap<String, T>, D::Error>
where D: serde::Deserializer<'de>, T: Deserialize<'de> {
    struct Changes<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Changes<T> {
        type Value = BTreeMap<String, T>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("distinct setting identifiers")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut values = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if values.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate setting"));
                }
            }
            Ok(values)
        }
    }
    input.deserialize_map(Changes(std::marker::PhantomData))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Write {
    revision: i64,
    request_id: String,
    #[serde(deserialize_with = "unique_changes")]
    values: BTreeMap<String, Option<i32>>,
}

fn conflict(code: &str) -> Reply {
    Ok((StatusCode::CONFLICT, Json(json!({"code": code}))).into_response())
}

pub async fn write_personal(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let change: Write = body(&headers, &bytes)?;
    let id = Uuid::parse_str(&change.request_id).map_err(|_| INVALID)?;
    if id.to_string() != change.request_id || !(0..=MAX_REVISION).contains(&change.revision) { return Err(INVALID) }
    let input = serde_json::to_string(&change).map_err(|_| INVALID)?;
    let mut tx = app.db.begin().await?;
    lock(&mut tx, &who).await?;
    let previous: Option<(bool, String)> = sqlx::query_as("SELECT request=$4::text::jsonb, response::text
        FROM retention_request WHERE organization=$1 AND actor=$2 AND request_id=$3")
        .bind(&who.organization).bind(who.id).bind(id).bind(&input).fetch_optional(&mut *tx).await?;
    if let Some((same, result)) = previous {
        if !same { return conflict("REQUEST_ID_REUSED") }
        return ok(serde_json::from_str(&result).map_err(|_| UNAVAILABLE)?)
    }
    let mut values = read(&mut tx, &who).await?;
    if change.revision != values.revision { return conflict("STALE_REVISION") }
    let inherited = limits::load(&mut tx, &who.organization).await?;
    for (setting, choice) in &change.values {
        if !matches!(setting.as_str(), TRASH | COUNT | AGE) { return Err(INVALID) }
        if let Some(error) = inherited.conflict(setting, *choice)? {
            return Ok((StatusCode::CONFLICT, Json(error)).into_response())
        }
    }
    values.apply(change.values)?;
    save(&mut tx, &who, &mut values).await?;
    let snapshot = values.snapshot();
    sqlx::query("INSERT INTO retention_request (organization,actor,request_id,request,response)
        VALUES ($1,$2,$3,$4::text::jsonb,$5::text::jsonb)")
        .bind(&who.organization).bind(who.id).bind(id).bind(input).bind(snapshot.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    ok(snapshot)
}

fn form_response(values: &Personal) -> Reply {
    Ok(([(header::ETAG, format!("\"{}\"", values.revision))], Json(values.form())).into_response())
}

// Older clients omit If-Match. If supplied, accept only the single strong
// tag emitted by this route, including "0" before the first save.
fn expected_revision(headers: &HeaderMap) -> Result<Option<i64>, Fault> {
    if !headers.contains_key(header::IF_MATCH) { return Ok(None) }
    let tag = crate::single(headers, "if-match").ok_or(INVALID)?;
    let revision = tag.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        .and_then(|s| s.parse::<i64>().ok()).ok_or(INVALID)?;
    if !(0..=MAX_REVISION).contains(&revision) || tag != format!("\"{revision}\"") { return Err(INVALID) }
    Ok(Some(revision))
}

pub async fn settings(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    form_response(&read(&mut *app.db.acquire().await?, &who).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Form { trash_days: i32, keep_revisions: i32, revision_days: Option<i32> }

pub async fn save_settings(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let expected = expected_revision(&headers)?;
    let form: Form = body(&headers, &bytes)?;
    let mut values = Personal { trash: Some(form.trash_days), count: Some(form.keep_revisions),
        age: form.revision_days, ..Default::default() };
    values.validate()?;
    let mut tx = app.db.begin().await?;
    lock(&mut tx, &who).await?;
    let stored = read(&mut tx, &who).await?;
    if expected.is_some_and(|revision| revision != stored.revision) { return Err(crate::STALE) }
    // The older form always sends every field. Preserve unselected defaults
    // and out-of-range stored choices when the caller edits another field.
    if form.trash_days == stored.trash.unwrap_or(30) { values.trash = stored.trash; }
    if form.keep_revisions == stored.count.unwrap_or(25) { values.count = stored.count; }
    let inherited = limits::load(&mut tx, &who.organization).await?;
    for ((setting, choice), (_, previous)) in values.fields().into_iter().zip(stored.fields()) {
        if choice == previous { continue }
        if let Some(error) = inherited.conflict(setting, choice)? {
            return Ok((StatusCode::CONFLICT, Json(error)).into_response())
        }
    }
    save(&mut tx, &who, &mut values).await?;
    tx.commit().await?;
    form_response(&values)
}

// The member needs both administrators' original limits, even when one
// masks the other. Do not return administrative snapshots or other tenants.
pub async fn summary(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    snapshot(&mut tx).await?;
    let policy = limits::load(&mut tx, &who.organization).await?;
    let (custom, until): (Option<i64>, Option<chrono::DateTime<chrono::Utc>>) = sqlx::query_as(
        "SELECT (SELECT bytes FROM quota WHERE organization=$1 AND owner=$2),
            (SELECT min(until_at) FROM retention_notice WHERE organization=$1 AND actor=$2)")
        .bind(&who.organization).bind(who.id).fetch_one(&mut *tx).await?;
    let (quota, source) = policy.quota_with_source(app.quota, custom)?;
    ok(json!({"server":policy.server.values, "organization":policy.organization.values,
        "quota":quota, "quotaSource":source, "noticeUntil":until}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acknowledge { until: chrono::DateTime<chrono::Utc> }

pub async fn acknowledge(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let notice: Acknowledge = body(&headers, &bytes)?;
    // A second policy may have been confirmed while the first notice was open.
    sqlx::query("DELETE FROM retention_notice WHERE organization=$1 AND actor=$2 AND until_at=$3")
        .bind(&who.organization).bind(who.id).bind(notice.until).execute(&app.db).await?;
    ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_defaults_and_reset_have_different_snapshots_but_the_same_behavior() {
        let mut own = Personal::default();
        let defaults = own.form();
        assert_eq!(own.snapshot(), json!({"revision": 0, "values": {}}));
        assert!(own.apply(BTreeMap::from([(TRASH.into(), Some(30)), (COUNT.into(), Some(25))])).is_ok());
        assert_eq!(own.form(), defaults);
        assert_eq!(own.snapshot()["values"], json!({TRASH: 30, COUNT: 25}));
        assert!(own.apply(BTreeMap::from([(COUNT.into(), None)])).is_ok());
        assert_eq!(own.snapshot()["values"], json!({TRASH: 30}));
        assert_eq!(own.form(), defaults);
    }

    #[test]
    fn settings_v1_and_the_files_form_have_identical_integer_ranges() {
        for (id, maximum) in [(TRASH,365), (COUNT,100), (AGE,3650)] {
            for value in [0, 1, maximum, maximum+1] {
                let mut own = Personal::default();
                assert_eq!(own.apply(BTreeMap::from([(id.into(), Some(value))])).is_ok(), (1..=maximum).contains(&value));
            }
        }
    }
}
