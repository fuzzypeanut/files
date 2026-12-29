//! Storage object consolidation (PRD 0047 R2).
//!
//! Browser uploads arrive as verified chunks below the Gateway's request limit. Afterwards each ready content blob
//! is written as one complete object with the store's native multipart upload, whose parts (four chunks, above
//! S3's 5 MiB minimum) are read back and verified against their recorded digests first. The layout switches in one
//! statement, and the chunk objects are deleted after it commits. The multipart upload ID is recorded and kept
//! fresh while parts are written, so an interrupted consolidation is aborted instead of left in storage.

use std::{sync::Arc, time::Duration};
use bytes::{Bytes, BytesMut};
use futures::StreamExt;
use uuid::Uuid;
use crate::{App, store::Content, transfer::verified};

/// Chunks per multipart part: 4 × 4,128,768 bytes, about 15.7 MiB.
const PART_CHUNKS: i32 = 4;

pub fn spawn(app: Arc<App>) {
    tokio::spawn(async move {
        loop {
            match step(&app).await {
                Ok(true) => {}
                Ok(false) => tokio::time::sleep(Duration::from_secs(5)).await,
                Err(error) => {
                    eprintln!("files consolidation: {error}");
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            }
        }
    });
}

#[derive(sqlx::FromRow)]
struct Work { id: Uuid, organization: String, chunks: i32, store: Option<String>, multipart: Option<String> }

/// Claims a blob for work on its stored content, so that two instances (which overlap, for example, while a Pod is
/// replaced) do not work on the same one. `None`: another has it. The claim ends with the transaction, also when this
/// process or its connection does. What may be removed therefore never depends on the claim alone: content only if its
/// record is `deleted`, chunks of a live record only while its complete object is in storage.
pub async fn claim(app: &App, blob: Uuid) -> sqlx::Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>> {
    let mut claim = app.db.begin().await?;
    let claimed: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended('files-blob:' || $1::text, 0))")
        .bind(blob).fetch_one(&mut *claim).await?;
    Ok(claimed.then_some(claim))
}

/// Whether a blob's content may be removed from storage: its record is gone or marked. Both are final, so nothing can
/// make the content needed again between this answer and the removal.
async fn deleted(app: &App, blob: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT NOT EXISTS (SELECT FROM blob WHERE id=$1 AND state<>'deleting')").bind(blob).fetch_one(&app.db).await
}

/// The first blob that meets CONDITION and that no other instance works on, with its claim. Blobs on an external
/// destination the operator withdrew (PRD 0048) are left alone until it returns.
async fn next(app: &App, condition: &str, order: &str) -> anyhow::Result<Option<(Work, sqlx::Transaction<'static, sqlx::Postgres>)>> {
    let stores = app.stores();
    let candidates: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT id FROM blob
        WHERE {condition} AND (store IS NULL OR store = ANY($1)) ORDER BY {order} LIMIT 20")).bind(&stores).fetch_all(&app.db).await?;
    for blob in candidates {
        let Some(claim) = claim(app, blob).await? else { continue };
        // Another instance can have finished it before the claim.
        let work: Option<Work> = sqlx::query_as(&format!("SELECT id, organization, chunks, store, multipart FROM blob WHERE id=$1 AND {condition}"))
            .bind(blob).fetch_optional(&app.db).await?;
        if let Some(work) = work { return Ok(Some((work, claim))) }
    }
    Ok(None)
}

/// One unit of work; `false` when there is nothing to do.
async fn step(app: &App) -> anyhow::Result<bool> {
    // Chunk objects of blobs that are now complete objects.
    if let Some((work, _claim)) = next(app, "stale_chunks AND state='ready' AND (consolidate_after IS NULL OR consolidate_after < clock_timestamp())",
        "store IS NOT NULL").await?
    {
        // After the restore of an inconsistent backup the chunks can be the only copy: then they are the content again.
        // They stay whatever the UPDATE finds: if the claim was lost, another instance can have done the same already.
        let content = app.store(work.store.as_deref()).map_err(|fault| anyhow::anyhow!(fault.1))?;
        if !content.has_object(&work.organization, work.id).await? {
            sqlx::query("UPDATE blob SET layout='chunks', stale_chunks=false WHERE id=$1 AND state='ready' AND layout='object' AND stale_chunks")
                .bind(work.id).execute(&app.db).await?;
            return Ok(true);
        }
        remove_chunks(app, work.store.as_deref(), &work.organization, work.id, work.chunks).await?;
        sqlx::query("UPDATE blob SET stale_chunks=false WHERE id=$1 AND layout='object'").bind(work.id).execute(&app.db).await?;
        return Ok(true);
    }
    // Multipart uploads whose writer stopped (a restart or an error before the abort succeeded).
    if let Some((work, _claim)) = next(app, "multipart IS NOT NULL AND multipart_at < clock_timestamp() - interval '10 minutes'",
        "store IS NOT NULL").await?
    {
        let id = work.multipart.unwrap_or_default();
        app.store(work.store.as_deref()).map_err(|fault| anyhow::anyhow!(fault.1))?.abort_object(&work.organization, work.id, &id).await?;
        sqlx::query("UPDATE blob SET multipart=NULL, multipart_at=NULL WHERE id=$1 AND multipart=$2").bind(work.id).bind(&id)
            .execute(&app.db).await?;
        return Ok(true);
    }
    let Some((work, _claim)) = next(app, "layout='chunks' AND state='ready' AND purpose='content' AND chunks > 0 AND multipart IS NULL
        AND (consolidate_after IS NULL OR consolidate_after < clock_timestamp())", "created_at").await? else { return Ok(false) };
    let content = app.store(work.store.as_deref()).map_err(|fault| anyhow::anyhow!(fault.1))?;
    if let Err(error) = consolidate(app, content, &work.organization, work.id, work.chunks).await {
        // Content that cannot be consolidated now (for example a chunk failing its check) stays readable as chunks
        // and is retried later without holding up other blobs.
        sqlx::query("UPDATE blob SET consolidate_after=clock_timestamp() + interval '1 hour' WHERE id=$1 AND layout='chunks'").bind(work.id)
            .execute(&app.db).await?;
        return Err(error);
    }
    Ok(true)
}

async fn consolidate(app: &App, content: &Content, organization: &str, blob: Uuid, chunks: i32) -> anyhow::Result<()> {
    if chunks == 1 {
        // A single chunk is already complete: verify it and copy it in place on the server.
        verified(app, organization, blob, 0).await.map_err(|fault| anyhow::anyhow!(fault.1))?;
        match content.promote(organization, blob).await {
            // The chunk just verified was read from the complete object, which is already there (see `verified`).
            Err(object_store::Error::NotFound { .. }) if content.has_object(organization, blob).await? => {}
            promoted => promoted?,
        }
    } else {
        write_object(app, content, organization, blob, chunks).await?;
    }
    let switched = sqlx::query("UPDATE blob SET layout='object', stale_chunks=true, multipart=NULL, multipart_at=NULL, consolidate_after=NULL
        WHERE id=$1 AND layout='chunks' AND state='ready'").bind(blob).execute(&app.db).await?.rows_affected();
    // Deleted while it was being written. If instead another instance switched it, this object is the only copy.
    if switched == 0 && deleted(app, blob).await? { content.delete_object(organization, blob).await?; }
    Ok(())
}

async fn write_object(app: &App, content: &Content, organization: &str, blob: Uuid, chunks: i32) -> anyhow::Result<()> {
    let id = content.begin_object(organization, blob).await?;
    let recorded = sqlx::query("UPDATE blob SET multipart=$2, multipart_at=clock_timestamp() WHERE id=$1 AND multipart IS NULL")
        .bind(blob).bind(&id).execute(&app.db).await?.rows_affected();
    if recorded == 0 {
        content.abort_object(organization, blob, &id).await?;
        anyhow::bail!("blob {blob} is already being consolidated");
    }
    let result = async {
        let mut parts = Vec::new();
        for (index, first) in (0..chunks).step_by(PART_CHUNKS as usize).enumerate() {
            let part = {
                let _permit = app.transfers.acquire().await?;
                let mut part = BytesMut::new();
                for seq in first..(first + PART_CHUNKS).min(chunks) {
                    part.extend_from_slice(&verified(app, organization, blob, seq).await.map_err(|fault| anyhow::anyhow!(fault.1))?);
                }
                content.put_part(organization, blob, &id, index, Bytes::from(part)).await?
            };
            parts.push(part);
            sqlx::query("UPDATE blob SET multipart_at=clock_timestamp() WHERE id=$1 AND multipart=$2").bind(blob).bind(&id)
                .execute(&app.db).await?;
        }
        content.complete_object(organization, blob, &id, parts).await?;
        anyhow::Ok(())
    }.await;
    if let Err(error) = result {
        // Leave the blob readable in its chunk layout; the abort is retried if it fails now.
        if content.abort_object(organization, blob, &id).await.is_ok() {
            sqlx::query("UPDATE blob SET multipart=NULL, multipart_at=NULL WHERE id=$1 AND multipart=$2").bind(blob).bind(&id)
                .execute(&app.db).await?;
        }
        return Err(error);
    }
    Ok(())
}

pub async fn remove_chunks(app: &App, store: Option<&str>, organization: &str, blob: Uuid, chunks: i32) -> anyhow::Result<()> {
    let content = app.store(store).map_err(|fault| anyhow::anyhow!(fault.1))?;
    let removed = futures::stream::iter(0..chunks).map(|seq| content.delete(organization, blob, seq))
        .buffer_unordered(8).collect::<Vec<_>>().await;
    removed.into_iter().collect::<Result<Vec<_>, _>>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn parts_meet_the_multipart_minimum_and_uploads_stay_below_the_gateway_limit() {
        // S3 requires every part but the last to be at least 5 MiB; browser chunks stay below the 4 MiB request limit.
        assert!(super::PART_CHUNKS as usize * crate::store::CHUNK >= 5 * 1024 * 1024);
        assert_eq!(crate::store::CHUNK, 4_128_768);
    }
}
