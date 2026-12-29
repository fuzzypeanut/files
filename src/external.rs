//! External folders on operator-approved S3-compatible destinations (PRD 0048 increment 2).
//!
//! The operator approves destinations in the `files-external-storage` egress document; their credentials arrive as the
//! `files-external-storage-credential` secret. An administrator of the organization, on the separately permissioned
//! administration route, creates a folder on one of them and grants members or groups viewer or editor access. No
//! request names an endpoint, bucket or credential: an administrator chooses only among the operator's destination IDs.
//!
//! An external folder is a top-level folder node whose ID is also its owner. Everything stored in it is charged to the
//! folder's own quota and kept on its destination; members reach it only through grants, so the ordinary access
//! resolution authorizes every operation on it.

use std::sync::Arc;
use axum::{body::Bytes, extract::State, http::{HeaderMap, StatusCode}};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use crate::{App, Actor, Fault, INVALID, MISSING, Query, Reply, TAKEN, administrator, audit, audit_access, body, created, nodes, ok, transfer::standing};

/// The largest quota an administrator may set: 1 PiB, as for members.
const MAX_QUOTA: i64 = 1 << 50;
const MAX_FOLDERS: i64 = 100;
const MAX_GRANTS: i64 = 100;
const UNKNOWN: Fault = Fault(StatusCode::BAD_REQUEST, "UNKNOWN_DESTINATION", "The operator has not approved this storage destination.");
const LIMITED: Fault = Fault(StatusCode::CONFLICT, "TOO_MANY_GRANTS", "This folder has reached its access limit.");

/// The destination holding content owned by OWNER: none for a member, the folder's destination for an external folder.
/// A destination the operator has withdrawn is unavailable, so nothing new is written for it.
pub async fn store_of(app: &App, organization: &str, owner: Uuid) -> Result<Option<String>, Fault> {
    let destination: Option<String> = sqlx::query_scalar("SELECT destination FROM external_folder WHERE organization=$1 AND id=$2")
        .bind(organization).bind(owner).fetch_optional(&app.db).await?;
    if let Some(id) = &destination { app.store(Some(id))?; }
    Ok(destination)
}

/// One external folder as the administrator sees it: account and group IDs, usage and limit, never content.
async fn describe(app: &App, conn: &mut PgConnection, organization: &str, id: Uuid) -> Result<Value, Fault> {
    let (name, destination, created_at): (String, String, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT n.name, x.destination, x.created_at FROM external_folder x JOIN node n ON n.id = x.id WHERE x.organization=$1 AND x.id=$2")
        .bind(organization).bind(id).fetch_optional(&mut *conn).await?.ok_or(MISSING)?;
    let (used, reserved, quota) = standing(&mut *conn, organization, id, app.quota).await?;
    let people: Vec<(Uuid, String)> = sqlx::query_as("SELECT actor, role FROM node_grant WHERE node=$1 ORDER BY created_at, actor")
        .bind(id).fetch_all(&mut *conn).await?;
    let groups: Vec<(String, String)> = sqlx::query_as("SELECT group_id, role FROM node_group_grant WHERE node=$1 ORDER BY created_at, group_id")
        .bind(id).fetch_all(&mut *conn).await?;
    Ok(json!({"id": id, "name": name, "destination": destination, "available": app.storage.external.contains_key(&destination),
        "quota": quota, "used": used, "reserved": reserved, "createdAt": created_at,
        "people": people.iter().map(|(actor, role)| json!({"actorId": actor, "role": role})).collect::<Vec<_>>(),
        "groups": groups.iter().map(|(group, role)| json!({"groupId": group, "role": role})).collect::<Vec<_>>()}))
}

/// The operator's destinations (ID and name only) and the organization's external folders.
pub async fn list(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = administrator(&app, &headers).await?;
    let mut conn = app.db.acquire().await?;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM external_folder WHERE organization=$1 ORDER BY created_at, id LIMIT $2")
        .bind(&who.organization).bind(MAX_FOLDERS).fetch_all(&mut *conn).await?;
    let mut folders = Vec::new();
    for id in ids { folders.push(describe(&app, &mut conn, &who.organization, id).await?); }
    let destinations: Vec<Value> = app.storage.external.iter().map(|(id, external)| json!({"id": id, "name": external.name})).collect();
    ok(json!({"destinations": destinations, "folders": folders}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NewFolder { name: String, destination: String, quota_bytes: i64 }

fn valid_quota(bytes: i64) -> Result<i64, Fault> { if (1..=MAX_QUOTA).contains(&bytes) { Ok(bytes) } else { Err(INVALID) } }

/// Create an external folder on an approved destination. Its name is unique among the organization's external folders.
pub async fn create(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = administrator(&app, &headers).await?;
    let request: NewFolder = body(&headers, &bytes)?;
    let name = nodes::valid_name(&request.name)?;
    let quota = valid_quota(request.quota_bytes)?;
    if !app.storage.external.contains_key(&request.destination) { return Err(UNKNOWN) }
    let mut tx = app.db.begin().await?;
    // One administrator change at a time per organization, so the name and count checks hold.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('files-external:' || $1))").bind(&who.organization).execute(&mut *tx).await?;
    let (count, taken): (i64, bool) = sqlx::query_as("SELECT count(*), coalesce(bool_or(n.name_key = $2), false)
        FROM external_folder x JOIN node n ON n.id = x.id WHERE x.organization=$1")
        .bind(&who.organization).bind(nodes::key(&name)).fetch_one(&mut *tx).await?;
    if taken { return Err(TAKEN) }
    if count >= MAX_FOLDERS { return Err(Fault(StatusCode::CONFLICT, "TOO_MANY_FOLDERS", "This organization has reached its external folder limit.")) }
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO external_folder (id,organization,destination,quota_bytes,created_by) VALUES ($1,$2,$3,$4,$5)")
        .bind(id).bind(&who.organization).bind(&request.destination).bind(quota).bind(who.id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO node (organization,owner,id,parent,kind,name,name_key) VALUES ($1,$2,$2,NULL,'folder',$3,$4)")
        .bind(&who.organization).bind(id).bind(&name).bind(nodes::key(&name)).execute(&mut *tx).await?;
    audit(&mut *tx, &who, "external.create", Some(id), "success").await?;
    let folder = describe(&app, &mut tx, &who.organization, id).await?;
    tx.commit().await?;
    created(folder)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target { id: Uuid }

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Change { quota_bytes: i64 }

/// Change a folder's quota. A limit below its usage refuses further uploads and deletes nothing.
pub async fn update(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>, bytes: Bytes) -> Reply {
    let who = administrator(&app, &headers).await?;
    let change: Change = body(&headers, &bytes)?;
    let quota = valid_quota(change.quota_bytes)?;
    let mut tx = app.db.begin().await?;
    let updated = sqlx::query("UPDATE external_folder SET quota_bytes=$3 WHERE organization=$1 AND id=$2")
        .bind(&who.organization).bind(target.id).bind(quota).execute(&mut *tx).await?.rows_affected();
    if updated != 1 { return Err(MISSING) }
    audit(&mut *tx, &who, "external.quota", Some(target.id), "success").await?;
    let folder = describe(&app, &mut tx, &who.organization, target.id).await?;
    tx.commit().await?;
    ok(folder)
}

/// Remove an external folder: its grants and items go at once, and its content is queued for deletion from the
/// destination. Content on a destination the operator withdrew is deleted once it is approved again.
pub async fn remove(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = administrator(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    let found: Option<Uuid> = sqlx::query_scalar("DELETE FROM external_folder WHERE organization=$1 AND id=$2 RETURNING id")
        .bind(&who.organization).bind(target.id).fetch_optional(&mut *tx).await?;
    let id = found.ok_or(MISSING)?;
    nodes::purge(&mut tx, &who.organization, id, id).await?;
    sqlx::query("DELETE FROM quota WHERE organization=$1 AND owner=$2").bind(&who.organization).bind(id).execute(&mut *tx).await?;
    audit(&mut *tx, &who, "external.delete", Some(id), "success").await?;
    tx.commit().await?;
    ok(json!({"deleted": id}))
}

/// An external folder of the administrator's organization, locked for the change.
async fn folder(conn: &mut PgConnection, who: &Actor, id: Uuid) -> Result<(), Fault> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM external_folder WHERE organization=$1 AND id=$2 FOR UPDATE")
        .bind(&who.organization).bind(id).fetch_optional(&mut *conn).await?.ok_or(MISSING)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Grant { grantee_id: Option<Uuid>, group_id: Option<String>, role: String }

/// Grant one account or one group viewer or editor access, replacing an existing grant's role. A group grant gives
/// access only to current members of a group the operator admitted for Files.
pub async fn grant(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>, bytes: Bytes) -> Reply {
    let who = administrator(&app, &headers).await?;
    let request: Grant = body(&headers, &bytes)?;
    if !matches!(request.role.as_str(), "viewer" | "editor") { return Err(INVALID) }
    let mut tx = app.db.begin().await?;
    folder(&mut tx, &who, target.id).await?;
    let count: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM node_grant WHERE node=$1) + (SELECT count(*) FROM node_group_grant WHERE node=$1)")
        .bind(target.id).fetch_one(&mut *tx).await?;
    let subject = request.grantee_id.map(|id| id.to_string()).or(request.group_id.clone()).unwrap_or_default();
    match (request.grantee_id, request.group_id) {
        (Some(grantee), None) => {
            if grantee.is_nil() { return Err(INVALID) }
            let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM node_grant WHERE node=$1 AND actor=$2)")
                .bind(target.id).bind(grantee).fetch_one(&mut *tx).await?;
            if !exists && count >= MAX_GRANTS { return Err(LIMITED) }
            sqlx::query("INSERT INTO node_grant (node,actor,role) VALUES ($1,$2,$3) ON CONFLICT (node,actor) DO UPDATE SET role=excluded.role")
                .bind(target.id).bind(grantee).bind(&request.role).execute(&mut *tx).await?;
        }
        (None, Some(group)) => {
            if group.is_empty() || group.len() > 128 || group.chars().any(|c| c.is_control() || c.is_whitespace()) { return Err(INVALID) }
            let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM node_group_grant WHERE node=$1 AND group_id=$2)")
                .bind(target.id).bind(&group).fetch_one(&mut *tx).await?;
            if !exists && count >= MAX_GRANTS { return Err(LIMITED) }
            // The group membership check accepts at most 32 group IDs, so grants name at most 32 groups per organization.
            let known: Vec<String> = sqlx::query_scalar("SELECT DISTINCT group_id FROM node_group_grant WHERE organization=$1")
                .bind(&who.organization).fetch_all(&mut *tx).await?;
            if !known.contains(&group) && known.len() as i64 >= crate::groups::MAX_GROUPS { return Err(LIMITED) }
            sqlx::query("INSERT INTO node_group_grant (node,organization,group_id,role) VALUES ($1,$2,$3,$4)
                ON CONFLICT (node,group_id) DO UPDATE SET role=excluded.role")
                .bind(target.id).bind(&who.organization).bind(&group).bind(&request.role).execute(&mut *tx).await?;
        }
        _ => return Err(INVALID),
    }
    audit_access(&mut tx, &who, "external.grant", target.id, &subject, Some(&request.role)).await?;
    let folder = describe(&app, &mut tx, &who.organization, target.id).await?;
    tx.commit().await?;
    ok(folder)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revoke { id: Uuid, actor: Option<Uuid>, group: Option<String> }

/// Withdraw one account's or one group's access; the next request by a former grantee is denied.
pub async fn revoke(State(app): State<Arc<App>>, headers: HeaderMap, Query(revoke): Query<Revoke>) -> Reply {
    let who = administrator(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    folder(&mut tx, &who, revoke.id).await?;
    let (subject, ended) = match (revoke.actor, revoke.group) {
        (Some(actor), None) => (actor.to_string(), sqlx::query("DELETE FROM node_grant WHERE node=$1 AND actor=$2").bind(revoke.id).bind(actor).execute(&mut *tx).await?),
        (None, Some(group)) => {
            let ended = sqlx::query("DELETE FROM node_group_grant WHERE node=$1 AND group_id=$2").bind(revoke.id).bind(&group).execute(&mut *tx).await?;
            (group, ended)
        }
        _ => return Err(INVALID),
    };
    if ended.rows_affected() > 0 { audit_access(&mut tx, &who, "external.revoke", revoke.id, &subject, None).await?; }
    let folder = describe(&app, &mut tx, &who.organization, revoke.id).await?;
    tx.commit().await?;
    ok(folder)
}
