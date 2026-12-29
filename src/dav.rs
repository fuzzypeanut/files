//! WebDAV for connected devices (PRD 0048): RFC 4918 class 1 over the member's own files ("My files"), with LOCK and
//! UNLOCK answered so desktop clients mount read-write. The Gateway serves this at `/dav/webdav/` and forwards to
//! `PREFIX/dav/<suffix>` with a WebDAV device proof (contracts/capabilities/dav-v1.md).
//!
//! Every request is authorized with Authorization before anything is read. Operations reuse the web application's:
//! DELETE moves to the trash, PUT over a file adds a revision, MOVE and COPY keep the name, cycle and quota checks.
//! Locks are not enforced: a lock does not exclude other writers, and concurrent overwrites are kept as revisions.

use std::sync::Arc;
use axum::{body::{Body, Bytes, to_bytes}, extract::{Request, State}, http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response}};
use chrono::{DateTime, Utc};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use quick_xml::{NsReader, events::Event, name::ResolveResult};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;
use crate::{Actor, App, Fault, PREFIX, Reply, audit, body, nodes, ok, single, store::hex, transfer};

/// The public namespace the Gateway serves this provider at. Hrefs are written in it.
const PUBLIC: &str = "/dav/webdav/";
const ALLOW: &str = "OPTIONS, PROPFIND, PROPPATCH, GET, HEAD, PUT, DELETE, MKCOL, COPY, MOVE, LOCK, UNLOCK";
const XML_LIMIT: usize = 64 * 1024;
/// The properties one request may name, and their total length with their namespaces: the answer repeats them for
/// every item.
const MAX_NAMES: usize = 128;
const MAX_NAMES_LENGTH: usize = 8 * 1024;
/// A listing is read from the database in pages of this many items, and sent in pieces of about this many bytes.
const PAGE: i64 = 200;
const PIECE: usize = 64 * 1024;
/// Path segments are encoded except for unreserved characters.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

type Dav = Result<Response, StatusCode>;

fn fault(fault: Fault) -> StatusCode {
    match fault.1 {
        "QUOTA_EXCEEDED" => StatusCode::INSUFFICIENT_STORAGE,
        "INVALID_MOVE" | "NAME_TAKEN" => StatusCode::CONFLICT,
        "PERMISSION_DENIED" => StatusCode::FORBIDDEN,
        _ => fault.0,
    }
}

impl From<Fault> for StatusCode {
    fn from(value: Fault) -> Self { fault(value) }
}

/// An item of the member's own tree. `None` stands for the root, My files.
#[derive(sqlx::FromRow, Clone)]
struct Entry {
    id: Uuid,
    kind: String,
    name: String,
    name_key: String,
    size: i64,
    content_type: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    checksum: Option<Vec<u8>>,
    /// A hash of everything above.
    state: i64,
}

macro_rules! state { () => {
    "hashtextextended(concat_ws('/', n.id, n.revision, n.kind, n.size, n.content_type, n.created_at, n.updated_at, b.checksum, n.name), 0)"
} }
const STATE: &str = state!();
const ENTRY: &str = concat!("n.id, n.kind, n.name, n.name_key, n.size, n.content_type, n.created_at, n.updated_at, b.checksum, ", state!(), " AS state
    FROM node n LEFT JOIN blob b ON b.id = n.blob");

impl Entry {
    fn folder(&self) -> bool { self.kind == "folder" }
    fn memory(&self) -> usize {
        std::mem::size_of::<Entry>() + self.kind.len() + self.name.len() + self.name_key.len() + self.content_type.len() + self.checksum.as_ref().map_or(0, Vec::len)
    }
    /// The same strong validator the content API sends: the file's chunked SHA-256.
    fn etag(&self) -> Option<String> { self.checksum.as_deref().map(|sum| format!("\"{}\"", hex(sum))) }
}

/// The member's live folder or file named NAME in PARENT. Office links and trashed items are not part of the tree.
async fn child(conn: &mut PgConnection, who: &Actor, parent: Option<Uuid>, name: &str) -> Result<Option<Entry>, StatusCode> {
    let place = if parent.is_some() { "n.parent = $3" } else { "n.parent IS NULL AND $3::uuid IS NULL" };
    Ok(sqlx::query_as(&format!("SELECT {ENTRY} WHERE n.organization=$1 AND n.owner=$2 AND {place} AND n.name_key=$4
            AND n.trashed_at IS NULL AND n.kind IN ('folder','file')"))
        .bind(&who.organization).bind(who.id).bind(parent).bind(nodes::key(name)).fetch_optional(&mut *conn).await
        .map_err(Fault::from)?)
}

/// The next items of a folder after the item AFTER, in the order of the folder's index.
async fn children(conn: &mut PgConnection, who: &Actor, parent: Option<Uuid>, after: Option<&Entry>) -> Result<Vec<Entry>, StatusCode> {
    let place = if parent.is_some() { "n.parent = $3" } else { "n.parent IS NULL AND $3::uuid IS NULL" };
    let (kind, key) = after.map_or((String::new(), String::new()), |entry| (entry.kind.clone(), entry.name_key.clone()));
    Ok(sqlx::query_as(&format!("SELECT {ENTRY} WHERE n.organization=$1 AND n.owner=$2 AND {place}
            AND n.trashed_at IS NULL AND n.kind IN ('folder','file') AND (n.kind, n.name_key) > ($4, $5)
            ORDER BY n.kind, n.name_key LIMIT $6"))
        .bind(&who.organization).bind(who.id).bind(parent).bind(kind).bind(key).bind(PAGE).fetch_all(&mut *conn).await.map_err(Fault::from)?)
}

/// The item at SEGMENTS: `Ok(None)` for the root, 404 when any step is missing or a file is walked through.
async fn resolve(conn: &mut PgConnection, who: &Actor, segments: &[String]) -> Result<Option<Entry>, StatusCode> {
    let mut current: Option<Entry> = None;
    for segment in segments {
        if current.as_ref().is_some_and(|entry| !entry.folder()) { return Err(StatusCode::NOT_FOUND) }
        current = Some(child(conn, who, current.as_ref().map(|entry| entry.id), segment).await?.ok_or(StatusCode::NOT_FOUND)?);
    }
    Ok(current)
}

/// The folder that will hold a new item at SEGMENTS (RFC 4918: 409 when it does not exist).
async fn container(conn: &mut PgConnection, who: &Actor, segments: &[String]) -> Result<Option<Uuid>, StatusCode> {
    match resolve(conn, who, segments).await {
        Ok(None) => Ok(None),
        Ok(Some(entry)) if entry.folder() => Ok(Some(entry.id)),
        Ok(Some(_)) | Err(StatusCode::NOT_FOUND) => Err(StatusCode::CONFLICT),
        Err(status) => Err(status),
    }
}

/// One decoded path segment. It must be a valid name exactly as sent: Files trims names, and a trimmed name would
/// not be found again under the path the client used.
fn segment(raw: &str) -> Result<String, StatusCode> {
    let name = percent_decode_str(raw).decode_utf8().map_err(|_| StatusCode::BAD_REQUEST)?.into_owned();
    match nodes::segment(&name) {
        Ok(valid) if valid == name => Ok(name),
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

/// Segments below a namespace path such as `a/b/` (no leading slash).
fn segments(path: &str) -> Result<Vec<String>, StatusCode> {
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.is_empty() { return Ok(Vec::new()) }
    path.split('/').map(segment).collect()
}

/// The public href of SEGMENTS; collections end in `/`.
fn href(segments: &[String], collection: bool) -> String {
    let mut href = PUBLIC.to_owned();
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 { href.push('/') }
        href.extend(utf8_percent_encode(segment, SEGMENT));
    }
    if collection && !segments.is_empty() { href.push('/') }
    href
}

/// The Destination of a COPY or MOVE. The Gateway has already checked that it names this origin's namespace.
fn destination(headers: &HeaderMap) -> Result<Vec<String>, StatusCode> {
    let value = single(headers, "destination").ok_or(StatusCode::BAD_REQUEST)?;
    let path = if value.starts_with('/') { value } else {
        let rest = value.split_once("://").map(|(_, rest)| rest).ok_or(StatusCode::BAD_REQUEST)?;
        &rest[rest.find('/').ok_or(StatusCode::BAD_GATEWAY)?..]
    };
    let target = segments(path.strip_prefix(PUBLIC).ok_or(StatusCode::BAD_GATEWAY)?)?;
    if target.is_empty() { return Err(StatusCode::FORBIDDEN) }
    Ok(target)
}

fn http_date(time: &DateTime<Utc>) -> String { time.format("%a, %d %b %Y %H:%M:%S GMT").to_string() }

fn xml(text: &str) -> String { quick_xml::escape::escape(text).into_owned() }

const MULTISTATUS: (&str, &str) = ("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">", "</D:multistatus>");

fn multistatus(body: Body) -> Response {
    (StatusCode::MULTI_STATUS, [(header::CONTENT_TYPE, "application/xml; charset=utf-8")], body).into_response()
}

fn status(code: u16, body: Option<&str>) -> Response {
    let code = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    match body {
        Some(body) => (code, [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
            format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{body}")).into_response(),
        None => code.into_response(),
    }
}

/// A requested property: its namespace and local name.
#[derive(Clone, PartialEq, Debug)]
struct Name { namespace: String, local: String }

impl Name {
    fn dav(local: &str) -> Self { Name { namespace: "DAV:".into(), local: local.into() } }

    /// The element, empty, declaring its own namespace when it is not DAV:.
    fn element(&self, index: usize) -> String {
        if self.namespace == "DAV:" { format!("<D:{}/>", self.local) }
        else if self.namespace.is_empty() { format!("<{} xmlns=\"\"/>", self.local) }
        else { format!("<x{index}:{} xmlns:x{index}=\"{}\"/>", self.local, xml(&self.namespace)) }
    }
}

/// The DAV: properties Files keeps; the RFC 4331 quota properties are not part of `allprop`.
const LIVE: [&str; 9] = ["resourcetype", "displayname", "getcontentlength", "getcontenttype", "getetag", "getlastmodified",
    "creationdate", "supportedlock", "lockdiscovery"];
const QUOTA: [&str; 2] = ["quota-used-bytes", "quota-available-bytes"];

#[derive(Debug, PartialEq)]
enum Find { All, Names, Props(Vec<Name>) }

/// The root element of a request body and the different properties it names (inside `prop`, at any depth below the root).
fn parse(body: &[u8]) -> Result<(String, Vec<Name>, Vec<String>), StatusCode> {
    let mut reader = NsReader::from_reader(body);
    reader.config_mut().trim_text(true);
    let (mut root, mut names, mut locals, mut stack) = (String::new(), Vec::new(), Vec::new(), Vec::<String>::new());
    let (mut count, mut length) = (0usize, 0usize);
    loop {
        let (namespace, event) = reader.read_resolved_event().map_err(|_| StatusCode::BAD_REQUEST)?;
        let namespace = match namespace {
            ResolveResult::Bound(ns) => std::str::from_utf8(ns.as_ref()).map_err(|_| StatusCode::BAD_REQUEST)?.to_owned(),
            ResolveResult::Unbound => String::new(),
            ResolveResult::Unknown(_) => return Err(StatusCode::BAD_REQUEST),
        };
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                count += 1;
                if count > 1024 || stack.len() > 32 { return Err(StatusCode::BAD_REQUEST) }
                let local = std::str::from_utf8(tag.local_name().as_ref()).map_err(|_| StatusCode::BAD_REQUEST)?.to_owned();
                if root.is_empty() {
                    if namespace != "DAV:" { return Err(StatusCode::BAD_REQUEST) }
                    root = local.clone();
                }
                if stack.last().map(String::as_str) == Some("prop") {
                    let name = Name { namespace: namespace.clone(), local: local.clone() };
                    if !names.contains(&name) {
                        length += xml(&name.namespace).len() + name.local.len();
                        if names.len() == MAX_NAMES || length > MAX_NAMES_LENGTH { return Err(StatusCode::BAD_REQUEST) }
                        names.push(name);
                    }
                }
                if namespace == "DAV:" { locals.push(local.clone()) }
                if matches!(event, Event::Start(_)) { stack.push(if namespace == "DAV:" { local } else { String::new() }) }
            }
            Event::End(_) => { stack.pop().ok_or(StatusCode::BAD_REQUEST)?; }
            Event::DocType(_) | Event::GeneralRef(_) => return Err(StatusCode::BAD_REQUEST),
            Event::Eof => break,
            _ => {}
        }
    }
    if root.is_empty() || !stack.is_empty() { return Err(StatusCode::BAD_REQUEST) }
    Ok((root, names, locals))
}

fn propfind(body: &[u8]) -> Result<Find, StatusCode> {
    if body.iter().all(u8::is_ascii_whitespace) { return Ok(Find::All) }
    let (root, names, locals) = parse(body)?;
    if root != "propfind" { return Err(StatusCode::BAD_REQUEST) }
    Ok(if locals.iter().any(|local| local == "propname") { Find::Names }
        else if locals.iter().any(|local| local == "allprop") { Find::All }
        else if locals.iter().any(|local| local == "prop") { Find::Props(names) }
        else { return Err(StatusCode::BAD_REQUEST) })
}

/// The member's storage standing for the RFC 4331 quota properties: (used, available).
async fn standing(app: &App, who: &Actor) -> Result<(i64, i64), StatusCode> {
    let mut conn = app.db.acquire().await.map_err(Fault::from)?;
    let (used, reserved, quota) = transfer::standing(&mut conn, &who.organization, who.id, app.quota).await?;
    Ok((used, (quota - used - reserved).max(0)))
}

/// One resource's `response`: the found properties under 200 and the rest under 404.
fn response(path: &[String], entry: Option<&Entry>, find: &Find, quota: (i64, i64)) -> String {
    let collection = entry.is_none_or(Entry::folder);
    let value = |local: &str| -> Option<String> {
        Some(match local {
            "resourcetype" => if collection { "<D:resourcetype><D:collection/></D:resourcetype>".into() } else { "<D:resourcetype/>".into() },
            "displayname" => format!("<D:displayname>{}</D:displayname>", xml(entry.map_or("My files", |e| e.name.as_str()))),
            "getcontentlength" => format!("<D:getcontentlength>{}</D:getcontentlength>", entry.filter(|e| !e.folder())?.size),
            "getcontenttype" => format!("<D:getcontenttype>{}</D:getcontenttype>",
                xml(entry.filter(|e| !e.folder()).map(|e| if e.content_type.is_empty() { "application/octet-stream" } else { e.content_type.as_str() })?)),
            "getetag" => format!("<D:getetag>{}</D:getetag>", xml(&entry.filter(|e| !e.folder())?.etag()?)),
            "getlastmodified" => format!("<D:getlastmodified>{}</D:getlastmodified>", http_date(&entry?.updated_at)),
            "creationdate" => format!("<D:creationdate>{}</D:creationdate>",
                entry?.created_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            "supportedlock" => "<D:supportedlock><D:lockentry><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry>\
                <D:lockentry><D:lockscope><D:shared/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry></D:supportedlock>".into(),
            "lockdiscovery" => "<D:lockdiscovery/>".into(),
            "quota-used-bytes" if collection => format!("<D:quota-used-bytes>{}</D:quota-used-bytes>", quota.0),
            "quota-available-bytes" if collection => format!("<D:quota-available-bytes>{}</D:quota-available-bytes>", quota.1),
            _ => return None,
        })
    };
    let (mut found, mut missing) = (String::new(), String::new());
    match find {
        Find::All => for local in LIVE { if let Some(text) = value(local) { found.push_str(&text) } },
        Find::Names => for local in LIVE.iter().chain(QUOTA.iter()) {
            if value(local).is_some() { found.push_str(&Name::dav(local).element(0)) }
        },
        Find::Props(names) => for (index, name) in names.iter().enumerate() {
            match (name.namespace == "DAV:").then(|| value(&name.local)).flatten() {
                Some(text) => found.push_str(&text),
                None => missing.push_str(&name.element(index)),
            }
        },
    }
    let mut out = format!("<D:response><D:href>{}</D:href>", xml(&href(path, collection)));
    if !found.is_empty() { out.push_str(&format!("<D:propstat><D:prop>{found}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>")) }
    if !missing.is_empty() { out.push_str(&format!("<D:propstat><D:prop>{missing}</D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat>")) }
    out.push_str("</D:response>");
    out
}

async fn read_small(body: Body) -> Result<Bytes, StatusCode> {
    to_bytes(body, XML_LIMIT).await.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)
}

/// The Gateway's scope check when a member issues a WebDAV credential: the one scope is `personal`, the member's own
/// files (contracts/capabilities/dav-v1.md).
pub async fn device_scope(State(app): State<Arc<App>>, headers: HeaderMap, bytes: Bytes) -> Reply {
    crate::actor(&app, &headers).await?;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Scope { books: Vec<String> }
    let scope: Scope = body(&headers, &bytes)?;
    ok(json!({"allowed": scope.books == ["personal"]}))
}

pub async fn serve(State(app): State<Arc<App>>, request: Request) -> Response {
    match handle(app, request).await {
        Ok(response) => response,
        Err(code) => code.into_response(),
    }
}

async fn handle(app: Arc<App>, request: Request) -> Dav {
    let (parts, body) = request.into_parts();
    let who = crate::device(&app, &parts.headers).await.map_err(fault)?;
    let suffix = parts.uri.path().strip_prefix(PREFIX).and_then(|path| path.strip_prefix("/dav"))
        .ok_or(StatusCode::NOT_FOUND)?;
    if parts.uri.query().is_some() { return Err(StatusCode::BAD_REQUEST) }
    let path = segments(suffix.strip_prefix('/').unwrap_or(suffix))?;
    let headers = &parts.headers;
    match parts.method.as_str() {
        "OPTIONS" => Ok((StatusCode::OK, [("dav", "1, 2"), ("allow", ALLOW), ("ms-author-via", "DAV")]).into_response()),
        "PROPFIND" => find(app.clone(), who, path, headers, body).await,
        "PROPPATCH" => patch(&app, &who, &path, body).await,
        "GET" | "HEAD" => get(app.clone(), &who, &path, headers, parts.method.as_str() == "HEAD").await,
        "PUT" => put(app.clone(), &who, &path, headers, body).await,
        "DELETE" => delete(&app, &who, &path).await,
        "MKCOL" => mkcol(&app, &who, &path, body).await,
        "MOVE" | "COPY" => relocate(&app, &who, &path, headers, parts.method.as_str() == "MOVE").await,
        "LOCK" => lock(app.clone(), &who, &path, headers, body).await,
        "UNLOCK" => {
            single(headers, "lock-token").ok_or(StatusCode::BAD_REQUEST)?;
            resolve(&mut *app.db.acquire().await.map_err(Fault::from)?, &who, &path).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        _ => Ok((StatusCode::METHOD_NOT_ALLOWED, [("allow", ALLOW)]).into_response()),
    }
}

/// Bounds listings that are larger than a page: for the whole service, and for one member.
pub const LISTINGS: (usize, usize) = (8, 2);
/// About the memory of the items of one listing.
const LISTING: usize = 4 * 1024 * 1024;

/// A folder as one state of the database.
struct Listing { folder: Option<Entry>, items: Vec<Entry>, complete: bool }

/// Reads the folder at PATH and its items, up to about LIMIT bytes of them, in one snapshot. The connection is free
/// before anything is sent, so it never waits for the client.
async fn list(app: &App, who: &Actor, path: &[String], limit: usize) -> Result<Listing, StatusCode> {
    let mut tx = app.db.begin().await.map_err(Fault::from)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await.map_err(Fault::from)?;
    let folder = resolve(&mut tx, who, path).await?;
    let mut listing = Listing { items: Vec::new(), complete: folder.as_ref().is_some_and(|entry| !entry.folder()), folder };
    let mut length = 0;
    while !listing.complete && length < limit {
        let page = children(&mut tx, who, listing.folder.as_ref().map(|entry| entry.id), listing.items.last()).await?;
        listing.complete = (page.len() as i64) < PAGE;
        length += page.iter().map(Entry::memory).sum::<usize>();
        listing.items.extend(page);
    }
    Ok(listing)
}

/// Which items were sent: their number, and the combination of their states.
#[derive(Default, PartialEq, Debug)]
struct Sent { count: i64, states: i64 }

impl Sent {
    fn add(&mut self, entry: &Entry) { self.count += 1; self.states ^= entry.state; }
}

/// Whether PATH still leads to FOLDER, and its items are now exactly those that were sent.
async fn unchanged(app: &App, who: &Actor, path: &[String], folder: Option<&Entry>, sent: &Sent) -> Result<bool, StatusCode> {
    let mut tx = app.db.begin().await.map_err(Fault::from)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await.map_err(Fault::from)?;
    let now = resolve(&mut tx, who, path).await?;
    if now.as_ref().map(|entry| (entry.id, entry.state)) != folder.map(|entry| (entry.id, entry.state)) { return Ok(false) }
    let place = if folder.is_some() { "n.parent = $3" } else { "n.parent IS NULL AND $3::uuid IS NULL" };
    let (count, states): (i64, i64) = sqlx::query_as(&format!("SELECT count(*), coalesce(bit_xor({STATE}), 0)
            FROM node n LEFT JOIN blob b ON b.id = n.blob WHERE n.organization=$1 AND n.owner=$2 AND {place}
            AND n.trashed_at IS NULL AND n.kind IN ('folder','file')"))
        .bind(&who.organization).bind(who.id).bind(folder.map(|entry| entry.id)).fetch_one(&mut *tx).await.map_err(Fault::from)?;
    Ok(*sent == Sent { count, states })
}

async fn find(app: Arc<App>, who: Actor, path: Vec<String>, headers: &HeaderMap, body: Body) -> Dav {
    let item = |entry: &Entry, path: &[String], find: &Find, quota| {
        let path: Vec<String> = path.iter().chain([&entry.name]).cloned().collect();
        response(&path, Some(entry), find, quota)
    };
    let depth = match single(headers, "depth") {
        Some("0") => 0,
        Some("1") => 1,
        _ => return Ok(status(403, Some("<D:error xmlns:D=\"DAV:\"><D:propfind-finite-depth/></D:error>"))),
    };
    let find = propfind(&read_small(body).await?)?;
    // One connection at a time: requests that each hold one and wait for another would stop one another.
    let quota = standing(&app, &who).await?;
    if depth == 0 {
        let entry = { resolve(&mut *app.db.acquire().await.map_err(Fault::from)?, &who, &path).await? };
        return Ok(multistatus(Body::from(format!("{}{}{}", MULTISTATUS.0, response(&path, entry.as_ref(), &find, quota), MULTISTATUS.1))));
    }
    let mut listing = list(&app, &who, &path, 1).await?;
    let mut first = format!("{}{}", MULTISTATUS.0, response(&path, listing.folder.as_ref(), &find, quota));
    if listing.complete {
        // As much as waits for a client anyway goes out at once.
        for entry in &listing.items {
            if first.len() > PIECE { break }
            first.push_str(&item(entry, &path, &find, quota));
        }
        if first.len() <= PIECE { return Ok(multistatus(Body::from(first + MULTISTATUS.1))) }
    }
    // Every larger answer takes a place, whatever makes it large. The folder is read again as one state, as far as that
    // fits in memory, and sent in pieces.
    drop((listing, first));
    let place = app.listings.place(&who).await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    listing = list(&app, &who, &path, LISTING).await?;
    let first = format!("{}{}", MULTISTATUS.0, response(&path, listing.folder.as_ref(), &find, quota));
    Ok(multistatus(transfer::pieces(move |to| async move {
        let Listing { folder, mut items, complete } = listing;
        let (mut out, mut sent, mut last) = (first, Sent::default(), complete);
        loop {
            for entry in &items {
                sent.add(entry);
                out.push_str(&item(entry, &path, &find, quota));
                if out.len() >= PIECE { to.send(&place, std::mem::take(&mut out).into()).await?; }
            }
            if last { break }
            let mut conn = app.db.acquire().await.ok()?;
            items = children(&mut conn, &who, folder.as_ref().map(|entry| entry.id), items.last()).await.ok()?;
            last = (items.len() as i64) < PAGE;
        }
        // Items that were read later belong to a later state. Without this check a client could take an item that was
        // moved in between for deleted. An answer without its end is an error for the client, which asks again.
        if !complete && !unchanged(&app, &who, &path, folder.as_ref(), &sent).await.ok()? { return None }
        out.push_str(MULTISTATUS.1);
        to.send(&place, out.into()).await
    })))
}

/// Files keeps no dead properties: every change is refused per property (RFC 4918 §9.2).
async fn patch(app: &App, who: &Actor, path: &[String], body: Body) -> Dav {
    let (root, names, _) = parse(&read_small(body).await?)?;
    if root != "propertyupdate" { return Err(StatusCode::BAD_REQUEST) }
    let entry = resolve(&mut *app.db.acquire().await.map_err(Fault::from)?, who, path).await?;
    let props: String = names.iter().enumerate().map(|(index, name)| name.element(index)).collect();
    Ok(multistatus(Body::from(format!("{}<D:response><D:href>{}</D:href><D:propstat><D:prop>{props}</D:prop>\
        <D:status>HTTP/1.1 403 Forbidden</D:status></D:propstat></D:response>{}",
        MULTISTATUS.0, xml(&href(path, entry.as_ref().is_none_or(Entry::folder))), MULTISTATUS.1))))
}

async fn get(app: Arc<App>, who: &Actor, path: &[String], headers: &HeaderMap, head: bool) -> Dav {
    let entry = resolve(&mut *app.db.acquire().await.map_err(Fault::from)?, who, path).await?;
    let Some(entry) = entry.filter(|entry| !entry.folder()) else {
        return Ok((StatusCode::METHOD_NOT_ALLOWED, [("allow", "OPTIONS, PROPFIND, PROPPATCH, DELETE, MKCOL, COPY, MOVE, LOCK, UNLOCK")]).into_response());
    };
    let modified = http_date(&entry.updated_at);
    if head {
        let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_LENGTH, entry.size.to_string()), (header::ACCEPT_RANGES, "bytes".to_owned()),
            (header::LAST_MODIFIED, modified)]).into_response();
        if let Some(etag) = entry.etag().and_then(|etag| etag.parse().ok()) { response.headers_mut().insert(header::ETAG, etag); }
        return Ok(response);
    }
    let mut response = transfer::content(app, who, entry.id, None, single(headers, "range")).await?;
    response.headers_mut().insert(header::LAST_MODIFIED, modified.parse().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?);
    Ok(response)
}

async fn put(app: Arc<App>, who: &Actor, path: &[String], headers: &HeaderMap, body: Body) -> Dav {
    let (name, parent_path) = path.split_last().ok_or(StatusCode::METHOD_NOT_ALLOWED)?;
    let (parent, existing) = {
        let mut conn = app.db.acquire().await.map_err(Fault::from)?;
        let parent = container(&mut conn, who, parent_path).await?;
        let existing = child(&mut conn, who, parent, name).await?;
        if existing.is_none() {
            // An Office link may hold the name; it is not part of the tree, so the name cannot be used here.
            nodes::free_name(&mut conn, &who.organization, who.id, parent, name, false).await?;
        }
        (parent, existing)
    };
    if existing.as_ref().is_some_and(Entry::folder) { return Err(StatusCode::METHOD_NOT_ALLOWED) }
    if single(headers, "if-none-match") == Some("*") && existing.is_some() { return Err(StatusCode::PRECONDITION_FAILED) }
    if let Some(expected) = single(headers, "if-match")
        && expected != "*" && existing.as_ref().and_then(Entry::etag).as_deref() != Some(expected) {
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    if headers.contains_key(header::CONTENT_RANGE) { return Err(StatusCode::BAD_REQUEST) }
    if existing.is_none() { nodes::valid_name(name)?; }
    let declared = match single(headers, "content-length") {
        Some(value) => Some(value.parse::<i64>().map_err(|_| StatusCode::BAD_REQUEST)?),
        None => None,
    };
    let replace = existing.as_ref().map(|entry| entry.id);
    let node = transfer::receive(app.clone(), who, parent, replace, name, declared, body.into_data_stream()).await?;
    let etag: Option<Vec<u8>> = sqlx::query_scalar("SELECT b.checksum FROM node n JOIN blob b ON b.id=n.blob WHERE n.id=$1")
        .bind(node).fetch_optional(&app.db).await.map_err(Fault::from)?.flatten();
    let mut response = if replace.is_some() { StatusCode::NO_CONTENT } else { StatusCode::CREATED }.into_response();
    if let Some(value) = etag.and_then(|sum| format!("\"{}\"", hex(&sum)).parse().ok()) { response.headers_mut().insert(header::ETAG, value); }
    Ok(response)
}

async fn delete(app: &App, who: &Actor, path: &[String]) -> Dav {
    if path.is_empty() { return Err(StatusCode::FORBIDDEN) }
    let mut tx = crate::long(&app.db).await.map_err(Fault::from)?;
    let entry = resolve(&mut tx, who, path).await?.ok_or(StatusCode::FORBIDDEN)?;
    nodes::trash_one(&mut tx, who, entry.id).await?;
    tx.commit().await.map_err(Fault::from)?;
    audit(&app.db, who, "node.trash", Some(entry.id), "1").await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn mkcol(app: &App, who: &Actor, path: &[String], body: Body) -> Dav {
    if !read_small(body).await?.is_empty() { return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE) }
    let (name, parent_path) = path.split_last().ok_or(StatusCode::METHOD_NOT_ALLOWED)?;
    let parent = container(&mut *app.db.acquire().await.map_err(Fault::from)?, who, parent_path).await?;
    match nodes::create_folder_as(app, who, parent, name).await {
        Ok(_) => Ok(StatusCode::CREATED.into_response()),
        Err(Fault(_, "NAME_TAKEN", _)) => Err(StatusCode::METHOD_NOT_ALLOWED),
        Err(error) => Err(fault(error)),
    }
}

/// MOVE and COPY within the member's tree. An item overwritten with `Overwrite: T` goes to the trash first.
async fn relocate(app: &App, who: &Actor, path: &[String], headers: &HeaderMap, moving: bool) -> Dav {
    let target = destination(headers)?;
    let overwrite = match single(headers, "overwrite") { None | Some("T") => true, Some("F") => false, _ => return Err(StatusCode::BAD_REQUEST) };
    if path.is_empty() { return Err(StatusCode::FORBIDDEN) }
    let (name, parent_path) = target.split_last().ok_or(StatusCode::FORBIDDEN)?;
    if path.last() != Some(name) { nodes::valid_name(name)?; }
    let mut tx = crate::long(&app.db).await.map_err(Fault::from)?;
    let source = resolve(&mut tx, who, path).await?.ok_or(StatusCode::FORBIDDEN)?;
    let parent = container(&mut tx, who, parent_path).await?;
    let existing = child(&mut tx, who, parent, name).await?;
    if existing.as_ref().is_some_and(|entry| entry.id == source.id) { return Err(StatusCode::FORBIDDEN) }
    if existing.is_some() && !overwrite { return Err(StatusCode::PRECONDITION_FAILED) }
    if let Some(entry) = &existing { nodes::trash_one(&mut tx, who, entry.id).await?; }
    if moving {
        let (node, _) = nodes::access(&mut tx, who, source.id).await?;
        let renamed = node.parent == parent;
        nodes::relocate(&mut tx, who, &node, parent, name).await?;
        tx.commit().await.map_err(Fault::from)?;
        audit(&app.db, who, if renamed { "node.rename" } else { "node.move" }, Some(source.id), "success").await?;
    } else {
        if source.folder() && single(headers, "depth") == Some("0") { return Err(StatusCode::FORBIDDEN) }
        // The overwritten item's trashing commits before the copy, which runs in its own transactions.
        tx.commit().await.map_err(Fault::from)?;
        nodes::copy_as(app, who, &[source.id], parent, Some(name)).await?;
    }
    let overwritten = existing.is_some();
    if let Some(entry) = existing { audit(&app.db, who, "node.trash", Some(entry.id), "1").await?; }
    Ok(if overwritten { StatusCode::NO_CONTENT } else { StatusCode::CREATED }.into_response())
}

/// Locks are answered so desktop clients mount read-write; they do not exclude other writers (module comment).
/// LOCK on an unmapped name creates an empty file (RFC 4918 §9.10.4); a refresh echoes the token it names.
async fn lock(app: Arc<App>, who: &Actor, path: &[String], headers: &HeaderMap, body: Body) -> Dav {
    let body = read_small(body).await?;
    let (token, shared, fresh) = if body.iter().all(u8::is_ascii_whitespace) {
        let value = single(headers, "if").ok_or(StatusCode::BAD_REQUEST)?;
        let start = value.find("<opaquelocktoken:").ok_or(StatusCode::PRECONDITION_FAILED)? + 1;
        let end = start + value[start..].find('>').ok_or(StatusCode::BAD_REQUEST)?;
        (value[start..end].to_owned(), false, false)
    } else {
        let (root, _, locals) = parse(&body)?;
        if root != "lockinfo" { return Err(StatusCode::BAD_REQUEST) }
        (format!("opaquelocktoken:{}", Uuid::new_v4()), locals.iter().any(|local| local == "shared"), true)
    };
    let entry = { resolve(&mut *app.db.acquire().await.map_err(Fault::from)?, who, path).await };
    let (code, collection) = match entry {
        Ok(entry) => (StatusCode::OK, entry.as_ref().is_none_or(Entry::folder)),
        Err(StatusCode::NOT_FOUND) if fresh => {
            let (name, parent_path) = path.split_last().ok_or(StatusCode::NOT_FOUND)?;
            nodes::valid_name(name)?;
            let parent = container(&mut *app.db.acquire().await.map_err(Fault::from)?, who, parent_path).await?;
            let empty = futures::stream::empty::<Result<Bytes, std::convert::Infallible>>();
            transfer::receive(app.clone(), who, parent, None, name, Some(0), empty).await?;
            (StatusCode::CREATED, false)
        }
        Err(code) => return Err(code),
    };
    let depth = if single(headers, "depth") == Some("0") { "0" } else { "infinity" };
    let scope = if shared { "shared" } else { "exclusive" };
    let body = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:prop xmlns:D=\"DAV:\"><D:lockdiscovery><D:activelock>\
        <D:locktype><D:write/></D:locktype><D:lockscope><D:{scope}/></D:lockscope><D:depth>{depth}</D:depth>\
        <D:timeout>Second-3600</D:timeout><D:locktoken><D:href>{}</D:href></D:locktoken>\
        <D:lockroot><D:href>{}</D:href></D:lockroot></D:activelock></D:lockdiscovery></D:prop>", xml(&token), xml(&href(path, collection)));
    let mut response = (code, [(header::CONTENT_TYPE, "application/xml; charset=utf-8")], body).into_response();
    if fresh { response.headers_mut().insert("lock-token", format!("<{token}>").parse().map_err(|_| StatusCode::BAD_REQUEST)?); }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_decode_to_exact_valid_names_and_hrefs_encode_them() {
        assert_eq!(segments("").unwrap(), Vec::<String>::new());
        assert_eq!(segments("Docs/Report%202026.pdf").unwrap(), ["Docs", "Report 2026.pdf"]);
        assert_eq!(segments("caf%C3%A9/").unwrap(), ["café"]);
        assert_eq!(segments("100%25").unwrap(), ["100%"]);
        for bad in ["a//b", "..", "a/%2e%2e", "%20padded", "a%2Fb", "a%5Cb", "a%00", "%C3"] {
            assert!(segments(bad).is_err(), "{bad}");
        }
        let path = ["Docs".to_owned(), "Report 2026 (final).pdf".to_owned(), "café".to_owned()];
        assert_eq!(href(&path, false), "/dav/webdav/Docs/Report%202026%20%28final%29.pdf/caf%C3%A9");
        assert_eq!(href(&path[..1], true), "/dav/webdav/Docs/");
        assert_eq!(href(&[], true), "/dav/webdav/");
        assert_eq!(segments(href(&path, false).strip_prefix(PUBLIC).unwrap()).unwrap(), path);
    }

    #[test]
    fn destinations_are_absolute_or_rooted_paths_in_the_namespace() {
        let mut headers = HeaderMap::new();
        for (value, expected) in [("https://fp.example/dav/webdav/a/b%20c", Ok(vec!["a".to_owned(), "b c".to_owned()])),
            ("/dav/webdav/a/", Ok(vec!["a".to_owned()])), ("/dav/webdav/", Err(StatusCode::FORBIDDEN)),
            ("/dav/carddav/books/x", Err(StatusCode::BAD_GATEWAY)), ("/dav/webdav/a/../b", Err(StatusCode::BAD_REQUEST))] {
            headers.insert("destination", value.parse().unwrap());
            assert_eq!(destination(&headers), expected, "{value}");
        }
    }

    #[test]
    fn propfind_bodies() {
        assert_eq!(propfind(b"").unwrap(), Find::All);
        assert_eq!(propfind(br#"<?xml version="1.0"?><D:propfind xmlns:D="DAV:"><D:allprop/></D:propfind>"#).unwrap(), Find::All);
        assert_eq!(propfind(br#"<propfind xmlns="DAV:"><propname/></propfind>"#).unwrap(), Find::Names);
        let Find::Props(names) = propfind(br#"<propfind xmlns="DAV:" xmlns:z="urn:x"><prop><getetag/><z:color/><quota-used-bytes/></prop></propfind>"#)
            .unwrap() else { panic!() };
        assert_eq!(names, [Name::dav("getetag"), Name { namespace: "urn:x".into(), local: "color".into() }, Name::dav("quota-used-bytes")]);
        for bad in [&b"<propfind/>"[..], b"<D:propfind xmlns:D=\"DAV:\">", b"<!DOCTYPE x><propfind xmlns=\"DAV:\"/>",
            b"<D:lockinfo xmlns:D=\"DAV:\"/>", b"<q:propfind xmlns:q=\"urn:q\"><q:prop/></q:propfind>"] {
            assert!(propfind(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn requested_properties_are_bounded() {
        let ask = |props: String, namespace: String| propfind(format!("<D:propfind xmlns:D=\"DAV:\" xmlns:x=\"{namespace}\"><D:prop>{props}</D:prop></D:propfind>").as_bytes());
        let many = |count: usize| (0..count).map(|index| format!("<x:p{index}/>")).collect::<String>();
        assert!(matches!(ask(many(MAX_NAMES), "urn:x".into()), Ok(Find::Props(names)) if names.len() == MAX_NAMES));
        assert_eq!(ask(many(MAX_NAMES + 1), "urn:x".into()), Err(StatusCode::BAD_REQUEST));
        assert_eq!(ask(many(9), "n".repeat(MAX_NAMES_LENGTH / 8)), Err(StatusCode::BAD_REQUEST));
        assert_eq!(ask(many(1), "&amp;".repeat(MAX_NAMES_LENGTH / 5 + 1)), Err(StatusCode::BAD_REQUEST), "the length in the answer counts");
        // Naming a property again does not repeat it in the answer.
        assert_eq!(ask("<D:getetag/>".repeat(1000), "urn:x".into()), Ok(Find::Props(vec![Name::dav("getetag")])));
    }

    #[test]
    fn responses_list_found_and_missing_properties() {
        let now = Utc::now();
        let file = Entry { id: Uuid::nil(), kind: "file".into(), name: "a & b.txt".into(), name_key: "a & b.txt".into(), state: 0, size: 5, content_type: "text/plain".into(),
            created_at: now, updated_at: now, checksum: Some(vec![0xab; 32]) };
        let folder = Entry { kind: "folder".into(), checksum: None, ..file.clone() };
        let path = ["a & b.txt".to_owned()];
        let all = response(&path, Some(&file), &Find::All, (1, 2));
        assert!(all.contains("<D:href>/dav/webdav/a%20%26%20b.txt</D:href>") && all.contains("<D:displayname>a &amp; b.txt</D:displayname>"));
        assert!(all.contains(&format!("<D:getetag>&quot;{}&quot;</D:getetag>", "ab".repeat(32))) && all.contains("<D:getcontentlength>5</D:getcontentlength>"));
        assert!(!all.contains("quota") && !all.contains("404"));
        let asked = Find::Props(vec![Name::dav("getcontentlength"), Name::dav("quota-available-bytes"), Name { namespace: "urn:x".into(), local: "c".into() }]);
        let on_folder = response(&path, Some(&folder), &asked, (1, 2));
        assert!(on_folder.contains("<D:quota-available-bytes>2</D:quota-available-bytes>"));
        assert!(on_folder.contains("<D:getcontentlength/>") && on_folder.contains("<x2:c xmlns:x2=\"urn:x\"/>") && on_folder.contains("404 Not Found"));
        assert!(on_folder.contains("<D:href>/dav/webdav/a%20%26%20b.txt/</D:href>"));
        let root = response(&[], None, &Find::Names, (0, 0));
        assert!(root.contains("<D:resourcetype/>") && root.contains("<D:quota-used-bytes/>") && !root.contains("getetag"));
    }
}
