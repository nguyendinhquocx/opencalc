//! Guest share grants (ADR-032, docs/104, Task 3).
//!
//! A grant is the guest's entire identity: one random token, scoped to one
//! document and one role, exchanged once through a POST and then carried in a
//! cookie. The token itself is **never stored** — the sidecar holds only its
//! SHA-256, so a leaked backup of the store yields no working links. The
//! sidecar lives beside the workbook as `<id>.private`, gitignored, and is
//! deliberately invisible to the integrity scan and the admin listing: a
//! grant is neither a document nor garbage.
//!
//! # What revoking means, exactly
//!
//! Deleting the sidecar (or replacing it — rotate) kills the link's ability
//! to exchange and the session endpoint's willingness to mint for that
//! cookie, immediately. A WebSocket that is already open is not touched: the
//! collaboration server holds no per-document state (ADR-012) and cannot be
//! told to drop one client, so an open session ends when it disconnects. The
//! product says that; it must not claim "instant".

use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::auth::MaybePeer;
use crate::{Config, write_atomically};

/// The guest session cookie: the raw grant token, which is what the exchange
/// proved. Cookies do not appear in the proxy's access log (nginx logs the
/// request line only), unlike a query string — that difference is the whole
/// point of exchanging through a POST.
pub const GUEST_COOKIE: &str = "oc_share";

/// The two roles a grant can carry. The words travel in collab JWTs
/// (`permissions.access`), so they are protocol vocabulary, not UI labels.
pub(crate) const ROLE_EDIT: &str = "edit";
pub(crate) const ROLE_VIEW: &str = "view";

/// The stored half of a grant: what the sidecar holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ShareGrant {
    /// SHA-256 of the token, hex. The token is not stored anywhere.
    pub(crate) token_hash: String,
    /// `edit` or `view` — decided by the server here, never by the client.
    pub(crate) role: String,
    /// Unix seconds, for an operator reading the sidecar by hand.
    created_at: u64,
}

/// The sidecar path: the same id discipline as `doc_path`, because the id
/// arrives in URLs here too.
fn grant_path(config: &Config, id: &str) -> Option<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(config.store.join(format!("{id}.private")))
}

/// SHA-256 of a token, hex-encoded.
///
/// Unkeyed, deliberately: the hash's job is to keep a leaked sidecar from
/// being a box of working links, not to authenticate anybody — the token's
/// 256 bits of CSPRNG entropy is what does that, and a hash the host can
/// recompute is all the comparison it needs.
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

pub(crate) async fn load_grant(config: &Config, id: &str) -> Option<ShareGrant> {
    let bytes = tokio::fs::read(grant_path(config, id)?).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) async fn save_grant(
    config: &Config,
    id: &str,
    grant: &ShareGrant,
) -> std::io::Result<()> {
    let Some(path) = grant_path(config, id) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bad id",
        ));
    };
    write_atomically(&path, &serde_json::to_vec(grant).unwrap_or_default()).await
}

/// The token going in is the whole capability going out.
///
/// Nothing is returned but the token: the sidecar keeps a hash, the response
/// keeps a token, and the owner's browser keeps the one copy of the link.
pub(crate) async fn store_grant(
    config: &Config,
    id: &str,
    role: &str,
) -> Result<String, StatusCode> {
    // A fresh token replaces whatever was there — create and rotate are the
    // same act, and the old link stops working by construction.
    let token = crate::auth::random_token();
    let grant = ShareGrant {
        token_hash: hash_token(&token),
        role: role.to_owned(),
        created_at: now_secs(),
    };
    if save_grant(config, id, &grant).await.is_err() {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    tracing::info!(%id, %role, "share grant issued");
    Ok(token)
}

/// Mint: the owner asks for a link. `rotate` is calling it again.
pub(crate) async fn share_create(
    State(config): State<std::sync::Arc<Config>>,
    Path(id): Path<String>,
    Json(body): Json<ShareRequest>,
) -> Response {
    if crate::load_meta(&config, &id).await.is_none() {
        // Saying "no such document" here is owner-only information — the
        // caller authenticated, so this is a naming mistake, not a probe.
        return StatusCode::NOT_FOUND.into_response();
    }
    let role = match body.role.as_deref() {
        None | Some(ROLE_EDIT) => ROLE_EDIT,
        Some(ROLE_VIEW) => ROLE_VIEW,
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("unknown role {other:?}; use \"edit\" or \"view\""),
            )
                .into_response();
        }
    };
    match store_grant(&config, &id, role).await {
        Ok(token) => Json(serde_json::json!({ "token": token, "role": role })).into_response(),
        Err(code) => code.into_response(),
    }
}

/// Whether a grant exists, and its role — never its token or its hash.
pub(crate) async fn share_state(
    State(config): State<std::sync::Arc<Config>>,
    Path(id): Path<String>,
) -> Response {
    match load_grant(&config, &id).await {
        Some(grant) => {
            Json(serde_json::json!({ "active": true, "role": grant.role })).into_response()
        }
        None => Json(serde_json::json!({ "active": false })).into_response(),
    }
}

/// Revoke: the link stops exchanging and the cookie stops minting, now.
pub(crate) async fn share_revoke(
    State(config): State<std::sync::Arc<Config>>,
    Path(id): Path<String>,
) -> Response {
    if crate::load_meta(&config, &id).await.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(path) = grant_path(&config, &id) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match tokio::fs::remove_file(&path).await {
        Ok(()) => {
            tracing::info!(%id, "share grant revoked");
            Json(serde_json::json!({ "revoked": true })).into_response()
        }
        // Already gone is the state revoke was asked for; say so rather than
        // making the button look broken the second time it is pressed.
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => {
            Json(serde_json::json!({ "revoked": true })).into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct ShareRequest {
    role: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ExchangeRequest {
    token: String,
}

/// Which document, if any, does this token open?
///
/// A scan of the store's `.private` sidecars — the number of shared documents
/// is the number of documents the owner has, which is local-tool scale, and
/// keeping no index means keeping no second source of truth to invalidate
/// when a grant is revoked.
pub(crate) async fn find_grant(config: &Config, token: &str) -> Option<(String, ShareGrant)> {
    let wanted = hash_token(token);
    let mut entries = tokio::fs::read_dir(&config.store).await.ok()?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((stem, "private")) = name.rsplit_once('.') else {
            continue;
        };
        let Ok(bytes) = tokio::fs::read(config.store.join(&name)).await else {
            continue;
        };
        let Ok(grant) = serde_json::from_slice::<ShareGrant>(&bytes) else {
            continue;
        };
        if crate::auth::constant_time_eq(&grant.token_hash, &wanted) {
            return Some((stem.to_owned(), grant));
        }
    }
    None
}

/// `POST /share/exchange`: the fragment's token for a scoped session cookie.
///
/// Public, and guarded by the same rate limiter as login: the token is the
/// capability, so guessing it must be as slow as guessing the owner secret.
/// Every refusal — wrong, revoked, malformed — is the same body, so an
/// outsider cannot distinguish a live document from a dead link.
pub async fn exchange(
    State(config): State<std::sync::Arc<Config>>,
    headers: axum::http::HeaderMap,
    peer: MaybePeer,
    Json(body): Json<ExchangeRequest>,
) -> Response {
    let key = format!("exchange:{}", crate::auth::client_key(&headers, peer.0));
    if config.login_limiter.blocked(&key) {
        return crate::auth::unauthorized();
    }
    let Some((document, grant)) = find_grant(&config, &body.token).await else {
        config.login_limiter.record_failure(&key);
        return crate::auth::unauthorized();
    };
    config.login_limiter.clear(&key);
    tracing::info!(%document, role = %grant.role, "share link exchanged");
    (
        [(
            header::SET_COOKIE,
            crate::auth::guest_cookie(&body.token, crate::auth::request_is_secure(&headers)),
        )],
        Json(serde_json::json!({ "ok": true, "document": document })),
    )
        .into_response()
}

/// The page a share link opens: `/share#t=...`.
///
/// The fragment never reaches the server, so this HTML is static and
/// metadata-free — it exists to read the fragment, exchange the token, clean
/// the address bar, and hand the browser to the document. Anything wrong
/// lands on the same calm line; the page never learns whether a document
/// exists.
pub const SHARE_PAGE: &str = "<!doctype html><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>Sheet</title>\
<style>body{font:15px/1.55 system-ui,sans-serif;max-width:24rem;margin:20vh auto;padding:0 1.25rem}\
h1{font-size:1.35rem;margin:0 0 .35rem}p{opacity:.75}\
</style>\
<h1>Sheet</h1><p id=\"note\">Đang mở liên kết…</p>\
<script type=\"module\">\
const note = document.getElementById(\"note\");\
const m = location.hash.match(/t=([A-Za-z0-9]+)/);\
if (!m) { note.textContent = \"Liên kết không hợp lệ hoặc đã bị thu hồi. Hãy xin lại liên kết từ chủ sở hữu.\"; }\
else {\
  history.replaceState(null, \"\", location.pathname);\
  try {\
    const r = await fetch(\"/share/exchange\", {\
      method: \"POST\", headers: {\"content-type\": \"application/json\"},\
      body: JSON.stringify({ token: m[1] }),\
    });\
    if (r.ok) { const j = await r.json(); location.replace(\"/d/\" + j.document); }\
    else { note.textContent = \"Liên kết không hợp lệ hoặc đã bị thu hồi. Hãy xin lại liên kết từ chủ sở hữu.\"; }\
  } catch { note.textContent = \"Không kết nối được máy chủ. Thử tải lại trang.\"; }\
}\
</script>";

#[cfg(test)]
pub(crate) mod share_grant_tests;
