//! The worker and the impact preview use exactly the same resolved choices
//! as the settings API. A scan provides candidates only. Recheck trash after
//! locking its root, and resolve version retention before the ranked delete.
use super::*;
use limits::{Effective, Inherited, Policy};

#[derive(sqlx::FromRow)]
pub(super) struct Owner {
    pub organization: String,
    pub actor: Uuid,
    #[sqlx(flatten)]
    pub personal: Personal,
    pub external: bool,
}

// Revisions can share blobs, but each retained revision counts separately.
// Read the choices once per owner, not once per file. External folders are
// storage principals, not members with personal settings (PRD 0048).
pub(super) async fn owners(db: &mut PgConnection, scope: &str, versions_only: bool) -> Result<Vec<Owner>, Fault> {
    // A preview includes members with saved choices but no content. The
    // periodic prune needs only owners with at least one prior revision.
    Ok(sqlx::query_as("WITH owners AS (
            SELECT organization, owner AS actor FROM node n WHERE ($1='' OR organization=$1)
                AND (NOT $2 OR (n.kind='file' AND EXISTS (SELECT FROM revision WHERE node=n.id OFFSET 1)))
            UNION SELECT organization, actor FROM retention WHERE NOT $2 AND ($1='' OR organization=$1))
        SELECT o.organization,o.actor,coalesce(r.revision,0) AS revision, r.trash_days AS trash,
            r.keep_revisions AS count, r.revision_days AS age, f.id IS NOT NULL AS external
        FROM owners o LEFT JOIN retention r USING (organization,actor)
        LEFT JOIN external_folder f ON f.organization=o.organization AND f.id=o.actor
        ORDER BY o.organization,o.actor").bind(scope).bind(versions_only).fetch_all(db).await?)
}

// Replay still-protected changes in reverse order. Combining each old level
// with today's other level would lose protection after two overlapping edits.
async fn history(db: &mut PgConnection, org: &str) -> Result<Vec<Inherited>, Fault> {
    let mut policy = limits::load(db, org).await?;
    let mut versions = vec![policy.clone()];
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT scope,prior_limits::text FROM retention_protection
         WHERE scope IN ('',$1) AND until_at > clock_timestamp() ORDER BY until_at DESC,revision DESC")
        .bind(org).fetch_all(db).await?;
    for (scope, raw) in rows {
        let prior = Policy::decode(0, &raw)?;
        if scope.is_empty() { policy.server = prior; } else { policy.organization = prior; }
        versions.push(policy.clone());
    }
    Ok(versions)
}

fn protected(versions: &[Inherited], personal: &Personal) -> Result<Effective, Fault> {
    let mut selected = versions[0].effective(personal)?;
    for old in &versions[1..] { selected.protect(old.effective(personal)?); }
    Ok(selected)
}

pub async fn trash_days(db: &mut PgConnection, who: &Actor) -> Result<i32, Fault> {
    let own = read(db, who).await?;
    Ok(protected(&history(db, &who.organization).await?, &own)?.trash)
}

pub async fn apply(app: &App) -> Result<(), Fault> {
    // Apply today's range to the owner's choice, server last, exactly as the
    // settings do. Active grace periods can only extend that deadline, so the
    // recheck under the lock still decides. External folders have no policy.
    let mut after = Uuid::nil();
    let mut removed = 0;
    loop {
        let candidates: Vec<(String, Uuid, Uuid)> = sqlx::query_as(
            "SELECT n.organization,n.owner,n.id FROM node n
             LEFT JOIN retention r ON r.organization=n.organization AND r.actor=n.owner
             LEFT JOIN external_folder f ON f.organization=n.organization AND f.id=n.owner
             JOIN retention_policy s ON s.scope='' LEFT JOIN retention_policy o ON o.scope=n.organization
             WHERE n.trash_root=n.id AND n.id>$1 AND n.trashed_at < clock_timestamp()-make_interval(days =>
                CASE WHEN f.id IS NOT NULL THEN 30 ELSE
                    greatest((s.limits->$2::text->>'min')::int, least((s.limits->$2::text->>'max')::int,
                        greatest((o.limits->$2::text->>'min')::int, least((o.limits->$2::text->>'max')::int,
                            coalesce(r.trash_days,30))))) END)
             ORDER BY n.id LIMIT 200")
            .bind(after).bind(TRASH).fetch_all(&app.db).await?;
        if candidates.is_empty() { break }
        for (organization, owner, id) in candidates {
            after = id;
            let mut tx = crate::long(&app.db).await?;
            let locked: Option<bool> = sqlx::query_scalar("SELECT EXISTS (
                SELECT FROM external_folder WHERE organization=$1 AND id=$2)
                FROM node WHERE organization=$1 AND owner=$2 AND id=$3 AND trash_root=id FOR UPDATE")
                .bind(&organization).bind(owner).bind(id).fetch_optional(&mut *tx).await?;
            if let Some(external) = locked {
                // No new personal row or policy can replace a just-checked deadline.
                sqlx::query("SELECT scope FROM retention_policy WHERE scope='' FOR UPDATE").fetch_one(&mut *tx).await?;
                let who = Actor { organization, id: owner, groups: Vec::new() };
                let days = if external { 30 } else { trash_days(&mut tx, &who).await? };
                let expired: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM node WHERE id=$1
                    AND trash_root=id AND trashed_at < clock_timestamp() - make_interval(days => $2))")
                    .bind(id).bind(days).fetch_one(&mut *tx).await?;
                if expired {
                    crate::nodes::purge(&mut tx, &who.organization, owner, id).await?;
                    removed += 1;
                }
            }
            tx.commit().await?;
            if removed >= 200 { break }
        }
        if removed >= 200 { break }
    }
    // Read settings and prune under the same policy lock. Neither a new
    // personal row nor a newly installed limit can race the version delete.
    let mut tx = crate::long(&app.db).await?;
    sqlx::query("SELECT scope FROM retention_policy WHERE scope='' FOR UPDATE").fetch_one(&mut *tx).await?;
    let mut policies = Vec::new();
    let mut current = String::new();
    let mut versions = Vec::new();
    for owner in owners(&mut tx, "", true).await? {
        if current != owner.organization {
            current.clone_from(&owner.organization);
            versions = history(&mut tx, &current).await?;
        }
        let effective = if owner.external { Inherited::default().effective(&owner.personal)? }
            else { protected(&versions, &owner.personal)? };
        policies.push(json!({"org": current, "actor": owner.actor, "keep": effective.count, "age": effective.age, "floor": effective.floor}));
    }
    if policies.is_empty() {
        tx.commit().await?;
        return Ok(())
    }
    // An administrator's minimum age wins over the count. Migration 0010
    // refuses the same deletions from an older worker.
    let expired: Vec<Uuid> = sqlx::query_scalar("WITH policies AS (
            SELECT * FROM jsonb_to_recordset($1::text::jsonb) AS p(org text, actor uuid, keep integer, age integer, floor integer)),
        ranked AS (
            SELECT r.node, r.number, row_number() OVER (PARTITION BY r.node ORDER BY r.number DESC) AS position,
                r.created_at, p.keep, p.age, p.floor
            FROM policies p JOIN node n ON (n.organization,n.owner)=(p.org,p.actor)
            JOIN revision r ON r.node=n.id)
        DELETE FROM revision r USING ranked x WHERE r.node=x.node AND r.number=x.number AND x.position > 1
            AND ((x.position > x.keep AND (x.floor IS NULL OR x.created_at < clock_timestamp() - make_interval(days => x.floor)))
                OR (x.age IS NOT NULL AND x.created_at < clock_timestamp() - make_interval(days => x.age)))
        RETURNING r.blob").bind(json!(policies).to_string()).fetch_all(&mut *tx).await?;
    sqlx::query("UPDATE blob b SET state='deleting' WHERE b.id = ANY($1) AND b.state='ready'
        AND NOT EXISTS (SELECT FROM revision r WHERE r.blob=b.id) AND NOT EXISTS (SELECT FROM node n WHERE n.blob=b.id)")
        .bind(&expired).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
