//! The narrow, replaceable content-store interface (prds/files-native.md, storage decision).
//!
//! Content arrives as a sequence of immutable chunk objects per blob under an organization-scoped prefix, and is
//! then consolidated into one complete object per blob with the store's native multipart upload (PRD 0047 R2).
//! The first backend is S3-compatible object storage reached only through the operator-approved
//! `files-object-storage` profile with the `files-storage-credential` secret. Browsers never see it.

use std::sync::Arc;
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use futures::StreamExt;
use object_store::{BackoffConfig, ClientOptions, MultipartId, ObjectStore, PutPayload, RetryConfig, aws::AmazonS3Builder,
    multipart::{MultipartStore, PartId}, path::Path as Key};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Chunk size: below the Gateway's 4 MiB request limit with room for headers.
pub const CHUNK: usize = 4 * 1024 * 1024 - 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Endpoint { host: String, port: u16 }

/// The operator-written destination document for the `files-object-storage` egress profile.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Destination {
    endpoint: Endpoint,
    /// PEM certificate authority for the storage endpoint. TLS is required.
    ca: String,
    bucket: String,
    #[serde(default = "region")] region: String,
    #[serde(default)] prefix: String,
    /// Per-member storage quota in bytes.
    #[serde(default = "quota")] pub member_quota_bytes: i64,
}
fn region() -> String { "us-east-1".into() }
fn quota() -> i64 { 10 * 1024 * 1024 * 1024 }

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Credential { access_key_id: String, secret_access_key: String }

pub struct Content { store: Arc<dyn ObjectStore>, multipart: Arc<dyn MultipartStore>, prefix: String }

/// The object name of a consolidated blob, beside its numbered chunks.
const OBJECT: &str = "object";

fn valid_host(host: &str) -> bool {
    !host.is_empty() && host.len() <= 253 && host.split('.').all(|label| !label.is_empty() && label.len() <= 63
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !label.starts_with('-') && !label.ends_with('-'))
}

fn valid_segment(value: &str) -> bool {
    value.len() <= 128 && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && value != "." && value != ".."
}

/// The most external destinations an operator may approve.
pub const MAX_EXTERNAL: usize = 16;

/// The operator-written document of the `files-external-storage` egress profile (PRD 0048 increment 2).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalDocument { destinations: Vec<ExternalDestination> }

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ExternalDestination {
    id: String,
    name: String,
    endpoint: Endpoint,
    bucket: String,
    #[serde(default = "region")] region: String,
    #[serde(default)] prefix: String,
    /// PEM certificate authority; without it Mozilla's public roots are trusted.
    #[serde(default)] ca: Option<String>,
}

/// An operator-approved external destination: its display name and its store.
pub struct External { pub name: String, pub content: Content }

/// The primary store and the operator-approved external destinations by ID (PRD 0048 increment 2).
pub struct Storage { pub content: Content, pub external: std::collections::BTreeMap<String, External> }

impl Storage {
    /// The primary store, or an external destination that is still approved.
    pub fn get(&self, store: Option<&str>) -> Option<&Content> {
        match store {
            None => Some(&self.content),
            Some(id) => self.external.get(id).map(|external| &external.content),
        }
    }

    pub fn approved(&self) -> Vec<String> { self.external.keys().cloned().collect() }
}

/// A destination ID: lower-case letters, digits and hyphens, at most 40 characters, as migration 0007 checks.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && !id.starts_with('-')
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The approved external destinations from the operator's document and credential file. A missing document means
/// none. Every destination needs exactly one credential entry; anything malformed stops Files at startup.
pub fn external(document: Option<&[u8]>, credentials: Option<&[u8]>) -> Result<std::collections::BTreeMap<String, External>> {
    let mut approved = std::collections::BTreeMap::new();
    let Some(document) = document else { return Ok(approved) };
    let document: ExternalDocument = serde_json::from_slice(document).context("invalid external storage destinations")?;
    ensure!(document.destinations.len() <= MAX_EXTERNAL, "too many external storage destinations");
    let mut credentials: std::collections::BTreeMap<String, Credential> = match credentials {
        Some(bytes) => serde_json::from_slice(bytes).context("invalid external storage credential")?,
        None => Default::default(),
    };
    for destination in document.destinations {
        let id = destination.id;
        ensure!(valid_id(&id) && !approved.contains_key(&id), "invalid external storage destination ID");
        let name = destination.name.trim().to_owned();
        ensure!(!name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control), "invalid external storage name");
        let credential = credentials.remove(&id).with_context(|| format!("no credential for external storage destination {id}"))?;
        let content = Content::connect(&destination.endpoint, destination.ca.as_deref(), &destination.bucket, &destination.region,
            &destination.prefix, credential).with_context(|| format!("external storage destination {id}"))?;
        approved.insert(id, External { name, content });
    }
    ensure!(credentials.is_empty(), "external storage credential for an unknown destination");
    Ok(approved)
}

fn valid_region(region: &str) -> bool {
    !region.is_empty() && region.len() <= 64 && region.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Content {
    pub fn load(destination: &Destination, credential: &[u8]) -> Result<Content> {
        let credential: Credential = serde_json::from_slice(credential).context("invalid storage credential")?;
        ensure!(destination.member_quota_bytes > 0, "invalid quota");
        Content::connect(&destination.endpoint, Some(&destination.ca), &destination.bucket, &destination.region, &destination.prefix, credential)
    }

    /// An S3-compatible store over HTTPS. With CA only that authority is trusted; otherwise Mozilla's public roots.
    fn connect(endpoint: &Endpoint, ca: Option<&str>, bucket: &str, region: &str, prefix: &str, credential: Credential) -> Result<Content> {
        ensure!(valid_host(&endpoint.host) && endpoint.port > 0, "invalid storage endpoint");
        ensure!(!bucket.is_empty() && valid_segment(bucket), "invalid bucket");
        ensure!(valid_region(region), "invalid region");
        ensure!(prefix.split('/').filter(|s| !s.is_empty()).all(valid_segment), "invalid prefix");
        let mut client = ClientOptions::new().with_allow_http(false)
            .with_timeout(std::time::Duration::from_secs(30)).with_connect_timeout(std::time::Duration::from_secs(5));
        match ca {
            Some(ca) => client = client.with_root_certificate(object_store::Certificate::from_pem(ca.as_bytes()).context("invalid storage CA")?),
            None => for root in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
                client = client.with_root_certificate(object_store::Certificate::from_der(root.as_ref()).context("invalid public root")?);
            },
        }
        // Bounded retries: a storage outage surfaces as a clear error instead of a minutes-long stall.
        let retry = RetryConfig { max_retries: 2, retry_timeout: std::time::Duration::from_secs(20), backoff: BackoffConfig::default() };
        let store = AmazonS3Builder::new()
            .with_endpoint(format!("https://{}:{}", endpoint.host, endpoint.port))
            .with_bucket_name(bucket).with_region(region)
            .with_access_key_id(credential.access_key_id).with_secret_access_key(credential.secret_access_key)
            .with_virtual_hosted_style_request(false).with_client_options(client).with_retry(retry).build()
            .context("invalid storage configuration")?;
        let prefix = prefix.split('/').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/");
        let store = Arc::new(store);
        Ok(Content { store: store.clone(), multipart: store, prefix })
    }

    /// The organization's private namespace.
    pub fn namespace(&self, organization: &str) -> String {
        let digest = hex(&Sha256::digest(organization.as_bytes()))[..32].to_owned();
        if self.prefix.is_empty() { digest } else { format!("{}/{digest}", self.prefix) }
    }

    fn key(&self, organization: &str, blob: Uuid, seq: i32) -> Key {
        Key::from(format!("{}/{}/{seq:08}", self.namespace(organization), blob.simple()))
    }

    fn object(&self, organization: &str, blob: Uuid) -> Key {
        Key::from(format!("{}/{}/{OBJECT}", self.namespace(organization), blob.simple()))
    }

    /// Bytes `start..end` of a consolidated blob.
    pub async fn get_range(&self, organization: &str, blob: Uuid, start: u64, end: u64) -> object_store::Result<Bytes> {
        self.store.get_range(&self.object(organization, blob), start..end).await
    }

    /// Whether a blob's complete object is in storage.
    pub async fn has_object(&self, organization: &str, blob: Uuid) -> object_store::Result<bool> {
        match self.store.head(&self.object(organization, blob)).await {
            Ok(_) => Ok(true),
            Err(object_store::Error::NotFound { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// A server-side copy of a consolidated blob.
    pub async fn copy_object(&self, organization: &str, from: Uuid, to: Uuid) -> object_store::Result<()> {
        self.store.copy(&self.object(organization, from), &self.object(organization, to)).await
    }

    /// A single-chunk blob becomes its object by a server-side copy.
    pub async fn promote(&self, organization: &str, blob: Uuid) -> object_store::Result<()> {
        self.store.copy(&self.key(organization, blob, 0), &self.object(organization, blob)).await
    }

    pub async fn delete_object(&self, organization: &str, blob: Uuid) -> object_store::Result<()> {
        match self.store.delete(&self.object(organization, blob)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Starts the storage-native multipart upload of a blob's complete object.
    pub async fn begin_object(&self, organization: &str, blob: Uuid) -> object_store::Result<MultipartId> {
        self.multipart.create_multipart(&self.object(organization, blob)).await
    }

    pub async fn put_part(&self, organization: &str, blob: Uuid, id: &MultipartId, index: usize, data: Bytes)
        -> object_store::Result<PartId>
    {
        self.multipart.put_part(&self.object(organization, blob), id, index, PutPayload::from_bytes(data)).await
    }

    pub async fn complete_object(&self, organization: &str, blob: Uuid, id: &MultipartId, parts: Vec<PartId>) -> object_store::Result<()> {
        self.multipart.complete_multipart(&self.object(organization, blob), id, parts).await.map(|_| ())
    }

    pub async fn abort_object(&self, organization: &str, blob: Uuid, id: &MultipartId) -> object_store::Result<()> {
        match self.multipart.abort_multipart(&self.object(organization, blob), id).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub async fn put(&self, organization: &str, blob: Uuid, seq: i32, data: Bytes) -> object_store::Result<()> {
        self.store.put(&self.key(organization, blob, seq), PutPayload::from_bytes(data)).await.map(|_| ())
    }

    pub async fn get(&self, organization: &str, blob: Uuid, seq: i32) -> object_store::Result<Bytes> {
        self.store.get(&self.key(organization, blob, seq)).await?.bytes().await
    }

    pub async fn copy(&self, organization: &str, from: Uuid, to: Uuid, seq: i32) -> object_store::Result<()> {
        self.store.copy(&self.key(organization, from, seq), &self.key(organization, to, seq)).await
    }

    pub async fn delete(&self, organization: &str, blob: Uuid, seq: i32) -> object_store::Result<()> {
        match self.store.delete(&self.key(organization, blob, seq)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Readiness: the bucket answers an authenticated listing.
    pub async fn check(&self) -> object_store::Result<()> {
        let prefix = (!self.prefix.is_empty()).then(|| Key::from(self.prefix.as_str()));
        self.store.list(prefix.as_ref()).next().await.transpose().map(|_| ())
    }

    /// Objects under every namespace with their blob identifier and age, for reconciliation.
    pub fn list(&self) -> futures::stream::BoxStream<'_, object_store::Result<(Key, Option<Uuid>, chrono::DateTime<chrono::Utc>)>> {
        let prefix = (!self.prefix.is_empty()).then(|| Key::from(self.prefix.as_str()));
        self.store.list(prefix.as_ref()).map(|item| item.map(|meta| {
            let blob = meta.location.parts().collect::<Vec<_>>().iter().rev().nth(1).and_then(|p| Uuid::try_parse(p.as_ref()).ok());
            (meta.location, blob, meta.last_modified)
        })).boxed()
    }

    pub async fn remove(&self, key: &Key) -> object_store::Result<()> { self.store.delete(key).await }
}

pub fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_destination_parts() {
        assert!(valid_host("storage") && valid_host("s3.example.test") && !valid_host("bad host") && !valid_host("-x") && !valid_host(""));
        assert!(valid_segment("fuzzypeanut-files") && !valid_segment("..") && !valid_segment("a/b") && !valid_segment("a b"));
        assert!(CHUNK < 4 * 1024 * 1024);
    }

    fn destination(id: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "name": "Household B2", "endpoint": {"host": "s3.example.test", "port": 443}, "bucket": "family", "prefix": "fp/files"})
    }

    fn approve(destinations: Vec<serde_json::Value>, ids: &[&str]) -> Result<Vec<String>> {
        let document = serde_json::to_vec(&serde_json::json!({"destinations": destinations}))?;
        let credentials: serde_json::Map<String, serde_json::Value> = ids.iter()
            .map(|id| (id.to_string(), serde_json::json!({"accessKeyId": "a", "secretAccessKey": "s"}))).collect();
        Ok(external(Some(&document), Some(&serde_json::to_vec(&credentials)?))?.into_keys().collect())
    }

    #[test]
    fn external_destinations_are_operator_approved_and_complete() {
        assert!(external(None, None).unwrap().is_empty(), "no document: no destinations");
        assert!(external(Some(br#"{"destinations":[]}"#), None).unwrap().is_empty());
        assert_eq!(approve(vec![destination("b2"), destination("nas-minio")], &["b2", "nas-minio"]).unwrap(), ["b2", "nas-minio"]);
        assert!(approve(vec![destination("b2")], &[]).is_err(), "a destination without a credential");
        assert!(approve(vec![destination("b2")], &["b2", "other"]).is_err(), "a credential without a destination");
        assert!(approve(vec![destination("b2"), destination("b2")], &["b2"]).is_err(), "duplicate ID");
        for id in ["", "B2", "-b2", "b2/x", "b 2", &"x".repeat(41)] { assert!(approve(vec![destination(id)], &[id]).is_err(), "{id:?}") }
        let mut bad = destination("b2");
        bad["endpoint"]["host"] = "http://evil".into();
        assert!(approve(vec![bad], &["b2"]).is_err(), "a URL is not a host");
        let mut bad = destination("b2");
        bad["bucket"] = "../other".into();
        assert!(approve(vec![bad], &["b2"]).is_err());
        let mut bad = destination("b2");
        bad["prefix"] = "a/../b".into();
        assert!(approve(vec![bad], &["b2"]).is_err());
        let mut bad = destination("b2");
        bad["url"] = "https://elsewhere".into();
        assert!(approve(vec![bad], &["b2"]).is_err(), "unknown fields are refused");
        let mut bad = destination("b2");
        bad["name"] = "".into();
        assert!(approve(vec![bad], &["b2"]).is_err());
        let many: Vec<String> = (0..=MAX_EXTERNAL).map(|i| format!("d{i}")).collect();
        assert!(approve(many.iter().map(|id| destination(id)).collect(), &many.iter().map(String::as_str).collect::<Vec<_>>()).is_err());
        assert!(external(Some(br#"{"destinations":[]}"#), Some(b"not json")).is_err());
    }
}
