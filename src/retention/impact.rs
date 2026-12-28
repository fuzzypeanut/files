//! Count the members and items whose retention would actually shorten. Bind
//! the consent to the affected identities and versions, not just the counts.
use super::*;
use limits::{Inherited, Policy};
use futures::TryStreamExt;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Impact {
    pub organizations: BTreeSet<String>,
    pub members: Vec<(String, Uuid)>,
    pub items: usize,
    pub digest: Sha256,
    pub shorter: bool,
}

impl Impact {
    pub fn requires_confirmation(&self) -> bool { self.shorter || !self.organizations.is_empty() }

    pub fn challenge(&self, token: Uuid) -> Value {
        let mut result = if self.shorter {
            json!({"code":"DELETION_CONFIRMATION_REQUIRED", "confirmation":token,
                "members":self.members.len(), "items":self.items, "graceDays":7})
        } else {
            json!({"code":"LIMIT_CONFIRMATION_REQUIRED", "confirmation":token})
        };
        if !self.organizations.is_empty() { result["organizations"] = json!(self.organizations); }
        result
    }

    fn bind(&mut self, value: Value) { self.digest.update(value.to_string().as_bytes()); }
}

pub(super) async fn preview(db: &mut PgConnection, scope: &str, old: &Inherited,
    proposed: &Policy, keys: &[&str]) -> Result<Impact, Fault> {
    let mut impact = Impact::default();
    impact.bind(json!([scope, old.server.revision, proposed.snapshot()]));
    let mut policies = BTreeMap::new();
    if scope.is_empty() {
        let rows: Vec<(String, i64, String)> = sqlx::query_as(
            "SELECT scope,revision,limits::text FROM retention_policy WHERE scope<>'' AND revision>0 ORDER BY scope")
            .fetch_all(&mut *db).await?;
        for (org, revision, raw) in rows {
            let policy = Policy::decode(revision, &raw)?;
            if keys.iter().any(|key| policy.values.contains_key(*key)) {
                impact.bind(json!([org, revision]));
            }
            policies.insert(org, policy);
        }
        for &key in keys {
            let Some(server) = proposed.bounds(key) else { continue };
            let lower = policies.iter().filter_map(|(org, p)| Some((org.clone(), p.bounds(key)?))).collect();
            let affected = fuzzypeanut_sdk::settings::affected_organizations(&server, &lower).map_err(|_| UNAVAILABLE)?;
            impact.organizations.extend(affected.into_iter().map(str::to_owned));
        }
    }
    if keys.iter().all(|&id| id == limits::DEFAULT_QUOTA) { return Ok(impact) }

    // A stricter maximum can apply even if nobody owns content yet.
    let mut next = old.clone();
    if scope.is_empty() { next.server = proposed.clone(); } else { next.organization = proposed.clone(); }
    let largest = Personal { trash: Some(365), count: Some(100), age: None, ..Personal::default() };
    impact.shorter = next.effective(&largest)?.shorter_than(old.effective(&largest)?);
    let mut before = old.clone();
    let mut affected = Vec::new();
    for owner in sweep::owners(db, scope, false).await? {
        if owner.external { continue }
        if scope.is_empty() {
            before.organization = policies.get(&owner.organization).cloned().unwrap_or_default();
            next.organization = before.organization.clone();
        }
        let prior = before.effective(&owner.personal)?;
        let after = next.effective(&owner.personal)?;
        if !after.shorter_than(prior) { continue }
        impact.shorter = true;
        // A personal revision also changes for unrelated preferences. Keep
        // the choices under review, affected member and exact item stream
        // bound without invalidating trash consent on a version-count edit.
        let choices = owner.personal.fields().map(|(key, value)| if keys.contains(&key) { value } else { None });
        impact.bind(json!([owner.organization, owner.actor, choices]));
        affected.push(json!({
            "org": owner.organization, "actor": owner.actor,
            "trash": (after.trash < prior.trash).then_some(prior.trash),
            "versions": after.versions_shorter_than(prior),
            "kept": prior.count, "age": prior.age, "floor": prior.floor,
            "remaining": after.count, "next_age": after.age, "next_floor": after.floor
        }));
        impact.members.push((owner.organization, owner.actor));
    }
    if affected.is_empty() { return Ok(impact) }

    // A single ordered stream binds the exact affected set across all owners.
    // Include descendants of trash entries. Only rank histories when version
    // retention changed, and never include the current version in the count.
    // Each version has one deadline in days under each policy. Beyond the
    // count it is the minimum age (or now), otherwise the age (or never).
    let mut items = sqlx::query_as::<_, (Uuid, i32, i64, chrono::DateTime<chrono::Utc>)>(
        "WITH affected AS (
            SELECT * FROM jsonb_to_recordset($1::text::jsonb) AS a(
                org text,actor uuid,trash int,versions bool,
                kept int,age int,floor int,remaining int,next_age int,next_floor int)),
         ranked AS (
            SELECT r.node,r.number,r.created_at,a.kept,a.age,a.floor,a.remaining,a.next_age,a.next_floor,
                   row_number() OVER (PARTITION BY r.node ORDER BY r.number DESC) AS pos
            FROM affected a JOIN node n ON (n.organization,n.owner)=(a.org,a.actor)
            JOIN revision r ON r.node=n.id WHERE a.versions),
         deadlines AS (
            SELECT node,number,pos,created_at,
                   CASE WHEN pos>kept THEN coalesce(floor,0) ELSE age END AS prior,
                   CASE WHEN pos>remaining THEN coalesce(next_floor,0) ELSE next_age END AS after
            FROM ranked WHERE pos>1)
         SELECT n.id,0,0::bigint,n.trashed_at
            FROM affected a JOIN node n ON (n.organization,n.owner)=(a.org,a.actor)
            WHERE a.trash IS NOT NULL AND n.trashed_at>=now()-make_interval(days => a.trash)
         UNION ALL
         SELECT node,number,pos,created_at FROM deadlines
            WHERE after IS NOT NULL AND (prior IS NULL OR
                (after<prior AND created_at>=now()-make_interval(days => prior)))
         ORDER BY 1,2")
        .bind(json!(affected).to_string()).fetch(&mut *db);
    while let Some(item) = items.try_next().await? {
        impact.bind(json!(item));
        impact.items += 1;
    }
    Ok(impact)
}
