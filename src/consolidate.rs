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
use crate::{App, transfer::verified};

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

/// One unit of work; `false` when there is nothing to do.
async fn step(app: &App) -> anyhow::Result<bool> {
    // Chunk objects of blobs that are now complete objects.
    let stale: Option<(Uuid, String, i32)> = sqlx::query_as("SELECT id, organization, chunks FROM blob WHERE stale_chunks LIMIT 1")
        .fetch_optional(&app.db).await?;
    if let Some((blob, organization, chunks)) = stale {
        remove_chunks(app, &organization, blob, chunks).await?;
        sqlx::query("UPDATE blob SET stale_chunks=false WHERE id=$1").bind(blob).execute(&app.db).await?;
        return Ok(true);
    }
    // Multipart uploads whose writer stopped (a restart or an error before the abort succeeded).
    let abandoned: Option<(Uuid, String, String)> = sqlx::query_as("SELECT id, organization, multipart FROM blob
        WHERE multipart IS NOT NULL AND multipart_at < clock_timestamp() - interval '10 minutes' LIMIT 1")
        .fetch_optional(&app.db).await?;
    if let Some((blob, organization, id)) = abandoned {
        app.content.abort_object(&organization, blob, &id).await?;
        sqlx::query("UPDATE blob SET multipart=NULL, multipart_at=NULL WHERE id=$1 AND multipart=$2").bind(blob).bind(&id)
            .execute(&app.db).await?;
        return Ok(true);
    }
    let next: Option<(Uuid, String, i32)> = sqlx::query_as("SELECT id, organization, chunks FROM blob
        WHERE layout='chunks' AND state='ready' AND purpose='content' AND chunks > 0 AND multipart IS NULL
            AND (consolidate_after IS NULL OR consolidate_after < clock_timestamp())
        ORDER BY created_at LIMIT 1").fetch_optional(&app.db).await?;
    let Some((blob, organization, chunks)) = next else { return Ok(false) };
    if let Err(error) = consolidate(app, &organization, blob, chunks).await {
        // Content that cannot be consolidated now (for example a chunk failing its check) stays readable as chunks
        // and is retried later without holding up other blobs.
        sqlx::query("UPDATE blob SET consolidate_after=clock_timestamp() + interval '1 hour' WHERE id=$1").bind(blob)
            .execute(&app.db).await?;
        return Err(error);
    }
    Ok(true)
}

async fn consolidate(app: &App, organization: &str, blob: Uuid, chunks: i32) -> anyhow::Result<()> {
    if chunks == 1 {
        // A single chunk is already complete: verify it and copy it in place on the server.
        verified(app, organization, blob, 0).await.map_err(|fault| anyhow::anyhow!(fault.1))?;
        app.content.promote(organization, blob).await?;
    } else {
        write_object(app, organization, blob, chunks).await?;
    }
    let switched = sqlx::query("UPDATE blob SET layout='object', stale_chunks=true, multipart=NULL, multipart_at=NULL
        WHERE id=$1 AND layout='chunks' AND state='ready'").bind(blob).execute(&app.db).await?.rows_affected();
    if switched == 0 {
        // Deleted while it was being written.
        app.content.delete_object(organization, blob).await?;
    }
    Ok(())
}

async fn write_object(app: &App, organization: &str, blob: Uuid, chunks: i32) -> anyhow::Result<()> {
    let id = app.content.begin_object(organization, blob).await?;
    let recorded = sqlx::query("UPDATE blob SET multipart=$2, multipart_at=clock_timestamp() WHERE id=$1 AND multipart IS NULL")
        .bind(blob).bind(&id).execute(&app.db).await?.rows_affected();
    if recorded == 0 {
        app.content.abort_object(organization, blob, &id).await?;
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
                app.content.put_part(organization, blob, &id, index, Bytes::from(part)).await?
            };
            parts.push(part);
            sqlx::query("UPDATE blob SET multipart_at=clock_timestamp() WHERE id=$1 AND multipart=$2").bind(blob).bind(&id)
                .execute(&app.db).await?;
        }
        app.content.complete_object(organization, blob, &id, parts).await?;
        anyhow::Ok(())
    }.await;
    if let Err(error) = result {
        // Leave the blob readable in its chunk layout; the abort is retried if it fails now.
        if app.content.abort_object(organization, blob, &id).await.is_ok() {
            sqlx::query("UPDATE blob SET multipart=NULL, multipart_at=NULL WHERE id=$1 AND multipart=$2").bind(blob).bind(&id)
                .execute(&app.db).await?;
        }
        return Err(error);
    }
    Ok(())
}

pub async fn remove_chunks(app: &App, organization: &str, blob: Uuid, chunks: i32) -> anyhow::Result<()> {
    let removed = futures::stream::iter(0..chunks).map(|seq| app.content.delete(organization, blob, seq))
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
