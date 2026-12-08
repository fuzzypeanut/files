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

async fn run(app: &App, sweep: bool) -> anyhow::Result<()> {
    // Expired uploads release their reservations and queue their partial content.
    sqlx::query("WITH ended AS (DELETE FROM upload WHERE expires_at < clock_timestamp() RETURNING organization, owner, blob, size),
            queued AS (UPDATE blob SET state='deleting' WHERE id IN (SELECT blob FROM ended)),
            totals AS (SELECT organization, owner, sum(size)::int8 AS size FROM ended GROUP BY organization, owner)
        UPDATE usage u SET reserved=greatest(u.reserved-t.size,0) FROM totals t WHERE u.organization=t.organization AND u.owner=t.owner")
        .execute(&app.db).await?;
    // Folder archives are temporary.
    sqlx::query("WITH ended AS (DELETE FROM archive WHERE expires_at < clock_timestamp() RETURNING blob)
        UPDATE blob SET state='deleting' WHERE id IN (SELECT blob FROM ended)").execute(&app.db).await?;
    // Copies interrupted before their metadata was committed.
    sqlx::query("UPDATE blob b SET state='deleting' WHERE state='uploading' AND created_at < clock_timestamp() - interval '1 day'
        AND NOT EXISTS (SELECT FROM upload u WHERE u.blob=b.id)").execute(&app.db).await?;
    crate::nodes::apply_retention(app).await.map_err(|fault| anyhow::anyhow!(fault.1))?;
    let doomed: Vec<(Uuid, String, i32)> = sqlx::query_as("SELECT id, organization, chunks FROM blob WHERE state='deleting' ORDER BY created_at LIMIT 50")
        .fetch_all(&app.db).await?;
    for (blob, organization, chunks) in doomed {
        let removed = futures::stream::iter(0..chunks).map(|seq| app.content.delete(&organization, blob, seq))
            .buffer_unordered(8).collect::<Vec<_>>().await;
        if removed.iter().all(Result::is_ok) {
            sqlx::query("DELETE FROM blob WHERE id=$1 AND state='deleting'").bind(blob).execute(&app.db).await?;
        }
    }
    if sweep { orphans(app).await?; }
    Ok(())
}

/// Remove objects older than a day whose blob is unknown to the metadata.
async fn orphans(app: &App) -> anyhow::Result<()> {
    let cutoff = chrono::Utc::now() - chrono::Duration::days(1);
    let mut listing = app.content.list();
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
                    app.content.remove(&key).await?;
                    eprintln!("files reconciliation: removed an unreferenced object of blob {blob}");
                }
            }
        }
        if item.is_none() { return Ok(()) }
    }
}
