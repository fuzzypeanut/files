//! `org.fuzzypeanut.files.resources` 1.0.0 (prds/files-capabilities.md): stable views over Files for other applications'
//! browser modules, plus links to their resources. Every response re-resolves the member's current access.

use std::sync::Arc;
use axum::{body::Bytes, extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use crate::{Query, App, Actor, Fault, INVALID, MISSING, Reply, actor, audit, body, created, ok};
use crate::nodes::{self, COLUMNS, Cursor, Level, Node, access, decode, encode, key};

const KINDS: [&str; 3] = ["folder", "file", "link"];

fn kinds(value: Option<&str>) -> Result<Vec<String>, Fault> {
    let Some(value) = value else { return Ok(KINDS.map(String::from).to_vec()) };
    let list: Vec<String> = value.split(',').map(str::to_owned).collect();
    let mut unique = list.clone();
    unique.sort();
    unique.dedup();
    if list.is_empty() || unique.len() != list.len() || !list.iter().all(|k| KINDS.contains(&k.as_str())) { return Err(INVALID) }
    Ok(list)
}

/// Escape a search term for LIKE.
fn pattern(term: &str) -> String {
    format!("%{}%", key(term).replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

/// Where a result is, as the member sees it: never a folder above the topmost share.
async fn location(conn: &mut sqlx::PgConnection, who: &Actor, node: &Node) -> String {
    match node.parent {
        Some(parent) => match access(conn, who, parent).await {
            Ok((folder, _)) => folder.name,
            Err(_) => "Shared with me".into(),
        },
        None if node.owner == who.id => "My files".into(),
        None => "Shared with me".into(),
    }
}

/// Case-insensitive name search over the member's own entries and everything shared with them individually or through a
/// current group, including entries inside shared folders. Each result's access is resolved again before it is returned.
pub async fn find(app: &App, who: &Actor, term: &str, kinds: &[String], after: Option<&str>, limit: i64)
    -> Result<(Vec<(Node, Level, String)>, Option<String>), Fault> {
    let term = term.trim();
    if term.is_empty() || term.chars().count() > 200 { return Err(INVALID) }
    let after: Option<Cursor> = after.map(decode).transpose()?;
    let rows: Vec<Node> = sqlx::query_as(&format!("WITH RECURSIVE readable(id, depth) AS (
            SELECT n.id, 0 FROM node n WHERE n.organization=$1 AND n.owner<>$2 AND n.trashed_at IS NULL
                AND n.id IN (SELECT node FROM node_grant WHERE actor=$2
                    UNION SELECT node FROM node_group_grant WHERE organization=$1 AND group_id = ANY($3))
            UNION ALL SELECT c.id, r.depth + 1 FROM node c JOIN readable r ON c.parent = r.id WHERE c.trashed_at IS NULL AND r.depth < 256)
        SELECT {COLUMNS} FROM node n WHERE n.organization=$1 AND n.trashed_at IS NULL AND n.name_key LIKE $4 AND n.kind = ANY($5)
            AND (n.owner=$2 OR n.id IN (SELECT id FROM readable))
            AND ($6::text IS NULL OR (n.name_key, n.id) > ($6, $7)) ORDER BY n.name_key, n.id LIMIT $8"))
        .bind(&who.organization).bind(who.id).bind(&who.groups).bind(pattern(term)).bind(kinds)
        .bind(after.as_ref().map(|c| c.v.clone())).bind(after.as_ref().map(|c| c.id).unwrap_or_default()).bind(limit + 1)
        .fetch_all(&app.db).await?;
    let next = (rows.len() as i64 > limit).then(|| rows.get(limit as usize - 1).map(|n| encode(&Cursor { r: 0, v: key(&n.name), id: n.id }))).flatten();
    let mut conn = app.db.acquire().await?;
    let mut out = Vec::new();
    for row in rows.into_iter().take(limit as usize) {
        if let Ok((node, level)) = access(&mut conn, who, row.id).await {
            if node.trashed_at.is_some() { continue }
            let place = location(&mut conn, who, &node).await;
            out.push((node, level, place));
        }
    }
    Ok((out, next))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search { q: String, kinds: Option<String>, after: Option<String>, limit: Option<i64> }

pub async fn search(State(app): State<Arc<App>>, headers: HeaderMap, Query(search): Query<Search>) -> Reply {
    let who = actor(&app, &headers).await?;
    let limit = search.limit.unwrap_or(100);
    if !(1..=200).contains(&limit) { return Err(INVALID) }
    let (found, next) = find(&app, &who, &search.q, &kinds(search.kinds.as_deref())?, search.after.as_deref(), limit).await?;
    ok(json!({"items": found.iter().map(|(node, level, place)| {
        let mut item = node.item(*level, None);
        item["location"] = json!(place);
        item
    }).collect::<Vec<_>>(), "nextCursor": next}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing { parent: Option<String>, kinds: Option<String>, after: Option<String>, limit: Option<i64> }

/// Folders first, then names; the cursor carries (is not a folder, name key, id).
fn order(node: &Node) -> (i32, String, Uuid) { ((node.kind != "folder") as i32, key(&node.name), node.id) }

/// Browse for a picker: the member's own space, the entries shared with them, or a readable folder.
pub async fn list(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<Listing>) -> Reply {
    let who = actor(&app, &headers).await?;
    let limit = q.limit.unwrap_or(100);
    if !(1..=200).contains(&limit) { return Err(INVALID) }
    let kinds = kinds(q.kinds.as_deref())?;
    let after = q.after.as_deref().map(decode).transpose()?.map(|c| (c.r, c.v, c.id));
    let parent = q.parent.as_deref().unwrap_or("root");
    let mut conn = app.db.acquire().await?;
    let (folder, mut entries): (Value, Vec<(Node, Level)>) = if parent == "shared" {
        let rows: Vec<Node> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM node n WHERE n.organization=$1 AND n.owner<>$2 AND n.trashed_at IS NULL
            AND n.id IN (SELECT node FROM node_grant WHERE actor=$2 UNION SELECT node FROM node_group_grant WHERE organization=$1 AND group_id = ANY($3))
            LIMIT 500")).bind(&who.organization).bind(who.id).bind(&who.groups).fetch_all(&mut *conn).await?;
        let mut entries = Vec::new();
        for row in rows {
            // Only the topmost shared entry: one inside another shared folder is reached by browsing.
            let above = match row.parent { Some(parent) => access(&mut conn, &who, parent).await.is_ok(), None => false };
            if above { continue }
            if let Ok(found) = access(&mut conn, &who, row.id).await { entries.push(found) }
        }
        (json!({"reference": null, "name": "Shared with me", "access": "viewer", "path": []}), entries)
    } else {
        let id = nodes::destination(parent)?;
        let level = nodes::readable_folder(&mut conn, &who, id).await?;
        let scope = if id.is_some() { "n.parent = $3" } else { "n.parent IS NULL AND $3::uuid IS NULL AND n.owner = $2" };
        let rows: Vec<Node> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM node n WHERE n.organization=$1 AND {scope} AND n.trashed_at IS NULL
            AND ($4::int IS NULL OR ((n.kind<>'folder')::int, n.name_key, n.id) > ($4, $5, $6))
            ORDER BY (n.kind<>'folder'), n.name_key, n.id LIMIT 1000"))
            .bind(&who.organization).bind(who.id).bind(id)
            .bind(after.as_ref().map(|a| a.0)).bind(after.as_ref().map(|a| a.1.clone())).bind(after.as_ref().map(|a| a.2))
            .fetch_all(&mut *conn).await?;
        let folder = match id {
            Some(id) => {
                let (node, _) = access(&mut conn, &who, id).await?;
                drop(conn);
                let (path, _) = nodes::breadcrumbs(&app.db, &who, id).await?;
                json!({"reference": node.item(level, None)["reference"], "name": node.name, "access": level.name(),
                    "path": &path[..path.len().saturating_sub(1)]})
            }
            None => json!({"reference": null, "name": "My files", "access": "owner", "path": []}),
        };
        (folder, rows.into_iter().map(|n| (n, level)).collect())
    };
    entries.retain(|(n, _)| kinds.contains(&n.kind) && after.as_ref().is_none_or(|a| order(n) > a.clone()));
    entries.sort_by_key(|(n, _)| order(n));
    let next = (entries.len() as i64 > limit).then(|| {
        let (r, v, id) = order(&entries[limit as usize - 1].0);
        encode(&Cursor { r, v, id })
    });
    entries.truncate(limit as usize);
    ok(json!({"folder": folder, "items": entries.iter().map(|(n, l)| n.item(*l, None)).collect::<Vec<_>>(), "nextCursor": next}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolve { id: Uuid, revision: Option<i32> }

/// The entry when the member can read it now (and the named revision exists), otherwise NOT_FOUND.
pub async fn resolve(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<Resolve>) -> Reply {
    let who = actor(&app, &headers).await?;
    let mut conn = app.db.acquire().await?;
    let (node, level) = access(&mut conn, &who, q.id).await?;
    if node.trashed_at.is_some() { return Err(MISSING) }
    let Some(number) = q.revision else { return ok(node.item(level, None)) };
    if node.kind != "file" { return Err(MISSING) }
    let (size, content_type): (i64, String) = sqlx::query_as("SELECT size, content_type FROM revision WHERE node=$1 AND number=$2")
        .bind(node.id).bind(number).fetch_optional(&mut *conn).await?.ok_or(MISSING)?;
    let mut item = node.item(level, Some(number));
    item["size"] = json!(size);
    item["contentType"] = json!(content_type);
    ok(item)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference { provider: String, organization: String, id: String, revision: Option<i64> }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewLink { parent: String, name: String, target: Reference }

/// Add a link to another application's resource in a folder the member can edit. Only the reference is stored.
pub async fn create_link(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: NewLink = body(&headers, &bytes)?;
    let target = request.target;
    if !nodes::plugin_id(&target.provider) || target.provider == nodes::PLUGIN || target.organization != who.organization
        || !nodes::resource_id(&target.id) || target.revision.is_some_and(|r| r < 1) {
        return Err(INVALID);
    }
    let parent = nodes::destination(&request.parent)?;
    let name = nodes::valid_name(&request.name)?;
    let mut tx = app.db.begin().await?;
    let owner = nodes::writable_folder(&mut tx, &who, parent).await?;
    let name = nodes::free_name(&mut tx, &who.organization, owner, parent, &name, true).await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO node (organization,owner,id,parent,kind,name,name_key,target_provider,target_id,target_revision)
        VALUES ($1,$2,$3,$4,'link',$5,$6,$7,$8,$9)")
        .bind(&who.organization).bind(owner).bind(id).bind(parent).bind(&name).bind(key(&name))
        .bind(&target.provider).bind(&target.id).bind(target.revision).execute(&mut *tx).await?;
    let (node, level) = access(&mut tx, &who, id).await?;
    tx.commit().await?;
    audit(&app.db, &who, "link.create", Some(id), "success").await?;
    created(node.item(level, None))
}
