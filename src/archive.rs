//! Authorized folder downloads as bounded ZIP archives (stored, UTF-8 names, data descriptors).
//!
//! The archive streams from verified source chunks into new chunk objects of a temporary blob, so memory stays
//! bounded and the browser downloads it through the same verified chunk path as any file. Archives expire after
//! an hour, and access to the source folder is checked again on every chunk.

use std::sync::Arc;
use axum::{body::Bytes, extract::State, http::{HeaderMap, StatusCode}};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use crate::{Query, App, Fault, INVALID, MISSING, Reply, actor, audit, body, created, nodes, ok, store::CHUNK, transfer};

/// Bounds: entries and bytes stay within classic ZIP limits (no ZIP64 needed) and household-scale downloads.
pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_BYTES: i64 = 2 * 1024 * 1024 * 1024;
const MAX_ACTIVE: i64 = 3;

/// Buffers archive bytes into verified chunk objects of one blob.
struct Output<'a> { app: &'a App, organization: &'a str, blob: Uuid, buffer: Vec<u8>, seq: i32, digests: Vec<[u8; 32]>, offset: u64 }

impl Output<'_> {
    async fn write(&mut self, data: &[u8]) -> Result<(), Fault> {
        self.buffer.extend_from_slice(data);
        self.offset += data.len() as u64;
        while self.buffer.len() >= CHUNK {
            let rest = self.buffer.split_off(CHUNK);
            let full = std::mem::replace(&mut self.buffer, rest);
            self.store(full).await?;
        }
        Ok(())
    }
    async fn store(&mut self, data: Vec<u8>) -> Result<(), Fault> {
        let digest: [u8; 32] = Sha256::digest(&data).into();
        let size = data.len() as i32;
        self.app.content.put(self.organization, self.blob, self.seq, Bytes::from(data)).await?;
        sqlx::query("INSERT INTO chunk (blob,seq,size,sha256) VALUES ($1,$2,$3,$4)").bind(self.blob).bind(self.seq).bind(size).bind(&digest[..])
            .execute(&self.app.db).await?;
        self.digests.push(digest);
        self.seq += 1;
        Ok(())
    }
    async fn finish(mut self) -> Result<(i64, i32, Vec<u8>), Fault> {
        if !self.buffer.is_empty() { let rest = std::mem::take(&mut self.buffer); self.store(rest).await?; }
        let checksum = self.digests.iter().fold(Sha256::new(), |mut hash, digest| { hash.update(digest); hash }).finalize().to_vec();
        Ok((self.offset as i64, self.seq, checksum))
    }
}

/// MS-DOS date and time, as ZIP records them.
pub fn dos_time(at: chrono::DateTime<chrono::Utc>) -> (u16, u16) {
    use chrono::{Datelike, Timelike};
    let year = at.year().clamp(1980, 2107) as u16;
    ((at.hour() as u16) << 11 | (at.minute() as u16) << 5 | (at.second() as u16) / 2,
     (year - 1980) << 9 | (at.month() as u16) << 5 | at.day() as u16)
}

pub fn local_header(name: &[u8], time: (u16, u16), folder: bool) -> Vec<u8> {
    let flags: u16 = if folder { 0x0800 } else { 0x0808 };
    let mut out = Vec::with_capacity(30 + name.len());
    out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    for value in [20u16, flags, 0, time.0, time.1] { out.extend_from_slice(&value.to_le_bytes()) }
    for value in [0u32, 0, 0] { out.extend_from_slice(&value.to_le_bytes()) }
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name);
    out
}

pub fn descriptor(crc: u32, size: u32) -> Vec<u8> {
    [0x0807_4b50u32, crc, size, size].iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn central(name: &[u8], time: (u16, u16), folder: bool, crc: u32, size: u32, offset: u32) -> Vec<u8> {
    let flags: u16 = if folder { 0x0800 } else { 0x0808 };
    let mut out = Vec::with_capacity(46 + name.len());
    out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    for value in [20u16, 20, flags, 0, time.0, time.1] { out.extend_from_slice(&value.to_le_bytes()) }
    for value in [crc, size, size] { out.extend_from_slice(&value.to_le_bytes()) }
    for value in [name.len() as u16, 0, 0, 0, 0] { out.extend_from_slice(&value.to_le_bytes()) }
    out.extend_from_slice(&(if folder { 0x10u32 } else { 0 }).to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(name);
    out
}

pub fn end(entries: u16, size: u32, offset: u32) -> Vec<u8> {
    let mut out = 0x0605_4b50u32.to_le_bytes().to_vec();
    for value in [0u16, 0, entries, entries] { out.extend_from_slice(&value.to_le_bytes()) }
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request { id: Uuid }

/// Build a ZIP of a folder the member can read. Trashed items are excluded.
pub async fn create(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    let who = actor(&app, &headers).await?;
    let request: Request = body(&headers, &bytes)?;
    let (folder, _) = nodes::access(&mut *app.db.acquire().await?, &who, request.id).await?;
    if folder.kind != "folder" || folder.trashed_at.is_some() { return Err(MISSING) }
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM archive WHERE organization=$1 AND actor=$2 AND expires_at > clock_timestamp()")
        .bind(&who.organization).bind(who.id).fetch_one(&app.db).await?;
    if active >= MAX_ACTIVE { return Err(Fault(StatusCode::TOO_MANY_REQUESTS, "TOO_MANY_ARCHIVES", "Wait for your other downloads to finish.")) }
    let entries: Vec<(String, String, Option<Uuid>, i64, chrono::DateTime<chrono::Utc>)> = sqlx::query_as("WITH RECURSIVE tree(id, path, depth) AS (
            SELECT id, name, 0 FROM node WHERE id=$1
            UNION ALL SELECT n.id, tree.path || '/' || n.name, tree.depth + 1 FROM node n JOIN tree ON n.parent = tree.id
                WHERE n.trashed_at IS NULL AND tree.depth < 256)
        SELECT n.kind, t.path, n.blob, n.size, n.updated_at FROM tree t JOIN node n ON n.id = t.id WHERE n.kind <> 'link' ORDER BY t.path LIMIT $2")
        .bind(folder.id).bind(MAX_ENTRIES as i64 + 1).fetch_all(&app.db).await?;
    let total: i64 = entries.iter().map(|e| e.3).sum();
    if entries.len() > MAX_ENTRIES || total > MAX_BYTES {
        return Err(Fault(StatusCode::PAYLOAD_TOO_LARGE, "ARCHIVE_TOO_LARGE", "Folder downloads are limited to 10,000 items and 2 GB. Download smaller folders."));
    }
    let blob = Uuid::new_v4();
    sqlx::query("INSERT INTO blob (id,organization,owner,size,chunk_size,chunks,state,purpose) VALUES ($1,$2,$3,0,$4,0,'uploading','archive')")
        .bind(blob).bind(&who.organization).bind(who.id).bind(CHUNK as i32).execute(&app.db).await?;
    let built: Result<(i64, i32, Vec<u8>), Fault> = async {
        let mut out = Output { app: &app, organization: &who.organization, blob, buffer: Vec::new(), seq: 0, digests: Vec::new(), offset: 0 };
        let mut directory = Vec::new();
        for (kind, path, source, size, at) in &entries {
            let folder = kind == "folder";
            let name = if folder { format!("{path}/") } else { path.clone() };
            let time = dos_time(*at);
            let offset = out.offset as u32;
            out.write(&local_header(name.as_bytes(), time, folder)).await?;
            let mut crc = crc32fast::Hasher::new();
            if let Some(source) = source.filter(|_| !folder) {
                let chunks: i32 = sqlx::query_scalar("SELECT chunks FROM blob WHERE id=$1 AND state='ready'").bind(source).fetch_optional(&app.db).await?.ok_or(MISSING)?;
                for seq in 0..chunks {
                    let data = transfer::verified(&app, &who.organization, source, seq).await?;
                    crc.update(&data);
                    out.write(&data).await?;
                }
            }
            let crc = crc.finalize();
            if !folder { out.write(&descriptor(crc, *size as u32)).await?; }
            directory.extend(central(name.as_bytes(), time, folder, if folder { 0 } else { crc }, if folder { 0 } else { *size as u32 }, offset));
        }
        let start = out.offset as u32;
        out.write(&directory).await?;
        out.write(&end(entries.len() as u16, directory.len() as u32, start)).await?;
        out.finish().await
    }.await;
    let (size, chunks, checksum) = match built {
        Ok(result) => result,
        Err(fault) => {
            sqlx::query("UPDATE blob SET state='deleting' WHERE id=$1").bind(blob).execute(&app.db).await?;
            return Err(fault);
        }
    };
    let id = Uuid::new_v4();
    let name = format!("{}.zip", folder.name);
    let mut tx = app.db.begin().await?;
    let finished = sqlx::query("UPDATE blob SET state='ready', size=$2, chunks=$3, checksum=$4 WHERE id=$1 AND state='uploading'")
        .bind(blob).bind(size).bind(chunks).bind(&checksum).execute(&mut *tx).await?.rows_affected();
    // One that took more than a day is being removed already.
    if finished != 1 { return Err(crate::UNAVAILABLE) }
    sqlx::query("INSERT INTO archive (id,organization,actor,node,blob,name,expires_at) VALUES ($1,$2,$3,$4,$5,$6,clock_timestamp()+interval '1 hour')")
        .bind(id).bind(&who.organization).bind(who.id).bind(folder.id).bind(blob).bind(&name).execute(&mut *tx).await?;
    tx.commit().await?;
    audit(&app.db, &who, "folder.archive", Some(folder.id), "success").await?;
    created(json!({"id": id, "name": name, "size": size, "chunks": chunks, "entries": entries.len()}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkTarget { id: Uuid, seq: i32 }

pub async fn chunk(State(app): State<Arc<App>>, headers: HeaderMap, Query(target): Query<ChunkTarget>) -> Reply {
    let who = actor(&app, &headers).await?;
    let (node, blob, size, chunks): (Uuid, Uuid, i64, i32) = sqlx::query_as("SELECT a.node, a.blob, b.size, b.chunks FROM archive a JOIN blob b ON b.id=a.blob
        WHERE a.id=$1 AND a.organization=$2 AND a.actor=$3 AND a.expires_at > clock_timestamp() AND b.state='ready'")
        .bind(target.id).bind(&who.organization).bind(who.id).fetch_optional(&app.db).await?.ok_or(MISSING)?;
    // Withdrawn access to the folder ends the download immediately.
    let (folder, _) = nodes::access(&mut *app.db.acquire().await?, &who, node).await?;
    if folder.trashed_at.is_some() { return Err(MISSING) }
    if target.seq < 0 || target.seq >= chunks { return Err(INVALID) }
    let _permit = app.transfers.acquire().await.map_err(|_| crate::UNAVAILABLE)?;
    let data = transfer::verified(&app, &who.organization, blob, target.seq).await?;
    ok(json!({"seq": target.seq, "chunks": chunks, "size": size, "data": STANDARD.encode(&data)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zip_records_have_the_classic_layout() {
        let time = dos_time(chrono::DateTime::parse_from_rfc3339("2026-12-07T13:45:30Z").unwrap().to_utc());
        assert_eq!(time, (13 << 11 | 45 << 5 | 15, 46 << 9 | 12 << 5 | 7));
        let name = "Folder/a.txt".as_bytes();
        assert_eq!(local_header(name, time, false).len(), 30 + name.len());
        assert_eq!(&local_header(name, time, false)[..4], b"PK\x03\x04");
        assert_eq!(descriptor(1, 2).len(), 16);
        assert_eq!(central(name, time, false, 1, 2, 3).len(), 46 + name.len());
        assert_eq!(&end(1, 2, 3)[..4], b"PK\x05\x06");
        assert_eq!(end(1, 2, 3).len(), 22);
    }
}
