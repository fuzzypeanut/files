//! Folder structure, sharing and revisions. Every operation resolves the member's effective access:
//! the owner has full access; otherwise the strongest grant (individual or current group) on the item
//! or any folder above it. Grants on a folder apply to everything inside it.

use std::sync::Arc;
use axum::{body::Bytes, extract::State, http::{HeaderMap, StatusCode}};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;
use crate::{Query, App, Actor, Fault, INVALID, MISSING, Reply, STALE, TAKEN, actor, audit, body, created, if_match, ok};

pub const MAX_BATCH: usize = 500;
const MAX_COPY_NODES: i64 = 2000;
const MAX_GRANTS: i64 = 100;
const FORBIDDEN: Fault = Fault(StatusCode::FORBIDDEN, "PERMISSION_DENIED", "You do not have permission to change this item.");
const NO_TRASH: Fault = Fault(StatusCode::CONFLICT, "NO_TRASH", "External storage has no trash. Delete the item permanently instead.");

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level { Viewer = 1, Editor = 2, Owner = 3 }

impl Level {
    pub fn name(self) -> &'static str { match self { Level::Viewer => "viewer", Level::Editor => "editor", Level::Owner => "owner" } }
}

#[derive(sqlx::FromRow, Clone)]
pub struct Node {
    pub id: Uuid, pub owner: Uuid, pub parent: Option<Uuid>, pub kind: String, pub name: String, pub revision: i64, pub blob: Option<Uuid>,
    pub size: i64, pub content_type: String, pub created_at: chrono::DateTime<chrono::Utc>, pub updated_at: chrono::DateTime<chrono::Utc>,
    pub trashed_at: Option<chrono::DateTime<chrono::Utc>>, pub favorite: bool, pub shared: bool,
    pub organization: String, pub target_provider: Option<String>, pub target_id: Option<String>, pub target_revision: Option<i64>,
    pub source_provider: Option<String>, pub source_label: Option<String>, pub current_revision: Option<i32>,
    /// In an external folder (PRD 0048): stored on an operator-approved external destination, with no trash.
    pub external: bool,
}

/// Columns for `Node`; `$2` must be the actor.
pub const COLUMNS: &str = "n.id, n.owner, n.parent, n.kind, n.name, n.revision, n.blob, n.size, n.content_type, n.created_at, n.updated_at, n.trashed_at,
    EXISTS (SELECT FROM favorite f WHERE f.organization=n.organization AND f.actor=$2 AND f.node=n.id) AS favorite,
    (EXISTS (SELECT FROM node_grant g WHERE g.node=n.id) OR EXISTS (SELECT FROM node_group_grant gg WHERE gg.node=n.id)) AS shared,
    n.organization, n.target_provider, n.target_id, n.target_revision, n.source_provider, n.source_label,
    (SELECT max(r.number) FROM revision r WHERE r.node=n.id) AS current_revision,
    EXISTS (SELECT FROM external_folder x WHERE x.id=n.owner) AS external";

/// This application's plugin identifier, the provider of its references.
pub const PLUGIN: &str = "org.fuzzypeanut.files";

/// What the browser may render safely, decided from the sniffed content type (CSP: canvas images, text).
pub fn preview(kind: &str, content_type: &str, size: i64) -> Option<&'static str> {
    if kind != "file" { return None }
    match content_type {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" if size <= 25 * 1024 * 1024 => Some("image"),
        t if t.starts_with("text/") || t == "application/json" => Some("text"),
        // PRD 0047 R4: rendered to a canvas by pdf.js in the module, under the unchanged Shell CSP.
        "application/pdf" if size <= 25 * 1024 * 1024 => Some("pdf"),
        // PRD 0047 R4-2: played from a blob URL of the verified chunks (Shell CSP `media-src 'self' blob:`).
        t if t.starts_with("audio/") && size <= 25 * 1024 * 1024 => Some("audio"),
        t if t.starts_with("video/") && size <= 25 * 1024 * 1024 => Some("video"),
        _ => None,
    }
}

impl Node {
    pub fn json(&self, level: Level) -> Value {
        json!({"id": self.id, "parent": self.parent, "kind": self.kind, "name": self.name, "revision": self.revision,
            "size": self.size, "contentType": self.content_type, "createdAt": self.created_at, "updatedAt": self.updated_at,
            "trashedAt": self.trashed_at, "favorite": self.favorite, "preview": preview(&self.kind, &self.content_type, self.size),
            "access": level.name(), "shared": level == Level::Owner && self.shared,
            "target": self.target(), "source": self.source(), "external": self.external})
    }

    /// Links only: the referenced resource in another application of the same organization.
    pub fn target(&self) -> Value {
        match (&self.target_provider, &self.target_id) {
            (Some(provider), Some(id)) => json!({"provider": provider, "organization": self.organization, "id": id, "revision": self.target_revision}),
            _ => Value::Null,
        }
    }

    pub fn source(&self) -> Value {
        match (&self.source_provider, &self.source_label) {
            (Some(provider), Some(label)) => json!({"provider": provider, "label": label}),
            _ => Value::Null,
        }
    }

    /// The `org.fuzzypeanut.files.resources` item: a reference instead of internal identifiers.
    pub fn item(&self, level: Level, revision: Option<i32>) -> Value {
        json!({"reference": {"provider": PLUGIN, "organization": self.organization, "id": self.id, "revision": revision},
            "name": self.name, "kind": self.kind, "contentType": self.content_type, "size": self.size,
            "revision": revision.or(self.current_revision).unwrap_or(1), "updatedAt": self.updated_at, "access": level.name(),
            "target": self.target(), "source": self.source()})
    }
}

/// A plugin identifier: at least three lower-case dotted segments, each starting with a letter.
pub fn plugin_id(value: &str) -> bool {
    let segments: Vec<&str> = value.split('.').collect();
    value.len() <= 128 && segments.len() >= 3 && segments.iter().all(|s| {
        s.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

/// A provider's resource identifier, as in the shared `Reference` schema.
pub fn resource_id(value: &str) -> bool {
    (1..=128).contains(&value.len()) && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source { pub provider: String, pub label: String }

/// A display-only origin label: a plugin identifier and at most 128 printable characters.
pub fn valid_source(source: Option<Source>) -> Result<(Option<String>, Option<String>), Fault> {
    let Some(source) = source else { return Ok((None, None)) };
    let label = source.label.trim().to_owned();
    if !plugin_id(&source.provider) || label.is_empty() || label.chars().count() > 128 || label.chars().any(char::is_control) { return Err(INVALID) }
    Ok((Some(source.provider), Some(label)))
}

/// Names are a single path segment: no separators, controls, `.` or `..`, at most 255 bytes, trimmed.
pub fn valid_name(name: &str) -> Result<String, Fault> {
    let name = name.trim();
    let bad = Fault(StatusCode::BAD_REQUEST, "INVALID_NAME", "Names cannot be empty, contain / or \\, or be . or ..");
    if name.is_empty() || name.len() > 255 || name == "." || name == ".." || name.chars().any(|c| c == '/' || c == '\\' || c.is_control()) {
        return Err(bad);
    }
    Ok(name.to_owned())
}

pub fn key(name: &str) -> String { name.to_lowercase() }

/// `name (n).ext` for the first free n in a folder.
pub fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.').filter(|i| *i > 0) {
        Some(i) => format!("{} ({n}){}", &name[..i], &name[i..]),
        None => format!("{name} ({n})"),
    }
}

/// A destination: "root" or a folder identifier.
pub fn destination(value: &str) -> Result<Option<Uuid>, Fault> {
    if value == "root" { Ok(None) } else { Uuid::try_parse(value).map(Some).map_err(|_| INVALID) }
}

/// The member's effective access to a node in this organization. Trashed items are visible only to their owner.
pub async fn access(conn: &mut PgConnection, who: &Actor, id: Uuid) -> Result<(Node, Level), Fault> {
    let node: Node = sqlx::query_as(&format!("SELECT {COLUMNS} FROM node n WHERE n.organization=$1 AND n.id=$3"))
        .bind(&who.organization).bind(who.id).bind(id).fetch_optional(&mut *conn).await?.ok_or(MISSING)?;
    if node.owner == who.id { return Ok((node, Level::Owner)) }
    if node.trashed_at.is_some() { return Err(MISSING) }
    let role: Option<i32> = sqlx::query_scalar("WITH RECURSIVE up(id, parent, depth) AS (SELECT id, parent, 0 FROM node WHERE id=$1
            UNION ALL SELECT n.id, n.parent, up.depth + 1 FROM node n JOIN up ON n.id = up.parent WHERE up.depth < 256)
        SELECT max(CASE role WHEN 'editor' THEN 2 ELSE 1 END) FROM (
            SELECT g.role FROM node_grant g JOIN up ON g.node = up.id WHERE g.actor = $2
            UNION ALL SELECT gg.role FROM node_group_grant gg JOIN up ON gg.node = up.id WHERE gg.group_id = ANY($3)) grants")
        .bind(id).bind(who.id).bind(&who.groups).fetch_one(&mut *conn).await?;
    match role { Some(2) => Ok((node, Level::Editor)), Some(_) => Ok((node, Level::Viewer)), None => Err(MISSING) }
}

/// A live folder (or the member's own root) the member can read.
pub async fn readable_folder(conn: &mut PgConnection, who: &Actor, parent: Option<Uuid>) -> Result<Level, Fault> {
    let Some(id) = parent else { return Ok(Level::Owner) };
    let (node, level) = access(conn, who, id).await?;
    if node.kind != "folder" || node.trashed_at.is_some() { return Err(MISSING) }
    Ok(level)
}

/// A live folder (or the member's own root) the member can add to; returns the owner charged for new content.
pub async fn writable_folder(conn: &mut PgConnection, who: &Actor, parent: Option<Uuid>) -> Result<Uuid, Fault> {
    let Some(id) = parent else { return Ok(who.id) };
    let (node, level) = access(conn, who, id).await?;
    if node.kind != "folder" || node.trashed_at.is_some() { return Err(MISSING) }
    if level < Level::Editor { return Err(FORBIDDEN) }
    Ok(node.owner)
}

/// Whether the member may move or trash this node: they own it, or can edit the folder containing it.
async fn can_detach(conn: &mut PgConnection, who: &Actor, node: &Node) -> Result<bool, Fault> {
    if node.owner == who.id { return Ok(true) }
    let Some(parent) = node.parent else { return Ok(false) };
    Ok(matches!(access(conn, who, parent).await, Ok((_, level)) if level >= Level::Editor))
}

/// A name free in `parent` of `owner`'s space, numbering it when `rename` is set.
pub async fn free_name(conn: &mut PgConnection, organization: &str, owner: Uuid, parent: Option<Uuid>, name: &str, rename: bool) -> Result<String, Fault> {
    for n in 0..1000 {
        let candidate = if n == 0 { name.to_owned() } else { numbered(name, n) };
        if candidate.len() > 255 { return Err(TAKEN) }
        let taken: bool = sqlx::query_scalar(&format!("SELECT EXISTS (SELECT FROM node WHERE organization=$1 AND owner=$2 AND {}
            AND name_key=$4 AND trashed_at IS NULL)", within("parent", parent))).bind(organization).bind(owner).bind(parent).bind(key(&candidate))
            .fetch_one(&mut *conn).await?;
        if !taken { return Ok(candidate) }
        if !rename { return Err(TAKEN) }
    }
    Err(TAKEN)
}

/// The parent predicate, using `$3` for a folder so the root and folder indexes apply.
fn within(column: &str, parent: Option<Uuid>) -> String {
    if parent.is_some() { format!("{column} = $3") } else { format!("{column} IS NULL AND $3::uuid IS NULL") }
}

/// Folder path for display. Members who do not own the item see it only from the topmost shared folder.
pub async fn breadcrumbs(db: &sqlx::PgPool, who: &Actor, id: Uuid) -> Result<(Vec<Value>, bool), Fault> {
    let rows: Vec<(Uuid, String, Uuid, bool)> = sqlx::query_as("WITH RECURSIVE up(id, parent, name, owner, depth) AS (
            SELECT id, parent, name, owner, 0 FROM node WHERE organization=$1 AND id=$3
            UNION ALL SELECT n.id, n.parent, n.name, n.owner, up.depth + 1 FROM node n JOIN up ON n.id = up.parent WHERE up.depth < 256)
        SELECT id, name, owner, EXISTS (SELECT FROM node_grant g WHERE g.node=up.id AND g.actor=$2)
            OR EXISTS (SELECT FROM node_group_grant gg WHERE gg.node=up.id AND gg.group_id = ANY($4)) FROM up ORDER BY depth DESC")
        .bind(&who.organization).bind(who.id).bind(id).bind(&who.groups).fetch_all(db).await?;
    let owned = rows.first().is_some_and(|r| r.2 == who.id);
    let start = if owned { 0 } else { rows.iter().position(|r| r.3).unwrap_or(rows.len().saturating_sub(1)) };
    Ok((rows[start..].iter().map(|(id, name, ..)| json!({"id": id, "name": name})).collect(), !owned))
}

pub async fn touch(db: &sqlx::PgPool, who: &Actor, node: Uuid) -> Result<(), Fault> {
    sqlx::query("INSERT INTO recent (organization,actor,node) VALUES ($1,$2,$3) ON CONFLICT (organization,actor,node) DO UPDATE SET at=clock_timestamp()")
        .bind(&who.organization).bind(who.id).bind(node).execute(db).await?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub struct Cursor { pub r: i32, pub v: String, pub id: Uuid }

pub fn encode(cursor: &Cursor) -> String { URL_SAFE_NO_PAD.encode(serde_json::to_vec(cursor).unwrap_or_default()) }
pub fn decode(value: &str) -> Result<Cursor, Fault> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(value).map_err(|_| INVALID)?).map_err(|_| INVALID)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing { parent: Option<String>, sort: Option<String>, order: Option<String>, after: Option<String>, limit: Option<i64> }

fn sorting(sort: &str) -> Result<(&'static str, &'static str), Fault> {
    match sort { "name" => Ok(("n.name_key", "text")), "modified" => Ok(("n.updated_at", "timestamptz")), "size" => Ok(("n.size", "int8")), _ => Err(INVALID) }
}
fn cursor_value(sort: &str, node: &Node) -> String {
    match sort { "modified" => node.updated_at.to_rfc3339(), "size" => node.size.to_string(), _ => key(&node.name) }
}

/// Folders first, then the chosen order, with keyset pagination over large folders.
pub async fn list(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<Listing>) -> Reply {
    let who = actor(&app, &headers).await?;
    let parent = destination(q.parent.as_deref().unwrap_or("root"))?;
    let sort = q.sort.as_deref().unwrap_or("name");
    let (column, cast) = sorting(sort)?;
    let descending = match q.order.as_deref().unwrap_or("asc") { "asc" => false, "desc" => true, _ => return Err(INVALID) };
    let limit = q.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) { return Err(INVALID) }
    let mut conn = app.db.acquire().await?;
    let level = readable_folder(&mut conn, &who, parent).await?;
    let (dir, op) = if descending { ("DESC", "<") } else { ("ASC", ">") };
    let after = q.after.as_deref().map(decode).transpose()?;
    let page = after.as_ref().map(|_| format!("AND ((n.kind<>'folder')::int > $4 OR ((n.kind<>'folder')::int = $4 AND ({column} {op} $5::{cast}
        OR ({column} = $5::{cast} AND n.id {op} $6))))")).unwrap_or_default();
    // A folder's children share its owner; the member's own root lists their own top-level items.
    let scope = if parent.is_some() { "n.parent = $3" } else { "n.parent IS NULL AND $3::uuid IS NULL AND n.owner = $2" };
    let statement = format!("SELECT {COLUMNS} FROM node n WHERE n.organization=$1 AND {scope}
        AND n.trashed_at IS NULL {page} ORDER BY (n.kind<>'folder') ASC, {column} {dir}, n.id {dir} LIMIT $7");
    let (r, v, id) = after.map(|c| (c.r, c.v, c.id)).unwrap_or((0, String::new(), Uuid::nil()));
    let mut items: Vec<Node> = sqlx::query_as(&statement).bind(&who.organization).bind(who.id).bind(parent)
        .bind(r).bind(v).bind(id).bind(limit + 1).fetch_all(&mut *conn).await?;
    drop(conn);
    let next = (items.len() as i64 > limit).then(|| {
        items.truncate(limit as usize);
        items.last().map(|n| encode(&Cursor { r: (n.kind != "folder") as i32, v: cursor_value(sort, n), id: n.id }))
    }).flatten();
    let current = match parent {
        Some(id) => {
            let (path, shared) = breadcrumbs(&app.db, &who, id).await?;
            json!({"id": id, "name": path.last().map(|p| p["name"].clone()).unwrap_or_default(), "path": path,
                "access": level.name(), "shared": shared})
        }
        None => json!({"id": null, "name": "My files", "path": [], "access": "owner", "shared": false}),
    };
    ok(json!({"folder": current, "items": items.iter().map(|n| n.json(level)).collect::<Vec<_>>(), "nextCursor": next}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target { id: Uuid }

/// Properties, including the content checksum and location.
pub async fn read(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    let (node, level) = access(&mut *app.db.acquire().await?, &who, target.id).await?;
    let mut value = node.json(level);
    if let Some(blob) = node.blob {
        let (checksum, chunk_size): (Option<Vec<u8>>, i32) = sqlx::query_as("SELECT checksum, chunk_size FROM blob WHERE id=$1")
            .bind(blob).fetch_one(&app.db).await?;
        value["checksum"] = json!(checksum.map(|c| format!("sha256-chunked-{chunk_size}:{}", crate::store::hex(&c))));
    }
    let (path, shared) = breadcrumbs(&app.db, &who, node.id).await?;
    value["path"] = json!(&path[..path.len().saturating_sub(1)]);
    value["inShared"] = json!(shared);
    ok(value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewFolder { parent: String, name: String }

pub async fn create_folder(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: NewFolder = body(&headers, &bytes)?;
    let parent = destination(&request.parent)?;
    let (node, level) = create_folder_as(&app, &who, parent, &request.name).await?;
    created(node.json(level))
}

/// Create a folder in PARENT: the web application and WebDAV MKCOL.
pub async fn create_folder_as(app: &App, who: &Actor, parent: Option<Uuid>, name: &str) -> Result<(Node, Level), Fault> {
    let name = valid_name(name)?;
    let mut tx = app.db.begin().await?;
    let owner = writable_folder(&mut tx, who, parent).await?;
    free_name(&mut tx, &who.organization, owner, parent, &name, false).await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO node (organization,owner,id,parent,kind,name,name_key) VALUES ($1,$2,$3,$4,'folder',$5,$6)")
        .bind(&who.organization).bind(owner).bind(id).bind(parent).bind(&name).bind(key(&name)).execute(&mut *tx).await?;
    let (node, level) = access(&mut tx, who, id).await?;
    tx.commit().await?;
    audit(&app.db, who, "folder.create", Some(id), "success").await?;
    Ok((node, level))
}

/// Whether `destination` is `id` or lies inside it.
async fn inside(conn: &mut PgConnection, id: Uuid, destination: Option<Uuid>) -> Result<bool, Fault> {
    let Some(destination) = destination else { return Ok(false) };
    Ok(sqlx::query_scalar("WITH RECURSIVE up(id, parent, depth) AS (SELECT id, parent, 0 FROM node WHERE id=$1
            UNION ALL SELECT n.id, n.parent, up.depth + 1 FROM node n JOIN up ON n.id = up.parent WHERE up.depth < 256)
        SELECT EXISTS (SELECT FROM up WHERE id=$2)").bind(destination).bind(id).fetch_one(&mut *conn).await?)
}

/// Rename or move a node the member may change. Moves stay inside one owner's space.
pub(crate) async fn relocate(tx: &mut Transaction<'_, Postgres>, who: &Actor, node: &Node, parent: Option<Uuid>, name: &str) -> Result<(), Fault> {
    if node.trashed_at.is_some() { return Err(MISSING) }
    // An external folder itself (PRD 0048) is named and placed by its administrator only.
    if node.id == node.owner { return Err(FORBIDDEN) }
    if parent != node.parent {
        if !can_detach(tx, who, node).await? { return Err(FORBIDDEN) }
        let owner = writable_folder(tx, who, parent).await?;
        if owner != node.owner {
            return Err(Fault(StatusCode::BAD_REQUEST, "CROSS_OWNER_MOVE", "Items can only be moved within one person's files. Make a copy instead."));
        }
        if inside(tx, node.id, parent).await? {
            return Err(Fault(StatusCode::BAD_REQUEST, "INVALID_MOVE", "A folder cannot be moved into itself."));
        }
    }
    if parent != node.parent || key(name) != key(&node.name) { free_name(tx, &who.organization, node.owner, parent, name, false).await?; }
    sqlx::query("UPDATE node SET parent=$2, name=$3, name_key=$4, revision=revision+1, updated_at=clock_timestamp() WHERE id=$1")
        .bind(node.id).bind(parent).bind(name).bind(key(name)).execute(&mut **tx).await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change { name: Option<String>, parent: Option<String> }

/// Rename or move one item with optimistic concurrency.
pub async fn update(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let revision = if_match(&headers)?;
    let change: Change = body(&headers, &bytes)?;
    let mut tx = app.db.begin().await?;
    let (node, level) = access(&mut tx, &who, target.id).await?;
    if level < Level::Editor { return Err(FORBIDDEN) }
    if node.revision != revision { return Err(STALE) }
    let name = change.name.as_deref().map(valid_name).transpose()?.unwrap_or_else(|| node.name.clone());
    let parent = match change.parent.as_deref() { Some(value) => destination(value)?, None => node.parent };
    relocate(&mut tx, &who, &node, parent, &name).await?;
    let (updated, level) = access(&mut tx, &who, node.id).await?;
    tx.commit().await?;
    if updated.kind == "file" { touch(&app.db, &who, updated.id).await?; }
    audit(&app.db, &who, if change.parent.is_some() { "node.move" } else { "node.rename" }, Some(node.id), "success").await?;
    ok(updated.json(level))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch { ids: Vec<Uuid>, parent: Option<String> }

fn batch(ids: &[Uuid]) -> Result<(), Fault> {
    let mut unique = ids.to_vec();
    unique.sort();
    unique.dedup();
    if ids.is_empty() || ids.len() > MAX_BATCH || unique.len() != ids.len() { return Err(INVALID) }
    Ok(())
}

/// Move several items; all or nothing.
pub async fn move_nodes(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Batch = body(&headers, &bytes)?;
    batch(&request.ids)?;
    let parent = destination(request.parent.as_deref().ok_or(INVALID)?)?;
    let mut tx = app.db.begin().await?;
    for id in &request.ids {
        let (node, level) = access(&mut tx, &who, *id).await?;
        if level < Level::Editor { return Err(FORBIDDEN) }
        relocate(&mut tx, &who, &node, parent, &node.name.clone()).await?;
    }
    tx.commit().await?;
    audit(&app.db, &who, "node.move", None, &request.ids.len().to_string()).await?;
    ok(json!({"moved": request.ids}))
}

type CopyRow = (Uuid, Option<Uuid>, String, String, Option<Uuid>, i64, String, i32,
    Option<String>, Option<String>, Option<i64>, Option<String>, Option<String>);

/// Copy readable files and folders into a folder the member can add to. Content is copied object by object
/// inside the organization's namespace before metadata is committed; the destination's owner is charged.
pub async fn copy_nodes(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Batch = body(&headers, &bytes)?;
    batch(&request.ids)?;
    let parent = destination(request.parent.as_deref().ok_or(INVALID)?)?;
    let top = copy_as(&app, &who, &request.ids, parent, None).await?;
    ok(json!({"copied": top}))
}

/// Copy IDS into PARENT; returns the new top-level items. A top-level copy is numbered when its name is taken, or,
/// with NAME (WebDAV COPY of one item), takes exactly that name and fails with `NAME_TAKEN` when it is taken.
pub async fn copy_as(app: &App, who: &Actor, ids: &[Uuid], parent: Option<Uuid>, name: Option<&str>) -> Result<Vec<Uuid>, Fault> {
    let owner = {
        let mut conn = app.db.acquire().await?;
        for id in ids {
            let (node, _) = access(&mut conn, who, *id).await?;
            if node.trashed_at.is_some() { return Err(MISSING) }
            if node.kind == "folder" && inside(&mut conn, node.id, parent).await? {
                return Err(Fault(StatusCode::BAD_REQUEST, "INVALID_MOVE", "A folder cannot be copied into itself."));
            }
        }
        writable_folder(&mut conn, who, parent).await?
    };
    let rows: Vec<CopyRow> = sqlx::query_as("WITH RECURSIVE tree(id, depth) AS (
            SELECT id, 0 FROM node WHERE organization=$1 AND id = ANY($2) AND trashed_at IS NULL
            UNION ALL SELECT n.id, tree.depth + 1 FROM node n JOIN tree ON n.parent = tree.id WHERE n.trashed_at IS NULL AND tree.depth < 256)
        SELECT n.id, n.parent, n.kind, n.name, n.blob, n.size, n.content_type, t.depth,
            n.target_provider, n.target_id, n.target_revision, n.source_provider, n.source_label FROM tree t JOIN node n ON n.id = t.id ORDER BY t.depth, n.id")
        .bind(&who.organization).bind(ids).fetch_all(&app.db).await?;
    if rows.len() as i64 > MAX_COPY_NODES {
        return Err(Fault(StatusCode::BAD_REQUEST, "COPY_TOO_LARGE", "Copy at most 2,000 items at a time."));
    }
    let total: i64 = rows.iter().map(|r| r.5).sum();
    // The destination's store: content copied into or out of an external folder moves between stores.
    let store = crate::external::store_of(app, &who.organization, owner).await?;
    crate::transfer::reserve(app, &who.organization, owner, total).await?;
    let mut copies = std::collections::HashMap::new();
    let result: Result<(), Fault> = async {
        for row in rows.iter().filter(|r| r.4.is_some()) {
            let source = row.4.unwrap_or_default();
            let target = Uuid::new_v4();
            sqlx::query_scalar::<_, Uuid>("INSERT INTO blob (id,organization,owner,size,chunk_size,chunks,checksum,state,store)
                SELECT $2,organization,$3,size,chunk_size,chunks,checksum,'uploading',$4 FROM blob WHERE id=$1 AND state='ready' RETURNING id")
                .bind(source).bind(target).bind(owner).bind(&store).fetch_optional(&app.db).await?.ok_or(MISSING)?;
            let layout = crate::transfer::copy_content(app, &who.organization, source, target, store.as_deref()).await?;
            sqlx::query("UPDATE blob SET layout=$2 WHERE id=$1").bind(target).bind(layout).execute(&app.db).await?;
            sqlx::query("INSERT INTO chunk (blob,seq,size,sha256) SELECT $2,seq,size,sha256 FROM chunk WHERE blob=$1")
                .bind(source).bind(target).execute(&app.db).await?;
            copies.insert(row.0, target);
        }
        Ok(())
    }.await;
    if let Err(error) = result {
        crate::transfer::release(app, &who.organization, owner, total).await?;
        return Err(error);
    }
    let mut tx = app.db.begin().await?;
    writable_folder(&mut tx, who, parent).await?;
    let mut mapped = std::collections::HashMap::new();
    let mut top = Vec::new();
    for row in &rows {
        let id = Uuid::new_v4();
        let (target_parent, name) = if row.7 == 0 {
            let numbered = free_name(&mut tx, &who.organization, owner, parent, name.unwrap_or(row.3.as_str()), name.is_none()).await;
            if numbered.is_err() { crate::transfer::release(app, &who.organization, owner, total).await?; }
            (parent, numbered?)
        } else {
            (Some(*mapped.get(&row.1.unwrap_or_default()).ok_or(MISSING)?), row.3.clone())
        };
        let blob = copies.get(&row.0).copied();
        sqlx::query("INSERT INTO node (organization,owner,id,parent,kind,name,name_key,blob,size,content_type,
                target_provider,target_id,target_revision,source_provider,source_label) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)")
            .bind(&who.organization).bind(owner).bind(id).bind(target_parent).bind(&row.2).bind(&name).bind(key(&name))
            .bind(blob).bind(row.5).bind(&row.6).bind(&row.8).bind(&row.9).bind(row.10).bind(&row.11).bind(&row.12).execute(&mut *tx).await?;
        if let Some(blob) = blob {
            sqlx::query("UPDATE blob SET state='ready' WHERE id=$1").bind(blob).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO revision (node,number,blob,size,content_type,created_by) VALUES ($1,1,$2,$3,$4,$5)")
                .bind(id).bind(blob).bind(row.5).bind(&row.6).bind(who.id).execute(&mut *tx).await?;
        }
        mapped.insert(row.0, id);
        if row.7 == 0 { top.push(id) }
    }
    sqlx::query("UPDATE usage SET reserved=greatest(reserved-$3,0) WHERE organization=$1 AND owner=$2")
        .bind(&who.organization).bind(owner).bind(total).execute(&mut *tx).await?;
    tx.commit().await?;
    audit(&app.db, who, "node.copy", None, &rows.len().to_string()).await?;
    Ok(top)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ids { ids: Vec<Uuid> }

/// Move items and their contents to their owner's trash.
pub async fn trash(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Ids = body(&headers, &bytes)?;
    batch(&request.ids)?;
    let mut tx = app.db.begin().await?;
    for id in &request.ids { trash_one(&mut tx, &who, *id).await?; }
    tx.commit().await?;
    audit(&app.db, &who, "node.trash", None, &request.ids.len().to_string()).await?;
    ok(json!({"trashed": request.ids}))
}

/// Move one item and its contents to its owner's trash as a single trash entry (the web application and WebDAV).
pub(crate) async fn trash_one(tx: &mut PgConnection, who: &Actor, id: Uuid) -> Result<(), Fault> {
    let (node, _) = access(tx, who, id).await?;
    if node.trashed_at.is_some() { return Err(MISSING) }
    if !can_detach(tx, who, &node).await? { return Err(FORBIDDEN) }
    if node.external { return Err(NO_TRASH) }
    sqlx::query("WITH RECURSIVE tree(id, depth) AS (SELECT $1::uuid, 0 UNION ALL
            SELECT n.id, tree.depth + 1 FROM node n JOIN tree ON n.parent = tree.id WHERE n.trashed_at IS NULL AND tree.depth < 256)
        UPDATE node SET trashed_at=clock_timestamp(), trash_root=$1 WHERE id IN (SELECT id FROM tree)")
        .bind(node.id).execute(&mut *tx).await?;
    Ok(())
}

async fn owned(conn: &mut PgConnection, who: &Actor, id: Uuid) -> Result<Node, Fault> {
    let (node, level) = access(conn, who, id).await?;
    if level != Level::Owner { return Err(MISSING) }
    Ok(node)
}

/// Restore trashed items to their folder, or to My files when that folder is gone or trashed.
pub async fn restore(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Ids = body(&headers, &bytes)?;
    batch(&request.ids)?;
    let mut tx = app.db.begin().await?;
    let mut restored = Vec::new();
    for id in &request.ids {
        let node = owned(&mut tx, &who, *id).await?;
        let root: Option<Uuid> = sqlx::query_scalar("SELECT trash_root FROM node WHERE id=$1 FOR UPDATE")
            .bind(node.id).fetch_optional(&mut *tx).await?.flatten();
        if root != Some(node.id) { return Err(MISSING) }
        let parent_live = match node.parent {
            Some(parent) => sqlx::query_scalar::<_, bool>("SELECT trashed_at IS NULL FROM node WHERE id=$1").bind(parent).fetch_one(&mut *tx).await?,
            None => true,
        };
        let parent = if parent_live { node.parent } else { None };
        let name = free_name(&mut tx, &who.organization, who.id, parent, &node.name, true).await?;
        sqlx::query("UPDATE node SET trashed_at=NULL, trash_root=NULL WHERE trash_root=$1").bind(node.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE node SET parent=$2, name=$3, name_key=$4, revision=revision+1 WHERE id=$1")
            .bind(node.id).bind(parent).bind(&name).bind(key(&name)).execute(&mut *tx).await?;
        restored.push(json!({"id": node.id, "parent": parent, "name": name}));
    }
    tx.commit().await?;
    audit(&app.db, &who, "node.restore", None, &request.ids.len().to_string()).await?;
    ok(json!({"restored": restored}))
}

/// Permanently delete a trashed subtree. Every revision's content and partial uploads into it are queued for removal.
pub async fn purge(conn: &mut PgConnection, organization: &str, owner: Uuid, id: Uuid) -> Result<(), Fault> {
    sqlx::query("WITH RECURSIVE tree(id, depth) AS (SELECT $1::uuid, 0 UNION ALL
            SELECT n.id, tree.depth + 1 FROM node n JOIN tree ON n.parent = tree.id WHERE tree.depth < 256)
        UPDATE blob SET state='deleting' WHERE id IN (SELECT r.blob FROM revision r JOIN tree ON r.node = tree.id) AND state='ready'")
        .bind(id).execute(&mut *conn).await?;
    let pending: Option<i64> = sqlx::query_scalar("WITH RECURSIVE tree(id, depth) AS (SELECT $1::uuid, 0 UNION ALL
            SELECT n.id, tree.depth + 1 FROM node n JOIN tree ON n.parent = tree.id WHERE tree.depth < 256),
        ended AS (DELETE FROM upload WHERE parent IN (SELECT id FROM tree) OR replace IN (SELECT id FROM tree) RETURNING blob, size),
        queued AS (UPDATE blob SET state='deleting' WHERE id IN (SELECT blob FROM ended))
        SELECT sum(size)::int8 FROM ended").bind(id).fetch_one(&mut *conn).await?;
    sqlx::query("DELETE FROM node WHERE id=$1").bind(id).execute(&mut *conn).await?;
    sqlx::query("UPDATE usage SET reserved=greatest(reserved-$3,0) WHERE organization=$1 AND owner=$2")
        .bind(organization).bind(owner).bind(pending.unwrap_or(0)).execute(&mut *conn).await?;
    Ok(())
}

pub async fn delete(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Ids = body(&headers, &bytes)?;
    batch(&request.ids)?;
    let mut tx = app.db.begin().await?;
    for id in &request.ids {
        // An item in an external folder has no trash (PRD 0048): whoever may detach it deletes it permanently.
        if let Ok((node, _)) = access(&mut tx, &who, *id).await && node.external && node.trashed_at.is_none() {
            if !can_detach(&mut tx, &who, &node).await? { return Err(FORBIDDEN) }
            purge(&mut tx, &who.organization, node.owner, node.id).await?;
            continue;
        }
        let root: Option<Option<Uuid>> = sqlx::query_scalar("SELECT trash_root FROM node WHERE organization=$1 AND owner=$2 AND id=$3 FOR UPDATE")
            .bind(&who.organization).bind(who.id).bind(id).fetch_optional(&mut *tx).await?;
        if root != Some(Some(*id)) {
            return Err(Fault(StatusCode::CONFLICT, "NOT_IN_TRASH", "Move items to the trash before deleting them permanently."));
        }
        purge(&mut tx, &who.organization, who.id, *id).await?;
    }
    tx.commit().await?;
    audit(&app.db, &who, "node.delete", None, &request.ids.len().to_string()).await?;
    ok(json!({"deleted": request.ids}))
}

pub async fn empty_trash(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    let roots: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM node WHERE organization=$1 AND owner=$2 AND id=trash_root ORDER BY id FOR UPDATE")
        .bind(&who.organization).bind(who.id).fetch_all(&mut *tx).await?;
    for id in &roots { purge(&mut tx, &who.organization, who.id, *id).await?; }
    tx.commit().await?;
    audit(&app.db, &who, "trash.empty", None, &roots.len().to_string()).await?;
    ok(json!({"deleted": roots.len()}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page { after: Option<String>, limit: Option<i64> }

/// Items in the member's own trash, newest first, with when they will be removed automatically.
pub async fn trash_list(State(app): State<Arc<App>>, headers: HeaderMap, Query(page): Query<Page>) -> Reply {
    let who = actor(&app, &headers).await?;
    let limit = page.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) { return Err(INVALID) }
    let after = page.after.as_deref().map(decode).transpose()?;
    let mut items: Vec<Node> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM node n WHERE n.organization=$1 AND n.owner=$2 AND n.id=n.trash_root
        AND ($3::timestamptz IS NULL OR (n.trashed_at, n.id) < ($3, $4)) ORDER BY n.trashed_at DESC, n.id DESC LIMIT $5"))
        .bind(&who.organization).bind(who.id)
        .bind(after.as_ref().map(|c| chrono::DateTime::parse_from_rfc3339(&c.v).map(|d| d.to_utc())).transpose().map_err(|_| INVALID)?)
        .bind(after.as_ref().map(|c| c.id).unwrap_or_default()).bind(limit + 1).fetch_all(&app.db).await?;
    let next = (items.len() as i64 > limit).then(|| {
        items.truncate(limit as usize);
        items.last().map(|n| encode(&Cursor { r: 0, v: n.trashed_at.unwrap_or_default().to_rfc3339(), id: n.id }))
    }).flatten();
    let days = retention(&app.db, &who.organization, who.id).await?.0;
    ok(json!({"items": items.iter().map(|n| n.json(Level::Owner)).collect::<Vec<_>>(), "nextCursor": next, "retentionDays": days}))
}

/// Keep only nodes the member can still read, with their access.
async fn visible(app: &App, who: &Actor, nodes: Vec<Node>) -> Result<Vec<Value>, Fault> {
    let mut conn = app.db.acquire().await?;
    let mut out = Vec::new();
    for node in nodes {
        if let Ok((node, level)) = access(&mut conn, who, node.id).await {
            if node.trashed_at.is_none() { out.push(node.json(level)) }
        }
    }
    Ok(out)
}

pub async fn favorites(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let items: Vec<Node> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM node n JOIN favorite f ON f.node=n.id AND f.organization=$1 AND f.actor=$2
        WHERE n.organization=$1 AND n.trashed_at IS NULL ORDER BY (n.kind<>'folder'), n.name_key, n.id LIMIT 500"))
        .bind(&who.organization).bind(who.id).fetch_all(&app.db).await?;
    ok(json!({"items": visible(&app, &who, items).await?}))
}

pub async fn favorite(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    let (node, _) = access(&mut *app.db.acquire().await?, &who, target.id).await?;
    if node.trashed_at.is_some() { return Err(MISSING) }
    sqlx::query("INSERT INTO favorite (organization,actor,node) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(&who.organization).bind(who.id).bind(node.id).execute(&app.db).await?;
    ok(json!({"favorite": true}))
}

pub async fn unfavorite(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    sqlx::query("DELETE FROM favorite WHERE organization=$1 AND actor=$2 AND node=$3")
        .bind(&who.organization).bind(who.id).bind(target.id).execute(&app.db).await?;
    ok(json!({"favorite": false}))
}

/// Files opened, uploaded or changed in the last 30 days that the member can still read.
pub async fn recent(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let items: Vec<Node> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM node n JOIN recent r ON r.node=n.id AND r.organization=$1 AND r.actor=$2
        WHERE n.organization=$1 AND n.trashed_at IS NULL AND n.kind='file' AND r.at > clock_timestamp() - interval '30 days'
        ORDER BY r.at DESC, n.id LIMIT 100")).bind(&who.organization).bind(who.id).fetch_all(&app.db).await?;
    ok(json!({"items": visible(&app, &who, items).await?}))
}

/// Items shared with the member directly or through a current group, showing only the topmost shared folder.
pub async fn shared(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let items: Vec<Node> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM node n WHERE n.organization=$1 AND n.owner<>$2 AND n.trashed_at IS NULL
        AND n.id IN (SELECT node FROM node_grant WHERE actor=$2 UNION SELECT node FROM node_group_grant WHERE organization=$1 AND group_id = ANY($3))
        ORDER BY (n.kind<>'folder'), n.name_key, n.id LIMIT 500")).bind(&who.organization).bind(who.id).bind(&who.groups).fetch_all(&app.db).await?;
    let mut conn = app.db.acquire().await?;
    let mut out = Vec::new();
    for node in items {
        let above = match node.parent { Some(parent) => access(&mut conn, &who, parent).await.is_ok(), None => false };
        if above { continue }
        if let Ok((node, level)) = access(&mut conn, &who, node.id).await { out.push(node.json(level)) }
    }
    ok(json!({"items": out}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search { q: String, after: Option<String>, limit: Option<i64> }

/// Name search across the member's own entries and everything shared with them, with each result's folder.
pub async fn search(State(app): State<Arc<App>>, headers: HeaderMap, Query(search): Query<Search>) -> Reply {
    let who = actor(&app, &headers).await?;
    let limit = search.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) { return Err(INVALID) }
    let kinds = ["folder", "file", "link"].map(String::from);
    let (found, next) = crate::resources::find(&app, &who, &search.q, &kinds, search.after.as_deref(), limit).await?;
    ok(json!({"items": found.iter().map(|(node, level, place)| {
        let mut value = node.json(*level);
        value["location"] = json!(place);
        value
    }).collect::<Vec<_>>(), "nextCursor": next}))
}

// ---- Sharing (owner only) ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Grant { grantee_id: Option<Uuid>, group_id: Option<String>, role: String }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revoke { id: Uuid, actor: Option<Uuid>, group: Option<String> }

pub(crate) async fn recipient_search(
    State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>, bytes: Bytes,
) -> Reply {
    let who = actor(&app, &headers).await?;
    let search: crate::sharing_directory::Search = body(&headers, &bytes)?;
    let node = owned(&mut *app.db.acquire().await?, &who, target.id).await?;
    if node.trashed_at.is_some() { return Err(MISSING); }
    ok(crate::sharing_directory::directory(&app,&who,&headers,node.id,
        json!({"kind":"search","query":search.query,"cursor":search.cursor})).await?)
}

pub async fn shares(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    let node = owned(&mut *app.db.acquire().await?, &who, target.id).await?;
    let people: Vec<(Uuid, String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as("SELECT actor, role, created_at FROM node_grant WHERE node=$1 ORDER BY created_at")
        .bind(node.id).fetch_all(&app.db).await?;
    let groups: Vec<(String, String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as("SELECT group_id, role, created_at FROM node_group_grant WHERE node=$1 ORDER BY created_at")
        .bind(node.id).fetch_all(&app.db).await?;
    let mut people: Vec<_> = people.iter().map(|(a,r,t)| json!({"actorId":a,"role":r,"createdAt":t})).collect();
    let mut groups: Vec<_> = groups.iter().map(|(g,r,t)| json!({"groupId":g,"role":r,"createdAt":t})).collect();
    crate::sharing_directory::labels(&app,&who,&headers,node.id,&mut people).await;
    crate::sharing_directory::labels(&app,&who,&headers,node.id,&mut groups).await;
    ok(json!({"people":people,"groups":groups}))
}

/// Share with one canonical account ID or one admitted group; the role is viewer or editor. Replaces an existing grant's role.
pub async fn share(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Grant = body(&headers, &bytes)?;
    if !matches!(request.role.as_str(), "viewer" | "editor") { return Err(INVALID) }
    let node = owned(&mut *app.db.acquire().await?, &who, target.id).await?;
    if node.trashed_at.is_some() { return Err(MISSING) }
    let count: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM node_grant WHERE node=$1) + (SELECT count(*) FROM node_group_grant WHERE node=$1)")
        .bind(node.id).fetch_one(&app.db).await?;
    let limited = Fault(StatusCode::CONFLICT, "TOO_MANY_GRANTS", "This item has reached its sharing limit.");
    let recipient = match (request.grantee_id, request.group_id.as_deref()) {
        (Some(id), None) if id == who.id => return Err(INVALID),
        (Some(id), None) => json!({"kind":"account","id":id}),
        (None, Some(id)) => json!({"kind":"group","id":id}),
        _ => return Err(INVALID),
    };
    let decision = crate::sharing_directory::directory(&app,&who,&headers,node.id,
        json!({"kind":"validate","recipient":recipient})).await?;
    if decision["eligible"] != true { return Err(crate::DENIED); }
    match (request.grantee_id, request.group_id) {
        (Some(grantee), None) => {
            if grantee == who.id { return Err(INVALID) }
            if count >= MAX_GRANTS { return Err(limited) }
            sqlx::query("INSERT INTO node_grant (node,actor,role) VALUES ($1,$2,$3) ON CONFLICT (node,actor) DO UPDATE SET role=excluded.role")
                .bind(node.id).bind(grantee).bind(&request.role).execute(&app.db).await?;
        }
        (None, Some(group)) => {
            if group.is_empty() || group.len() > 128 || group.chars().any(|c| c.is_control() || c.is_whitespace()) { return Err(INVALID) }
            let known: Vec<String> = sqlx::query_scalar("SELECT DISTINCT group_id FROM node_group_grant WHERE organization=$1")
                .bind(&who.organization).fetch_all(&app.db).await?;
            if !known.contains(&group) && known.len() as i64 >= crate::groups::MAX_GROUPS { return Err(limited) }
            if count >= MAX_GRANTS { return Err(limited) }
            // Only groups the operator admitted for Files can receive grants.
            match crate::groups::check(&app, &who.organization, &crate::route_resource(&who.organization), crate::bearer(&headers)?, std::slice::from_ref(&group)).await {
                crate::groups::Outcome::Matched(_) => {}
                crate::groups::Outcome::NotAdmitted => return Err(Fault(StatusCode::FORBIDDEN, "GROUP_NOT_ADMITTED", "This group cannot be used for sharing.")),
                crate::groups::Outcome::Unavailable => return Err(Fault(StatusCode::SERVICE_UNAVAILABLE, "GROUP_SHARING_UNAVAILABLE", "Group sharing is temporarily unavailable.")),
            }
            sqlx::query("INSERT INTO node_group_grant (node,organization,group_id,role) VALUES ($1,$2,$3,$4) ON CONFLICT (node,group_id) DO UPDATE SET role=excluded.role")
                .bind(node.id).bind(&who.organization).bind(&group).bind(&request.role).execute(&app.db).await?;
        }
        _ => return Err(INVALID),
    }
    audit(&app.db, &who, "node.share", Some(node.id), "success").await?;
    shares(State(app), headers, Query(Target { id: target.id })).await
}

/// Withdraw a grant; the next request by the former grantee is denied.
pub async fn unshare(State(app): State<Arc<App>>, headers: HeaderMap, Query(revoke): Query<Revoke>) -> Reply {
    let who = actor(&app, &headers).await?;
    let node = owned(&mut *app.db.acquire().await?, &who, revoke.id).await?;
    match (revoke.actor, revoke.group.as_deref()) {
        (Some(actor), None) => { sqlx::query("DELETE FROM node_grant WHERE node=$1 AND actor=$2").bind(node.id).bind(actor).execute(&app.db).await?; }
        (None, Some(group)) => { sqlx::query("DELETE FROM node_group_grant WHERE node=$1 AND group_id=$2").bind(node.id).bind(group).execute(&app.db).await?; }
        _ => return Err(INVALID),
    }
    audit(&app.db, &who, "node.unshare", Some(node.id), "success").await?;
    ok(json!({"withdrawn": true}))
}

// ---- Revisions ----

pub async fn revisions(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    let (node, level) = access(&mut *app.db.acquire().await?, &who, target.id).await?;
    if node.kind != "file" { return Err(INVALID) }
    let rows: Vec<(i32, i64, String, Uuid, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT number, size, content_type, created_by, created_at FROM revision WHERE node=$1 ORDER BY number DESC")
        .bind(node.id).fetch_all(&app.db).await?;
    let newest = rows.first().map(|r| r.0);
    let items: Vec<Value> = rows.iter().map(|(number, size, content_type, by, at)| json!({
        "number": number, "size": size, "contentType": content_type, "createdAt": at, "byMe": *by == who.id, "current": Some(*number) == newest,
    })).collect();
    ok(json!({"node": node.json(level), "items": items}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionTarget { id: Uuid, number: i32 }

/// Make an earlier revision current by adding it as the newest revision.
pub async fn restore_revision(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<RevisionTarget>) -> Reply {
    let who = actor(&app, &headers).await?;
    let expected = if_match(&headers)?;
    let mut tx = app.db.begin().await?;
    let (node, level) = access(&mut tx, &who, target.id).await?;
    if level < Level::Editor { return Err(FORBIDDEN) }
    if node.kind != "file" || node.trashed_at.is_some() { return Err(MISSING) }
    if node.revision != expected { return Err(STALE) }
    let (blob, size, content_type): (Uuid, i64, String) = sqlx::query_as("SELECT blob, size, content_type FROM revision WHERE node=$1 AND number=$2")
        .bind(node.id).bind(target.number).fetch_optional(&mut *tx).await?.ok_or(MISSING)?;
    add_revision(&mut tx, node.id, blob, size, &content_type, who.id).await?;
    let (updated, level) = access(&mut tx, &who, node.id).await?;
    tx.commit().await?;
    audit(&app.db, &who, "revision.restore", Some(node.id), "success").await?;
    ok(updated.json(level))
}

/// Record a new current revision of a file.
pub async fn add_revision(conn: &mut PgConnection, node: Uuid, blob: Uuid, size: i64, content_type: &str, by: Uuid) -> Result<(), Fault> {
    sqlx::query("INSERT INTO revision (node,number,blob,size,content_type,created_by)
        SELECT $1, coalesce(max(number),0)+1, $2, $3, $4, $5 FROM revision WHERE node=$1")
        .bind(node).bind(blob).bind(size).bind(content_type).bind(by).execute(&mut *conn).await?;
    sqlx::query("UPDATE node SET blob=$2, size=$3, content_type=$4, revision=revision+1, updated_at=clock_timestamp() WHERE id=$1")
        .bind(node).bind(blob).bind(size).bind(content_type).execute(&mut *conn).await?;
    Ok(())
}

// ---- Retention ----

/// (trash days, revisions kept, optional revision age in days) for an owner.
pub async fn retention(db: &sqlx::PgPool, organization: &str, owner: Uuid) -> Result<(i32, i32, Option<i32>), Fault> {
    Ok(sqlx::query_as("SELECT trash_days, keep_revisions, revision_days FROM retention WHERE organization=$1 AND actor=$2")
        .bind(organization).bind(owner).fetch_optional(db).await?.unwrap_or((30, 25, None)))
}

pub async fn settings(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let (trash_days, keep_revisions, revision_days) = retention(&app.db, &who.organization, who.id).await?;
    ok(json!({"trashDays": trash_days, "keepRevisions": keep_revisions, "revisionDays": revision_days}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings { trash_days: i32, keep_revisions: i32, revision_days: Option<i32> }

pub async fn save_settings(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Settings = body(&headers, &bytes)?;
    if !(1..=365).contains(&request.trash_days) || !(1..=100).contains(&request.keep_revisions)
        || request.revision_days.is_some_and(|d| !(1..=3650).contains(&d)) { return Err(INVALID) }
    sqlx::query("INSERT INTO retention (organization,actor,trash_days,keep_revisions,revision_days) VALUES ($1,$2,$3,$4,$5)
        ON CONFLICT (organization,actor) DO UPDATE SET trash_days=excluded.trash_days, keep_revisions=excluded.keep_revisions, revision_days=excluded.revision_days")
        .bind(&who.organization).bind(who.id).bind(request.trash_days).bind(request.keep_revisions).bind(request.revision_days)
        .execute(&app.db).await?;
    audit(&app.db, &who, "settings.retention", None, "success").await?;
    settings(State(app), headers).await
}

/// Background: remove trash past each owner's retention, and revisions beyond each owner's limits.
pub async fn apply_retention(app: &App) -> Result<(), Fault> {
    let due: Vec<(String, Uuid, Uuid)> = sqlx::query_as("SELECT n.organization, n.owner, n.id FROM node n
        LEFT JOIN retention r ON r.organization=n.organization AND r.actor=n.owner
        WHERE n.id=n.trash_root AND n.trashed_at < clock_timestamp() - make_interval(days => coalesce(r.trash_days, 30)) LIMIT 200")
        .fetch_all(&app.db).await?;
    for (organization, owner, id) in due {
        let mut tx = app.db.begin().await?;
        // The scan is only a candidate list. A restore or retention change can commit
        // while we wait for this root. Read the policy in a fresh statement after locking.
        let locked: Option<Uuid> = sqlx::query_scalar("SELECT id FROM node
            WHERE organization=$1 AND owner=$2 AND id=$3 AND trash_root=id FOR UPDATE")
            .bind(&organization).bind(owner).bind(id).fetch_optional(&mut *tx).await?;
        if locked.is_some() {
            let expired: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM node n
                LEFT JOIN retention r ON r.organization=n.organization AND r.actor=n.owner
                WHERE n.id=$1 AND n.trashed_at < clock_timestamp() - make_interval(days => coalesce(r.trash_days, 30)))")
                .bind(id).fetch_one(&mut *tx).await?;
            if expired { purge(&mut tx, &organization, owner, id).await?; }
        }
        tx.commit().await?;
    }
    // Revisions beyond the newest N, or older than the optional age; the newest revision always stays.
    let mut tx = app.db.begin().await?;
    let expired: Vec<Uuid> = sqlx::query_scalar("WITH ranked AS (
            SELECT r.node, r.number, row_number() OVER (PARTITION BY r.node ORDER BY r.number DESC) AS position, r.created_at,
                coalesce(p.keep_revisions, 25) AS keep, p.revision_days
            FROM revision r JOIN node n ON n.id = r.node LEFT JOIN retention p ON p.organization=n.organization AND p.actor=n.owner)
        DELETE FROM revision r USING ranked x WHERE r.node=x.node AND r.number=x.number AND x.position > 1
            AND (x.position > x.keep OR (x.revision_days IS NOT NULL AND x.created_at < clock_timestamp() - make_interval(days => x.revision_days)))
        RETURNING r.blob").fetch_all(&mut *tx).await?;
    // Content no remaining revision or file uses is queued for removal.
    sqlx::query("UPDATE blob b SET state='deleting' WHERE b.id = ANY($1) AND b.state='ready'
        AND NOT EXISTS (SELECT FROM revision r WHERE r.blob=b.id) AND NOT EXISTS (SELECT FROM node n WHERE n.blob=b.id)")
        .bind(&expired).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_numbering() {
        for bad in ["", " ", ".", "..", "a/b", "a\\b", "x\u{0}", "tab\there", &"x".repeat(256)] { assert!(valid_name(bad).is_err(), "{bad:?}") }
        assert_eq!(valid_name("  Report.pdf ").unwrap(), "Report.pdf");
        assert_eq!(numbered("Report.pdf", 2), "Report (2).pdf");
        assert_eq!(numbered(".bashrc", 1), ".bashrc (1)");
        assert_eq!(numbered("Archive", 3), "Archive (3)");
        assert_eq!(destination("root").unwrap(), None);
        assert!(destination("../x").is_err());
        assert_eq!(preview("file", "image/png", 10), Some("image"));
        assert_eq!(preview("file", "image/png", 26 * 1024 * 1024), None);
        assert_eq!(preview("file", "image/svg+xml", 10), None);
        assert_eq!(preview("file", "text/plain", 10), Some("text"));
        assert_eq!(preview("file", "application/pdf", 10), Some("pdf"));
        assert_eq!(preview("file", "application/pdf", 26 * 1024 * 1024), None);
        assert_eq!(preview("file", "video/webm", 10), Some("video"));
        assert_eq!(preview("file", "audio/x-wav", 25 * 1024 * 1024), Some("audio"));
        assert_eq!(preview("file", "audio/x-wav", 25 * 1024 * 1024 + 1), None, "larger media download");
        assert_eq!(preview("file", "video/mp4", 26 * 1024 * 1024), None);
        assert_eq!(preview("folder", "", 0), None);
        assert!(Level::Owner > Level::Editor && Level::Editor > Level::Viewer);
        let cursor = Cursor { r: 1, v: "x".into(), id: Uuid::nil() };
        assert_eq!(decode(&encode(&cursor)).unwrap().v, "x");
        assert!(decode("%%%").is_err());
    }
}
