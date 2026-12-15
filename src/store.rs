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

impl Content {
    pub fn load(destination: &Destination, credential: &[u8]) -> Result<Content> {
        let credential: Credential = serde_json::from_slice(credential).context("invalid storage credential")?;
        ensure!(valid_host(&destination.endpoint.host) && destination.endpoint.port > 0, "invalid storage endpoint");
        ensure!(!destination.bucket.is_empty() && valid_segment(&destination.bucket), "invalid bucket");
        ensure!(destination.prefix.split('/').filter(|s| !s.is_empty()).all(valid_segment), "invalid prefix");
        ensure!(destination.member_quota_bytes > 0, "invalid quota");
        let certificate = object_store::Certificate::from_pem(destination.ca.as_bytes()).context("invalid storage CA")?;
        let client = ClientOptions::new().with_root_certificate(certificate).with_allow_http(false)
            .with_timeout(std::time::Duration::from_secs(30)).with_connect_timeout(std::time::Duration::from_secs(5));
        // Bounded retries: a storage outage surfaces as a clear error instead of a minutes-long stall.
        let retry = RetryConfig { max_retries: 2, retry_timeout: std::time::Duration::from_secs(20), backoff: BackoffConfig::default() };
        let store = AmazonS3Builder::new()
            .with_endpoint(format!("https://{}:{}", destination.endpoint.host, destination.endpoint.port))
            .with_bucket_name(&destination.bucket).with_region(&destination.region)
            .with_access_key_id(credential.access_key_id).with_secret_access_key(credential.secret_access_key)
            .with_virtual_hosted_style_request(false).with_client_options(client).with_retry(retry).build()
            .context("invalid storage configuration")?;
        let prefix = destination.prefix.split('/').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/");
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
}
