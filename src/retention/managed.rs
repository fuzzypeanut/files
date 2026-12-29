//! Interactive settings routes. The authenticated actor, selected tenant
//! and diagnostic subject are checked by Authorization on every request.
use super::*;
use crate::{ACTION, DENIED, UNAUTHORIZED, delegation, route_resource};
use axum::extract::Path;
use fuzzypeanut_sdk::{AuthorizationCheck, Decision, SettingsPermission, SettingsPermissionCheck};
use fuzzypeanut_sdk::settings::{Bounds, LimitProposal, limit_conflict};
use limits::{Policy, Range};
use sha2::Digest;

fn permission(level: &str) -> Result<SettingsPermission, Fault> {
    match level {
        "server" => Ok(SettingsPermission::Server),
        "organization" => Ok(SettingsPermission::Organization),
        _ => Err(crate::MISSING),
    }
}

async fn authorize(app: &App, headers: &HeaderMap, permission: SettingsPermission, member: Option<Uuid>) -> Result<Actor, Fault> {
    let (proof, claims) = delegation(headers)?;
    if claims.device_protocol.is_some() || claims.organization_id.is_empty() { return Err(UNAUTHORIZED) }
    let resource = route_resource(&claims.organization_id);
    let check = AuthorizationCheck { organization_id: claims.organization_id.clone(), action: ACTION.into(), resource };
    let request = SettingsPermissionCheck { check, permission, member_id: member.map(|id| id.to_string()) };
    match app.authorization.check_settings_permission(&request, proof).await {
        Ok(result) if result.decision == Decision::Allow =>
            Ok(Actor { organization: claims.organization_id, id: claims.sub, groups: Vec::new() }),
        Ok(_) | Err(fuzzypeanut_sdk::Error::Api { status: 400..=499, .. }) => Err(DENIED),
        Err(_) => Err(UNAVAILABLE),
    }
}

// Only the administrative delegation and the diagnostic grant can select a
// member. Neither managing a policy nor using the workspace grants this read.
pub async fn diagnose(State(app): State<Arc<App>>, headers: HeaderMap, Path(raw): Path<String>,
    axum::extract::RawQuery(query): axum::extract::RawQuery, method: axum::http::Method, bytes: Bytes) -> Reply {
    let member = Uuid::parse_str(&raw).map_err(|_| INVALID)?;
    if raw != member.to_string() || query.is_some() || !bytes.is_empty() || method != axum::http::Method::GET {
        return Err(INVALID)
    }
    let check = || authorize(&app, &headers, SettingsPermission::Diagnose, Some(member));
    let who = check().await?;
    let target = Actor { organization: who.organization.clone(), id: member, groups: Vec::new() };
    let values = member_settings(&app, &target, View::Diagnosis).await?;
    // Check the current grant and membership again after the data read.
    // Require the content-free audit record to commit before returning data.
    check().await?;
    audit(&app.db, &who, "settings.diagnose", Some(member), "success").await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(values)).into_response())
}

const INCLUDE_INHERITED: &str = "x-fp-include-inherited";

pub async fn get_policy(State(app): State<Arc<App>>, headers: HeaderMap, Path(level): Path<String>) -> Reply {
    let grant = permission(&level)?;
    let who = authorize(&app, &headers, grant, None).await?;
    let mut requested = headers.get_all(INCLUDE_INHERITED).iter();
    let include = match (requested.next(), requested.next()) {
        (None, None) => false,
        (Some(value), None) if level == "organization" && value == "server" => true,
        _ => return Err(INVALID),
    };
    // One statement reads both layers. Only the four public shared bounds
    // belong to this projection, never the server revision or member data.
    let mut policy = limits::load(&mut *app.db.acquire().await?, &who.organization).await?;
    let mut result = if level == "server" { policy.server.snapshot() } else { policy.organization.snapshot() };
    if include {
        policy.server.values.retain(|key, _| matches!(key.as_str(), TRASH | AGE | COUNT | limits::DEFAULT_QUOTA));
        result["inherited"] = json!(policy.server.values);
    }
    // A blocked snapshot must not outlive the administrator's permission.
    authorize(&app, &headers, grant, None).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Change {
    revision: i64,
    request_id: String,
    #[serde(deserialize_with = "unique_changes")]
    values: BTreeMap<String, Option<Range>>,
    #[serde(default, deserialize_with = "token", skip_serializing_if = "Option::is_none")]
    confirmation: Option<Uuid>,
}

fn token<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Uuid>, D::Error> {
    let value = String::deserialize(input)?;
    Uuid::parse_str(&value).ok().filter(|v| v.to_string() == value)
        .map(Some).ok_or_else(|| serde::de::Error::custom("invalid confirmation"))
}

fn challenge(reply: Value) -> Reply {
    Ok((StatusCode::CONFLICT, Json(reply)).into_response())
}

pub async fn put_policy(State(app): State<Arc<App>>, headers: HeaderMap, Path(level): Path<String>, bytes: Bytes) -> Reply {
    let grant = permission(&level)?;
    let who = authorize(&app, &headers, grant, None).await?;
    if headers.contains_key(INCLUDE_INHERITED) { return Err(INVALID) }
    let scope = if level == "server" { "" } else { who.organization.as_str() };
    let change: Change = body(&headers, &bytes)?;
    let request = Uuid::parse_str(&change.request_id).map_err(|_| INVALID)?;
    if request.to_string() != change.request_id || change.values.is_empty() ||
        !(0..=MAX_REVISION).contains(&change.revision) { return Err(INVALID) }
    let input = serde_json::to_string(&change).map_err(|_| INVALID)?;
    let mut tx = crate::long(&app.db).await?;
    sqlx::query("SELECT scope FROM retention_policy WHERE scope='' FOR UPDATE").fetch_one(&mut *tx).await?;
    let prior: Option<(bool, String, bool)> = sqlx::query_as(
        "SELECT request=$4::text::jsonb,response::text,confirmation IS NOT NULL
         FROM retention_policy_request WHERE scope=$1 AND actor=$2 AND request_id=$3")
        .bind(scope).bind(who.id).bind(request).bind(&input).fetch_optional(&mut *tx).await?;
    if let Some((same, stored, pending)) = prior {
        if !same { return conflict("REQUEST_ID_REUSED") }
        let reply = serde_json::from_str(&stored).map_err(|_| UNAVAILABLE)?;
        return if pending { challenge(reply) } else { ok(reply) }
    }
    let inherited = limits::load(&mut tx, scope).await?;
    let old = if scope.is_empty() { &inherited.server } else { &inherited.organization };
    if change.revision != old.revision { return conflict("STALE_REVISION") }
    let mut proposed = old.clone();
    for (key, value) in &change.values {
        if !matches!(key.as_str(), TRASH | COUNT | AGE | limits::DEFAULT_QUOTA) { return Err(INVALID) }
        if let Some(range) = value {
            range.validate(key, app.quota)?;
            let upper = if scope.is_empty() { None } else { inherited.server.bounds(key) };
            let bounds = upper.unwrap_or(Bounds { min: None, max: None });
            if let Some(error) = limit_conflict(&bounds, Some(&LimitProposal::Range(range.bounds()))).map_err(|_| INVALID)? {
                return challenge(json!(error))
            }
            proposed.values.insert(key.clone(), *range);
        } else {
            proposed.values.remove(key);
        }
    }
    let keys: Vec<_> = change.values.keys().map(String::as_str).collect();
    let impact = impact::preview(&mut tx, scope, &inherited, &proposed, &keys).await?;
    // Confirmations are bound to the exact proposal and affected set. Even
    // the same counts can hide newly affected files, revisions or people.
    let digest = format!("{:x}", impact.digest.clone().finalize());
    let needed = impact.requires_confirmation();
    if let Some(token) = change.confirmation {
        let confirmed: bool = sqlx::query_scalar("SELECT EXISTS (
            SELECT FROM retention_policy_request WHERE confirmation=$1 AND actor=$2 AND scope=$3
                AND request_id<>$4 AND impact=$5 AND created_at>clock_timestamp()-interval '15 minutes'
                AND request->'values'=($6::text::jsonb)->'values' AND request->'revision'=($6::text::jsonb)->'revision')")
            .bind(token).bind(who.id).bind(scope).bind(request).bind(&digest).bind(&input).fetch_one(&mut *tx).await?;
        if !needed || !confirmed { return conflict("STALE_CONFIRMATION") }
    }
    authorize(&app, &headers, grant, None).await?;
    sqlx::query("INSERT INTO retention_policy (scope) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(scope).execute(&mut *tx).await?;
    let confirm = (needed && change.confirmation.is_none()).then(Uuid::new_v4);
    let response = if let Some(token) = confirm {
        impact.challenge(token)
    } else {
        let changed = keys.iter().any(|&key| key != limits::DEFAULT_QUOTA && old.values.get(key) != proposed.values.get(key));
        save_policy(&mut tx, scope, &mut proposed, changed, &impact.members).await?;
        audit(&mut *tx, &who, if scope.is_empty() { "settings.server" } else { "settings.organization" }, None, "success").await?;
        proposed.snapshot()
    };
    sqlx::query("INSERT INTO retention_policy_request (scope,actor,request_id,request,response,confirmation,impact)
        VALUES ($1,$2,$3,$4::text::jsonb,$5::text::jsonb,$6,$7)")
        .bind(scope).bind(who.id).bind(request).bind(input).bind(response.to_string())
        .bind(confirm).bind(confirm.map(|_| digest)).execute(&mut *tx).await?;
    tx.commit().await?;
    if confirm.is_some() { challenge(response) } else { ok(response) }
}

async fn save_policy(db: &mut PgConnection, scope: &str, policy: &mut Policy, changed: bool,
    members: &[(String, Uuid)]) -> Result<(), Fault> {
    if changed {
        let until: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "INSERT INTO retention_protection(scope,revision,prior_limits,until_at)
             SELECT scope,revision,limits,clock_timestamp()+interval '168 hours' FROM retention_policy WHERE scope=$1
             RETURNING until_at")
            .bind(scope).fetch_one(&mut *db).await?;
        let (orgs, actors): (Vec<_>, Vec<_>) = members.iter().map(|(org, id)| (org.as_str(), *id)).unzip();
        sqlx::query("INSERT INTO retention_notice (organization,actor,until_at)
            SELECT org,actor,$3 FROM unnest($1::text[], $2::uuid[]) AS u(org,actor)
            ON CONFLICT DO NOTHING")
            .bind(orgs).bind(actors).bind(until).execute(&mut *db).await?;
    }
    let raw = serde_json::to_string(&policy.values).map_err(|_| UNAVAILABLE)?;
    policy.revision = sqlx::query_scalar("UPDATE retention_policy SET limits=$2::text::jsonb,revision=revision+1
        WHERE scope=$1 AND revision<$3 RETURNING revision")
        .bind(scope).bind(raw).bind(MAX_REVISION).fetch_one(db).await?;
    Ok(())
}
