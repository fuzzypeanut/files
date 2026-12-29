//! Background reconciliation: expired uploads and archives, queued content removal, abandoned copies,
//! trash and revision retention, and objects in the organization namespaces that no metadata references.

use std::{collections::HashSet, sync::Arc, time::Duration};
use futures::StreamExt;
use uuid::Uuid;
use crate::App;

pub fn spawn(app: Arc<App>) {
    tokio::spawn(async move {
        let mut cycle: u64 = 0;
        loop {
            if let Err(error) = run(&app, cycle % 120 == 0).await { eprintln!("files reconciliation: {error}") }
            cycle += 1;
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
}

/// One statement in a transaction of its own, with the time that the whole installation can need.
async fn long(app: &App, statement: &'static str) -> sqlx::Result<()> {
    let mut tx = crate::long(&app.db).await?;
    sqlx::query(statement).execute(&mut *tx).await?;
    tx.commit().await
}

async fn run(app: &App, sweep: bool) -> anyhow::Result<()> {
    // Expired uploads release their reservations and queue their partial content.
    long(app, "WITH ended AS (DELETE FROM upload WHERE expires_at < clock_timestamp() RETURNING organization, owner, blob, size),
            queued AS (UPDATE blob SET state='deleting' WHERE id IN (SELECT blob FROM ended)),
            totals AS (SELECT organization, owner, sum(size)::int8 AS size FROM ended GROUP BY organization, owner)
        UPDATE usage u SET reserved=greatest(u.reserved-t.size,0) FROM totals t WHERE u.organization=t.organization AND u.owner=t.owner").await?;
    // Folder archives are temporary.
    long(app, "WITH ended AS (DELETE FROM archive WHERE expires_at < clock_timestamp() RETURNING blob)
        UPDATE blob SET state='deleting' WHERE id IN (SELECT blob FROM ended)").await?;
    // Copies interrupted before their metadata was committed.
    long(app, "UPDATE blob b SET state='deleting' WHERE state='uploading' AND created_at < clock_timestamp() - interval '1 day'
        AND NOT EXISTS (SELECT FROM upload u WHERE u.blob=b.id)").await?;
    // What is reserved belongs to uploads. A copy that is going on has content without an upload; one that was
    // interrupted with the service leaves its reservation behind.
    long(app, "UPDATE usage u SET reserved=t.size FROM (SELECT u.organization, u.owner, coalesce(sum(p.size),0)::int8 AS size
                FROM usage u LEFT JOIN upload p ON p.organization=u.organization AND p.owner=u.owner GROUP BY u.organization, u.owner) t
            WHERE u.organization=t.organization AND u.owner=t.owner AND u.reserved<>t.size AND u.reserved_at < clock_timestamp() - interval '10 minutes'
            AND NOT EXISTS (SELECT FROM blob b WHERE b.organization=u.organization AND b.owner=u.owner AND b.state='uploading' AND b.purpose='content'
                AND NOT EXISTS (SELECT FROM upload p WHERE p.blob=b.id))").await?;
    // Keep a week of retry receipts. The monotonic revision still prevents
    // an expired retry from applying a second time. Leave audit untouched.
    long(app, "DELETE FROM retention_request WHERE ctid IN (
        SELECT ctid FROM retention_request WHERE created_at < now() - interval '7 days'
        ORDER BY created_at LIMIT 1000 FOR UPDATE SKIP LOCKED)").await?;
    long(app, "DELETE FROM retention_policy_request WHERE ctid IN (
        SELECT ctid FROM retention_policy_request WHERE created_at < now() - interval '7 days'
        ORDER BY created_at LIMIT 1000 FOR UPDATE SKIP LOCKED)").await?;
    long(app, "DELETE FROM retention_protection WHERE until_at <= now()").await?;
    crate::retention::apply_retention(app).await.map_err(|fault| anyhow::anyhow!(fault.1))?;
    // Content of an external destination the operator withdrew (PRD 0048) waits until it is approved again.
    // At most 2,000 in one pass, so that a large deletion does not take days and the rest of the work is not kept waiting.
    for _ in 0..40 {
        if remove_content(app).await? < 50 { break }
    }
    if sweep {
        orphans(app, &app.content).await?;
        // An external destination's prefix is dedicated to this installation (PRD 0048); an outage there is logged.
        for (id, external) in &app.external {
            if let Err(error) = orphans(app, &external.content).await { eprintln!("files reconciliation of external destination {id}: {error}") }
        }
    }
    Ok(())
}

/// Removes up to 50 marked contents from storage, and each record after its content. Returns how many were removed.
async fn remove_content(app: &App) -> anyhow::Result<usize> {
    let mut done = 0;
    let doomed: Vec<(Uuid, String, i32, Option<String>, Option<String>)> = sqlx::query_as("SELECT id, organization, chunks,
            multipart, store FROM blob WHERE state='deleting' AND (store IS NULL OR store = ANY($1))
        ORDER BY store IS NOT NULL, created_at LIMIT 50").bind(app.stores()).fetch_all(&app.db).await?;
    for (blob, organization, chunks, multipart, store) in doomed {
        let Ok(content) = app.store(store.as_deref()) else { continue };
        // Whoever still writes this content removes what it wrote; the rest waits for the next pass.
        let Some(_claim) = crate::consolidate::claim(app, blob).await? else { continue };
        // The complete object (PRD 0047 R2), an unfinished multipart upload and the chunks. A restored record can say
        // that there are no chunks although they are there.
        let mut removed = content.delete_object(&organization, blob).await.is_ok();
        if let Some(id) = multipart { removed &= content.abort_object(&organization, blob, &id).await.is_ok() }
        removed &= crate::consolidate::remove_chunks(app, store.as_deref(), &organization, blob, chunks).await.is_ok();
        if removed {
            sqlx::query("DELETE FROM blob WHERE id=$1 AND state='deleting'").bind(blob).execute(&app.db).await?;
            done += 1;
        }
    }
    Ok(done)
}

/// Remove objects older than a day whose blob is unknown to the metadata.
async fn orphans(app: &App, content: &crate::store::Content) -> anyhow::Result<()> {
    let cutoff = chrono::Utc::now() - chrono::Duration::days(1);
    let mut listing = content.list();
    let mut batch = Vec::new();
    loop {
        let item = listing.next().await;
        if let Some(item) = &item {
            let (key, blob, modified) = item.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
            if let Some(blob) = blob.filter(|_| *modified < cutoff) { batch.push((key.clone(), blob)); }
        }
        if batch.len() >= 1000 || (item.is_none() && !batch.is_empty()) {
            let ids: Vec<Uuid> = batch.iter().map(|(_, blob)| *blob).collect();
            let known: HashSet<Uuid> = sqlx::query_scalar("SELECT id FROM blob WHERE id = ANY($1)").bind(&ids).fetch_all(&app.db).await?
                .into_iter().collect();
            for (key, blob) in batch.drain(..) {
                if !known.contains(&blob) {
                    content.remove(&key).await?;
                    eprintln!("files reconciliation: removed an unreferenced object of blob {blob}");
                }
            }
        }
        if item.is_none() { return Ok(()) }
    }
}
