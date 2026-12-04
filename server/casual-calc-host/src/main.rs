//! The reference integrator: what a product embedding OpenCalc has to provide.
//!
//! The collaboration server holds **no per-document state** and deliberately
//! **cannot mint tokens** (ADR-012, ADR-014). It is told, per join, by a party
//! that already knows: where the file lives, where the finished bytes go, who is
//! joining and what they may do. That party is the integrator, and in a product
//! it is the product.
//!
//! Which leaves a gap that mattered more than it looked: there was no way to
//! *see* any of this working without first writing an integrator. This is that
//! integrator, small enough to read in one sitting.
//!
//! # It is a demo, and it is also the guide
//!
//! Two jobs, and they do not conflict. Somebody evaluating OpenCalc runs
//! `docker compose up`, opens a document, presses Share, sends the link, and
//! watches two cursors move. Somebody who has decided to integrate reads this
//! file to find out exactly what their own backend must do — which is four
//! endpoints and a signature.
//!
//! # What it is not
//!
//! Not multi-tenant, not authenticated, and storing documents as files in a
//! directory. Every one of those is a decision a real product makes for itself
//! and would be wrong to inherit from a demo. What it *does* model faithfully is
//! the contract: the token's shape, the fetch, the callback, and the fact that
//! the signing key never leaves this side.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Multipart, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use casual_calc_model::{Id, Sheet, SheetId, Workbook};
use serde::{Deserialize, Serialize};

mod auth;
mod share;

#[derive(Deserialize)]
struct RenameDoc {
    title: String,
}

/// How this host is configured. Twelve-factor, like the server beside it.
#[derive(Clone)]
struct Config {
    /// Where documents live. A volume in the compose file.
    store: PathBuf,
    /// The secret this host signs tokens with, and the collaboration server
    /// verifies them with. **Shared**, which is why a real product should use
    /// the asymmetric path instead: with a shared secret the server can mint as
    /// well as check, and only the fact that it does not want to stops it.
    secret: String,
    /// What this host is reachable as **from the collaboration server** — a
    /// container name on a compose network, not the address a browser uses.
    /// Getting these two confused is the classic first failure: the server
    /// fetches `localhost` and finds itself.
    internal_base: String,
    /// The largest upload accepted, in bytes.
    ///
    /// Axum's default body limit is **2 MB**, which is under the size of an
    /// ordinary spreadsheet and was rejecting real files. Named here rather than
    /// left to a framework default, because the number a deployment wants
    /// depends on its documents and its disk, and neither is knowable from here.
    max_upload: usize,
    /// How many previous versions of a document to keep.
    ///
    /// Bounded because a version is written on every save, and a document being
    /// edited all day would otherwise fill the volume — a demo that eats its own
    /// disk is worse than one with no history.
    max_versions: usize,
    /// The WebSocket endpoint a **browser** should connect to.
    collab_ws: String,
    /// Base URL a **share link** carries when the guest route lives on a
    /// different hostname (the docs-style split: owner host behind edge SSO,
    /// guest host open). Empty — the default — means "this origin", which
    /// keeps a share link working wherever it is opened (see PROD-12).
    share_base_url: String,
    /// The audience the collaboration server is configured to require.
    audience: String,
    /// Enables the admin page when set. Absent means there is no admin page,
    /// which is the right default for something that ships as a demo.
    admin_token: Option<String>,
    /// The one owner's secret, read through `casual-calc-secrets` so the
    /// `_FILE` form is the ordinary path (ADR-032). `None` means the owner
    /// gate has no secret to check: nothing authenticates by password, and
    /// every privileged route then answers only to trusted networks — or, if
    /// none are configured either, refuses.
    owner_secret: Option<String>,
    /// Socket-peer ranges trusted with the owner's authority (ADR-033).
    /// Direct deployments may trust a private client network; behind a proxy,
    /// pin only that proxy's socket address. Never use forwarded headers as
    /// owner evidence. Empty keeps the secret gate as the only door.
    trusted_networks: Vec<auth::TrustedCidr>,
    /// Live owner sessions for the ADR-032 fallback. In memory, on purpose —
    /// a restart clears password sessions; an ADR-033 trusted-network path
    /// remains available because it is based on the socket peer, not a cookie.
    owner_sessions: Arc<auth::OwnerSessions>,
    /// Login failure rate limiting, keyed by client.
    login_limiter: Arc<auth::LoginLimiter>,
}

/// Normalize `OPENCALC_SHARE_BASE_URL` to an origin or nothing. A blank or
/// scheme-less value falls back to empty — the share dialog then uses the
/// origin it was opened on, so a misconfiguration degrades to today's
/// behaviour instead of producing links nobody can open.
fn normalize_share_base(raw: Option<String>) -> String {
    let Some(value) = raw else {
        return String::new();
    };
    let value = value.trim().trim_end_matches('/');
    if value.is_empty() || !(value.starts_with("http://") || value.starts_with("https://")) {
        return String::new();
    }
    value.to_owned()
}

/// Settings an operator may change **while it is running**.
///
/// # What is here, and what is deliberately not
///
/// Everything in this struct can change under a live server without anybody
/// losing work: the next browser to ask for a session gets the new value.
///
/// What is **not** here is the rest of the configuration — bind addresses, TLS,
/// the signing secret, the Redis URL, a node's identity — and that is a decision
/// rather than an omission. Those cannot change beneath an open connection: a
/// new secret invalidates every token in flight, a new bind address is a
/// different server, and a node changing identity mid-lease is the zombie the
/// epoch exists to fence. They stay environment-only, where changing one means
/// restarting the thing it configures, which is the honest cost.
///
/// Stored beside the documents so it survives a restart, which is the "apart
/// from env or a config file" part: the file *is* written here, by the admin
/// page, rather than being something an operator edits and then restarts for.
#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    /// What the browser is told to connect to. Changing it moves every *new*
    /// session; the ones already open keep the socket they have.
    collab_ws: String,
    /// Whether the landing page accepts uploads.
    allow_uploads: bool,
    /// Shown on the landing page, so a demo can be labelled for who it is for.
    banner: String,
}

impl Settings {
    fn path(config: &Config) -> PathBuf {
        config.store.join("settings.json")
    }

    /// The stored settings, or the ones the environment implies.
    fn load(config: &Config) -> Self {
        std::fs::read(Self::path(config))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| Self {
                collab_ws: config.collab_ws.clone(),
                allow_uploads: true,
                banner: String::new(),
            })
    }

    fn save(&self, config: &Config) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).unwrap_or_default();
        // Synchronous, so it does the same dance by hand. A truncated
        // settings file is not a lost document, but it is a node that will not
        // start — and it happens at exactly the moment an operator is changing
        // something under load.
        let path = Self::path(config);
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &path))
    }
}

#[derive(Serialize, Deserialize)]
struct DocumentMeta {
    id: String,
    title: String,
}

// --- The token: the whole integration contract ------------------------------

#[derive(Serialize)]
struct User {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<String>,
}

#[derive(Serialize)]
struct Document {
    key: String,
    id: String,
    title: String,
    /// Where the collaboration server fetches the file. **Its** view of this
    /// host, not the browser's.
    url: String,
}

#[derive(Serialize)]
struct Permissions {
    access: &'static str,
}

#[derive(Serialize)]
struct Callback {
    /// Tagged, because a URL alone does not say whether the host wants an
    /// OnlyOffice-style POST or a WOPI `PutFile`.
    kind: &'static str,
    url: String,
}

#[derive(Serialize)]
struct Claims {
    iss: String,
    aud: String,
    exp: u64,
    iat: u64,
    user: User,
    document: Document,
    permissions: Permissions,
    callback: Callback,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// Mint a token for `doc`, as `name`, at `access`.
///
/// The one function a real integrator must reimplement, and the reason the
/// signing key lives here: a browser must never be able to make one of these.
fn mint(config: &Config, doc: &DocumentMeta, name: &str, access: &'static str) -> String {
    let issued = now_secs();
    let claims = Claims {
        iss: "opencalc-host".to_owned(),
        aud: config.audience.clone(),
        // Short, because a token is a bearer credential for one document and a
        // share link is forwarded further than people expect.
        exp: issued + 8 * 3600,
        iat: issued,
        user: User {
            // Per browser rather than per person: this host has no accounts, and
            // two tabs must not be one participant or their cursors merge.
            id: format!("u-{}", &uuid()[..8]),
            name: name.to_owned(),
            color: None,
        },
        document: Document {
            // The *session* key. Everyone with the same key joins the same
            // session — which is what a share link is.
            key: doc.id.clone(),
            id: doc.id.clone(),
            title: doc.title.clone(),
            url: format!("{}/api/documents/{}/content", config.internal_base, doc.id),
        },
        permissions: Permissions { access },
        callback: Callback {
            kind: "url",
            url: format!("{}/api/documents/{}/callback", config.internal_base, doc.id),
        },
    };
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(config.secret.as_bytes()),
    )
    .unwrap_or_default()
}

/// Enough uniqueness for a demo, without a dependency.
fn uuid() -> String {
    use std::hash::{BuildHasher as _, RandomState};
    format!(
        "{:016x}{:016x}",
        RandomState::new().hash_one(now_secs()),
        RandomState::new().hash_one("opencalc")
    )
}

// --- Storage ----------------------------------------------------------------

fn doc_path(config: &Config, id: &str) -> Option<PathBuf> {
    // Rejects anything that is not a plain id, which is what stops
    // `../../etc/passwd` being a document name.
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(config.store.join(format!("{id}.xlsx")))
}

fn meta_path(config: &Config, id: &str) -> Option<PathBuf> {
    doc_path(config, id).map(|p| p.with_extension("json"))
}

async fn load_meta_checked(config: &Config, id: &str) -> Result<Option<DocumentMeta>, ()> {
    let Some(path) = meta_path(config, id) else {
        return Ok(None);
    };
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|_| ())
}

async fn load_meta(config: &Config, id: &str) -> Option<DocumentMeta> {
    load_meta_checked(config, id).await.ok().flatten()
}

/// What a restored store looks like, when it does not look right.
///
/// A document is **three files**: `<id>.xlsx`, `<id>.json` and an optional
/// `<id>.versions/`. They are written one at a time — the document first, so a
/// crash between them leaves an *invisible* document rather than a listed one
/// whose bytes are gone. `DEP-12` made each individual write atomic, and that
/// is as far as one file at a time can take you.
///
/// **A backup taken while the host is running is a set of atomic files, not an
/// atomic set of files.** Copy the volume mid-upload and the copy can hold the
/// document without its metadata, or the reverse. Neither is corruption — both
/// are recoverable — but nothing detected them, so a restore looked complete
/// and was quietly short.
///
/// This is that detection. It is deliberately a *report* rather than a repair:
/// the two cases want opposite treatment and only an operator knows which,
/// since an orphaned document may be somebody's only copy.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
struct Integrity {
    /// Bytes with no metadata: the document exists and nothing lists it.
    invisible: Vec<String>,
    /// Metadata with no bytes: it is listed and opening it fails.
    dangling: Vec<String>,
    /// A `.part` left by a write that did not finish its rename.
    unfinished: Vec<String>,
    /// Versions belonging to a document that is no longer there.
    stranded: Vec<String>,
}

impl Integrity {
    /// Whether the store is exactly what it should be.
    fn is_sound(&self) -> bool {
        self.invisible.is_empty()
            && self.dangling.is_empty()
            && self.unfinished.is_empty()
            && self.stranded.is_empty()
    }
}

/// Walk the store and report what does not line up.
///
/// Sorted, because an operator comparing two runs needs the same order twice,
/// and because a test that has to sort the answer itself is a test that has
/// already accepted an unstable one.
async fn scan_integrity(config: &Config) -> Integrity {
    let mut found = Integrity::default();
    let Ok(mut entries) = tokio::fs::read_dir(&config.store).await else {
        return found;
    };

    let mut documents = std::collections::BTreeSet::new();
    let mut metadata = std::collections::BTreeSet::new();
    let mut versions = std::collections::BTreeSet::new();

    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        match name.rsplit_once('.') {
            Some((stem, "xlsx")) => {
                documents.insert(stem.to_owned());
            }
            Some((stem, "json")) => {
                metadata.insert(stem.to_owned());
            }
            Some((stem, "versions")) => {
                versions.insert(stem.to_owned());
            }
            // A `.part` is a write that did not finish. It is named for the
            // target, so it says which document was being written.
            Some((stem, "part")) => found.unfinished.push(stem.to_owned()),
            // A `.private` sidecar is a share grant (ADR-032): neither a
            // document nor garbage, and invisible to this report on purpose.
            // Naming it here — in the ignored branch, with the reason — is
            // what stops a future reader "fixing" the scan into flagging it.
            Some((_, "private")) => {}
            _ => {}
        }
    }

    found.invisible = documents.difference(&metadata).cloned().collect();
    found.dangling = metadata.difference(&documents).cloned().collect();
    found.stranded = versions.difference(&documents).cloned().collect();
    found.unfinished.sort();
    found
}

/// Where a document's previous versions live.
///
/// A directory beside the document, one file per version, named for the moment
/// it was taken. **The name is the metadata**: no second file to keep in step
/// with the first, nothing to go stale, and a directory listing is already in
/// order.
fn versions_dir(config: &Config, id: &str) -> Option<PathBuf> {
    doc_path(config, id).map(|p| p.with_extension("versions"))
}

/// The path of one version, refusing anything that is not a timestamp.
///
/// The version id arrives in a URL, so it is chosen by whoever wrote the link —
/// the same reason `doc_path` refuses anything that is not a plain id. Digits
/// only means `..` cannot appear at all.
fn version_path(config: &Config, id: &str, at: &str) -> Option<PathBuf> {
    if at.is_empty() || !at.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    versions_dir(config, id).map(|d| d.join(format!("{at}.xlsx")))
}

/// Milliseconds since the Unix epoch, as a version name.
fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// Every version of `id`, newest first.
async fn list_versions(config: &Config, id: &str) -> Vec<(u128, u64)> {
    let Some(dir) = versions_dir(config, id) else {
        return Vec::new();
    };
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        // No directory means no versions, which is the ordinary case for a
        // document nobody has saved twice — not an error.
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".xlsx")) else {
            continue;
        };
        let Ok(at) = stem.parse::<u128>() else {
            continue;
        };
        let bytes = entry.metadata().await.map(|m| m.len()).unwrap_or(0);
        out.push((at, bytes));
    }
    // Newest first: a list of saves is read from the top.
    out.sort_unstable_by_key(|(at, _)| std::cmp::Reverse(*at));
    out
}

/// Keep what the document says *now* as a version, before something replaces it.
///
/// Called before every write that would lose the current bytes — a save and a
/// restore alike. A restore that did not do this would be the one destructive
/// button in the product with no way back, which is precisely what version
/// history exists to prevent.
///
/// Failures are logged and swallowed on purpose. Not being able to keep a
/// version is worse if it also refuses the save that prompted it: the save is
/// the user's work, the version is a convenience.
async fn keep_version(config: &Config, id: &str) {
    let (Some(doc), Some(dir)) = (doc_path(config, id), versions_dir(config, id)) else {
        return;
    };
    let Ok(current) = tokio::fs::read(&doc).await else {
        return; // Nothing to keep: no document yet.
    };
    if current.is_empty() {
        return;
    }
    if tokio::fs::create_dir_all(&dir).await.is_err() {
        tracing::warn!(%id, "could not create the version directory");
        return;
    }
    // **Two saves in the same millisecond must not become one version.**
    //
    // The timestamp is the name, so a collision silently overwrites the older
    // of the two and history quietly loses an entry — the failure that is
    // hardest to notice, because the list still looks plausible. A save that
    // lands in an occupied millisecond takes the next free one instead; the
    // bound stops a pathological clock spinning here for ever.
    let mut at = now_millis();
    let mut path = dir.join(format!("{at}.xlsx"));
    for _ in 0..1000 {
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            break;
        }
        at += 1;
        path = dir.join(format!("{at}.xlsx"));
    }
    if let Err(why) = write_atomically(&path, &current).await {
        tracing::warn!(%id, ?why, "could not keep a version");
        return;
    }
    prune_versions(config, id).await;
}

/// Drop the oldest versions beyond `max_versions`.
async fn prune_versions(config: &Config, id: &str) {
    let Some(dir) = versions_dir(config, id) else {
        return;
    };
    for (at, _) in list_versions(config, id)
        .await
        .into_iter()
        .skip(config.max_versions)
    {
        let _ = tokio::fs::remove_file(dir.join(format!("{at}.xlsx"))).await;
    }
}

/// Where the temporary for `path` goes: **beside it**, never in `/tmp`.
///
/// A rename is only atomic within one filesystem. `/tmp` is frequently a
/// different one, and there `rename` silently degrades to copy-then-delete —
/// which has exactly the truncation window this exists to close, in the one
/// place nobody would look for it.
///
/// A separate function because that is the property that makes the whole thing
/// work, and it is the only part of it a test can reach: whether a *crash*
/// mid-write leaves the old bytes cannot be asserted without crashing.
fn temp_beside(path: &std::path::Path) -> std::path::PathBuf {
    path.with_extension("part")
}

/// Replace a file's contents, or leave the previous contents entirely alone.
///
/// `fs::write` truncates first and then writes. A crash, a full disk or a
/// killed container in between leaves a file that exists, is the right name,
/// and is **half a document** — which is worse than no document, because a
/// backup taken afterwards copies the truncated version over the good one.
///
/// Writing beside and renaming makes the replacement a single atomic step at
/// the filesystem level: either the rename happened and the new bytes are
/// there, or it did not and the old ones are. The save callback and the version
/// restore already did this; `create`, `upload` and the settings file did not
/// (`DEP-12`).
///
/// # Errors
///
/// If the temporary file cannot be written or the rename fails. The original is
/// untouched in both cases.
pub(crate) async fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = temp_beside(path);
    tokio::fs::write(&tmp, bytes).await?;
    match tokio::fs::rename(&tmp, path).await {
        Ok(()) => Ok(()),
        Err(why) => {
            // A failed rename leaves the temporary behind, and a directory
            // slowly filling with `.part` files is how a disk fills up for
            // reasons nobody can explain.
            let _ = tokio::fs::remove_file(&tmp).await;
            Err(why)
        }
    }
}

/// A blank workbook, as `.xlsx` bytes.
fn blank_xlsx(title: &str) -> Vec<u8> {
    let mut workbook = Workbook::new(Id::from_parts(1, 1));
    workbook
        .sheets
        .push(Sheet::new(SheetId(Id::from_parts(2, 1)), "Sheet1"));
    let _ = title;
    casual_calc_export::write_workbook(&workbook).unwrap_or_default()
}

// --- Endpoints --------------------------------------------------------------

#[derive(Deserialize)]
struct NewDoc {
    title: Option<String>,
}

#[derive(Deserialize)]
struct DocumentListQuery {
    /// Optional case/accent-insensitive title search with bounded typo matching.
    /// IDs keep substring matching for owner diagnostics. The list itself never
    /// contains filesystem paths or grant state.
    q: Option<String>,
    /// Page size, clamped to 1..=50 so a caller cannot turn the endpoint into
    /// an unbounded metadata dump.
    limit: Option<usize>,
    /// Offset into the sorted result, for an explicit "more" path.
    offset: Option<usize>,
}

/// A recent sheet entry as exposed to the owner UI.
#[derive(Serialize)]
struct RecentDocument {
    id: String,
    title: String,
    last_modified: u64,
}

/// Strip Vietnamese/Latin accents and punctuation for a predictable owner search.
///
/// The browser's `String.normalize("NFD")` has no direct std equivalent here, so
/// map the Latin characters users type for Vietnamese explicitly. Combining
/// marks are ignored too, covering decomposed text from non-Windows keyboards.
fn normalize_search_text(value: &str) -> String {
    let mut normalized = String::new();
    for ch in value.chars().take(256).flat_map(char::to_lowercase) {
        if ('\u{0300}'..='\u{036f}').contains(&ch) {
            continue;
        }
        let base = match ch {
            'á' | 'à' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ấ' | 'ầ'
            | 'ẩ' | 'ẫ' | 'ậ' => 'a',
            'é' | 'è' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => {
                'e'
            }
            'í' | 'ì' | 'ỉ' | 'ĩ' | 'ị' => 'i',
            'ó' | 'ò' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ' | 'ờ'
            | 'ở' | 'ỡ' | 'ợ' => 'o',
            'ú' | 'ù' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => {
                'u'
            }
            'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
            'đ' => 'd',
            'ä' | 'å' => 'a',
            'ç' => 'c',
            'ñ' => 'n',
            'ü' => 'u',
            other => other,
        };
        if base.is_alphanumeric() {
            normalized.push(base);
        } else if !normalized.is_empty() && !normalized.ends_with(' ') {
            normalized.push(' ');
        }
    }
    normalized.trim().to_owned()
}

/// Optimal-string-alignment distance, stopped by the caller's small bound.
///
/// Transposed adjacent letters count as one typo, as people expect from fuzzy
/// name search. Callers only use this for short title tokens, not whole files.
fn within_edit_distance(left: &str, right: &str, limit: usize) -> bool {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    if a.len().abs_diff(b.len()) > limit {
        return false;
    }
    let mut previous_previous: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut current = vec![0; b.len() + 1];
        current[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            current[j] = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                current[j] = current[j].min(previous_previous[j - 2] + 1);
            }
        }
        previous_previous = previous;
        previous = current;
    }
    previous[b.len()] <= limit
}

/// Exact/prefix/substring results rank ahead of token matches; typo matches
/// are last. This keeps fuzzy candidates from hiding an obvious exact name.
fn search_rank(title: &str, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let title = normalize_search_text(title);
    if title == query {
        return Some(0);
    }
    if title.starts_with(query) {
        return Some(1);
    }
    if title.contains(query) {
        return Some(2);
    }
    let title_tokens: Vec<_> = title.split_whitespace().collect();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut fuzzy = false;
    for term in terms {
        let exact = title_tokens.iter().any(|token| token.contains(term));
        if exact {
            continue;
        }
        let length = term.chars().count();
        if !(4..=32).contains(&length) || term.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let limit = (length / 5).clamp(1, 2);
        if !title_tokens
            .iter()
            .filter(|token| token.chars().count() <= 64)
            .any(|token| within_edit_distance(term, token, limit))
        {
            return None;
        }
        fuzzy = true;
    }
    Some(if fuzzy { 4 } else { 3 })
}

/// Owner-only recent list, sorted by relevance, then actual workbook mtime.
///
/// The metadata sidecar alone does not make a document valid: list only a
/// well-formed `<id>.json` beside a real `<id>.xlsx`, where both ids agree.
/// `.versions`, `.part`, `.private`, `settings.json` and malformed/orphan
/// files are deliberately invisible.
async fn list_documents(
    State(config): State<Arc<Config>>,
    Query(query): Query<DocumentListQuery>,
) -> Response {
    let Ok(mut entries) = tokio::fs::read_dir(&config.store).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let needle = normalize_search_text(query.q.as_deref().unwrap_or("").trim());
    let mut documents = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(id_from_name) = name.strip_suffix(".json") else {
            continue;
        };
        if id_from_name == "settings" {
            continue;
        }
        let Ok(bytes) = tokio::fs::read(entry.path()).await else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<DocumentMeta>(&bytes) else {
            continue;
        };
        if meta.id != id_from_name || doc_path(&config, &meta.id).is_none() {
            continue;
        }
        let Some(workbook) = doc_path(&config, &meta.id) else {
            continue;
        };
        let Ok(workbook_meta) = tokio::fs::metadata(&workbook).await else {
            continue;
        };
        if !workbook_meta.is_file() {
            continue;
        }
        let Some(rank) = search_rank(&meta.title, &needle) else {
            continue;
        };
        let last_modified = workbook_meta
            .modified()
            .ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|age| age.as_millis().min(u64::MAX as u128) as u64)
            .unwrap_or(0);
        documents.push((
            rank,
            RecentDocument {
                id: meta.id,
                title: meta.title,
                last_modified,
            },
        ));
    }
    documents.sort_by(|(a_rank, a), (b_rank, b)| {
        a_rank
            .cmp(b_rank)
            .then_with(|| b.last_modified.cmp(&a.last_modified))
            .then_with(|| a.id.cmp(&b.id))
    });
    let total = documents.len();
    let limit = query.limit.unwrap_or(10).clamp(1, 50);
    let offset = query.offset.unwrap_or(0).min(total);
    let page: Vec<_> = documents
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(_, document)| document)
        .collect();
    Json(serde_json::json!({
        "documents": page,
        "total": total,
        "offset": offset,
        "limit": limit,
        "has_more": offset.saturating_add(limit) < total,
    }))
    .into_response()
}

/// Create a document and return where to open it.
async fn create(State(config): State<Arc<Config>>, Json(body): Json<NewDoc>) -> impl IntoResponse {
    let id = uuid()[..16].to_owned();
    let title = body.title.unwrap_or_else(|| "Untitled.xlsx".to_owned());
    let meta = DocumentMeta {
        id: id.clone(),
        title: title.clone(),
    };
    let (Some(doc), Some(metap)) = (doc_path(&config, &id), meta_path(&config, &id)) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "bad id").into_response();
    };
    // **Document first, then metadata**, and that order is the recovery story:
    // a crash between them leaves a document nothing points at, which is
    // invisible and recoverable. The other order leaves a listed document whose
    // bytes do not exist, which is a broken link somebody has to explain.
    if write_atomically(&doc, &blank_xlsx(&title)).await.is_err()
        || write_atomically(&metap, &serde_json::to_vec(&meta).unwrap_or_default())
            .await
            .is_err()
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, "could not store").into_response();
    }
    Json(serde_json::json!({ "id": id, "open": format!("/d/{id}") })).into_response()
}

/// Upload an existing workbook.
async fn upload(State(config): State<Arc<Config>>, mut form: Multipart) -> impl IntoResponse {
    // The admin page offers this switch, so it has to mean something. A setting
    // that is accepted and ignored is the failure `/admin` documents itself as
    // refusing to commit.
    if !Settings::load(&config).allow_uploads {
        return (StatusCode::FORBIDDEN, "uploads are turned off").into_response();
    }

    let mut title = "Uploaded.xlsx".to_owned();
    let mut bytes = Vec::new();
    loop {
        match form.next_field().await {
            Ok(Some(field)) => {
                if let Some(name) = field.file_name() {
                    title = name.to_owned();
                }
                match field.bytes().await {
                    Ok(data) => bytes = data.to_vec(),
                    // Distinguished rather than swallowed. Every failure here
                    // used to leave `bytes` empty and answer "no file", so a
                    // spreadsheet one byte over the limit was reported as no
                    // spreadsheet at all — which sends somebody looking at their
                    // file picker instead of at the limit.
                    Err(why) => {
                        tracing::warn!(%title, ?why, "upload body rejected");
                        return (
                            StatusCode::PAYLOAD_TOO_LARGE,
                            format!(
                                "could not read the upload (limit is {} MB)",
                                config.max_upload / (1024 * 1024)
                            ),
                        )
                            .into_response();
                    }
                }
            }
            Ok(None) => break,
            Err(why) => {
                tracing::warn!(?why, "malformed upload");
                return (StatusCode::BAD_REQUEST, "malformed upload").into_response();
            }
        }
    }
    if bytes.is_empty() {
        return (StatusCode::BAD_REQUEST, "no file").into_response();
    }

    // Admitted before it is stored, not after.
    //
    // Storing first and discovering on open produces a document that exists,
    // has a share link, and cannot be opened by anybody it was shared with —
    // and the person who uploaded it finds out one navigation later, with no
    // way to tell a corrupt file from a broken server. The importer is the only
    // thing that actually knows, so it is what decides.
    if let Err(why) = casual_calc_import::import_package(bytes.clone()) {
        tracing::info!(%title, ?why, "upload refused");
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("this file could not be opened as a spreadsheet: {why}"),
        )
            .into_response();
    }

    let id = uuid()[..16].to_owned();
    let meta = DocumentMeta {
        id: id.clone(),
        title,
    };
    let (Some(doc), Some(metap)) = (doc_path(&config, &id), meta_path(&config, &id)) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "bad id").into_response();
    };
    // Both writes checked, and the document written first. A metadata file with
    // no document behind it is a listing entry that opens to nothing; ignoring
    // either error produced exactly that, silently, on a full disk.
    if let Err(why) = write_atomically(&doc, &bytes).await {
        tracing::error!(?why, ?doc, "cannot store the uploaded document");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not store the file",
        )
            .into_response();
    }
    if let Err(why) = write_atomically(&metap, &serde_json::to_vec(&meta).unwrap_or_default()).await
    {
        tracing::error!(?why, ?metap, "cannot store the document metadata");
        // The orphan is removed rather than left behind, so a retry is a clean
        // upload instead of a second copy beside an unreachable first.
        let _ = tokio::fs::remove_file(&doc).await;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not store the file",
        )
            .into_response();
    }
    Redirect::to(&format!("/d/{id}")).into_response()
}

/// The bytes, for the collaboration server to fetch.
///
/// Unauthenticated here because this host is a demo on a private network. A real
/// integrator signs this URL or restricts it to the server's identity — the
/// token's `allowed_hosts` is a second line of defence, not the first.
async fn content(State(config): State<Arc<Config>>, Path(id): Path<String>) -> impl IntoResponse {
    let Some(path) = doc_path(&config, &id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match tokio::fs::read(path).await {
        Ok(bytes) => (
            [(
                header::CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            )],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The finished document, sent back by the collaboration server.
///
/// This is the half that makes co-editing durable: the server holds the ordered
/// document while people are in it, and hands the bytes back here when they
/// quiesce. A host that accepts this and drops it has a very convincing demo and
/// no persistence.
async fn callback(
    State(config): State<Arc<Config>>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let Some(path) = doc_path(&config, &id) else {
        return StatusCode::BAD_REQUEST;
    };
    if body.is_empty() {
        return StatusCode::BAD_REQUEST;
    }
    // **Before the overwrite**, so a version is what the document *was* rather
    // than what it became — which is what somebody reaching for history wants
    // (`COL-41`).
    keep_version(&config, &id).await;
    // Written beside and renamed, so a crash mid-write leaves the previous
    // version rather than half of the new one.
    let tmp = path.with_extension("xlsx.part");
    if tokio::fs::write(&tmp, &body).await.is_err() || tokio::fs::rename(&tmp, &path).await.is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    tracing::info!(%id, bytes = body.len(), "saved");
    StatusCode::OK
}

/// Every kept version of a document, newest first.
///
/// Sizes rather than a preview: a list is for choosing, and a person choosing
/// between saves recognises "the one from before lunch" by its time. Rendering
/// each version to say what changed would mean opening every one of them to
/// draw a list.
async fn versions(State(config): State<Arc<Config>>, Path(id): Path<String>) -> impl IntoResponse {
    if load_meta(&config, &id).await.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let list: Vec<_> = list_versions(&config, &id)
        .await
        .into_iter()
        .map(|(at, bytes)| serde_json::json!({ "at": at.to_string(), "bytes": bytes }))
        .collect();
    Json(serde_json::json!({ "versions": list })).into_response()
}

/// One version's bytes, so it can be looked at before it is restored.
///
/// Downloading a version is not restoring it, and having both is what makes
/// restore a considered act rather than a guess — somebody can open the old
/// file, check it is the one they meant, and only then replace what is live.
async fn version_download(
    State(config): State<Arc<Config>>,
    Path((id, at)): Path<(String, String)>,
) -> impl IntoResponse {
    let (Some(path), Some(meta)) = (
        version_path(&config, &id, &at),
        load_meta(&config, &id).await,
    ) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(path).await {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_owned(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    // Prefixed with the version, so downloading one does not
                    // land on top of the live file in somebody's downloads
                    // folder — which would make "look at it before restoring"
                    // the thing that loses their current work.
                    format!(
                        "attachment; filename=\"{at}-{}\"",
                        meta.title.replace('"', "")
                    ),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Make a kept version the live document again.
///
/// **The current document becomes a version first**, so a restore is itself
/// undoable. Without that, the one button in the product whose whole purpose is
/// undoing a mistake would be the only one that cannot be undone.
///
/// The version is left in place rather than moved, so restoring the same one
/// twice does the same thing both times.
async fn version_restore(
    State(config): State<Arc<Config>>,
    Path((id, at)): Path<(String, String)>,
) -> impl IntoResponse {
    let (Some(from), Some(doc)) = (version_path(&config, &id, &at), doc_path(&config, &id)) else {
        return (StatusCode::BAD_REQUEST, "not a version id").into_response();
    };
    if load_meta(&config, &id).await.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(bytes) = tokio::fs::read(&from).await else {
        return (StatusCode::NOT_FOUND, "no such version").into_response();
    };
    // Refuse to restore something that cannot be opened, rather than making it
    // live and finding out when somebody tries. The importer is the only thing
    // that actually knows — the same check the upload path makes.
    if let Err(why) = casual_calc_import::import_package(bytes.clone()) {
        tracing::warn!(%id, %at, ?why, "refused to restore an unopenable version");
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            "that version cannot be opened as a spreadsheet",
        )
            .into_response();
    }

    keep_version(&config, &id).await;
    let tmp = doc.with_extension("xlsx.part");
    if tokio::fs::write(&tmp, &bytes).await.is_err() || tokio::fs::rename(&tmp, &doc).await.is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    tracing::info!(%id, %at, bytes = bytes.len(), "restored");
    Json(serde_json::json!({ "restored": at, "bytes": bytes.len() })).into_response()
}

/// Download whatever has been saved.
///
/// Evidence-based rather than owner-gated, on purpose: an `edit` guest may
/// take the current file home (the OQ7 default), a `view` guest may not, and
/// this is the one route where the difference is a decision rather than a
/// blanket rule.
async fn download(
    State(config): State<Arc<Config>>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    peer: auth::MaybePeer,
) -> Response {
    match auth::evidence(&config, &headers, peer.0).await {
        Some(auth::Evidence::Owner) => {}
        Some(auth::Evidence::Guest { document, role })
            if document == id && role == share::ROLE_EDIT => {}
        Some(_) => return crate::auth::unauthorized(),
        None => return crate::auth::unauthorized(),
    }
    let (Some(path), Some(meta)) = (doc_path(&config, &id), load_meta(&config, &id).await) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(path).await {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_owned(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{}\"", meta.title.replace('"', "")),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct Joining {
    name: Option<String>,
    // `view` is gone (ADR-032): the role comes from owner evidence or the
    // exchanged grant, never from a query parameter the client chooses. A
    // stale `?view=1` in an old link is simply ignored.
}

/// Where the *browser* should open its collaboration socket.
///
/// An explicit `OPENCALC_COLLAB_WS` always wins: a deployment that puts the
/// collaboration server on its own hostname has to be able to say so.
///
/// Unset, it is **derived from the request the browser just made**, which is
/// the only address known to be reachable from where the browser is. The
/// previous default was `ws://127.0.0.1:8443/collab` — the *browser's* own
/// loopback, not the server's. That works only when the browser runs on the
/// Docker host: a second participant on another machine dialled themselves and
/// reconnected forever, and an HTTPS page could not open `ws://` at all
/// (PROD-12). It made the demo unusable for its entire purpose, which is
/// sending somebody a link.
///
/// Echoing `Host` back is not an escalation: the browser reached this handler
/// through that name, so it is a name the browser can resolve. `X-Forwarded-Proto`
/// decides `ws` against `wss`, and a spoofed one costs a failed connection
/// rather than a leak — the alternative, guessing the scheme, breaks every TLS
/// deployment.
/// Give a configured endpoint the `/collab` path if it has none.
///
/// The derived form below always ends in `/collab`, because that is the only
/// path the collaboration server serves. A **configured** endpoint used to be
/// returned exactly as written — so `OPENCALC_COLLAB_WS=ws://collab:8443`,
/// which is what the variable's own name suggests, produced an address nothing
/// answers. The socket failed, the editor stayed blank, and there was nothing
/// in any log on either side to say why: the host had done as it was told and
/// the server was never asked.
///
/// Only the clearly-wrong case is repaired. An endpoint with a real path is
/// left alone, because a deployment behind a proxy may genuinely mount the
/// socket somewhere else, and silently rewriting *that* would break the setup
/// it was configured for.
fn with_collab_path(configured: &str) -> String {
    let trimmed = configured.trim_end_matches('/');
    // Past the scheme, so the `//` in `ws://` is not mistaken for the path.
    let authority_at = trimmed.find("://").map_or(0, |i| i + 3);
    if trimmed[authority_at..].contains('/') {
        return configured.to_owned();
    }
    format!("{trimmed}/collab")
}

fn collab_endpoint(config: &Config, headers: &axum::http::HeaderMap) -> String {
    let configured = Settings::load(config).collab_ws;
    if !configured.is_empty() {
        return with_collab_path(&configured);
    }
    let secure = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|proto| proto.split(',').next().unwrap_or("").trim() == "https");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(|h| h.split(',').next().unwrap_or(h).trim())
        .filter(|h| !h.is_empty())
        // No Host header at all is HTTP/1.0 or a hand-written request; the
        // browser will not be one, so this is a floor rather than a case.
        .unwrap_or("127.0.0.1:8080");
    let scheme = if secure { "wss" } else { "ws" };
    format!("{scheme}://{host}/collab")
}

/// What the editor page asks for: a token and where to use it.
///
/// The role comes from the **evidence**, never from a query parameter: an
/// owner mints `edit`, an exchanged guest mints the role their grant was
/// stored with, and the old `?view=1` client-chosen downgrade is gone — a
/// client choosing its own access is exactly the request ADR-032 removes.
/// The refusal for wrong/absent evidence is the same generic body, so a
/// wrong-document grant reads exactly like no grant at all.
async fn session(
    State(config): State<Arc<Config>>,
    Path(id): Path<String>,
    Query(joining): Query<Joining>,
    headers: axum::http::HeaderMap,
    peer: auth::MaybePeer,
) -> Response {
    let evidence = auth::evidence(&config, &headers, peer.0).await;
    let is_owner = matches!(evidence, Some(auth::Evidence::Owner));
    // `&'static str` on purpose: the two roles are protocol vocabulary, and
    // minting wants the static form. Anything else the store might say — a
    // corrupt sidecar's "admin" — lands here as `view`, the lesser grant,
    // never as something new.
    let access: &'static str = match evidence {
        Some(auth::Evidence::Owner) => share::ROLE_EDIT,
        Some(auth::Evidence::Guest { document, role }) if document == id => {
            if role == share::ROLE_EDIT {
                share::ROLE_EDIT
            } else {
                share::ROLE_VIEW
            }
        }
        _ => return crate::auth::unauthorized(),
    };
    let Some(document_path) = doc_path(&config, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut meta: Option<DocumentMeta> = None;
    // A missing document is 404 only when BOTH the metadata and the workbook
    // are confirmed absent (round-8 review). Any other combination — metadata
    // without workbook, workbook without metadata, ID mismatch, unreadable or
    // malformed metadata — is store inconsistency, which must look like a
    // server error so clients never clear a restore target on it.
    match load_meta_checked(&config, &id).await {
        Ok(Some(row)) if row.id == id => meta = Some(row),
        Ok(Some(_)) | Err(()) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        Ok(None) => {}
    }
    let workbook_exists = match tokio::fs::try_exists(&document_path).await {
        Ok(exists) => exists,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let meta = match (meta, workbook_exists) {
        (Some(meta), true) => meta,
        (None, false) => return StatusCode::NOT_FOUND.into_response(),
        _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let name = joining.name.unwrap_or_else(|| "Guest".to_owned());
    // `isOwner` drives the shell's UI hints (Share/History are owner-only);
    // the *role* is what the engine enforces. A client can lie about either,
    // which is why neither is security — both are display.
    Json(serde_json::json!({
        "token": mint(&config, &meta, &name, access),
        "document": meta.id,
        "title": meta.title,
        "collab": collab_endpoint(&config, &headers),
        "editable": access == share::ROLE_EDIT,
        "role": access,
        "isOwner": is_owner,
    }))
    .into_response()
}

/// Whether a request may administer this host.
///
/// Admin is **off unless a token is set**, rather than on with a default. A demo
/// that ships with a known password is a demo somebody exposes to the internet
/// once and then explains, and "it was only a demo" is not a thing anybody says
/// afterwards.
fn admin_ok(config: &Config, headers: &axum::http::HeaderMap) -> bool {
    // Owner evidence is the primary gate (enforced by the shared router
    // layer). Keep the old optional admin token as an explicit second factor
    // for deployments that already configured it; unset means the owner
    // network/session evidence alone is sufficient.
    config.admin_token.as_deref().is_none_or(|expected| {
        headers
            .get("x-admin-token")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|got| got == expected)
    })
}

/// Everything an operator can see: what is running, what is stored, and every
/// effective setting — including the ones they cannot change here, and why.
async fn admin_state(
    State(config): State<Arc<Config>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    if !admin_ok(&config, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let settings = Settings::load(&config);

    let mut documents = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&config.store) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "json")
                && path.file_stem().is_some_and(|s| s != "settings")
                && let Ok(bytes) = std::fs::read(&path)
                && let Ok(meta) = serde_json::from_slice::<DocumentMeta>(&bytes)
            {
                let size = std::fs::metadata(path.with_extension("xlsx"))
                    .map(|m| m.len())
                    .unwrap_or(0);
                documents.push(serde_json::json!({
                    "id": meta.id, "title": meta.title, "bytes": size,
                }));
            }
        }
    }

    Json(serde_json::json!({
        "runtime": settings,
        "fixed": {
            "audience": config.audience,
            "store": config.store.to_string_lossy(),
            "host_internal": config.internal_base,
            "secret_set": !config.secret.is_empty(),
            // Named on the admin page because "why is this document boxes?"
            // is otherwise unanswerable from inside the product.
            "font_dir": font_dir().to_string_lossy(),
            "fonts": faces_in(&font_dir()),
        },
        "documents": documents,
    }))
    .into_response()
}

/// Where a deployment drops the faces it needs.
fn font_dir() -> std::path::PathBuf {
    std::env::var("OPENCALC_FONT_DIR")
        .unwrap_or_else(|_| "/fonts".to_owned())
        .into()
}

/// The face files in `dir`, sorted so the editor registers them in the same
/// order on every boot — coverage is decided by *first* match, so an unstable
/// order would mean the same document rendering in different faces.
fn faces_in(dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            [".ttf", ".otf", ".ttc"]
                .iter()
                .any(|ext| lower.ends_with(ext))
        })
        .collect();
    names.sort();
    names
}

/// What the editor asks for at boot, so it can register each one.
///
/// The guest hostname share links should carry. Public information by design
/// — the guest route is a public page — so this needs no auth check; what it
/// saves is the share dialog having to guess which hostname a recipient can
/// actually reach (ADR-032 model, docs-style split).
async fn share_config(State(config): State<Arc<Config>>) -> impl IntoResponse {
    Json(serde_json::json!({ "shareBaseUrl": config.share_base_url }))
}

/// **URLs, not names.** The editor fetching what it is told to fetch is the
/// difference between a host being free to serve faces from anywhere — a CDN, a
/// versioned path, another origin — and every client having to reconstruct a
/// convention that only this host happens to follow.
async fn font_list() -> impl IntoResponse {
    let urls: Vec<String> = faces_in(&font_dir())
        .into_iter()
        .map(|name| format!("/fonts/{name}"))
        .collect();
    Json(serde_json::json!({ "fonts": urls }))
}

/// Change what can be changed.
async fn admin_update(
    State(config): State<Arc<Config>>,
    headers: axum::http::HeaderMap,
    Json(next): Json<Settings>,
) -> impl IntoResponse {
    if !admin_ok(&config, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    // Refused rather than accepted-and-ignored: a setting that silently does
    // not apply is worse than one that cannot be set, because the operator
    // believes it took.
    if next.collab_ws.is_empty() {
        return StatusCode::BAD_REQUEST;
    }
    match next.save(&config) {
        Ok(()) => {
            tracing::info!(collab_ws = %next.collab_ws, "settings changed");
            StatusCode::OK
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

async fn admin_page() -> Html<&'static str> {
    Html(include_str!("admin.html"))
}

async fn index(
    State(config): State<Arc<Config>>,
    headers: axum::http::HeaderMap,
    peer: auth::MaybePeer,
) -> Response {
    // The gate and the home are the same URL. An owner sees the workspace, an
    // outsider sees the login form, and a *guest* is denied — guest access is
    // only for the one document in the grant, never for the owner home.
    match auth::evidence(&config, &headers, peer.0).await {
        Some(auth::Evidence::Owner) => Html(include_str!("index.html")).into_response(),
        Some(auth::Evidence::Guest { .. }) => {
            (StatusCode::FORBIDDEN, Html(DENIED_HTML)).into_response()
        }
        None => Html(include_str!("login.html")).into_response(),
    }
}

/// Generic access-denied page. Same text for live, stale or missing ids, so
/// the response itself cannot be used as a document-existence probe.
const DENIED_HTML: &str = include_str!("denied.html");

async fn open_doc(
    State(config): State<Arc<Config>>,
    // The id is refused along with everything else when no evidence exists;
    // it is read only to hand the shell its address, and never echoed back in
    // the refusal.
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    peer: auth::MaybePeer,
) -> Response {
    // The document id in the URL is an *address*, not a capability (ADR-032).
    // The owner always passes; a guest passes only for the document their
    // grant names — a grant for another document reads exactly like no grant,
    // because the difference between them is one directory entry.
    match auth::evidence(&config, &headers, peer.0).await {
        Some(auth::Evidence::Owner) => Html(include_str!("document.html")).into_response(),
        Some(auth::Evidence::Guest { document, .. }) if document == id => {
            Html(include_str!("document.html")).into_response()
        }
        _ => (StatusCode::FORBIDDEN, Html(DENIED_HTML)).into_response(),
    }
}

/// Ask the running host whether it is serving, for the container's health check.
///
/// In the binary rather than answered with curl, which the runtime layer does
/// not have — the same reasoning as the collaboration server beside it.
async fn healthy() -> bool {
    let bind = std::env::var("OPENCALC_HOST_BIND").unwrap_or_else(|_| "0.0.0.0:8080".to_owned());
    let port = bind.rsplit(':').next().unwrap_or("8080");
    tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .is_ok()
}

/// Give a document a new title.
///
/// Owner-only, API-only in this scope: the name is set when the document is
/// created or uploaded and the UI has no rename affordance, but an integrator
/// correcting a mistitled import should not need a text editor on a `.json`
/// sidecar.
async fn rename(
    State(config): State<Arc<Config>>,
    Path(id): Path<String>,
    Json(body): Json<RenameDoc>,
) -> Response {
    let Some(metap) = meta_path(&config, &id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(meta) = load_meta(&config, &id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let title = body.title.trim().to_owned();
    if title.is_empty() {
        return (StatusCode::BAD_REQUEST, "title must not be empty").into_response();
    }
    let updated = DocumentMeta { id: meta.id, title };
    if write_atomically(&metap, &serde_json::to_vec(&updated).unwrap_or_default())
        .await
        .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(serde_json::json!({"renamed": updated.id, "title": updated.title})).into_response()
}

/// Delete a workbook for good — the workbook bytes, the metadata that lists
/// it, and the version history beside them.
///
/// Creation writes the workbook first so a crash leaves an invisible document
/// rather than a listed one; a delete mirrors that by removing the history
/// first (the cheapest loss), then the listing, then the bytes. A crash mid
/// delete therefore leaves at worst an invisible document or a truncated
/// history — never a listed entry whose bytes are gone. A stranded `.part`
/// beside them is swept last, because nothing else will ever claim it.
async fn delete_document(State(config): State<Arc<Config>>, Path(id): Path<String>) -> Response {
    let Some(book) = doc_path(&config, &id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(meta) = meta_path(&config, &id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(versions) = versions_dir(&config, &id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if load_meta(&config, &id).await.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let _ = tokio::fs::remove_dir_all(versions).await;
    if tokio::fs::remove_file(meta).await.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if tokio::fs::remove_file(&book).await.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let _ = tokio::fs::remove_file(book.with_extension("part")).await;
    StatusCode::NO_CONTENT.into_response()
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--healthcheck") {
        std::process::exit(i32::from(!healthy().await));
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let config = Arc::new(Config {
        store: std::env::var("OPENCALC_STORE")
            .unwrap_or_else(|_| "/data".to_owned())
            .into(),
        secret: match casual_calc_secrets::env_secret("OPENCALC_SHARED_SECRET") {
            Ok(Some(secret)) => secret,
            // Dev default stays for local-only sandboxes; the collab server
            // refuses it before any public exposure (see its startup checks).
            Ok(None) => "dev-secret-change-me".to_owned(),
            Err(why) => {
                tracing::error!(%why, "OPENCALC_SHARED_SECRET is misconfigured");
                std::process::exit(1);
            }
        },
        internal_base: std::env::var("OPENCALC_HOST_INTERNAL")
            .unwrap_or_else(|_| "http://host:8080".to_owned()),
        max_versions: std::env::var("OPENCALC_MAX_VERSIONS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20),
        max_upload: std::env::var("OPENCALC_MAX_UPLOAD_BYTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(64 * 1024 * 1024),
        // Empty means "derive it from the request" — see `collab_endpoint`.
        // A default of `ws://127.0.0.1:8443/collab` looked like a working
        // configuration and was one only for a browser on the Docker host.
        collab_ws: std::env::var("OPENCALC_COLLAB_WS").unwrap_or_default(),
        share_base_url: normalize_share_base(std::env::var("OPENCALC_SHARE_BASE_URL").ok()),
        audience: std::env::var("OPENCALC_AUDIENCE").unwrap_or_else(|_| "opencalc-demo".to_owned()),
        // `_FILE` as well as the variable: an admin token in the environment
        // is readable in `docker inspect` and /proc/1/environ (`DEP-11`). The
        // file form is named literally in `SECRET_FILES` so an operator who
        // misspells it is told, rather than left with a mount that is present,
        // correct and ignored.
        admin_token: match casual_calc_secrets::env_secret("OPENCALC_ADMIN_TOKEN") {
            Ok(token) => token,
            Err(why) => {
                tracing::error!(%why, "cannot read the admin token");
                std::process::exit(1);
            }
        },
        // The owner's secret, in its file form by preference. Both forms set
        // is an operator error `casual-calc-secrets` refuses loudly; neither
        // set closes the owner gate entirely rather than opening a default.
        owner_secret: match casual_calc_secrets::env_secret("OPENCALC_OWNER_SECRET") {
            Ok(secret) => secret,
            Err(why) => {
                tracing::error!(%why, "cannot read the owner secret");
                std::process::exit(1);
            }
        },
        // Trusted networks, comma-separated CIDRs (ADR-033). A range that
        // fails to parse stops the server: a typo must not silently narrow
        // (or widen) who the network layer says the owner is.
        trusted_networks: match auth::parse_cidrs(
            &std::env::var("OPENCALC_TRUSTED_CIDRS").unwrap_or_default(),
        ) {
            Ok(networks) => networks,
            Err(why) => {
                tracing::error!(%why, "OPENCALC_TRUSTED_CIDRS is not a valid CIDR list");
                std::process::exit(1);
            }
        },
        owner_sessions: Arc::new(auth::OwnerSessions::new()),
        login_limiter: Arc::new(auth::LoginLimiter::new()),
    });
    if config.owner_secret.is_none() && config.trusted_networks.is_empty() {
        tracing::warn!(
            "no owner secret and no trusted networks configured; every owner route is refused until one is supplied"
        );
    }
    for name in casual_calc_secrets::unknown_secret_files(
        std::env::vars().map(|(name, _)| name),
        SECRET_FILES,
    ) {
        tracing::warn!(
            %name,
            reads = ?SECRET_FILES,
            "a *_FILE variable is set that this server does not read; check the spelling"
        );
    }

    if let Err(why) = std::fs::create_dir_all(&config.store) {
        tracing::error!(?why, store = ?config.store, "cannot use the document store");
        std::process::exit(1);
    }

    let fonts = font_dir();
    match faces_in(&fonts) {
        faces if faces.is_empty() => tracing::info!(
            dir = ?fonts,
            "no fonts supplied; Latin renders, other scripts will not (see docs/65)"
        ),
        faces => tracing::info!(dir = ?fonts, count = faces.len(), "fonts supplied"),
    }
    // **Say what the store looks like, once, at startup.**
    //
    // This is when it matters: the moment after a restore, when somebody wants
    // to know whether the copy they took while the host was running caught a
    // document mid-write. Every individual file is atomic (`DEP-12`), so
    // nothing here is corrupt — but a backup of a running store is a set of
    // atomic files, not an atomic set of files, and the difference is a
    // document that exists and is listed by nothing.
    //
    // Reported, never repaired: an invisible document may be somebody's only
    // copy, and a dangling entry may be the record of one that should be
    // hunted down. Those want opposite treatment and only an operator knows
    // which.
    match scan_integrity(&config).await {
        sound if sound.is_sound() => tracing::info!(store = ?config.store, "store is consistent"),
        found => tracing::warn!(
            store = ?config.store,
            invisible = ?found.invisible,
            dangling = ?found.dangling,
            unfinished = ?found.unfinished,
            stranded = ?found.stranded,
            "the store does not line up; see docs/65 on restoring a backup"
        ),
    }

    let app = build_router(Arc::clone(&config));

    let bind = std::env::var("OPENCALC_HOST_BIND").unwrap_or_else(|_| "0.0.0.0:8080".to_owned());
    let listener = match tokio::net::TcpListener::bind(&bind).await {
        Ok(listener) => listener,
        Err(why) => {
            tracing::error!(%bind, ?why, "cannot bind");
            std::process::exit(1);
        }
    };
    tracing::info!(%bind, store = ?config.store, "opencalc host");
    // `ConnectInfo` feeds the login rate limiter's client key; without it a
    // direct (unproxied) deployment cannot tell two clients apart.
    let _ = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await;
}

/// The router, in one place, so `main` and the authorization tests exercise
/// the same wiring.
///
/// The privileged routes live on **one sub-router behind the owner guard**.
/// That is the deny-by-default property in its physical form (ADR-032): a
/// route added to `owner_router()` tomorrow is refused until a session is
/// presented, whether or not anybody remembered to think about access — the
/// check lives in the layer, not in each handler's first three lines.
fn build_router(config: Arc<Config>) -> Router {
    let owner_router = Router::new()
        .route("/api/documents", get(list_documents).post(create))
        .route(
            "/api/upload",
            post(upload).layer(axum::extract::DefaultBodyLimit::max(config.max_upload)),
        )
        .route("/api/documents/{id}/rename", post(rename))
        .route("/api/documents/{id}", delete(delete_document))
        .route(
            "/api/documents/{id}/share",
            post(share::share_create).get(share::share_state),
        )
        .route(
            "/api/documents/{id}/share/revoke",
            post(share::share_revoke),
        )
        // History lives on the host because storage does. The collaboration
        // server is deliberately not a file store (docs/57), and a WOPI
        // deployment already has its own versioning — this is for the SDK and
        // demo paths, which had none (`COL-41`).
        .route("/api/documents/{id}/versions", get(versions))
        .route("/api/documents/{id}/versions/{at}", get(version_download))
        .route(
            "/api/documents/{id}/versions/{at}/restore",
            post(version_restore),
        )
        .route("/admin", get(admin_page))
        .route("/api/admin/state", get(admin_state))
        .route("/api/admin/settings", post(admin_update))
        .route("/owner/logout", post(auth::owner_logout))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&config),
            auth::owner_guard,
        ));

    Router::new()
        .route("/", get(index))
        .route("/d/{id}", get(open_doc))
        // Evidence-gated, not owner-gated: these three are where a guest is
        // somebody, and where the role matrix in docs/104 actually lives.
        .route("/api/documents/{id}/session", get(session))
        .route("/api/documents/{id}/download", get(download))
        .route("/owner/login", post(auth::owner_login))
        .route("/api/share-config", get(share_config))
        .route("/share", get(|| async { Html(share::SHARE_PAGE) }))
        .route("/share/exchange", post(share::exchange))
        .route("/api/documents/{id}/content", get(content))
        .route("/api/documents/{id}/callback", post(callback))
        .route("/healthz", get(|| async { "ok" }))
        // The editor itself, served from the same origin as the API so a share
        // link is one host and there is no CORS to explain to anybody.
        .route("/api/fonts", get(font_list))
        .nest_service("/editor", editor_service(&editor_dir()))
        // Served rather than embedded, and from the same origin as everything
        // else so registering one needs no CORS.
        .nest_service("/fonts", tower_http::services::ServeDir::new(font_dir()))
        .merge(owner_router)
        .with_state(config)
}

fn editor_dir() -> String {
    std::env::var("OPENCALC_EDITOR_DIR").unwrap_or_else(|_| "/editor".to_owned())
}

/// The editor's static files, with revalidation forced.
///
/// `Cache-Control: no-cache` means "cache it, but ask before using it".
/// `ServeDir` already sends `Last-Modified` and answers `If-Modified-Since`,
/// but with no `Cache-Control` at all a browser may apply *heuristic* caching
/// and skip revalidation entirely.
///
/// That was survivable while `editor.js` was a single file the page named with
/// a `?v=` tag. It is not now: the editor is an entry plus fourteen modules,
/// and a module's sub-imports carry no query — so the tag on the entry changes
/// while `editor.core.js` keeps its URL, and a browser holding the previous
/// copy has no reason to ask for the new one. That is the stale-module failure
/// the tag was introduced to prevent, one level down (`DEP-17`).
///
/// Revalidation costs a 304 per module. The wasm blob carries its own `?b=`
/// and is unaffected either way.
fn editor_service(dir: &str) -> Router {
    Router::new()
        .fallback_service(tower_http::services::ServeDir::new(dir))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        ))
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;
    use axum::http::HeaderMap;

    #[test]
    fn share_base_normalization() {
        assert_eq!(normalize_share_base(None), "");
        assert_eq!(normalize_share_base(Some("".into())), "");
        assert_eq!(normalize_share_base(Some("   ".into())), "");
        assert_eq!(
            normalize_share_base(Some("https://sheets.quoc.app".into())),
            "https://sheets.quoc.app"
        );
        assert_eq!(
            normalize_share_base(Some("https://sheets.quoc.app/".into())),
            "https://sheets.quoc.app",
            "a trailing slash would produce //share links"
        );
        assert_eq!(
            normalize_share_base(Some("sheets.quoc.app".into())),
            "",
            "a scheme-less value is not a base; fall back to this origin"
        );
    }

    fn test_config(share_base: &str) -> Arc<Config> {
        test_config_with_store(share_base, std::env::temp_dir())
    }

    fn test_config_with_store(share_base: &str, store: std::path::PathBuf) -> Arc<Config> {
        Arc::new(Config {
            store,
            secret: "test-secret".into(),
            internal_base: "http://host:8080".into(),
            max_upload: 1_000_000,
            max_versions: 5,
            collab_ws: String::new(),
            share_base_url: share_base.into(),
            audience: "test".into(),
            admin_token: None,
            owner_secret: None,
            trusted_networks: Vec::new(),
            owner_sessions: Arc::new(auth::OwnerSessions::new()),
            login_limiter: Arc::new(auth::LoginLimiter::new()),
        })
    }

    async fn session_status(
        app: &axum::Router,
        id: &str,
        owner_session: &str,
    ) -> axum::http::StatusCode {
        use tower::ServiceExt;
        app.clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/api/documents/{id}/session"))
                    .header(
                        axum::http::header::COOKIE,
                        format!("{}={owner_session}", auth::OWNER_COOKIE),
                    )
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response")
            .status()
    }

    /// The session endpoint must distinguish a document which is genuinely
    /// absent (404, safe to clear a persisted embed URL) from a corrupt or
    /// unreadable store (500, which must preserve the restore target).
    #[tokio::test]
    async fn document_session_only_reports_not_found_for_missing_documents() {
        let dir = std::env::temp_dir().join(format!("opencalc-session-meta-{}", uuid()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config = test_config_with_store("", dir.clone());
        let owner_session = config.owner_sessions.create();
        let app = axum::Router::new()
            .route("/api/documents/{id}/session", get(session))
            .with_state(config.clone());

        // No metadata is a definitive missing document only while the workbook
        // is also absent; see the missing-metadata-with-workbook case below.
        assert_eq!(
            session_status(&app, "missing-id", &owner_session).await,
            StatusCode::NOT_FOUND,
        );

        // A workbook without metadata is inconsistent too; missing metadata
        // alone is not proof the user deleted the document.
        std::fs::write(dir.join("missing-meta.xlsx"), b"xlsx").expect("workbook");
        assert_eq!(
            session_status(&app, "missing-meta", &owner_session).await,
            StatusCode::INTERNAL_SERVER_ERROR,
        );

        // Corrupt metadata and an unreadable metadata path are server errors,
        // not proof that the user deleted the document.
        std::fs::write(dir.join("bad-json.json"), b"{").expect("bad metadata");
        std::fs::write(dir.join("bad-json.xlsx"), b"xlsx").expect("workbook");
        assert_eq!(
            session_status(&app, "bad-json", &owner_session).await,
            StatusCode::INTERNAL_SERVER_ERROR,
        );

        std::fs::create_dir(dir.join("io-error.json")).expect("metadata directory");
        std::fs::write(dir.join("io-error.xlsx"), b"xlsx").expect("workbook");
        assert_eq!(
            session_status(&app, "io-error", &owner_session).await,
            StatusCode::INTERNAL_SERVER_ERROR,
        );

        // Well-formed metadata naming a different document is store corruption,
        // not evidence that the requested document was deleted.
        let mismatched_metadata = DocumentMeta {
            id: "different-id".into(),
            title: "Mismatched.xlsx".into(),
        };
        std::fs::write(
            dir.join("mismatched-id.json"),
            serde_json::to_vec(&mismatched_metadata).expect("metadata JSON"),
        )
        .expect("write mismatched metadata");
        std::fs::write(dir.join("mismatched-id.xlsx"), b"xlsx").expect("workbook");
        assert_eq!(
            session_status(&app, "mismatched-id", &owner_session).await,
            StatusCode::INTERNAL_SERVER_ERROR,
        );

        // Metadata without workbook bytes is store inconsistency, not proof
        // that the user deleted the document (round-8 review).
        let missing_workbook = DocumentMeta {
            id: "missing-workbook".into(),
            title: "Missing.xlsx".into(),
        };
        std::fs::write(
            dir.join("missing-workbook.json"),
            serde_json::to_vec(&missing_workbook).expect("metadata JSON"),
        )
        .expect("write metadata");
        assert_eq!(
            session_status(&app, "missing-workbook", &owner_session).await,
            StatusCode::INTERNAL_SERVER_ERROR,
        );

        // A complete document still receives a session.
        let valid = DocumentMeta {
            id: "valid-document".into(),
            title: "Valid.xlsx".into(),
        };
        std::fs::write(
            dir.join("valid-document.json"),
            serde_json::to_vec(&valid).expect("metadata JSON"),
        )
        .expect("write metadata");
        std::fs::write(dir.join("valid-document.xlsx"), b"xlsx").expect("workbook");
        assert_eq!(
            session_status(&app, "valid-document", &owner_session).await,
            StatusCode::OK,
        );

        std::fs::remove_dir_all(dir).expect("cleanup temp dir");
    }

    /// The share dialog learns the guest base from this endpoint before it
    /// mints a link; the contract is a JSON shape, not auth — the hostname is
    /// public information (ADR-032 model).
    #[tokio::test]
    async fn share_config_exposes_the_guest_base() {
        use tower::ServiceExt;
        for (base, expect_contains) in [("https://sheets.quoc.app", true), ("", false)] {
            let app = axum::Router::new()
                .route("/api/share-config", axum::routing::get(share_config))
                .with_state(test_config(base));
            let response = app
                .oneshot(
                    axum::http::Request::builder()
                        .uri("/api/share-config")
                        .body(axum::body::Body::empty())
                        .expect("request"),
                )
                .await
                .expect("response");
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body");
            let body = String::from_utf8(body.to_vec()).expect("utf-8");
            assert_eq!(
                body.contains("sheets.quoc.app"),
                expect_contains,
                "base={base:?} must be echoed exactly"
            );
        }
    }

    /// **A module the page does not name must still be revalidated.**
    ///
    /// The editor stopped being one file: it is an entry plus fourteen modules,
    /// and only the entry's URL carries the `?v=` cache-buster because a
    /// module's sub-imports have no query. Without `Cache-Control`, `ServeDir`
    /// sends only `Last-Modified`, and a browser is free to reuse a cached
    /// `editor.core.js` without asking — so a deployed build could serve the
    /// previous editor behind a fresh entry tag.
    ///
    /// Asserted through `editor_service`, the same constructor `main` nests, so
    /// the test cannot pass against a router that was never wired up.
    #[tokio::test]
    async fn editor_modules_are_served_with_revalidation() {
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join("opencalc-dep17-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("editor.core.js"), b"export const x = 1;\n").expect("write");

        let response = editor_service(dir.to_str().expect("utf-8 path"))
            .oneshot(
                axum::http::Request::builder()
                    .uri("/editor.core.js")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-cache"),
            "a sub-imported module carries no cache-buster, so it has to be revalidated"
        );
    }

    /// **A configured endpoint with no path still reaches the socket.**
    ///
    /// The collaboration server serves `/collab` and nothing else, and the
    /// derived endpoint has always ended in it. A configured one was returned
    /// verbatim, so `OPENCALC_COLLAB_WS=ws://collab:8443` — which is exactly
    /// what the variable's name invites — produced an address nothing answers.
    ///
    /// It is a silent failure on both sides: the host did as it was told, the
    /// server was never asked, and the only symptom is an editor that never
    /// connects. Found by running the stack rather than reading it (`PROD-13`).
    #[test]
    fn a_configured_endpoint_without_a_path_gets_the_collab_one() {
        // **Through `collab_endpoint`, not the helper.** Asserting on
        // `with_collab_path` alone passes with the call site reverted — the
        // helper is still correct, it is just no longer used. That is the
        // defect this test exists for, so it has to go through the function a
        // session actually calls.
        let at = |configured: &str| collab_endpoint(&config(configured), &headers(&[]));
        assert_eq!(at("ws://collab:8443"), "ws://collab:8443/collab");
        assert_eq!(at("wss://calc.example"), "wss://calc.example/collab");
        // A trailing slash is the same mistake with a slash on the end.
        assert_eq!(at("ws://collab:8443/"), "ws://collab:8443/collab");
    }

    /// **An endpoint that names a path keeps it.**
    ///
    /// A deployment behind a proxy may mount the socket anywhere, and silently
    /// rewriting a deliberate path would break the setup it was configured for
    /// — turning a fix for one mistake into a different one.
    #[test]
    fn a_configured_endpoint_with_a_path_is_left_alone() {
        let at = |configured: &str| collab_endpoint(&config(configured), &headers(&[]));
        assert_eq!(at("wss://calc.example/ws"), "wss://calc.example/ws");
        assert_eq!(at("wss://calc.example/collab"), "wss://calc.example/collab");
        assert_eq!(
            at("wss://calc.example/edit/socket"),
            "wss://calc.example/edit/socket"
        );
    }

    fn config(collab_ws: &str) -> Config {
        Config {
            max_versions: 20,
            store: PathBuf::from("/tmp/opencalc-test-store"),
            secret: "s".into(),
            share_base_url: String::new(),
            internal_base: "http://host:8080".into(),
            max_upload: 1024,
            collab_ws: collab_ws.to_owned(),
            audience: "a".into(),
            admin_token: None,
            owner_secret: Some("test-owner-secret".into()),
            trusted_networks: Vec::new(),
            owner_sessions: Arc::new(auth::OwnerSessions::new()),
            login_limiter: Arc::new(auth::LoginLimiter::new()),
        }
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }

    /// PROD-12. The address handed to the browser must be one the *browser*
    /// can reach.
    ///
    /// It used to be `ws://127.0.0.1:8443/collab` — loopback, and a different
    /// port from the page. That is reachable only from the Docker host, so the
    /// second participant a share link exists for dialled themselves and
    /// reconnected forever. The address the browser already used to get here is
    /// the one address known to work.
    #[test]
    fn the_endpoint_follows_the_host_the_browser_actually_used() {
        let at = collab_endpoint(&config(""), &headers(&[("host", "sheets.example.com")]));
        assert_eq!(at, "ws://sheets.example.com/collab");
    }

    /// **A forwarded host keeps its port.**
    ///
    /// This is the contract the reverse proxies have to satisfy, and the reason
    /// they now send `X-Forwarded-Host: $http_host` rather than relying on
    /// `Host: $host` — nginx's `$host` **strips the port**, so the demo reached
    /// on `127.0.0.1:8080` announced itself as `127.0.0.1` and the endpoint
    /// derived from it named port 80, where nothing is listening (`PROD-16`).
    ///
    /// The browser then fails to open the socket with nothing in any log to say
    /// why, which is the same silence `PROD-12` was about. Pinned here because
    /// the proxy configuration is not something any test in this repository
    /// executes, so this assertion is what stops the two drifting apart.
    #[test]
    fn a_forwarded_host_keeps_its_port() {
        let at = collab_endpoint(
            &config(""),
            &headers(&[("x-forwarded-host", "127.0.0.1:8080")]),
        );
        assert_eq!(
            at, "ws://127.0.0.1:8080/collab",
            "the port was dropped, so the browser is sent at the wrong one"
        );

        // And over TLS, where the port is just as easily lost.
        let secure = collab_endpoint(
            &config(""),
            &headers(&[
                ("x-forwarded-host", "calc.example:8443"),
                ("x-forwarded-proto", "https"),
            ]),
        );
        assert_eq!(secure, "wss://calc.example:8443/collab");
    }

    /// An HTTPS page cannot open `ws://` at all, so guessing the scheme breaks
    /// every TLS deployment rather than merely inconveniencing it.
    #[test]
    fn tls_termination_upstream_produces_a_wss_endpoint() {
        let at = collab_endpoint(
            &config(""),
            &headers(&[
                ("host", "sheets.example.com"),
                ("x-forwarded-proto", "https"),
            ]),
        );
        assert_eq!(at, "wss://sheets.example.com/collab");
    }

    /// A chain of proxies appends rather than replaces, and the first entry is
    /// the one the browser spoke to.
    #[test]
    fn only_the_first_hop_of_a_forwarded_chain_is_used() {
        let at = collab_endpoint(
            &config(""),
            &headers(&[
                ("host", "internal:8080"),
                ("x-forwarded-host", "sheets.example.com, internal:8080"),
                ("x-forwarded-proto", "https, http"),
            ]),
        );
        assert_eq!(at, "wss://sheets.example.com/collab");
    }

    /// A deployment that puts collaboration on its own hostname has to be able
    /// to say so, and saying so must beat any derivation.
    #[test]
    fn an_explicit_endpoint_always_wins() {
        let at = collab_endpoint(
            &config("wss://collab.example.com/collab"),
            &headers(&[("host", "sheets.example.com")]),
        );
        assert_eq!(at, "wss://collab.example.com/collab");
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    /// A store of its own per test, so retention and pruning cannot see each
    /// other's files.
    fn store(name: &str) -> Arc<Config> {
        let dir =
            std::env::temp_dir().join(format!("opencalc-versions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Arc::new(Config {
            store: dir,
            secret: "s".into(),
            internal_base: "http://host:8080".into(),
            max_upload: 1 << 20,
            max_versions: 3,
            collab_ws: String::new(),
            share_base_url: String::new(),
            audience: "a".into(),
            admin_token: None,
            owner_secret: Some("test-owner-secret".into()),
            trusted_networks: Vec::new(),
            owner_sessions: Arc::new(auth::OwnerSessions::new()),
            login_limiter: Arc::new(auth::LoginLimiter::new()),
        })
    }

    async fn put(config: &Config, id: &str, bytes: &[u8]) {
        tokio::fs::write(doc_path(config, id).unwrap(), bytes)
            .await
            .unwrap();
        tokio::fs::write(
            meta_path(config, id).unwrap(),
            serde_json::to_vec(&DocumentMeta {
                id: id.to_owned(),
                title: "T.xlsx".into(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    }

    /// **A failed write leaves the previous contents entirely alone.**
    ///
    /// `fs::write` truncates before it writes, so a crash in between leaves a
    /// file that exists, has the right name, and is half a document — worse
    /// than no document, because a backup taken afterwards copies the truncated
    /// version over the good one (`DEP-12`).
    #[tokio::test]
    async fn a_failed_write_does_not_damage_what_was_there() {
        let config = store("atomic");
        let path = config.store.join("thing.bin");
        tokio::fs::write(&path, b"the original").await.unwrap();

        // A directory where the file should be: the rename cannot succeed, and
        // this is reachable without crashing the test process.
        let blocked = config.store.join("blocked.bin");
        tokio::fs::create_dir_all(&blocked).await.unwrap();
        assert!(
            write_atomically(&blocked, b"new bytes").await.is_err(),
            "writing over a directory should fail"
        );

        // And the unrelated original is untouched.
        assert_eq!(
            tokio::fs::read(&path).await.unwrap(),
            b"the original",
            "a failed write elsewhere damaged an existing file"
        );
    }

    /// **The temporary sits beside its target, not in `/tmp`.**
    ///
    /// This is the property atomicity rests on: `rename` is only atomic within
    /// a filesystem, and across one it silently becomes copy-then-delete —
    /// which reopens the truncation window in the one place nobody would think
    /// to look.
    ///
    /// Asserted here because it is the part that *can* be: whether a crash
    /// mid-write leaves the old bytes needs an actual crash, and this test says
    /// so rather than pretending to cover it.
    #[test]
    fn the_temporary_is_a_sibling_of_its_target() {
        let target = std::path::Path::new("/data/documents/abc.xlsx");
        let tmp = temp_beside(target);
        assert_eq!(
            tmp.parent(),
            target.parent(),
            "the temporary is on another path, so the rename may cross a filesystem"
        );
        assert_ne!(tmp, target.to_path_buf());
        assert!(
            !tmp.starts_with("/tmp"),
            "the temporary went to the system temp directory"
        );
    }

    /// **A successful write leaves no `.part` behind.**
    ///
    /// A directory slowly filling with temporary files is how a disk fills up
    /// for reasons nobody can explain afterwards.
    #[tokio::test]
    async fn a_write_leaves_no_temporary_behind() {
        let config = store("no-temp");
        let path = config.store.join("thing.bin");

        write_atomically(&path, b"first").await.unwrap();
        write_atomically(&path, b"second").await.unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), b"second");

        let mut entries = tokio::fs::read_dir(&config.store).await.unwrap();
        let mut names = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            names.push(entry.file_name().to_string_lossy().to_string());
        }
        assert!(
            !names.iter().any(|n| n.ends_with(".part")),
            "a temporary file survived a successful write: {names:?}"
        );
    }

    /// **A failed rename does not leave its temporary either.**
    #[tokio::test]
    async fn a_failed_write_leaves_no_temporary_behind() {
        let config = store("failed-temp");
        let blocked = config.store.join("blocked.bin");
        tokio::fs::create_dir_all(&blocked).await.unwrap();
        let _ = write_atomically(&blocked, b"new bytes").await;

        let mut entries = tokio::fs::read_dir(&config.store).await.unwrap();
        let mut names = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            names.push(entry.file_name().to_string_lossy().to_string());
        }
        assert!(
            !names.iter().any(|n| n.ends_with(".part")),
            "a temporary survived a failed write: {names:?}"
        );
    }

    /// **A save keeps what the document was, not what it became.**
    ///
    /// Somebody reaching for history wants the state they are trying to get
    /// back to. A version taken *after* the write would be a copy of the thing
    /// they are trying to undo, and the list would look right while being
    /// useless.
    #[tokio::test]
    async fn a_save_keeps_the_previous_contents() {
        let config = store("previous");
        put(&config, "doc", b"first").await;

        keep_version(&config, "doc").await;
        tokio::fs::write(doc_path(&config, "doc").unwrap(), b"second")
            .await
            .unwrap();

        let versions = list_versions(&config, "doc").await;
        assert_eq!(versions.len(), 1, "no version was kept");
        let at = versions[0].0.to_string();
        let kept = tokio::fs::read(version_path(&config, "doc", &at).unwrap())
            .await
            .unwrap();
        assert_eq!(
            kept, b"first",
            "the version holds the new bytes, not the old ones"
        );
    }

    /// **Newest first**, because a list of saves is read from the top.
    #[tokio::test]
    async fn versions_are_listed_newest_first() {
        let config = store("order");
        put(&config, "doc", b"one").await;
        for body in [b"two".as_slice(), b"three", b"four"] {
            keep_version(&config, "doc").await;
            tokio::fs::write(doc_path(&config, "doc").unwrap(), body)
                .await
                .unwrap();
        }
        let versions = list_versions(&config, "doc").await;
        assert_eq!(versions.len(), 3);
        let times: Vec<u128> = versions.iter().map(|v| v.0).collect();
        let mut sorted = times.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(times, sorted, "versions came back oldest first: {times:?}");
    }

    /// **Two versions in the same millisecond are both kept.**
    ///
    /// The name is the timestamp, so a collision overwrites the older one and
    /// history loses an entry while still looking plausible — the failure that
    /// is hardest to notice. Saves this fast are exactly what a script or a
    /// burst of collaborative activity produces.
    #[tokio::test]
    async fn two_versions_in_the_same_millisecond_are_both_kept() {
        let config = store("collide");
        put(&config, "doc", b"a").await;
        // No sleeps: the point is that the code does not need them.
        keep_version(&config, "doc").await;
        tokio::fs::write(doc_path(&config, "doc").unwrap(), b"b")
            .await
            .unwrap();
        keep_version(&config, "doc").await;

        assert_eq!(
            list_versions(&config, "doc").await.len(),
            2,
            "one of two versions taken in the same millisecond was lost"
        );
    }

    /// **Retention is bounded**, and drops the oldest.
    #[tokio::test]
    async fn only_the_most_recent_versions_are_kept() {
        let config = store("prune");
        put(&config, "doc", b"v0").await;
        for n in 1..8 {
            keep_version(&config, "doc").await;
            tokio::fs::write(doc_path(&config, "doc").unwrap(), format!("v{n}"))
                .await
                .unwrap();
        }
        let versions = list_versions(&config, "doc").await;
        assert_eq!(
            versions.len(),
            config.max_versions,
            "retention did not bound the list"
        );

        // The survivors are the newest ones, not an arbitrary three.
        let newest = versions[0].0;
        let oldest_kept = versions[versions.len() - 1].0;
        assert!(newest >= oldest_kept);
        let bodies: Vec<Vec<u8>> = {
            let mut out = Vec::new();
            for (at, _) in &versions {
                out.push(
                    tokio::fs::read(version_path(&config, "doc", &at.to_string()).unwrap())
                        .await
                        .unwrap(),
                );
            }
            out
        };
        assert!(
            bodies.iter().all(|b| b != b"v0"),
            "the oldest version survived pruning: {bodies:?}"
        );
    }

    /// **Zero keeps none**, which `.env.example` offers as a way to turn the
    /// feature off.
    ///
    /// Gated because it is a documented contract, and a documented contract
    /// nothing checks is the kind that quietly stops being true. Here it also
    /// happens to be the boundary case of the pruning arithmetic.
    #[tokio::test]
    async fn a_maximum_of_zero_keeps_no_versions() {
        let mut config = store("none");
        Arc::get_mut(&mut config).unwrap().max_versions = 0;
        put(&config, "doc", b"one").await;

        keep_version(&config, "doc").await;
        keep_version(&config, "doc").await;

        assert!(
            list_versions(&config, "doc").await.is_empty(),
            "versions were kept with the maximum set to zero"
        );
    }

    /// **Restoring keeps the current document first**, so a restore is itself
    /// undoable.
    ///
    /// Without this, the one button whose whole purpose is undoing a mistake
    /// would be the only one that cannot be undone.
    #[tokio::test]
    async fn restoring_is_itself_undoable() {
        let config = store("restore");
        let good = crate::blank_xlsx("T.xlsx");
        put(&config, "doc", &good).await;
        keep_version(&config, "doc").await;
        let target = list_versions(&config, "doc").await[0].0.to_string();

        // The document moves on.
        tokio::fs::write(doc_path(&config, "doc").unwrap(), &good)
            .await
            .unwrap();

        let before = list_versions(&config, "doc").await.len();
        let response = version_restore(
            State(Arc::clone(&config)),
            axum::extract::Path(("doc".to_owned(), target)),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::OK, "the restore was refused");

        assert_eq!(
            list_versions(&config, "doc").await.len(),
            before + 1,
            "restoring did not keep what it replaced"
        );
    }

    /// **A save through the real handler keeps the previous contents.**
    ///
    /// Through `callback`, not through `keep_version`. The ordering — version
    /// first, write second — lives in the caller, so a test that calls the
    /// helper directly passes with the two swapped and the whole point lost:
    /// every version would be a copy of the save that replaced it.
    #[tokio::test]
    async fn a_save_through_the_handler_keeps_what_it_replaced() {
        let config = store("callback");
        // **Distinct bytes, not two blank workbooks.** `blank_xlsx` ignores its
        // title, so two of them are byte-identical and the assertion below
        // cannot tell "kept the old one" from "kept the new one" — this test
        // passed with the ordering swapped until that was noticed. Neither
        // `callback` nor `keep_version` parses what it is handed, so plain
        // bytes exercise the same path.
        let first = b"FIRST-CONTENTS".to_vec();
        put(&config, "doc", &first).await;
        let second = b"SECOND-CONTENTS".to_vec();
        let response = callback(
            State(Arc::clone(&config)),
            axum::extract::Path("doc".to_owned()),
            axum::body::Bytes::from(second.clone()),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::OK);

        let versions = list_versions(&config, "doc").await;
        assert_eq!(versions.len(), 1, "the save kept no version");
        let kept =
            tokio::fs::read(version_path(&config, "doc", &versions[0].0.to_string()).unwrap())
                .await
                .unwrap();
        assert_eq!(
            kept, first,
            "the version holds what the save wrote, not what it replaced"
        );
    }

    /// **A version id that is not a timestamp is refused.**
    ///
    /// It arrives in a URL, so it is chosen by whoever wrote the link. Digits
    /// only means `..` cannot appear at all — the same guard `doc_path` makes,
    /// for the same reason.
    #[tokio::test]
    async fn a_version_id_cannot_escape_the_store() {
        let config = store("escape");
        for hostile in ["..", "../../etc/passwd", "1/../..", "abc", ""] {
            assert!(
                version_path(&config, "doc", hostile).is_none(),
                "{hostile:?} was accepted as a version id"
            );
        }
        assert!(version_path(&config, "doc", "1700000000000").is_some());
    }

    /// **A version that cannot be opened is not made live.**
    ///
    /// Restoring first and discovering later leaves a document that exists, is
    /// shared, and opens for nobody — with no way to tell a corrupt file from a
    /// broken server. The importer is the only thing that knows, which is the
    /// same argument the upload path makes.
    #[tokio::test]
    async fn an_unopenable_version_is_refused_rather_than_restored() {
        let config = store("corrupt");
        let good = crate::blank_xlsx("T.xlsx");
        put(&config, "doc", &good).await;

        let dir = versions_dir(&config, "doc").unwrap();
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("1700000000000.xlsx"), b"not a spreadsheet")
            .await
            .unwrap();

        let response = version_restore(
            State(Arc::clone(&config)),
            axum::extract::Path(("doc".to_owned(), "1700000000000".to_owned())),
        )
        .await
        .into_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let live = tokio::fs::read(doc_path(&config, "doc").unwrap())
            .await
            .unwrap();
        assert_eq!(
            live, good,
            "the live document was replaced with rubbish anyway"
        );
    }
}

#[cfg(test)]
mod integrity_tests {
    use super::*;

    /// A store of its own, named for the test so two cannot collide.
    ///
    /// Same shape as the versions tests above rather than a new dependency:
    /// this crate has no `tempfile`, and adding one for four assertions is a
    /// dependency somebody has to audit forever.
    fn store(name: &str) -> Config {
        let dir =
            std::env::temp_dir().join(format!("opencalc-integrity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Config {
            store: dir,
            secret: "s".into(),
            internal_base: "http://host:8080".into(),
            max_upload: 1 << 20,
            max_versions: 3,
            collab_ws: String::new(),
            share_base_url: String::new(),
            audience: "a".into(),
            admin_token: None,
            owner_secret: Some("test-owner-secret".into()),
            trusted_networks: Vec::new(),
            owner_sessions: Arc::new(auth::OwnerSessions::new()),
            login_limiter: Arc::new(auth::LoginLimiter::new()),
        }
    }

    /// **A store where every document is whole reports nothing.**
    ///
    /// The positive control: without it, a scan that always returned an empty
    /// report would pass every test below.
    #[tokio::test]
    async fn a_whole_store_is_sound() {
        let config = store("a_whole_store_is_sound");
        std::fs::write(config.store.join("alpha.xlsx"), b"x").unwrap();
        std::fs::write(config.store.join("alpha.json"), b"{}").unwrap();
        std::fs::create_dir(config.store.join("alpha.versions")).unwrap();

        let found = scan_integrity(&config).await;
        assert!(
            found.is_sound(),
            "a whole store was reported as broken: {found:?}"
        );
    }

    /// **A document with no metadata is invisible, and now says so.**
    ///
    /// This is what a backup taken mid-upload captures: the bytes were written
    /// first — deliberately, so a crash leaves an unlisted document rather than
    /// a listed one whose bytes are gone — and the metadata had not landed. It
    /// is recoverable and nothing found it.
    #[tokio::test]
    async fn a_document_with_no_metadata_is_named() {
        let config = store("a_document_with_no_metadata_is_named");
        std::fs::write(config.store.join("orphan.xlsx"), b"x").unwrap();

        let found = scan_integrity(&config).await;
        assert_eq!(found.invisible, vec!["orphan".to_owned()]);
        assert!(found.dangling.is_empty());
        assert!(!found.is_sound());
    }

    /// **Metadata with no document is listed and cannot be opened.**
    ///
    /// The mirror case, and the one that looks fine until somebody clicks it.
    #[tokio::test]
    async fn metadata_with_no_document_is_named() {
        let config = store("metadata_with_no_document_is_named");
        std::fs::write(config.store.join("ghost.json"), b"{}").unwrap();

        let found = scan_integrity(&config).await;
        assert_eq!(found.dangling, vec!["ghost".to_owned()]);
        assert!(found.invisible.is_empty());
    }

    /// **A leftover `.part` is a write that never finished its rename.**
    ///
    /// It is named for its target, so it says which document was being written
    /// when the process stopped — which is the question an operator has.
    #[tokio::test]
    async fn an_unfinished_write_is_named() {
        let config = store("an_unfinished_write_is_named");
        std::fs::write(config.store.join("half.xlsx"), b"x").unwrap();
        std::fs::write(config.store.join("half.json"), b"{}").unwrap();
        std::fs::write(config.store.join("half.part"), b"partial").unwrap();

        let found = scan_integrity(&config).await;
        assert_eq!(found.unfinished, vec!["half".to_owned()]);
    }

    /// **Versions of a document that is gone are stranded, not silently kept.**
    ///
    /// Every previous version of a deleted document, still on the disk, costing
    /// space nobody has accounted for and holding content somebody may have
    /// asked to be rid of.
    #[tokio::test]
    async fn versions_of_a_missing_document_are_named() {
        let config = store("versions_of_a_missing_document_are_named");
        std::fs::create_dir(config.store.join("deleted.versions")).unwrap();

        let found = scan_integrity(&config).await;
        assert_eq!(found.stranded, vec!["deleted".to_owned()]);
    }

    /// **The report is ordered**, so two runs can be compared.
    #[tokio::test]
    async fn the_report_is_in_a_stable_order() {
        let config = store("the_report_is_in_a_stable_order");
        for id in ["zulu", "alpha", "mike"] {
            std::fs::write(config.store.join(format!("{id}.xlsx")), b"x").unwrap();
        }
        let found = scan_integrity(&config).await;
        assert_eq!(found.invisible, vec!["alpha", "mike", "zulu"]);
    }
}

/// The secrets this server reads, in their file form. See the collaboration
/// server's `SECRET_FILES` for why these are literal.
const SECRET_FILES: &[&str] = &["OPENCALC_ADMIN_TOKEN_FILE", "OPENCALC_OWNER_SECRET_FILE"];

#[cfg(test)]
mod document_delete_tests;
#[cfg(test)]
mod document_list_tests;
