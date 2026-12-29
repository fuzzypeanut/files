mod admin;
mod archive;
mod consolidate;
mod dav;
mod external;
mod fair;
mod groups;
mod sharing_directory;
mod nodes;
mod resources;
mod retention;
mod store;
mod transfer;
mod worker;

use std::{fs, net::SocketAddr, path::Path, sync::Arc};
use anyhow::{Context, Result, ensure};
use axum::{Json, Router, extract::{DefaultBodyLimit, State}, http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response}, routing::{any, get, post, put}};
use axum_server::tls_rustls::RustlsConfig;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use fuzzypeanut_sdk::{Client, ResourceReference};
use ring::signature::Ed25519KeyPair;
use rustls::{RootCertStore, ServerConfig, pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::WebPkiClientVerifier};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::{PgConnectOptions, PgPoolOptions, PgSslMode}};
use uuid::Uuid;

pub const PLUGIN: &str = "org.fuzzypeanut.files";
pub const ACTION: &str = "org.fuzzypeanut.files.workspace";
/// The separately permissioned administrative route (PRD 0047): storage quotas for the organization's members.
pub const ADMIN_ACTION: &str = "org.fuzzypeanut.files.administer";
pub const PREFIX: &str = "/api/v1/plugins/org.fuzzypeanut.files";
const BUNDLE: &str = "/run/fp/workload";
/// Operator-approved inputs delivered by the deployment controller for the manifest's
/// `secretRefs: [files-storage-credential]` and `egressProfiles: [files-object-storage]`.
const CREDENTIAL: &str = "/run/fp/application/secrets/files-storage-credential";
const DESTINATION: &str = "/run/fp/application/egress/files-object-storage.json";
/// PRD 0048 increment 2: the operator's approved external destinations and their credentials
/// (`egressProfiles: [files-external-storage]`, `secretRefs: [files-external-storage-credential]`).
const EXTERNAL: &str = "/run/fp/application/egress/files-external-storage.json";
const EXTERNAL_CREDENTIAL: &str = "/run/fp/application/secrets/files-external-storage-credential";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Config { database_url: String, authorization_origin: String, workload_identity: String }

pub struct App {
    pub db: PgPool,
    authorization: Client,
    principal: String,
    readiness: Ed25519KeyPair,
    pub storage: store::Storage,
    pub quota: i64,
    /// The memory for content that arrives from clients or waits for them: a place is one chunk. It is taken before the
    /// content is read, and given back when the client has sent or read it.
    pub buffers: fair::Fair,
    /// Large WebDAV listings, whose items are held until the client has read them.
    pub listings: fair::Fair,
    /// Bounds concurrent writes and copies in storage. Whoever needs a place in `buffers` too takes that first.
    pub transfers: tokio::sync::Semaphore,
    /// Folder archives that members have asked for, and those being prepared.
    pub requested_archives: archive::Requested,
    pub preparing: fair::Fair,
}

impl App {
    /// The store holding a blob: the primary store, or an approved external destination. A destination the operator
    /// withdrew is unavailable, and nothing stored there is touched.
    pub fn store(&self, store: Option<&str>) -> Result<&store::Content, Fault> {
        self.storage.get(store).ok_or(STORAGE)
    }

    /// The approved external destination IDs, for background work that must skip withdrawn ones.
    pub fn stores(&self) -> Vec<String> { self.storage.approved() }
}

#[derive(Deserialize)]
struct Claims {
    sub: Uuid,
    organization_id: String,
    /// Set by Identity on a connected device's proof (contracts/capabilities/dav-v1.md).
    device_protocol: Option<String>,
    #[serde(default)]
    device_books: Vec<String>,
}

/// The verified canonical member of a request.
#[derive(Clone)]
pub struct Actor {
    pub organization: String,
    pub id: Uuid,
    /// Group IDs holding grants in this organization that Authorization matched for this request. Never stored.
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Fault(pub StatusCode, pub &'static str, pub &'static str);
pub const INVALID: Fault = Fault(StatusCode::BAD_REQUEST, "INVALID_REQUEST", "Check the request details.");
pub const UNAUTHORIZED: Fault = Fault(StatusCode::UNAUTHORIZED, "AUTHENTICATION_REQUIRED", "Sign in to use Files.");
pub const DENIED: Fault = Fault(StatusCode::FORBIDDEN, "ACCESS_DENIED", "Files access was denied.");
pub const MISSING: Fault = Fault(StatusCode::NOT_FOUND, "NOT_FOUND", "This item could not be found.");
pub const UNAVAILABLE: Fault = Fault(StatusCode::SERVICE_UNAVAILABLE, "FILES_UNAVAILABLE", "Files is temporarily unavailable.");
pub const STORAGE: Fault = Fault(StatusCode::SERVICE_UNAVAILABLE, "STORAGE_UNAVAILABLE", "File storage is temporarily unavailable.");
pub const STALE: Fault = Fault(StatusCode::PRECONDITION_FAILED, "STALE_REVISION", "This item changed elsewhere. Reload and try again.");
pub const TAKEN: Fault = Fault(StatusCode::CONFLICT, "NAME_TAKEN", "An item with this name already exists here.");
pub const QUOTA: Fault = Fault(StatusCode::INSUFFICIENT_STORAGE, "QUOTA_EXCEEDED", "There is not enough storage space left.");

impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"code":self.1,"message":self.2,"requestId":Uuid::new_v4()}))).into_response()
    }
}
impl From<sqlx::Error> for Fault {
    fn from(error: sqlx::Error) -> Self {
        match &error {
            sqlx::Error::Database(db) if db.constraint() == Some("node_name") => TAKEN,
            sqlx::Error::Database(db) if db.code().as_deref() == Some("23514") => INVALID,
            _ => UNAVAILABLE,
        }
    }
}
impl From<object_store::Error> for Fault {
    fn from(error: object_store::Error) -> Self {
        // Storage errors carry object keys and status, never credentials.
        eprintln!("files storage: {error}");
        STORAGE
    }
}

/// Query parameters; a malformed query is the versioned `INVALID_REQUEST` error, not axum's plain-text rejection.
pub struct Query<T>(pub T);
impl<T: serde::de::DeserializeOwned, S: Send + Sync> axum::extract::FromRequestParts<S> for Query<T> {
    type Rejection = Fault;
    async fn from_request_parts(parts: &mut axum::http::request::Parts, state: &S) -> Result<Self, Fault> {
        let axum::extract::Query(value) = axum::extract::Query::<T>::from_request_parts(parts, state).await.map_err(|_| INVALID)?;
        Ok(Query(value))
    }
}

pub type Reply = Result<Response, Fault>;
pub fn ok(value: Value) -> Reply { Ok(Json(value).into_response()) }
pub fn created(value: Value) -> Reply { Ok((StatusCode::CREATED, Json(value)).into_response()) }

pub fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// The Gateway's route delegation for this request.
pub fn bearer(headers: &HeaderMap) -> Result<&str, Fault> {
    let mut auth = headers.get_all(header::AUTHORIZATION).iter();
    let token = auth.next().and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer ")).filter(|value| value.len() <= 4096).ok_or(UNAUTHORIZED)?;
    if auth.next().is_some() || headers.contains_key(header::COOKIE) { return Err(UNAUTHORIZED) }
    Ok(token)
}

pub fn route_resource(organization: &str) -> ResourceReference {
    ResourceReference { organization_id: organization.to_owned(), owner: PLUGIN.into(), resource_type: "platform.route".into(),
        id: "workspace".into(), capability_version: "1.0.0".into() }
}

pub fn admin_resource(organization: &str) -> ResourceReference {
    ResourceReference { organization_id: organization.to_owned(), owner: PLUGIN.into(), resource_type: "platform.route".into(),
        id: "administration".into(), capability_version: "1.0.0".into() }
}

/// The delegated proof and its unverified claims; Authorization verifies the proof for each decision.
fn delegation(headers: &HeaderMap) -> Result<(&str, Claims), Fault> {
    let token = bearer(headers)?;
    let claims = token.split('.').nth(1).ok_or(UNAUTHORIZED)?;
    let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).map_err(|_| UNAUTHORIZED)?).map_err(|_| UNAUTHORIZED)?;
    Ok((token, claims))
}

/// Asks the Authorization authority whether the delegated proof allows `action` on `resource`.
async fn decide(app: &App, action: &str, resource: &ResourceReference, token: &str) -> Result<(), Fault> {
    match app.authorization.authorization(action, resource, token).await {
        Ok(true) => Ok(()),
        Ok(false) | Err(fuzzypeanut_sdk::Error::Api { status: 401 | 403, .. }) => Err(DENIED),
        Err(_) => Err(UNAVAILABLE),
    }
}

/// Every operation verifies the delegated proof with the Authorization authority.
pub async fn actor(app: &App, headers: &HeaderMap) -> Result<Actor, Fault> {
    let (token, claims) = delegation(headers)?;
    // Connected devices reach Files only through WebDAV (`device`), never the JSON API.
    if claims.device_protocol.is_some() { return Err(UNAUTHORIZED) }
    decide(app, ACTION, &route_resource(&claims.organization_id), token).await?;
    let groups = groups::current(app, &claims.organization_id, claims.sub, &route_resource(&claims.organization_id), token).await?;
    Ok(Actor { organization: claims.organization_id, id: claims.sub, groups })
}

/// An administrator of this organization's Files: the proof must be delegated for the administrative route's own
/// action. A workspace proof is refused, so the administrative endpoints stay closed even where the Gateway routes
/// them through the workspace route (an installation that did not approve the administrative permission).
pub async fn administrator(app: &App, headers: &HeaderMap) -> Result<Actor, Fault> {
    let (token, claims) = delegation(headers)?;
    if claims.device_protocol.is_some() { return Err(UNAUTHORIZED) }
    decide(app, ADMIN_ACTION, &admin_resource(&claims.organization_id), token).await?;
    Ok(Actor { organization: claims.organization_id, id: claims.sub, groups: Vec::new() })
}

/// A connected device's WebDAV proof (PRD 0048): Identity bound it to this application's route, protocol `webdav` and
/// the one scope `personal`, the member's own files. Authorization verifies it like any delegation. Group grants are
/// not consulted, because WebDAV exposes only the member's own files.
pub async fn device(app: &App, headers: &HeaderMap) -> Result<Actor, Fault> {
    let (token, claims) = delegation(headers)?;
    if claims.device_protocol.as_deref() != Some("webdav") || claims.device_books != ["personal"] { return Err(UNAUTHORIZED) }
    decide(app, ACTION, &route_resource(&claims.organization_id), token).await?;
    Ok(Actor { organization: claims.organization_id, id: claims.sub, groups: Vec::new() })
}

pub async fn audit<'e>(db: impl sqlx::PgExecutor<'e>, who: &Actor, action: &str, target: Option<Uuid>, outcome: &str) -> Result<(), Fault> {
    sqlx::query("INSERT INTO files_audit (organization,actor,action,target,outcome) VALUES ($1,$2,$3,$4,$5)")
        .bind(&who.organization).bind(who.id).bind(action).bind(target).bind(outcome).execute(db).await?;
    Ok(())
}

/// Records whose access to an item changed, in the transaction that changes it. ROLE is what they have now, if anything.
pub async fn audit_access(tx: &mut sqlx::PgConnection, who: &Actor, action: &str, node: Uuid, subject: &str, role: Option<&str>) -> Result<(), Fault> {
    sqlx::query("INSERT INTO files_audit (organization,actor,action,target,outcome,subject,role) VALUES ($1,$2,$3,$4,'success',$5,$6)")
        .bind(&who.organization).bind(who.id).bind(action).bind(node).bind(subject).bind(role).execute(tx).await?;
    Ok(())
}

pub fn if_match(headers: &HeaderMap) -> Result<i64, Fault> {
    single(headers, "if-match").ok_or(Fault(StatusCode::PRECONDITION_REQUIRED, "REVISION_REQUIRED", "The item revision is required."))?
        .strip_prefix('"').and_then(|v| v.strip_suffix('"')).and_then(|v| v.parse::<i64>().ok()).filter(|v| *v > 0).ok_or(INVALID)
}

pub fn body<T: serde::de::DeserializeOwned>(headers: &HeaderMap, bytes: &[u8]) -> Result<T, Fault> {
    if !single(headers, "content-type").is_some_and(|v| v.split(';').next() == Some("application/json")) { return Err(INVALID) }
    serde_json::from_slice(bytes).map_err(|_| INVALID)
}

async fn health(State(app): State<Arc<App>>) -> Result<StatusCode, Fault> {
    sqlx::query("SELECT id FROM node LIMIT 0").execute(&app.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Challenge { challenge: Uuid }

/// Readiness requires the database and the approved object store.
async fn readiness(State(app): State<Arc<App>>, Json(challenge): Json<Challenge>) -> Result<Json<Value>, Fault> {
    health(State(app.clone())).await?;
    app.storage.content.check().await?;
    let now = chrono::Utc::now().timestamp();
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
    let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
        "iss":app.principal,"sub":app.principal,"aud":"fp.identity","iat":now,"nbf":now,
        "exp":now+5,"jti":challenge.challenge,"scope":"identity:workload-readiness"
    })).map_err(|_| UNAVAILABLE)?);
    let message = format!("{header}.{claims}");
    let signature = URL_SAFE_NO_PAD.encode(app.readiness.sign(message.as_bytes()));
    Ok(Json(json!({"proof":format!("{message}.{signature}")})))
}

/// Prepares a connection for its next user when it comes back to the pool, also from a request that gave up at a time
/// limit or because its client went away. It covers two faults of sqlx 0.8.6, which 0.9.1 repairs, and a habit:
/// - A statement that fails after its request gave up leaves its error on the connection. sqlx then closes the
///   connection, which over TLS waits for PostgreSQL to say more and may never end, and the pool counts it as taken for
///   good. When every connection is lost, nothing is answered until a restart (issue 4449). So the error is read here.
/// - A `begin` that is given up leaves its transaction open. The next statement without a transaction of its own runs in
///   it, is answered as done and is never committed (issue 4393). So any open transaction is ended here. The pair does
///   nothing on a sound connection; `ROLLBACK` alone would put a warning into PostgreSQL's log each time. In a failed
///   transaction `BEGIN` is refused, and then only `ROLLBACK` helps.
/// - A connection keeps its buffers at the size of the largest content it has carried. So they shrink here; the last one
///   goes with the ping that the pool sends next.
async fn tidy(connection: &mut sqlx::PgConnection) -> std::result::Result<bool, sqlx::Error> {
    use sqlx::{Connection, Executor};
    let mut result = connection.execute("BEGIN; ROLLBACK").await;
    for _ in 0..3 {
        if !matches!(result, Err(sqlx::Error::Database(_))) { break; }
        result = connection.execute("ROLLBACK").await;
    }
    result?;
    connection.shrink_buffers();
    Ok(true)
}

/// A transaction whose statements may take ten minutes: for work on all files of a folder, a member or the installation.
pub async fn long(db: &PgPool) -> sqlx::Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = db.begin().await?;
    sqlx::query("SET LOCAL statement_timeout='10min'").execute(&mut *tx).await?;
    Ok(tx)
}

fn route(path: &str) -> String { format!("{PREFIX}{path}") }

#[tokio::main]
async fn main() -> Result<()> {
    rustls::crypto::ring::default_provider().install_default().map_err(|_| anyhow::anyhow!("TLS provider unavailable"))?;
    if std::env::args().nth(1).as_deref() == Some("migrate") {
        let path = std::env::var("FP_DATABASE_URL_FILE")?;
        let options = fs::read_to_string(path)?.trim().parse::<PgConnectOptions>()?.ssl_mode(PgSslMode::VerifyFull);
        let db = PgPoolOptions::new().max_connections(2).connect_with(options).await?;
        sqlx::migrate!().run(&db).await?;
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("remove-content") {
        let organization = std::env::args().nth(2).filter(|id| !id.is_empty()).context("usage: remove-content ORGANIZATION")?;
        let options = fs::read_to_string(std::env::var("FP_DATABASE_URL_FILE")?)?.trim().parse::<PgConnectOptions>()?.ssl_mode(PgSslMode::VerifyFull);
        let db = PgPoolOptions::new().max_connections(3).connect_with(options).await?;
        return worker::remove_marked(&db, &storage()?.0, &organization).await;
    }
    if std::env::args().nth(1).as_deref() == Some("quota") {
        return quota_command(std::env::args().skip(2).collect()).await;
    }
    let bundle = Path::new(BUNDLE);
    let config: Config = serde_json::from_slice(&fs::read(bundle.join("application.json"))?)?;
    let ca_path = bundle.join("gateway-ca.crt");
    let options = config.database_url.parse::<PgConnectOptions>()?.ssl_mode(PgSslMode::VerifyFull).ssl_root_cert(&ca_path)
        // A statement goes on after its request was given up, and holds its connection until one of these limits.
        // Statements that go through many files get more time from `long`.
        .options([("fp.retention_policy", "v1"), ("statement_timeout", "60000"), ("lock_timeout", "10000")]);
    let db = PgPoolOptions::new().max_connections(16).after_release(|connection, _| Box::pin(tidy(connection)))
        .connect_with(options).await?;
    let authorization = Client::new(&config.authorization_origin, &fs::read(&ca_path)?)
        .map_err(|_| anyhow::anyhow!("invalid Authorization configuration"))?;
    ensure!(config.workload_identity.starts_with("fp.workload."), "invalid workload identity");
    let readiness_key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&fs::read(bundle.join("readiness.pk8"))?)
        .map_err(|_| anyhow::anyhow!("invalid readiness key"))?;
    let (storage, quota) = storage()?;
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(&ca_path)? { roots.add(cert?)?; }
    let client = WebPkiClientVerifier::builder(Arc::new(roots)).build()?;
    let certs = CertificateDer::pem_file_iter(bundle.join("tls.crt"))?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(bundle.join("tls.key"))?;
    let tls = ServerConfig::builder().with_client_cert_verifier(client).with_single_cert(certs, key)?;
    let app = Arc::new(App {
        db, authorization, principal: config.workload_identity, readiness: readiness_key, storage,
        quota, transfers: tokio::sync::Semaphore::new(8),
        buffers: fair::Fair::new(16, 4), listings: fair::Fair::new(dav::LISTINGS.0, dav::LISTINGS.1),
        requested_archives: archive::Requested::default(), preparing: fair::Fair::new(archive::PREPARING.0, archive::PREPARING.1),
    });
    worker::spawn(app.clone());
    consolidate::spawn(app.clone());
    let router = Router::new()
        .route(&route("/nodes"), get(nodes::list))
        .route(&route("/node"), get(nodes::read).put(nodes::update))
        .route(&route("/folders"), post(nodes::create_folder))
        .route(&route("/nodes/move"), post(nodes::move_nodes))
        .route(&route("/nodes/copy"), post(nodes::copy_nodes))
        .route(&route("/nodes/trash"), post(nodes::trash))
        .route(&route("/nodes/restore"), post(nodes::restore))
        .route(&route("/nodes/delete"), post(nodes::delete))
        .route(&route("/trash"), get(nodes::trash_list))
        .route(&route("/trash/empty"), post(nodes::empty_trash))
        .route(&route("/favorites"), get(nodes::favorites))
        .route(&route("/favorite"), put(nodes::favorite).delete(nodes::unfavorite))
        .route(&route("/recent"), get(nodes::recent))
        .route(&route("/search"), get(nodes::search))
        .route(&route("/resources"), get(resources::list))
        .route(&route("/resources/search"), get(resources::search))
        .route(&route("/resources/resolve"), get(resources::resolve))
        .route(&route("/links"), post(resources::create_link))
        .route(&route("/usage"), get(transfer::usage))
        .route(&route("/admin/quotas"), get(admin::quotas))
        .route(&route("/admin/quota"), put(admin::set_quota))
        // PRD 0048 increment 2: external folders on operator-approved destinations.
        .route(&route("/admin/external"), get(external::list).post(external::create).put(external::update).delete(external::remove))
        .route(&route("/admin/external/access"), put(external::grant).delete(external::revoke))
        .route(&route("/retention"), get(retention::summary))
        .route(&route("/retention/notice"), put(retention::acknowledge))
        .route(&route("/settings"), get(retention::settings).put(retention::save_settings))
        .route(&route("/settings/{level}"), get(retention::managed::get_policy).put(retention::managed::put_policy))
        .route(&route("/settings/personal"), get(retention::personal).put(retention::write_personal))
        .route(&route("/settings/effective"), get(retention::effective))
        .route(&route("/settings/diagnosis/{member}"), get(retention::managed::diagnose))
        .route(&route("/shared"), get(nodes::shared))
        .route(&route("/shares"), get(nodes::shares).post(nodes::share).delete(nodes::unshare))
        .route(&route("/shares/recipients"),
            post(nodes::recipient_search).layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route(&route("/revisions"), get(nodes::revisions))
        .route(&route("/revision/restore"), post(nodes::restore_revision))
        .route(&route("/archives"), post(archive::create))
        .route(&route("/archive/chunk"), get(archive::chunk))
        .route(&route("/uploads"), get(transfer::uploads).post(transfer::begin))
        .route(&route("/upload"), get(transfer::status).delete(transfer::cancel)
            .put(transfer::chunk))
        .route(&route("/upload/complete"), post(transfer::complete))
        .route(&route("/content"), get(transfer::download))
        .route(&route("/content/chunk"), get(transfer::download_chunk))
        // PRD 0048: WebDAV for connected devices, reached only through the Gateway's /dav/webdav/.
        .route(&route("/device-scope"), post(dav::device_scope))
        .route(&route("/dav"), any(dav::serve))
        .route(&route("/dav/"), any(dav::serve))
        .route(&route("/dav/{*path}"), any(dav::serve))
        .route("/health", get(health))
        .route("/.well-known/fp/readiness", post(readiness))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(app);
    axum_server::bind_rustls(SocketAddr::from(([0, 0, 0, 0], 8080)), RustlsConfig::from_config(Arc::new(tls)))
        .serve(router.into_make_service()).await?;
    Ok(())
}

/// The operator's approved storage and the quota of each member. Fail closed: without the approved destination and
/// credential Files does not start.
fn storage() -> Result<(store::Storage, i64)> {
    let destination: store::Destination = serde_json::from_slice(&fs::read(DESTINATION).context("approved storage destination unavailable")?)
        .context("invalid storage destination")?;
    let content = store::Content::load(&destination, &fs::read(CREDENTIAL).context("storage credential unavailable")?)?;
    let optional = |path: &str| match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let external = store::external(optional(EXTERNAL)?.as_deref(), optional(EXTERNAL_CREDENTIAL)?.as_deref())?;
    Ok((store::Storage { content, external }, destination.member_quota_bytes))
}

/// Operator quota administration with the migration credentials:
/// `quota show ORG` lists overrides; `quota set ORG MEMBER BYTES|default` sets or clears one.
async fn quota_command(args: Vec<String>) -> Result<()> {
    let path = std::env::var("FP_DATABASE_URL_FILE")?;
    let options = fs::read_to_string(path)?.trim().parse::<PgConnectOptions>()?.ssl_mode(PgSslMode::VerifyFull);
    let db = PgPoolOptions::new().max_connections(1).connect_with(options).await?;
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["show", organization] => {
            let rows: Vec<(Uuid, i64)> = sqlx::query_as("SELECT owner, bytes FROM quota WHERE organization=$1 ORDER BY owner")
                .bind(organization).fetch_all(&db).await?;
            println!("{}", json!({"organization": organization, "overrides": rows.iter().map(|(o, b)| json!({"member": o, "bytes": b})).collect::<Vec<_>>()}));
        }
        ["set", organization, member, "default"] => {
            sqlx::query("DELETE FROM quota WHERE organization=$1 AND owner=$2").bind(organization).bind(Uuid::parse_str(member)?).execute(&db).await?;
            println!("{}", json!({"organization": organization, "member": member, "bytes": null}));
        }
        ["set", organization, member, bytes] => {
            let bytes: i64 = bytes.parse()?;
            ensure!(bytes > 0, "quota must be positive");
            // Serialize with server policy changes just as the administration route does.
            // The CLI has database access only. The configured server maximum has
            // already been checked against the storage profile when it was saved.
            let mut tx = db.begin().await?;
            retention::limits::share(&mut tx).await.map_err(|fault| anyhow::anyhow!("{}", fault.2))?;
            let limits = retention::limits::load(&mut tx, organization).await
                .map_err(|fault| anyhow::anyhow!("{}", fault.2))?;
            if let Some(cap) = limits.server_quota_limit() {
                ensure!(bytes <= cap, "quota exceeds the server maximum of {cap} bytes");
            }
            sqlx::query("INSERT INTO quota (organization,owner,bytes) VALUES ($1,$2,$3) ON CONFLICT (organization,owner) DO UPDATE SET bytes=excluded.bytes")
                .bind(organization).bind(Uuid::parse_str(member)?).bind(bytes).execute(&mut *tx).await?;
            tx.commit().await?;
            println!("{}", json!({"organization": organization, "member": member, "bytes": bytes}));
        }
        _ => anyhow::bail!("usage: quota show ORG | quota set ORG MEMBER BYTES|default"),
    }
    Ok(())
}
