//! Chunked resumable uploads, quota reservations and streaming downloads (prds/files-native.md, transfer design).

use std::sync::Arc;
use axum::{body::{Body, Bytes}, extract::State, http::{HeaderMap, StatusCode, header}, response::{IntoResponse, Response}};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use crate::{Query, App, Actor, Fault, INVALID, MISSING, QUOTA, Reply, actor, audit, body, created, fair::Place, nodes, ok, store::CHUNK};

const MAX_FILE: i64 = 1 << 40;

pub fn chunk_count(size: i64) -> i64 { (size + CHUNK as i64 - 1) / CHUNK as i64 }
const MAX_ACTIVE_UPLOADS: i64 = 64;
const CORRUPT: Fault = Fault(StatusCode::BAD_GATEWAY, "CONTENT_CORRUPT", "Stored content failed its integrity check.");

/// Stored bytes (every retained revision's content, counted once), active reservations and the effective quota.
/// An external folder (PRD 0048) is its own owner, limited by the quota its administrator set.
pub async fn standing(conn: &mut sqlx::PgConnection, organization: &str, owner: Uuid, default: i64) -> Result<(i64, i64, i64), Fault> {
    let (used, reserved, member, external) = totals(conn, organization, owner).await?;
    let quota = match external {
        Some(bytes) => member.unwrap_or(bytes),
        None => crate::retention::limits::load(conn, organization).await?.quota(default, member)?,
    };
    Ok((used, reserved, quota))
}

pub(crate) async fn totals(conn: &mut sqlx::PgConnection, organization: &str, owner: Uuid)
    -> Result<(i64, i64, Option<i64>, Option<i64>), Fault> {
    Ok(sqlx::query_as(
        "SELECT (SELECT coalesce(sum(size),0)::int8 FROM blob WHERE organization=$1 AND owner=$2 AND state='ready' AND purpose='content'),
            coalesce((SELECT reserved FROM usage WHERE organization=$1 AND owner=$2), 0),
            (SELECT bytes FROM quota WHERE organization=$1 AND owner=$2),
            (SELECT quota_bytes FROM external_folder WHERE organization=$1 AND id=$2)")
        .bind(organization).bind(owner).fetch_one(conn).await?)
}

/// Reserve quota on `owner` for content about to be stored.
async fn reserve(tx: &mut sqlx::PgConnection, app: &App, organization: &str, owner: Uuid, bytes: i64) -> Result<(), Fault> {
    sqlx::query("INSERT INTO usage (organization,owner) VALUES ($1,$2) ON CONFLICT DO NOTHING")
        .bind(organization).bind(owner).execute(&mut *tx).await?;
    sqlx::query("SELECT 1 FROM usage WHERE organization=$1 AND owner=$2 FOR UPDATE").bind(organization).bind(owner).execute(&mut *tx).await?;
    let (used, reserved, quota) = standing(&mut *tx, organization, owner, app.quota).await?;
    if used.saturating_add(reserved).saturating_add(bytes) > quota { return Err(QUOTA) }
    sqlx::query("UPDATE usage SET reserved=reserved+$3, reserved_at=clock_timestamp() WHERE organization=$1 AND owner=$2")
        .bind(organization).bind(owner).bind(bytes).execute(&mut *tx).await?;
    Ok(())
}

/// Quota reserved for a copy. Unless the copy commits, dropping it (an error, or the client going away) releases it.
pub struct Reserved { db: sqlx::PgPool, organization: String, owner: Uuid, bytes: i64, pub committed: bool }

impl Reserved {
    pub async fn new(app: &App, organization: &str, owner: Uuid, bytes: i64) -> Result<Self, Fault> {
        let mut tx = app.db.begin().await?;
        reserve(&mut tx, app, organization, owner, bytes).await?;
        tx.commit().await?;
        Ok(Reserved { db: app.db.clone(), organization: organization.into(), owner, bytes, committed: false })
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if self.committed { return }
        let (db, organization, owner, bytes) = (self.db.clone(), std::mem::take(&mut self.organization), self.owner, self.bytes);
        tokio::spawn(async move {
            let released = sqlx::query("UPDATE usage SET reserved=greatest(reserved-$3,0) WHERE organization=$1 AND owner=$2")
                .bind(organization).bind(owner).bind(bytes).execute(&db).await;
            if released.is_err() { eprintln!("files: the reservation of an unfinished copy is left to the reconciler") }
        });
    }
}

pub async fn usage(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let (used, reserved, quota) = standing(&mut *app.db.acquire().await?, &who.organization, who.id, app.quota).await?;
    ok(json!({"used": used, "reserved": reserved, "quota": quota}))
}

/// Content type from magic bytes, or a text type for UTF-8 content. Never the browser's claim.
pub fn sniff(first: &[u8], name: &str) -> String {
    if let Some(kind) = infer::get(first) { return kind.mime_type().to_owned() }
    let text = match std::str::from_utf8(first) {
        Ok(_) => true,
        // A multi-byte character may be cut at the chunk boundary.
        Err(error) => error.error_len().is_none() && first.len() - error.valid_up_to() < 4,
    };
    if !text || first.contains(&0) { return "application/octet-stream".into() }
    match name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).as_deref() {
        Some("md" | "markdown") => "text/markdown", Some("csv") => "text/csv", Some("json") => "application/json",
        _ => "text/plain",
    }.into()
}

#[derive(sqlx::FromRow)]
struct Upload { id: Uuid, owner: Uuid, parent: Option<Uuid>, replace: Option<Uuid>, name: String, size: i64, blob: Uuid, received: i64, content_type: String,
    source_provider: Option<String>, source_label: Option<String>, store: Option<String> }

impl Upload {
    fn json(&self) -> serde_json::Value {
        json!({"id": self.id, "parent": self.parent, "replace": self.replace, "name": self.name, "size": self.size,
            "received": self.received, "chunkSize": CHUNK})
    }
}

const UPLOAD: &str = "id, owner, parent, replace, name, size, blob, received, content_type, source_provider, source_label,
    (SELECT b.store FROM blob b WHERE b.id = upload.blob) AS store";

async fn upload(tx: &mut sqlx::PgConnection, who: &Actor, id: Uuid) -> Result<Upload, Fault> {
    sqlx::query_as(&format!("SELECT {UPLOAD} FROM upload
        WHERE id=$1 AND organization=$2 AND actor=$3 AND origin='browser' AND expires_at > clock_timestamp() FOR UPDATE"))
        .bind(id).bind(&who.organization).bind(who.id).fetch_optional(&mut *tx).await?.ok_or(MISSING)
}

/// The member's active uploads, so a reloaded browser can resume them.
pub async fn uploads(State(app): State<Arc<App>>, headers: HeaderMap) -> Reply {
    let who = actor(&app, &headers).await?;
    let rows: Vec<Upload> = sqlx::query_as(&format!("SELECT {UPLOAD} FROM upload
        WHERE organization=$1 AND actor=$2 AND origin='browser' AND expires_at > clock_timestamp() ORDER BY created_at"))
        .bind(&who.organization).bind(who.id).fetch_all(&app.db).await?;
    ok(json!({"items": rows.iter().map(Upload::json).collect::<Vec<_>>()}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Begin { parent: String, name: String, size: i64, replace: Option<Uuid>, source: Option<nodes::Source> }

pub async fn begin(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Begin = body(&headers, &bytes)?;
    let mut parent = nodes::destination(&request.parent)?;
    let name = nodes::valid_name(&request.name)?;
    let (source_provider, source_label) = nodes::valid_source(request.source)?;
    if !(0..=MAX_FILE).contains(&request.size) { return Err(Fault(StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE", "This file is larger than Files allows.")) }
    let owner = {
        let mut conn = app.db.acquire().await?;
        let active: i64 = sqlx::query_scalar("SELECT count(*) FROM upload WHERE organization=$1 AND actor=$2")
            .bind(&who.organization).bind(who.id).fetch_one(&mut *conn).await?;
        if active >= MAX_ACTIVE_UPLOADS { return Err(Fault(StatusCode::TOO_MANY_REQUESTS, "TOO_MANY_UPLOADS", "Finish or cancel some uploads first.")) }
        match request.replace {
            // A new revision of a file the member can edit, charged to the file's owner.
            Some(id) => {
                let (node, level) = nodes::access(&mut conn, &who, id).await?;
                if node.kind != "file" || node.trashed_at.is_some() { return Err(MISSING) }
                if level < nodes::Level::Editor { return Err(Fault(StatusCode::FORBIDDEN, "PERMISSION_DENIED", "You do not have permission to change this item.")) }
                parent = node.parent;
                node.owner
            }
            None => nodes::writable_folder(&mut conn, &who, parent).await?,
        }
    };
    let store = crate::external::store_of(&app, &who.organization, owner).await?;
    let (id, blob) = (Uuid::new_v4(), Uuid::new_v4());
    let chunks = chunk_count(request.size) as i32;
    let mut tx = app.db.begin().await?;
    reserve(&mut tx, &app, &who.organization, owner, request.size).await?;
    sqlx::query("INSERT INTO blob (id,organization,owner,size,chunk_size,chunks,state,store) VALUES ($1,$2,$3,$4,$5,$6,'uploading',$7)")
        .bind(blob).bind(&who.organization).bind(owner).bind(request.size).bind(CHUNK as i32).bind(chunks).bind(&store).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO upload (id,organization,actor,owner,parent,replace,name,size,blob,expires_at,source_provider,source_label)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '24 hours',$10,$11)")
        .bind(id).bind(&who.organization).bind(who.id).bind(owner).bind(parent).bind(request.replace).bind(&name).bind(request.size).bind(blob)
        .bind(&source_provider).bind(&source_label).execute(&mut *tx).await?;
    let row = upload(&mut tx, &who, id).await?;
    tx.commit().await?;
    created(row.json())
}

/// Resolve a previous completion only for its uploader and through current node ACLs.
async fn completion(tx: &mut sqlx::PgConnection, who: &Actor, upload_id: Uuid)
    -> Result<(nodes::Node, nodes::Level, i64), Fault>
{
    let (node, bytes): (Uuid, i64) = sqlx::query_as(
        "SELECT node,bytes FROM upload_completion WHERE id=$1 AND organization=$2 AND actor=$3")
        .bind(upload_id).bind(&who.organization).bind(who.id)
        .fetch_optional(&mut *tx).await?.ok_or(MISSING)?;
    let (node, level) = nodes::access(tx, who, node).await?;
    if node.trashed_at.is_some() { return Err(MISSING) }
    Ok((node, level, bytes))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target { id: Uuid }

pub async fn status(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    let result = match upload(&mut tx, &who, target.id).await {
        Ok(row) => row.json(),
        Err(Fault(StatusCode::NOT_FOUND, _, _)) => {
            let (node, level, bytes) = completion(&mut tx, &who, target.id).await?;
            json!({"id":target.id,"parent":node.parent,"name":node.name,"size":bytes,
                "received":bytes,"chunkSize":CHUNK,"completed":node.json(level)})
        }
        Err(error) => return Err(error),
    };
    tx.commit().await?;
    ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part { id: Uuid, offset: i64, sha256: String }

fn digest_param(value: &str) -> Result<Vec<u8>, Fault> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) { return Err(INVALID) }
    (0..32).map(|i| u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).map_err(|_| INVALID)).collect()
}

/// A request body of exactly LENGTH bytes.
async fn received(place: &Place, body: &mut axum::body::BodyDataStream, length: usize) -> Result<Bytes, Fault> {
    let mut data = bytes::BytesMut::with_capacity(length);
    while let Some(part) = place.client(body.next()).await.ok_or(crate::UNAVAILABLE)? {
        let part = part.map_err(|_| ABORTED)?;
        place.moved(part.len());
        if data.len() + part.len() > length { return Err(INVALID) }
        data.extend_from_slice(&part);
    }
    if data.len() != length { return Err(INVALID) }
    Ok(data.freeze())
}

/// A response body in pieces, which SEND writes. Only a piece or two wait for a client that does not read.
pub fn pieces<F: Future<Output = Option<()>> + Send + 'static>(send: impl FnOnce(Pieces) -> F) -> Body {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sending = send(Pieces(sender.clone()));
    tokio::spawn(async move {
        // The connection then ends with an error, so an answer that is not complete never looks complete.
        if sending.await.is_none() { let _ = sender.send(Err(std::io::Error::other("content unavailable"))).await; }
    });
    Body::from_stream(futures::stream::poll_fn(move |context| receiver.poll_recv(context)))
}

pub struct Pieces(tokio::sync::mpsc::Sender<std::io::Result<Bytes>>);

impl Pieces {
    /// `None` ends the answer: the client is gone, or had the place for too long while others waited.
    pub async fn send(&self, place: &Place, piece: Bytes) -> Option<()> {
        let length = piece.len();
        place.client(self.0.send(Ok(piece))).await?.ok()?;
        place.moved(length);
        Some(())
    }
}

/// A verified chunk as JSON. It is encoded as the client reads it.
pub fn chunk_json(place: Place, seq: i32, chunks: i32, size: i64, data: Bytes) -> Reply {
    /// Encodes to 64 KiB without padding in between.
    const PIECE: usize = 48 * 1024;
    let head = format!("{{\"seq\":{seq},\"chunks\":{chunks},\"size\":{size},\"data\":\"");
    let length = head.len() + data.len().div_ceil(3) * 4 + 2;
    let body = pieces(move |to| async move {
        to.send(&place, head.into()).await?;
        for piece in data.chunks(PIECE) { to.send(&place, STANDARD.encode(piece).into()).await?; }
        to.send(&place, Bytes::from_static(b"\"}")).await
    });
    Ok(([(header::CONTENT_TYPE, "application/json"), (header::CONTENT_LENGTH, &length.to_string())], body).into_response())
}

/// Store the next chunk. The body is the raw chunk; its Content-Type is not interpreted.
pub async fn chunk(State(app): State<Arc<App>>, headers: HeaderMap, Query(part): Query<Part>, body: Body) -> Reply {
    let mut body = body.into_data_stream();
    let answer = store_next(&app, &headers, part, &mut body).await;
    if answer.is_err() && !oversized(&headers) {
        // The client may see a refusal only after it has sent everything. What it still sends is not kept.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let mut left = CHUNK;
            while let Some(Ok(data)) = body.next().await { left = left.saturating_sub(data.len()); if left == 0 { break } }
        }).await;
    }
    answer
}

fn oversized(headers: &HeaderMap) -> bool {
    crate::single(headers, "content-length").and_then(|value| value.parse().ok()).is_some_and(|length: usize| length > CHUNK)
}

async fn store_next(app: &App, headers: &HeaderMap, part: Part, body: &mut axum::body::BodyDataStream) -> Reply {
    let who = actor(app, headers).await?;
    let expected = digest_param(&part.sha256)?;
    if oversized(headers) {
        return Err(Fault(StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE", "A chunk of an upload is at most 4 MB."));
    }
    let size: i64 = sqlx::query_scalar("SELECT size FROM upload WHERE id=$1 AND organization=$2 AND actor=$3 AND origin='browser' AND expires_at > clock_timestamp()")
        .bind(part.id).bind(&who.organization).bind(who.id).fetch_optional(&app.db).await?.ok_or(MISSING)?;
    if part.offset % CHUNK as i64 != 0 || !(0..size).contains(&part.offset) { return Err(INVALID) }
    let seq = (part.offset / CHUNK as i64) as i32;
    let length = (size - part.offset).min(CHUNK as i64);
    // Nothing of the body is read before the member may send it and has a place for it.
    let place = app.buffers.place(&who).await.map_err(|_| crate::UNAVAILABLE)?;
    let data = received(&place, body, length as usize).await?;
    if Sha256::digest(&data).as_slice() != expected.as_slice() {
        return Err(Fault(StatusCode::UNPROCESSABLE_ENTITY, "CHECKSUM_MISMATCH", "The uploaded data did not match its checksum. Try again."));
    }
    // Taken before the database connection, which is held while the chunk is stored: half of the pool stays free.
    let _permit = app.transfers.acquire().await.map_err(|_| crate::UNAVAILABLE)?;
    let mut tx = app.db.begin().await?;
    let row = upload(&mut tx, &who, part.id).await?;
    if part.offset < row.received {
        // A repeated chunk (for example after a lost response) is acknowledged if identical.
        let stored: Option<Vec<u8>> = sqlx::query_scalar("SELECT sha256 FROM chunk WHERE blob=$1 AND seq=$2").bind(row.blob).bind(seq)
            .fetch_optional(&mut *tx).await?;
        if stored.as_deref() != Some(expected.as_slice()) { return Err(Fault(StatusCode::CONFLICT, "OFFSET_MISMATCH", "Resume from the reported offset.")) }
        return ok(json!({"received": row.received}));
    }
    if part.offset != row.received {
        return Err(Fault(StatusCode::CONFLICT, "OFFSET_MISMATCH", "Resume from the reported offset."));
    }
    let sniffed = (seq == 0).then(|| sniff(&data[..data.len().min(8192)], &row.name));
    app.store(row.store.as_deref())?.put(&who.organization, row.blob, seq, data).await?;
    sqlx::query("INSERT INTO chunk (blob,seq,size,sha256) VALUES ($1,$2,$3,$4)").bind(row.blob).bind(seq).bind(length as i32).bind(&expected)
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE upload SET received=received+$2, content_type=coalesce($3,content_type) WHERE id=$1")
        .bind(row.id).bind(length).bind(sniffed).execute(&mut *tx).await?;
    tx.commit().await?;
    ok(json!({"received": row.received + length}))
}

/// Commit a fully received upload as a new file (numbering the name if it is taken) or as the next revision of a file.
pub async fn complete(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    let row = match upload(&mut tx, &who, target.id).await {
        Ok(row) => row,
        Err(Fault(StatusCode::NOT_FOUND, _, _)) => {
            let (node, level, _) = completion(&mut tx, &who, target.id).await?;
            tx.commit().await?;
            return created(node.json(level));
        }
        Err(error) => return Err(error),
    };
    if row.received != row.size { return Err(Fault(StatusCode::CONFLICT, "UPLOAD_INCOMPLETE", "The upload has not finished.")) }
    let id = finish(&mut tx, &who, &row).await?;
    let (node, level) = nodes::access(&mut tx, &who, id).await?;
    tx.commit().await?;
    if nodes::touch(&app.db, &who, id).await.is_err() { eprintln!("files: recent-files update skipped for {id}") }
    created(node.json(level))
}

/// Commit a fully received upload, locked by the caller's transaction: the new file or revision, the released
/// reservation, the completion record and the audit record. The browser's completion and WebDAV PUT share it.
async fn finish(tx: &mut sqlx::PgConnection, who: &Actor, row: &Upload) -> Result<Uuid, Fault> {
    let digests: Vec<Vec<u8>> = sqlx::query_scalar("SELECT sha256 FROM chunk WHERE blob=$1 ORDER BY seq").bind(row.blob).fetch_all(&mut *tx).await?;
    if digests.len() as i64 != chunk_count(row.size) { return Err(crate::UNAVAILABLE) }
    let checksum = digests.iter().fold(Sha256::new(), |mut hash, digest| { hash.update(digest); hash }).finalize().to_vec();
    let content_type = if row.size == 0 { "application/octet-stream".into() } else { row.content_type.clone() };
    sqlx::query("UPDATE blob SET state='ready', checksum=$2 WHERE id=$1").bind(row.blob).bind(&checksum).execute(&mut *tx).await?;
    let id = match row.replace {
        Some(id) => {
            // Access is checked again at commit: a withdrawn editor cannot finish a new revision.
            let (node, level) = nodes::access(&mut *tx, who, id).await?;
            if level < nodes::Level::Editor || node.trashed_at.is_some() { return Err(MISSING) }
            nodes::add_revision(&mut *tx, id, row.blob, row.size, &content_type, who.id).await?;
            id
        }
        None => {
            if nodes::writable_folder(&mut *tx, who, row.parent).await? != row.owner { return Err(MISSING) }
            let name = nodes::free_name(&mut *tx, &who.organization, row.owner, row.parent, &row.name, true).await?;
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO node (organization,owner,id,parent,kind,name,name_key,blob,size,content_type,source_provider,source_label)
                VALUES ($1,$2,$3,$4,'file',$5,$6,$7,$8,$9,$10,$11)")
                .bind(&who.organization).bind(row.owner).bind(id).bind(row.parent).bind(&name).bind(nodes::key(&name)).bind(row.blob)
                .bind(row.size).bind(&content_type).bind(&row.source_provider).bind(&row.source_label).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO revision (node,number,blob,size,content_type,created_by) VALUES ($1,1,$2,$3,$4,$5)")
                .bind(id).bind(row.blob).bind(row.size).bind(&content_type).bind(who.id).execute(&mut *tx).await?;
            id
        }
    };
    sqlx::query("UPDATE usage SET reserved=greatest(reserved-$3,0) WHERE organization=$1 AND owner=$2")
        .bind(&who.organization).bind(row.owner).bind(row.size).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO upload_completion(id,organization,actor,node,blob,bytes) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(row.id).bind(&who.organization).bind(who.id).bind(id).bind(row.blob).bind(row.size)
        .execute(&mut *tx).await?;
    sqlx::query("DELETE FROM upload WHERE id=$1").bind(row.id).execute(&mut *tx).await?;
    // Audit inside the transaction: once the file is committed the response must report success, or a client such
    // as Mail would discard and retry a save that already happened. Recent-files bookkeeping is best effort.
    audit(&mut *tx, who, if row.replace.is_some() { "file.revise" } else { "file.upload" }, Some(id), "success").await?;
    Ok(id)
}

pub async fn cancel(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Target>) -> Reply {
    let who = actor(&app, &headers).await?;
    let mut tx = app.db.begin().await?;
    let row = upload(&mut tx, &who, target.id).await?;
    sqlx::query("DELETE FROM upload WHERE id=$1").bind(row.id).execute(&mut *tx).await?;
    sqlx::query("UPDATE blob SET state='deleting' WHERE id=$1").bind(row.blob).execute(&mut *tx).await?;
    sqlx::query("UPDATE usage SET reserved=greatest(reserved-$3,0) WHERE organization=$1 AND owner=$2")
        .bind(&who.organization).bind(row.owner).bind(row.size).execute(&mut *tx).await?;
    tx.commit().await?;
    audit(&app.db, &who, "upload.cancel", Some(row.id), "success").await?;
    ok(json!({"cancelled": true}))
}

/// Content the member may read: (node, blob, size, chunks, checksum) of the current or a given revision.
async fn readable(app: &App, who: &Actor, id: Uuid, revision: Option<i32>) -> Result<(nodes::Node, Uuid, i64, i32, Vec<u8>), Fault> {
    let (node, _) = nodes::access(&mut *app.db.acquire().await?, who, id).await?;
    if node.kind != "file" || node.trashed_at.is_some() { return Err(MISSING) }
    let blob = match revision {
        None => node.blob.ok_or(MISSING)?,
        Some(number) => sqlx::query_scalar("SELECT blob FROM revision WHERE node=$1 AND number=$2").bind(node.id).bind(number)
            .fetch_optional(&app.db).await?.ok_or(MISSING)?,
    };
    let (size, chunks, checksum): (i64, i32, Option<Vec<u8>>) = sqlx::query_as("SELECT size, chunks, checksum FROM blob WHERE id=$1 AND state='ready'")
        .bind(blob).fetch_optional(&app.db).await?.ok_or(MISSING)?;
    Ok((node, blob, size, chunks, checksum.unwrap_or_default()))
}

/// Fetch one chunk and verify it against its recorded digest. A consolidated blob is read by range from its
/// complete object (PRD 0047 R2); a chunk removed by a consolidation that committed meanwhile is read again.
/// A backup can hold the database from before a consolidation and the storage from after it, or the reverse. What is
/// missing where the restored database expects it is then read from the other place, with the same check.
pub async fn verified(app: &App, organization: &str, blob: Uuid, seq: i32) -> Result<Bytes, Fault> {
    let (mut retried, mut restored) = (false, false);
    loop {
        let (digest, size, chunk_size, layout, store): (Vec<u8>, i32, i32, String, Option<String>) = sqlx::query_as(
            "SELECT c.sha256, c.size, b.chunk_size, b.layout, b.store FROM chunk c JOIN blob b ON b.id=c.blob WHERE c.blob=$1 AND c.seq=$2")
            .bind(blob).bind(seq).fetch_optional(&app.db).await?.ok_or(CORRUPT)?;
        let content = app.store(store.as_deref())?;
        let start = seq as u64 * chunk_size as u64;
        let end = start + size as u64;
        let read = if layout == "object" {
            content.get_range(organization, blob, start, end).await
        } else {
            content.get(organization, blob, seq).await
        };
        let data = match read {
            Err(object_store::Error::NotFound { .. }) if layout == "chunks" && !retried => { retried = true; continue }
            Err(object_store::Error::NotFound { .. }) if layout == "chunks" => content.get_range(organization, blob, start, end).await?,
            Err(object_store::Error::NotFound { .. }) => { restored = true; content.get(organization, blob, seq).await? }
            other => other?,
        };
        if data.len() != size as usize || Sha256::digest(&data).as_slice() != digest.as_slice() {
            eprintln!("files: integrity check failed for blob {blob} chunk {seq}");
            return Err(CORRUPT);
        }
        if restored {
            // Consolidation then finds the object missing, and writes it again from the chunks.
            sqlx::query("UPDATE blob SET stale_chunks=true WHERE id=$1 AND layout='object' AND state='ready' AND NOT stale_chunks")
                .bind(blob).execute(&app.db).await?;
        }
        return Ok(data);
    }
}

/// Copy a ready blob's content to a new blob in the store TARGET_STORE. Within one store the copy is server-side: its
/// complete object, or each chunk. Between stores (an external folder, PRD 0048), and for content that is not where
/// the database expects it (see `verified`), each verified chunk is written to the target as a chunk object, and
/// consolidation follows. Returns the layout written, which the caller records.
pub async fn copy_content(app: &App, organization: &str, source: Uuid, target: Uuid, target_store: Option<&str>) -> Result<&'static str, Fault> {
    let mut retried = false;
    loop {
        let (chunks, layout, store): (i32, String, Option<String>) = sqlx::query_as("SELECT chunks, layout, store FROM blob WHERE id=$1 AND state='ready'")
            .bind(source).fetch_optional(&app.db).await?.ok_or(MISSING)?;
        let content = app.store(store.as_deref())?;
        if store.as_deref() == target_store {
            let (written, copied) = if layout == "object" {
                ("object", content.copy_object(organization, source, target).await)
            } else {
                ("chunks", futures::stream::iter(0..chunks).map(|seq| content.copy(organization, source, target, seq))
                    .buffer_unordered(8).collect::<Vec<_>>().await.into_iter().collect::<Result<(), _>>())
            };
            match copied {
                Ok(()) => return Ok(written),
                // The source was consolidated meanwhile: copy its object instead.
                Err(object_store::Error::NotFound { .. }) if !retried => { retried = true; continue }
                Err(object_store::Error::NotFound { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let destination = app.store(target_store)?;
        for seq in 0..chunks {
            let data = verified(app, organization, source, seq).await?;
            let _permit = app.transfers.acquire().await.map_err(|_| crate::UNAVAILABLE)?;
            destination.put(organization, target, seq, data).await?;
        }
        return Ok("chunks");
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkTarget { id: Uuid, seq: i32, revision: Option<i32> }

/// One verified chunk as JSON, for the Shell module (its request helper accepts JSON responses only).
pub async fn download_chunk(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<ChunkTarget>) -> Reply {
    let who = actor(&app, &headers).await?;
    let (node, blob, size, chunks, _) = readable(&app, &who, target.id, target.revision).await?;
    if target.seq < 0 || target.seq >= chunks { return Err(INVALID) }
    let place = app.buffers.place(&who).await.map_err(|_| crate::UNAVAILABLE)?;
    let data = verified(&app, &who.organization, blob, target.seq).await?;
    if target.seq == 0 {
        nodes::touch(&app.db, &who, node.id).await?;
        // Previews, thumbnails and downloads of the web application look the same here. One record an hour is enough.
        sqlx::query("INSERT INTO files_audit (organization,actor,action,target,outcome) SELECT $1,$2,'file.read',$3,'success'
                WHERE NOT EXISTS (SELECT FROM files_audit WHERE organization=$1 AND actor=$2 AND action='file.read' AND target=$3
                    AND at > clock_timestamp() - interval '1 hour')")
            .bind(&who.organization).bind(who.id).bind(node.id).execute(&app.db).await?;
    }
    chunk_json(place, target.seq, chunks, size, data)
}

/// Parse a single `bytes=` range against `size`.
pub fn range(value: Option<&str>, size: i64) -> Result<Option<(i64, i64)>, ()> {
    let Some(value) = value else { return Ok(None) };
    let spec = value.strip_prefix("bytes=").ok_or(())?;
    if spec.contains(',') { return Err(()) }
    let (start, end) = spec.split_once('-').ok_or(())?;
    let (start, end) = match (start.parse::<i64>().ok(), end.parse::<i64>().ok()) {
        (Some(s), Some(e)) if s <= e => (s, e.min(size - 1)),
        (Some(s), None) if end.is_empty() => (s, size - 1),
        (None, Some(n)) if start.is_empty() && n > 0 => ((size - n).max(0), size - 1),
        _ => return Err(()),
    };
    if start >= size || start > end { return Err(()) }
    Ok(Some((start, end)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Download { id: Uuid, revision: Option<i32> }

/// Stream a file's content chunk by chunk, verifying each chunk, with single-range support.
pub async fn download(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<Download>) -> Reply {
    let who = actor(&app, &headers).await?;
    content(app, &who, target.id, target.revision, crate::single(&headers, "range")).await
}

/// A readable file's content: the web application's download and WebDAV GET.
pub async fn content(app: Arc<App>, who: &Actor, id: Uuid, revision: Option<i32>, range_header: Option<&str>) -> Reply {
    let (node, blob, size, _, checksum) = readable(&app, who, id, revision).await?;
    let requested = range(range_header, size)
        .map_err(|_| Fault(StatusCode::RANGE_NOT_SATISFIABLE, "RANGE_NOT_SATISFIABLE", "The requested range is not available."))?;
    let (start, end) = requested.unwrap_or((0, size - 1));
    nodes::touch(&app.db, who, node.id).await?;
    audit(&app.db, who, "file.download", Some(node.id), "success").await?;
    let who = who.clone();
    let chunk = CHUNK as i64;
    let first = if size == 0 { 0 } else { (start / chunk) as i32 };
    let last = if size == 0 { -1 } else { (end / chunk) as i32 };
    let body = pieces(move |to| async move {
        for seq in first..=last {
            let place = tokio::select! {
                place = app.buffers.place(&who) => place.ok()?,
                () = to.0.closed() => return None,
            };
            let data = verified(&app, &who.organization, blob, seq).await.ok()?;
            let base = seq as i64 * chunk;
            let wanted = &data[(start - base).max(0) as usize..(end - base + 1).min(data.len() as i64) as usize];
            // Copied, so that a piece which waits for the client does not keep the whole chunk.
            for piece in wanted.chunks(64 * 1024) { to.send(&place, Bytes::copy_from_slice(piece)).await?; }
        }
        Some(())
    });
    let length = if size == 0 { 0 } else { end - start + 1 };
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream").header(header::CONTENT_LENGTH, length)
        .header(header::ACCEPT_RANGES, "bytes").header(header::ETAG, format!("\"{}\"", crate::store::hex(&checksum)));
    if requested.is_some() {
        response = response.status(StatusCode::PARTIAL_CONTENT).header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    Ok(response.body(body).map_err(|_| crate::UNAVAILABLE)?.into_response())
}

const TOO_LARGE: Fault = Fault(StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE", "This file is larger than Files allows.");
pub const ABORTED: Fault = Fault(StatusCode::BAD_REQUEST, "UPLOAD_ABORTED", "The upload ended before its content arrived.");

/// A WebDAV upload in progress. Unless it commits, dropping it (an error, or the client going away) removes the
/// upload, releases its reservation and queues its stored chunks for removal.
struct Pending { app: Arc<App>, upload: Uuid, committed: bool }

impl Drop for Pending {
    fn drop(&mut self) {
        if self.committed { return }
        let (app, upload) = (self.app.clone(), self.upload);
        tokio::spawn(async move {
            let ended = sqlx::query("WITH ended AS (DELETE FROM upload WHERE id=$1 RETURNING organization, owner, blob, size),
                    queued AS (UPDATE blob SET state='deleting' WHERE id IN (SELECT blob FROM ended))
                UPDATE usage u SET reserved=greatest(u.reserved-e.size,0) FROM ended e WHERE u.organization=e.organization AND u.owner=e.owner")
                .bind(upload).execute(&app.db).await;
            // The reconciler removes an upload left behind here once it expires.
            if ended.is_err() { eprintln!("files: an abandoned WebDAV upload is left to expire") }
        });
    }
}

/// Receive a WebDAV PUT body (PRD 0048) as a new file named NAME in PARENT, or as the next revision of REPLACE.
/// The body is cut into the same verified chunks as browser uploads; quota is reserved chunk by chunk, so content
/// over the quota is refused before it is stored. A declared length is checked against the quota first.
pub async fn receive<S, E>(app: Arc<App>, who: &Actor, parent: Option<Uuid>, replace: Option<Uuid>, name: &str,
    declared: Option<i64>, mut body: S) -> Result<Uuid, Fault>
where S: futures::Stream<Item = Result<Bytes, E>> + Unpin
{
    let owner = {
        let mut conn = app.db.acquire().await?;
        let active: i64 = sqlx::query_scalar("SELECT count(*) FROM upload WHERE organization=$1 AND actor=$2")
            .bind(&who.organization).bind(who.id).fetch_one(&mut *conn).await?;
        if active >= MAX_ACTIVE_UPLOADS { return Err(Fault(StatusCode::SERVICE_UNAVAILABLE, "TOO_MANY_UPLOADS", "Finish some uploads first.")) }
        let owner = match replace {
            Some(id) => {
                let (node, level) = nodes::access(&mut conn, who, id).await?;
                if node.kind != "file" || node.trashed_at.is_some() { return Err(MISSING) }
                if level < nodes::Level::Editor { return Err(Fault(StatusCode::FORBIDDEN, "PERMISSION_DENIED", "You do not have permission to change this item.")) }
                node.owner
            }
            None => nodes::writable_folder(&mut conn, who, parent).await?,
        };
        if let Some(size) = declared {
            if !(0..=MAX_FILE).contains(&size) { return Err(TOO_LARGE) }
            let (used, reserved, quota) = standing(&mut conn, &who.organization, owner, app.quota).await?;
            if used.saturating_add(reserved).saturating_add(size) > quota { return Err(QUOTA) }
        }
        owner
    };
    let target = crate::external::store_of(&app, &who.organization, owner).await?;
    let content = app.store(target.as_deref())?;
    let (id, blob) = (Uuid::new_v4(), Uuid::new_v4());
    let mut tx = app.db.begin().await?;
    sqlx::query("INSERT INTO blob (id,organization,owner,size,chunk_size,chunks,state,store) VALUES ($1,$2,$3,0,$4,0,'uploading',$5)")
        .bind(blob).bind(&who.organization).bind(owner).bind(CHUNK as i32).bind(&target).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO upload (id,organization,actor,owner,parent,replace,name,size,blob,expires_at,origin)
        VALUES ($1,$2,$3,$4,$5,$6,$7,0,$8,clock_timestamp()+interval '1 hour','webdav')")
        .bind(id).bind(&who.organization).bind(who.id).bind(owner).bind(parent).bind(replace).bind(name).bind(blob)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    let mut pending = Pending { app: app.clone(), upload: id, committed: false };
    let mut buffer = bytes::BytesMut::new();
    let mut place: Option<Place> = None;
    let (mut seq, mut total) = (0i32, 0i64);
    loop {
        let next = match &place {
            Some(place) => place.client(body.next()).await.ok_or(crate::UNAVAILABLE)?,
            None => body.next().await,
        };
        let end = match next {
            Some(Ok(data)) => {
                // Without a place nothing more of the body is read.
                if place.is_none() && !data.is_empty() {
                    place = Some(app.buffers.place(who).await.map_err(|_| crate::UNAVAILABLE)?);
                    buffer.reserve(CHUNK + data.len());
                }
                if let Some(place) = &place { place.moved(data.len()) }
                buffer.extend_from_slice(&data);
                false
            }
            Some(Err(_)) => return Err(ABORTED),
            None => true,
        };
        while buffer.len() >= CHUNK || (end && !buffer.is_empty()) {
            let data = buffer.split_to(buffer.len().min(CHUNK)).freeze();
            total += data.len() as i64;
            if total > MAX_FILE { return Err(TOO_LARGE) }
            store(&app, content, who, id, blob, owner, seq, data, name).await?;
            seq += 1;
            // The next chunk waits its turn. What has arrived of it is copied, so that the memory of this one is free.
            if buffer.len() < CHUNK { buffer = bytes::BytesMut::from(&buffer[..]); place = None; }
        }
        if end { break }
    }
    if declared.is_some_and(|size| size != total) { return Err(ABORTED) }
    let mut tx = app.db.begin().await?;
    let row: Upload = sqlx::query_as(&format!("SELECT {UPLOAD} FROM upload WHERE id=$1 FOR UPDATE"))
        .bind(id).fetch_optional(&mut *tx).await?.ok_or(MISSING)?;
    let node = finish(&mut tx, who, &row).await?;
    tx.commit().await?;
    pending.committed = true;
    if nodes::touch(&app.db, who, node).await.is_err() { eprintln!("files: recent-files update skipped for {node}") }
    Ok(node)
}

/// Reserve quota for one chunk of a WebDAV upload, store it and record its digest.
#[allow(clippy::too_many_arguments)]
async fn store(app: &App, content: &crate::store::Content, who: &Actor, upload: Uuid, blob: Uuid, owner: Uuid, seq: i32, data: Bytes, name: &str)
    -> Result<(), Fault>
{
    let length = data.len() as i64;
    let digest = Sha256::digest(&data).to_vec();
    let sniffed = (seq == 0).then(|| sniff(&data[..data.len().min(8192)], name));
    let mut tx = app.db.begin().await?;
    sqlx::query("INSERT INTO usage (organization,owner) VALUES ($1,$2) ON CONFLICT DO NOTHING")
        .bind(&who.organization).bind(owner).execute(&mut *tx).await?;
    sqlx::query("SELECT 1 FROM usage WHERE organization=$1 AND owner=$2 FOR UPDATE").bind(&who.organization).bind(owner).execute(&mut *tx).await?;
    let (used, reserved, quota) = standing(&mut tx, &who.organization, owner, app.quota).await?;
    if used.saturating_add(reserved).saturating_add(length) > quota { return Err(QUOTA) }
    sqlx::query("UPDATE usage SET reserved=reserved+$3, reserved_at=clock_timestamp() WHERE organization=$1 AND owner=$2")
        .bind(&who.organization).bind(owner).bind(length).execute(&mut *tx).await?;
    // The upload's size is what it holds reserved; the blob counts the chunks to remove if it is abandoned.
    let updated = sqlx::query("UPDATE upload SET size=size+$2, received=received+$2, content_type=coalesce($3,content_type),
            expires_at=clock_timestamp()+interval '1 hour' WHERE id=$1")
        .bind(upload).bind(length).bind(sniffed).execute(&mut *tx).await?;
    if updated.rows_affected() != 1 { return Err(MISSING) }
    sqlx::query("UPDATE blob SET size=size+$2, chunks=chunks+1 WHERE id=$1").bind(blob).bind(length).execute(&mut *tx).await?;
    tx.commit().await?;
    let _permit = app.transfers.acquire().await.map_err(|_| crate::UNAVAILABLE)?;
    content.put(&who.organization, blob, seq, data).await?;
    sqlx::query("INSERT INTO chunk (blob,seq,size,sha256) VALUES ($1,$2,$3,$4)").bind(blob).bind(seq).bind(length as i32).bind(&digest)
        .execute(&app.db).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sniffs_content_and_parses_ranges() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", "x.txt"), "image/png");
        assert_eq!(sniff(b"<svg xmlns='http://www.w3.org/2000/svg'/>", "logo.svg"), "text/plain");
        assert_eq!(sniff(b"<html><script>alert(1)</script>", "page.png"), "text/html");
        assert_eq!(nodes::preview("file", "text/html", 40), Some("text"), "markup is previewed only as text");
        assert_eq!(sniff(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj", "doc.bin"), "application/pdf");
        assert_eq!(sniff(b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0", "tone.bin"), "audio/x-wav");
        assert_eq!(sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01\x42\xf7\x81\x01\x42\xf2\x81\x04\x42\xf3\x81\x08\x42\x82\x84webm", "clip.bin"), "video/webm");
        assert_eq!(nodes::preview("file", "application/pdf", 25 * 1024 * 1024), Some("pdf"));
        assert_eq!(nodes::preview("file", "application/pdf", 25 * 1024 * 1024 + 1), None, "larger PDFs download");
        assert_eq!(sniff(b"a,b\n1,2\n", "data.CSV"), "text/csv");
        assert_eq!(sniff(b"bin\0ary", "x.txt"), "application/octet-stream");
        assert_eq!(sniff("caf\u{e9}".as_bytes().split_at(4).0, "cut.txt"), "text/plain");
        assert_eq!(sniff(&[0xff, 0xfe, 0xfd, 0x41], "x.bin"), "application/octet-stream");
        assert_eq!(range(None, 10), Ok(None));
        assert_eq!(range(Some("bytes=0-3"), 10), Ok(Some((0, 3))));
        assert_eq!(range(Some("bytes=5-"), 10), Ok(Some((5, 9))));
        assert_eq!(range(Some("bytes=-4"), 10), Ok(Some((6, 9))));
        assert_eq!(range(Some("bytes=8-100"), 10), Ok(Some((8, 9))));
        for bad in ["bytes=10-", "bytes=4-2", "bytes=0-1,3-4", "items=0-1", "bytes=-0"] { assert!(range(Some(bad), 10).is_err(), "{bad}") }
        assert_eq!(digest_param(&"ab".repeat(32)).unwrap().len(), 32);
        for bad in ["zz".into(), "zz".repeat(32), "+a".repeat(32), "é".repeat(32), format!("a{}a", "é".repeat(31))] {
            assert!(digest_param(&bad).is_err(), "{bad}");
        }
    }
}
