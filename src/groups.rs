//! Current group membership through the scoped Authorization contract
//! (`POST /api/v1/authorization/group-membership/check`), as Mail uses it.
//!
//! Files asks only about group IDs that hold grants on other members' files in this organization,
//! using the same Gateway route delegation that authorized the request. Matches apply to this request
//! only. Any failure leaves group-derived access unavailable while owner and individual access keep working.

use axum::http::Method;
use fuzzypeanut_sdk::{AuthorizationCheck, Error, ResourceReference};
use serde::Deserialize;
use serde_json::json;
use crate::{ACTION, App, Fault};

const PATH: &str = "/api/v1/authorization/group-membership/check";
/// The contract accepts at most 32 group IDs per check; Files bounds group grants per organization to match.
pub const MAX_GROUPS: i64 = 32;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Decision { matched_group_ids: Vec<String> }

pub enum Outcome { Matched(Vec<String>), NotAdmitted, Unavailable }

pub async fn check(app: &App, organization: &str, resource: &ResourceReference, proof: &str, groups: &[String]) -> Outcome {
    let request = json!({"check": AuthorizationCheck {
        organization_id: organization.to_owned(), action: ACTION.into(), resource: resource.clone(),
    }, "groupIds": groups});
    match app.authorization.request::<Decision>(Method::POST, PATH, proof, Some(&request), None).await {
        Ok(decision) => Outcome::Matched(decision.matched_group_ids.into_iter().filter(|g| groups.contains(g)).collect()),
        Err(Error::Api { status: 403, .. }) => Outcome::NotAdmitted,
        Err(error) => {
            let status = match &error { Error::Api { status, .. } => *status, _ => 0 };
            eprintln!("group membership check unavailable (status {status})");
            Outcome::Unavailable
        }
    }
}

/// The member's groups among those holding grants on other members' files in this organization.
pub async fn current(app: &App, organization: &str, actor: uuid::Uuid, resource: &ResourceReference, proof: &str) -> Result<Vec<String>, Fault> {
    let candidates: Vec<String> = sqlx::query_scalar("SELECT DISTINCT g.group_id FROM node_group_grant g JOIN node n ON n.id = g.node
        WHERE g.organization=$1 AND n.owner<>$2 ORDER BY 1 LIMIT $3")
        .bind(organization).bind(actor).bind(MAX_GROUPS).fetch_all(&app.db).await?;
    if candidates.is_empty() { return Ok(Vec::new()) }
    Ok(match check(app, organization, resource, proof, &candidates).await {
        Outcome::Matched(groups) => groups,
        // Members' shares name only groups the directory validated, but an administrator grants external folders
        // (PRD 0048) by group ID. A group the operator did not admit must not cost the others their access, so each
        // group is then checked alone.
        Outcome::NotAdmitted => {
            let mut matched = Vec::new();
            for group in &candidates {
                if let Outcome::Matched(groups) = check(app, organization, resource, proof, std::slice::from_ref(group)).await {
                    matched.extend(groups);
                }
            }
            matched
        }
        Outcome::Unavailable => Vec::new(),
    })
}
