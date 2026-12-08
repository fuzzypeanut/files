use axum::http::{HeaderMap, Method};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Actor, App, DENIED, Fault, INVALID, UNAVAILABLE};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    pub query: String,
    pub cursor: Option<String>,
}

pub(super) async fn directory(app: &App, who: &Actor, headers: &HeaderMap, id: Uuid, operation: Value) -> Result<Value, Fault> {
    let delegation = crate::bearer(headers)?;
    let (_, claims) = delegation.split_once('.').ok_or(DENIED)?;
    let (claims, _) = claims.split_once('.').ok_or(DENIED)?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).map_err(|_| DENIED)?)
        .map_err(|_| DENIED)?;
    let delegation_id = claims["jti"].as_str().ok_or(DENIED)?;
    let body = json!({
        "delegation":delegation,
        "check":{"organizationId":who.organization,"action":crate::ACTION,
            "resource":{"organizationId":who.organization,"owner":crate::PLUGIN,
              "type":"platform.route","id":"workspace","capabilityVersion":"1.0.0"}},
        "resourceType":"node","resourceId":id,"operation":operation
    });
    let now = chrono::Utc::now().timestamp();
    let message = format!("{}.{}",
        URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
            "iss":app.principal,"sub":app.principal,"aud":"fp.authorization",
            "iat":now,"nbf":now,"exp":now+5,"jti":Uuid::new_v4(),
            "scope":"authorization:sharing-directory","delegation_id":delegation_id,
            "command_digest":URL_SAFE_NO_PAD.encode(Sha256::digest(serde_json::to_vec(&body).map_err(|_| INVALID)?)),
        })).map_err(|_| INVALID)?));
    let proof = format!("{}.{}", message, URL_SAFE_NO_PAD.encode(app.readiness.sign(message.as_bytes())));
    app.authorization.request(Method::POST, "/api/v1/authorization/sharing-directory", &proof, Some(&body), None)
        .await.map_err(|error| match error {
            fuzzypeanut_sdk::Error::Api { status:400, .. } => INVALID,
            fuzzypeanut_sdk::Error::Api { status:401 | 403, .. } => DENIED,
            _ => UNAVAILABLE,
        })
}

fn target(entry: &Value) -> Value {
    if let Some(id) = entry["actorId"].as_str() {
        json!({"kind":"account","id":id})
    } else {
        json!({"kind":"group","id":entry["groupId"]})
    }
}

pub(super) async fn labels(app: &App, who: &Actor, headers: &HeaderMap, id: Uuid, entries: &mut [Value]) {
    for batch in entries.chunks_mut(25) {
        let recipients: Vec<_> = batch.iter().map(target).collect();
        let Ok(result) = directory(app, who, headers, id, json!({"kind":"resolve","recipients":recipients})).await
            else { break };
        if let Some(labels) = result["items"].as_array() {
            for (entry, subject) in batch.iter_mut().zip(recipients) {
                if let Some(label) = labels.iter().find(|row| row["kind"] == subject["kind"] && row["id"] == subject["id"]) {
                    entry["displayName"] = label["displayName"].clone();
                    entry["disambiguator"] = label["disambiguator"].clone();
                }
            }
        }
    }
}
