//! Owner session and route authorization (ADR-032, docs/104).
//!
//! The demo host had no authentication at all, and the plain document id was
//! its own capability. Sheet is the first product embedding this host, and its
//! first seam is exactly that: one owner secret, one session table, and a
//! **deny-by-default guard** that every privileged route sits behind — a route
//! added to the owner router tomorrow without thinking about access is still
//! refused, because the refusal lives in the layer and not in the handler.
//!
//! Three principals, only the first of which holds a credential here:
//!
//! - **Owner** — authenticated by a secret read through `casual-calc-secrets`
//!   (`OPENCALC_OWNER_SECRET_FILE`), rewarded with an `HttpOnly` session cookie.
//!   The table is in memory and dies with the process: a restart logs the owner
//!   out, which is correct for a single-owner tool and avoids growing a second
//!   database that would itself have to be secured.
//! - **Guest** — holds a share grant, not an identity (Task 3 wires that in);
//!   this module keeps the evidence enum and the cookie plumbing it needs.
//! - **Outsider** — everything else. Refused with the same generic body
//!   whether or not the document it named exists.
//!
//! # What is deliberately not here
//!
//! No account system, no OIDC, no persistent store. The failure modes are
//! named in docs/104: wrong secret gets the same refusal whoever sent it and
//! whatever they sent; repeated failures are rate-limited per client; and
//! mutations that arrive with a cross-origin `Origin`/`Referer` are refused —
//! the cookie is `SameSite=Lax`, and the origin check is the second layer, not
//! the only one.

use std::collections::{HashMap, VecDeque};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::Config;
use crate::share::GUEST_COOKIE;

/// The owner session cookie's name. Not `oc_session`: there is also a guest
/// share cookie, and the names should say which is which.
pub const OWNER_COOKIE: &str = "oc_owner";
/// How long an owner session lives. Same horizon as the collab JWT, for the
/// same reason: a bearer credential for one document should not outlive the
/// working session that minted it.
const OWNER_SESSION_TTL: Duration = Duration::from_secs(8 * 3600);
/// Login failures allowed per client before the next attempt is refused
/// outright, and the window they are counted in.
const LOGIN_MAX_FAILURES: usize = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Every live owner session.
///
/// A `RwLock<HashMap>` over `(id -> expires_at)`: sessions are created once and
/// verified on every request, so the read path must stay cheap, and nothing
/// here outlives the process on purpose.
#[derive(Debug, Default)]
pub struct OwnerSessions {
    sessions: RwLock<HashMap<String, Instant>>,
}

impl OwnerSessions {
    /// An empty table — the state after every restart, deliberately.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a session and return its id.
    ///
    /// The id is 256 bits of CSPRNG output: it is a bearer credential that
    /// grants everything the owner can do, so its entropy is a security bound
    /// and it comes from the operating system, not from a hasher seeded by one.
    pub fn create(&self) -> String {
        let id = random_token();
        self.sessions
            .write()
            .expect("owner session table poisoned")
            .insert(id.clone(), Instant::now() + OWNER_SESSION_TTL);
        id
    }

    /// Whether `id` is a live session. Expired entries are swept while the
    /// table is already locked for writing — lazily, so no timer thread exists.
    pub fn verify(&self, id: &str) -> bool {
        let mut sessions = self.sessions.write().expect("owner session table poisoned");
        let now = Instant::now();
        sessions.retain(|_, expires| *expires > now);
        sessions.contains_key(id)
    }
}

/// Login failures per client, in a sliding window.
///
/// The client key is coarse on purpose: an IP is not an identity and a proxy
/// folds many browsers into one key, so the bound is "make guessing slow" and
/// not "identify the attacker". A key that stops failing exits the window as
/// its entries age out — the limiter is a brake, not a ban list.
#[derive(Debug, Default)]
pub struct LoginLimiter {
    failures: RwLock<HashMap<String, VecDeque<Instant>>>,
}

impl LoginLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether this client has burned its attempts inside the window.
    pub fn blocked(&self, key: &str) -> bool {
        let mut failures = self.failures.write().expect("login limiter poisoned");
        let now = Instant::now();
        if let Some(times) = failures.get_mut(key) {
            times.retain(|at| now.duration_since(*at) < LOGIN_WINDOW);
            let blocked = times.len() >= LOGIN_MAX_FAILURES;
            if times.is_empty() {
                failures.remove(key);
            }
            blocked
        } else {
            false
        }
    }

    pub(crate) fn record_failure(&self, key: &str) {
        const MAX_CLIENT_KEYS: usize = 4096;
        let mut failures = self.failures.write().expect("login limiter poisoned");
        let now = Instant::now();
        // Keep the in-memory limiter bounded even when a hostile caller varies
        // source addresses. Old entries are already irrelevant; if the live
        // key set is still full, evict the client whose next reset is soonest.
        failures.retain(|_, times| {
            times.retain(|at| now.duration_since(*at) < LOGIN_WINDOW);
            !times.is_empty()
        });
        if !failures.contains_key(key)
            && failures.len() >= MAX_CLIENT_KEYS
            && let Some(oldest) = failures
                .iter()
                .filter_map(|(candidate, times)| times.front().map(|at| (candidate.clone(), *at)))
                .min_by_key(|(_, at)| *at)
                .map(|(candidate, _)| candidate)
        {
            failures.remove(&oldest);
        }
        let times = failures.entry(key.to_owned()).or_default();
        times.push_back(now);
    }

    pub(crate) fn clear(&self, key: &str) {
        self.failures
            .write()
            .expect("login limiter poisoned")
            .remove(key);
    }
}

/// 256 bits of operating-system randomness, hex-encoded.
///
/// The one place this crate is allowed to say "the OS decides": `getrandom` is
/// the same primitive every crypto library bottoms out at, and hand-rolling a
/// generator from a hasher's seeds would turn a documented bound into a hope.
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the OS entropy source is always available");
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Compare two secrets in time independent of **where** they differ.
///
/// Length is checked first and that difference is visible, but a secret's
/// length is not its content; what must not leak is the first byte that
/// matched, because that is what turns a guess into a prefix attack.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The value of a request cookie, parsed from the `Cookie` header.
///
/// Hand-parsed rather than a cookie crate: this server sets every cookie it
/// reads, so the grammar it must understand is exactly its own output —
/// `name=value` pairs joined by `; `.
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let header = headers.get(header::COOKIE)?.to_str().ok()?;
    for pair in header.split(';') {
        let pair = pair.trim();
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key.trim() == name {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// The client's address as this server sees it: the proxy's `X-Real-IP` when
/// one is in front (nginx overwrites the header with `$remote_addr`, so a
/// client cannot choose its own value there), else the socket peer.
/// Direct deployments and the proxy fall out of the same two facts the rate
/// limiter has always used (ADR-032, `SEC-SHEET-01`).
pub fn real_ip(
    headers: &HeaderMap,
    peer: Option<std::net::SocketAddr>,
) -> Option<std::net::IpAddr> {
    if let Some(real_ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .and_then(|v| v.parse::<std::net::IpAddr>().ok())
    {
        return Some(real_ip);
    }
    peer.map(|addr| addr.ip())
}

/// The client key for rate limiting: the proxy's `X-Real-IP`, else the socket
/// address, else one shared bucket.
///
/// Do **not** use `X-Forwarded-For`'s first item: nginx appends the caller's
/// supplied chain, so an attacker can choose that item and rotate the value on
/// every password guess (`SEC-SHEET-01`). The fixed proxy overwrites
/// `X-Real-IP` with `$remote_addr`; direct deployments fall back to the actual
/// socket peer.
pub fn client_key(headers: &HeaderMap, peer: Option<std::net::SocketAddr>) -> String {
    match real_ip(headers, peer) {
        Some(ip) => ip.to_string(),
        None => "direct".to_owned(),
    }
}

/// One trusted network, `address/prefix` (IPv4 or IPv6).
///
/// ADR-033: a deployment that lives entirely inside a tailnet (or on one
/// machine's loopback) delegates "who are you" to the network layer, where
/// membership is the owner's own device list. Configuring those ranges turns
/// the owner gate from a typed secret into a network fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedCidr {
    address: std::net::IpAddr,
    prefix: u8,
}

/// Parse a comma-separated CIDR list, refusing anything that does not parse.
///
/// Fail-closed on purpose: a typo in `OPENCALC_TRUSTED_CIDRS` must stop the
/// server, not quietly leave the gate closed (or worse, open on a wider net
/// than the operator typed).
pub fn parse_cidrs(raw: &str) -> Result<Vec<TrustedCidr>, String> {
    let mut networks = Vec::new();
    for entry in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let Some((address, prefix)) = entry.rsplit_once('/') else {
            return Err(format!("{entry}: expected `address/prefix`"));
        };
        let address: std::net::IpAddr = address.parse().map_err(|why| format!("{entry}: {why}"))?;
        let prefix: u8 = prefix
            .parse()
            .map_err(|why| format!("{entry}: bad prefix length: {why}"))?;
        let max = match address {
            std::net::IpAddr::V4(_) => 32,
            std::net::IpAddr::V6(_) => 128,
        };
        if prefix > max {
            return Err(format!("{entry}: prefix exceeds /{max}"));
        }
        networks.push(TrustedCidr { address, prefix });
    }
    Ok(networks)
}

/// Whether `ip` falls inside the network: the first `prefix` bits must match.
fn cidr_contains(network: &TrustedCidr, ip: std::net::IpAddr) -> bool {
    let (net, candidate) = match (network.address, ip) {
        (std::net::IpAddr::V4(net), std::net::IpAddr::V4(candidate)) => {
            (net.octets().to_vec(), candidate.octets().to_vec())
        }
        (std::net::IpAddr::V6(net), std::net::IpAddr::V6(candidate)) => {
            (net.octets().to_vec(), candidate.octets().to_vec())
        }
        // Different families never nest.
        _ => return false,
    };
    let (whole, rest) = (network.prefix as usize / 8, network.prefix % 8);
    if candidate.len() < whole {
        return false;
    }
    net[..whole] == candidate[..whole]
        && (rest == 0 || net[whole] >> (8 - rest) == candidate[whole] >> (8 - rest))
}

/// Whether the *socket peer itself* is on a network the operator trusted with
/// the owner's keys (ADR-033; configured through `OPENCALC_TRUSTED_CIDRS`).
/// Do not use `X-Real-IP` here: a sibling container can forge that header. A
/// reverse-proxy deployment pins and trusts only the proxy container's bridge
/// IP; a direct deployment can trust its actual client CIDR. An empty list
/// answers no, keeping the secret-gated behaviour as the default.
pub fn trusted_network(config: &Config, peer: Option<std::net::SocketAddr>) -> bool {
    !config.trusted_networks.is_empty()
        && peer.is_some_and(|addr| {
            config
                .trusted_networks
                .iter()
                .any(|net| cidr_contains(net, addr.ip()))
        })
}

/// The authority a request claims to come from, for the origin check.
fn header_authority(value: &str) -> Option<String> {
    // `Origin` is `scheme://authority`; `Referer` is `scheme://authority/path`.
    // Everything after the authority is noise to this check.
    let (_, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    Some(authority.to_ascii_lowercase())
}

/// Whether a mutating request's claimed origin matches the host it addressed.
///
/// Absent headers pass: a browser always sends `Origin` on a cross-site POST
/// and `SameSite=Lax` already keeps its cookies home, so the request with no
/// origin header is a non-browser client — which then has to present a valid
/// session cookie anyway. A *present* header that names another host is
/// exactly the cross-site request the cookie flag alone cannot stop, and it is
/// refused before anything about it is read.
pub fn origin_allowed(req: &Request) -> bool {
    if !matches!(req.method().as_str(), "POST" | "PUT" | "PATCH" | "DELETE") {
        return true;
    }
    let headers = req.headers();
    let Some(expected) = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(|h| h.split(',').next().unwrap_or(h).trim().to_ascii_lowercase())
    else {
        return true;
    };
    for name in [header::ORIGIN, header::REFERER] {
        if let Some(claimed) = headers.get(name).and_then(|v| v.to_str().ok())
            && let Some(authority) = header_authority(claimed)
            && authority != expected
        {
            tracing::warn!(%claimed, %expected, "owner mutation refused: cross-origin");
            return false;
        }
    }
    true
}

/// The `Set-Cookie` value that establishes an owner session.
///
/// `Secure` follows the request's own topology — a proxy that terminated TLS
/// announces it with `X-Forwarded-Proto`, and the cookie must be as strict as
/// the connection that earned it, no stricter (a `Secure` cookie over plain
/// loopback would never be stored and the owner could never log in).
pub fn owner_cookie(id: &str, secure: bool) -> String {
    cookie(OWNER_COOKIE, id, secure)
}

/// The `Set-Cookie` that forgets an owner session.
pub fn cleared_owner_cookie() -> String {
    format!("{OWNER_COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")
}

/// The `Set-Cookie` that scopes a guest to one exchanged grant.
pub fn guest_cookie(token: &str, secure: bool) -> String {
    cookie(GUEST_COOKIE, token, secure)
}

fn cookie(name: &str, value: &str, secure: bool) -> String {
    let mut out = format!(
        "{name}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}",
        OWNER_SESSION_TTL.as_secs()
    );
    if secure {
        out.push_str("; Secure");
    }
    out
}

pub(crate) fn request_is_secure(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|proto| proto.split(',').next().unwrap_or("").trim() == "https")
}

/// The generic refusal. One body for every denial: an outsider must not be
/// able to tell *why* a request failed, because the difference between "no
/// session" and "no such document" is exactly what turns a refusal into a
/// directory.
pub fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({"error": "unauthorized"})),
    )
        .into_response()
}

/// The request's proof of access. Guests join in Task 3; the enum exists now
/// so the guard's shape does not change when they do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evidence {
    /// Owner authority, from a live session or a trusted network peer.
    Owner,
    /// A guest scoped to one document at one role.
    Guest {
        /// The document the grant was minted for.
        document: String,
        /// `edit` or `view`, decided by the server when the grant was stored.
        role: String,
    },
}

/// Verify a request's cookies and return what it may do.
///
/// Owner comes from the session table, or — when the deployment names trusted
/// socket peers (`OPENCALC_TRUSTED_CIDRS`, ADR-033) — from the actual address
/// that connected to this host. In the sandbox, Tailscale gates the published
/// proxy interface and this is the pinned proxy container, not a forwarded
/// client address. A guest comes from the exchanged share cookie, re-checked against the grant
/// store on **every** request — so a revoke or rotate takes effect on the next
/// request without any cache to invalidate. This is the one function both the
/// guard and the handler-level checks call, so "is this allowed" has exactly
/// one answer and no second, driftier copy of it anywhere in the router.
pub(crate) async fn evidence(
    config: &Config,
    headers: &HeaderMap,
    peer: Option<std::net::SocketAddr>,
) -> Option<Evidence> {
    if let Some(id) = cookie_value(headers, OWNER_COOKIE)
        && config.owner_sessions.verify(&id)
    {
        return Some(Evidence::Owner);
    }
    if trusted_network(config, peer) {
        return Some(Evidence::Owner);
    }
    if let Some(token) = cookie_value(headers, GUEST_COOKIE)
        && let Some((document, grant)) = crate::share::find_grant(config, &token).await
    {
        return Some(Evidence::Guest {
            document,
            role: grant.role,
        });
    }
    None
}

/// Axum middleware: every route it wraps requires **owner evidence** — a live
/// session or an explicitly trusted socket peer.
///
/// A guest has its own routes (`/d/{id}`, `/session`, `download`), which check
/// `Evidence` themselves; here a grant is not enough, and mutations
/// additionally pass the origin check. The refusal here is deliberately
/// indistinguishable from the extractor's — the guard is the layer, and a
/// handler served without the layer is still denied at the seam.
pub async fn owner_guard(
    State(config): State<std::sync::Arc<Config>>,
    req: Request,
    next: Next,
) -> Response {
    if !origin_allowed(&req) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(serde_json::json!({"error": "forbidden"})),
        )
            .into_response();
    }
    if !matches!(
        evidence(&config, req.headers(), peer_of(&req)).await,
        Some(Evidence::Owner)
    ) {
        return unauthorized();
    }
    next.run(req).await
}

/// The request's socket peer, read out of the extensions a middleware sees.
fn peer_of(req: &Request) -> Option<std::net::SocketAddr> {
    req.extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0)
}

/// The peer address, when the server knows one.
///
/// An ordinary extractor instead of `Option<ConnectInfo<..>>` because a missing
/// peer is a *fact* here — a test client and a manually-wired server have one —
/// not a rejection. Deployment through the proxy still identifies clients by
/// `X-Forwarded-For`; this is the direct-connection fallback.
pub struct MaybePeer(pub Option<std::net::SocketAddr>);

impl axum::extract::FromRequestParts<std::sync::Arc<Config>> for MaybePeer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &std::sync::Arc<Config>,
    ) -> Result<Self, Self::Rejection> {
        Ok(MaybePeer(
            parts
                .extensions
                .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                .map(|info| info.0),
        ))
    }
}

/// `POST /owner/login`: the secret for a cookie.
///
/// Every wrong answer looks the same and takes the same work to produce; the
/// rate limiter counts the wrong ones and the correct answer clears the
/// count, so a client that knows the secret is never bricked by its own
/// earlier typo.
#[derive(Deserialize)]
pub struct LoginAttempt {
    pub secret: String,
}

pub async fn owner_login(
    State(config): State<std::sync::Arc<Config>>,
    headers: HeaderMap,
    peer: MaybePeer,
    axum::Json(attempt): axum::Json<LoginAttempt>,
) -> Response {
    let key = format!("login:{}", client_key(&headers, peer.0));
    if config.login_limiter.blocked(&key) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(serde_json::json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(expected) = config.owner_secret.as_deref() else {
        // No secret configured: the owner gate is closed in both directions.
        // Same refusal as a wrong secret — whether the gate exists is not a
        // fact outsiders get to learn.
        return unauthorized();
    };
    if !constant_time_eq(&attempt.secret, expected) {
        config.login_limiter.record_failure(&key);
        tracing::warn!(client = %key, "owner login refused");
        return unauthorized();
    }
    config.login_limiter.clear(&key);
    let id = config.owner_sessions.create();
    tracing::info!(client = %key, "owner session opened");
    (
        [(
            header::SET_COOKIE,
            owner_cookie(&id, request_is_secure(&headers)),
        )],
        axum::Json(serde_json::json!({"ok": true})),
    )
        .into_response()
}

/// `POST /owner/logout`: forget this browser's session.
pub async fn owner_logout(
    State(config): State<std::sync::Arc<Config>>,
    headers: HeaderMap,
    peer: MaybePeer,
) -> Response {
    // The id arrives only when the cookie was live; revoking it makes the
    // table itself forget, not just the browser.
    if evidence(&config, &headers, peer.0).await.is_some()
        && let Some(id) = cookie_value(&headers, OWNER_COOKIE)
    {
        config
            .owner_sessions
            .sessions
            .write()
            .expect("owner session table poisoned")
            .remove(&id);
    }
    (
        [(header::SET_COOKIE, cleared_owner_cookie())],
        axum::Json(serde_json::json!({"ok": true})),
    )
        .into_response()
}

#[cfg(test)]
pub(crate) mod owner_access_tests;
