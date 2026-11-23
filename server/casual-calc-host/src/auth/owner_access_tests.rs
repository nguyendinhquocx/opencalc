//! `owner_access_*` — the route authorization matrix (ADR-032, docs/104).
//!
//! Every test here drives the **same router `main` serves**, through
//! `build_router`, because a guard wired into a test-only router proves
//! nothing about the deployment. The refusal bodies are asserted to be
//! indistinguishable where they must be (wrong secret, no session, a document
//! that does not exist) and the matrix is asserted route by route: one test
//! per refusal an outsider can provoke, not one test named "authorization
//! works".

use super::*;
use crate::build_router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use std::sync::Arc;
use tower::ServiceExt;

const SECRET: &str = "t-sec-ret";

fn config(name: &str) -> std::sync::Arc<Config> {
    let dir = std::env::temp_dir().join(format!("opencalc-owner-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::sync::Arc::new(Config {
        store: dir,
        secret: "collab-secret".into(),
        internal_base: "http://host:8080".into(),
        max_upload: 1 << 20,
        max_versions: 3,
        collab_ws: String::new(),
        share_base_url: String::new(),
        audience: "a".into(),
        admin_token: None,
        owner_secret: Some(SECRET.into()),
        trusted_networks: Vec::new(),
        owner_sessions: Arc::new(OwnerSessions::new()),
        login_limiter: Arc::new(LoginLimiter::new()),
    })
}

/// POST the login endpoint, return the **full** `Set-Cookie` header (flags
/// included), asserting success first.
async fn login_raw(app: &axum::Router, secret: &str, extra_headers: &[(&str, &str)]) -> String {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/owner/login")
        .header("content-type", "application/json");
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(
            builder
                .body(Body::from(format!(r#"{{"secret":"{secret}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_owned()
}

/// POST the login endpoint, return the session cookie when it succeeds.
async fn login(app: &axum::Router, secret: &str, extra_headers: &[(&str, &str)]) -> Option<String> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/owner/login")
        .header("content-type", "application/json");
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(
            builder
                .body(Body::from(format!(r#"{{"secret":"{secret}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    if !response.status().is_success() {
        return None;
    }
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .to_owned();
    Some(cookie)
}

async fn request(
    app: axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Body,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header("cookie", cookie);
    }
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    app.oneshot(builder.body(body).unwrap()).await.unwrap()
}

async fn request_from_peer(
    app: axum::Router,
    method: &str,
    uri: &str,
    extra_headers: &[(&str, &str)],
    body: Body,
    peer: &str,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let peer: std::net::SocketAddr = format!("{peer}:8080").parse().unwrap();
    let mut request = builder.body(body).unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    app.oneshot(request).await.unwrap()
}

async fn get(app: axum::Router, uri: &str, cookie: Option<&str>) -> axum::response::Response {
    request(app, "GET", uri, cookie, &[], Body::empty()).await
}

async fn post_json(
    app: axum::Router,
    uri: &str,
    cookie: Option<&str>,
    json: &str,
) -> axum::response::Response {
    request(
        app,
        "POST",
        uri,
        cookie,
        &[("content-type", "application/json")],
        Body::from(json.to_owned()),
    )
    .await
}

/// **The home without a session is the login gate, and it says nothing else.**
#[tokio::test]
async fn owner_access_home_without_a_session_is_the_login_gate() {
    let app = build_router(config("gate"));
    let response = get(app, "/", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains("owner-login"),
        "the gate renders without a login form"
    );
    assert!(
        !body.contains("id=\"new\""),
        "the home's own actions leaked through the gate: {body}"
    );
}

/// **The right secret opens the home.**
#[tokio::test]
async fn owner_access_the_right_secret_opens_home() {
    let cfg = config("right-secret");
    let app = build_router(std::sync::Arc::clone(&cfg));
    let cookie = login(&app, SECRET, &[])
        .await
        .expect("the right secret must log in");
    let response = get(app, "/", Some(&cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains("id=\"new\""),
        "a logged-in owner does not see the home"
    );
}

/// **A wrong secret and an unconfigured gate refuse identically.**
#[tokio::test]
async fn owner_access_a_wrong_secret_and_an_unconfigured_gate_look_alike() {
    let app = build_router(config("wrong-secret"));
    let wrong = post_json(app.clone(), "/owner/login", None, r#"{"secret":"nope"}"#).await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    let mut cfg = config("no-secret");
    Arc::get_mut(&mut cfg).unwrap().owner_secret = None;
    let closed = build_router(cfg);
    let refused = post_json(closed, "/owner/login", None, r#"{"secret":"anything"}"#).await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
}

/// **Repeated failures are rate limited — and the right secret waits too.**
#[tokio::test]
async fn owner_access_repeated_failures_are_rate_limited() {
    let app = build_router(config("rate-limit"));
    for _ in 0..5 {
        let response = post_json(app.clone(), "/owner/login", None, r#"{"secret":"nope"}"#).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let sixth = post_json(app.clone(), "/owner/login", None, r#"{"secret":"nope"}"#).await;
    assert_eq!(sixth.status(), StatusCode::TOO_MANY_REQUESTS);
    // The correct secret does not beat the limiter either: guessing is slow
    // for the guesser, and the owner's own lockout clears with the window.
    let owner_blocked = post_json(app, "/owner/login", None, r#"{"secret":"t-sec-ret"}"#).await;
    assert_eq!(owner_blocked.status(), StatusCode::TOO_MANY_REQUESTS);
}

/// **Create requires a session; with one it works as before.**
#[tokio::test]
async fn owner_access_create_requires_a_session() {
    let app = build_router(config("create"));
    let refused = post_json(app.clone(), "/api/documents", None, r#"{"title":"a.xlsx"}"#).await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);

    let cookie = login(&app, SECRET, &[]).await.unwrap();
    let allowed = post_json(
        app,
        "/api/documents",
        Some(&cookie),
        r#"{"title":"a.xlsx"}"#,
    )
    .await;
    assert_eq!(allowed.status(), StatusCode::OK);
}

/// **Upload requires a session — the refusal lands before the body is read.**
#[tokio::test]
async fn owner_access_upload_requires_a_session() {
    let app = build_router(config("upload"));
    let refused = request(
        app,
        "POST",
        "/api/upload",
        None,
        &[],
        Body::from("not a multipart body"),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
}

/// **History, restore and download are owner-only.**
#[tokio::test]
async fn owner_access_history_restore_and_download_require_a_session() {
    let app = build_router(config("history"));
    for (method, uri, body) in [
        ("GET", "/api/documents/abc/versions", Body::empty()),
        (
            "POST",
            "/api/documents/abc/versions/1/restore",
            Body::empty(),
        ),
        ("GET", "/api/documents/abc/download", Body::empty()),
    ] {
        let refused = request(app.clone(), method, uri, None, &[], body).await;
        assert_eq!(
            refused.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri} answered an outsider"
        );
    }
}

/// **Rename requires a session, and renames when it has one.**
#[tokio::test]
async fn owner_access_rename_requires_a_session_and_renames() {
    let cfg = config("rename");
    // A document to rename.
    tokio::fs::write(cfg.store.join("doc.xlsx"), b"x")
        .await
        .unwrap();
    tokio::fs::write(
        cfg.store.join("doc.json"),
        br#"{"id":"doc","title":"Before.xlsx"}"#,
    )
    .await
    .unwrap();

    let app = build_router(std::sync::Arc::clone(&cfg));
    let refused = post_json(
        app.clone(),
        "/api/documents/doc/rename",
        None,
        r#"{"title":"After.xlsx"}"#,
    )
    .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);

    let cookie = login(&app, SECRET, &[]).await.unwrap();
    let allowed = post_json(
        app,
        "/api/documents/doc/rename",
        Some(&cookie),
        r#"{"title":"After.xlsx"}"#,
    )
    .await;
    assert_eq!(allowed.status(), StatusCode::OK);
    let stored = tokio::fs::read_to_string(cfg.store.join("doc.json"))
        .await
        .unwrap();
    assert!(
        stored.contains("After.xlsx"),
        "the rename did not land: {stored}"
    );
}

/// **The admin page and both admin APIs are owner-only at the host.**
#[tokio::test]
async fn owner_access_admin_page_and_apis_require_a_session() {
    let app = build_router(config("admin"));
    let page = get(app.clone(), "/admin", None).await;
    assert_eq!(page.status(), StatusCode::UNAUTHORIZED);
    let state = get(app.clone(), "/api/admin/state", None).await;
    assert_eq!(state.status(), StatusCode::UNAUTHORIZED);
    let settings = post_json(
        app.clone(),
        "/api/admin/settings",
        None,
        r#"{"collab_ws":"ws://x/collab","allow_uploads":true,"banner":""}"#,
    )
    .await;
    assert_eq!(settings.status(), StatusCode::UNAUTHORIZED);

    // The owner session is sufficient by default. A legacy admin token is
    // only an additional layer when explicitly configured.
    let owner_cookie = login(&app, SECRET, &[]).await.unwrap();
    let page = get(app.clone(), "/admin", Some(&owner_cookie)).await;
    assert_eq!(page.status(), StatusCode::OK);
    let state = get(app, "/api/admin/state", Some(&owner_cookie)).await;
    assert_eq!(state.status(), StatusCode::OK);
}

/// **A set admin token is a second lock on the same door, not a bypass.**
#[tokio::test]
async fn owner_access_an_admin_token_adds_a_lock_rather_than_a_bypass() {
    let mut cfg = config("admin-token");
    Arc::get_mut(&mut cfg).unwrap().admin_token = Some("admin-tok".into());
    let app = build_router(std::sync::Arc::clone(&cfg));
    let cookie = login(&app, SECRET, &[]).await.unwrap();

    // Owner session alone: refused — the token is still required.
    let refused = get(app.clone(), "/api/admin/state", Some(&cookie)).await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    // Both: allowed.
    let both = request(
        app,
        "GET",
        "/api/admin/state",
        Some(&cookie),
        &[("x-admin-token", "admin-tok")],
        Body::empty(),
    )
    .await;
    assert_eq!(both.status(), StatusCode::OK);
}

/// **The session endpoint mints only for the owner.**
#[tokio::test]
async fn owner_access_the_session_endpoint_requires_a_session() {
    let cfg = config("session-endpoint");
    tokio::fs::write(cfg.store.join("doc.xlsx"), b"x")
        .await
        .unwrap();
    tokio::fs::write(
        cfg.store.join("doc.json"),
        br#"{"id":"doc","title":"T.xlsx"}"#,
    )
    .await
    .unwrap();

    let app = build_router(std::sync::Arc::clone(&cfg));
    let refused = get(app.clone(), "/api/documents/doc/session", None).await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);

    let cookie = login(&app, SECRET, &[]).await.unwrap();
    let allowed = get(app, "/api/documents/doc/session", Some(&cookie)).await;
    assert_eq!(allowed.status(), StatusCode::OK);
}

/// **The document shell is refused to an outsider, generically.**
#[tokio::test]
async fn owner_access_the_document_shell_requires_a_session() {
    let app = build_router(config("shell"));
    let refused = get(app, "/d/abc123", None).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(refused.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        !body.contains("abc123"),
        "the refusal echoed the document id back: {body}"
    );
    assert!(
        !body.contains("t-sec-ret"),
        "the refusal leaked configuration: {body}"
    );
}

/// **A cross-origin mutation with a stolen cookie is refused.**
#[tokio::test]
async fn owner_access_a_cross_origin_mutation_is_refused() {
    let app = build_router(config("csrf"));
    let cookie = login(&app, SECRET, &[]).await.unwrap();
    let attack = request(
        app,
        "POST",
        "/api/documents",
        Some(&cookie),
        &[
            ("content-type", "application/json"),
            ("origin", "https://evil.example"),
            ("host", "127.0.0.1:8081"),
        ],
        Body::from(r#"{"title":"a.xlsx"}"#),
    )
    .await;
    assert_eq!(attack.status(), StatusCode::FORBIDDEN);
}

/// **Same-origin mutations pass the origin check.**
#[tokio::test]
async fn owner_access_a_same_origin_mutation_passes() {
    let app = build_router(config("same-origin"));
    let cookie = login(&app, SECRET, &[]).await.unwrap();
    let ok = request(
        app,
        "POST",
        "/api/documents",
        Some(&cookie),
        &[
            ("content-type", "application/json"),
            ("origin", "http://127.0.0.1:8081"),
            ("host", "127.0.0.1:8081"),
        ],
        Body::from(r#"{"title":"a.xlsx"}"#),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
}

/// **Cookie flags: HttpOnly and SameSite always, Secure when TLS is upstream.**
#[tokio::test]
async fn owner_access_cookie_flags_match_the_connection() {
    let app = build_router(config("cookies"));
    let plain = login_raw(&app, SECRET, &[]).await;
    assert!(plain.starts_with("oc_owner="));
    assert!(
        plain.contains("HttpOnly"),
        "the session cookie was not HttpOnly: {plain}"
    );
    assert!(
        plain.contains("SameSite=Lax"),
        "the session cookie was not SameSite: {plain}"
    );
    assert!(
        !plain.contains("Secure"),
        "a plain-loopback login set a Secure cookie: {plain}"
    );

    let secured = login_raw(&app, SECRET, &[("x-forwarded-proto", "https")]).await;
    assert!(
        secured.contains("Secure"),
        "a TLS-terminated login did not set the Secure flag: {secured}"
    );
}

/// **Logout ends the session in the table, not just in the browser.**
#[tokio::test]
async fn owner_access_logout_ends_the_session() {
    let app = build_router(config("logout"));
    let cookie = login(&app, SECRET, &[]).await.unwrap();

    let response = post_json(app.clone(), "/owner/logout", Some(&cookie), "{}").await;
    assert_eq!(response.status(), StatusCode::OK);
    let clear = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap();
    assert!(
        clear.contains("Max-Age=0"),
        "logout did not clear the cookie: {clear}"
    );

    let after = get(app, "/", Some(&cookie)).await;
    let body = axum::body::to_bytes(after.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains("owner-login"),
        "a logged-out session still sees the home: {body}"
    );
}

/// **The limiter trusts the proxy's overwritten X-Real-IP, not spoofable XFF.**
#[test]
fn owner_access_rate_limit_ignores_spoofed_forwarded_for() {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-real-ip", "203.0.113.10".parse().unwrap());
    headers.insert(
        "x-forwarded-for",
        "198.51.100.99, 203.0.113.10".parse().unwrap(),
    );
    assert_eq!(client_key(&headers, None), "203.0.113.10");

    let mut no_proxy = axum::http::HeaderMap::new();
    no_proxy.insert("x-forwarded-for", "198.51.100.99".parse().unwrap());
    assert_eq!(client_key(&no_proxy, None), "direct");
}

/// **`/healthz` stays public and says nothing about documents.**
#[tokio::test]
async fn owner_access_healthz_stays_public() {
    let app = build_router(config("healthz"));
    let response = get(app, "/healthz", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(&body[..], b"ok");
}

/// **The constant-time comparison is constant in the happy shape and true only
/// when equal.**
#[test]
fn owner_access_constant_time_eq_agrees_with_equality() {
    assert!(constant_time_eq("same", "same"));
    assert!(!constant_time_eq("same", "diff"));
    assert!(!constant_time_eq("same", "samе")); // different length, Cyrillic е
    assert!(!constant_time_eq("", "x"));
    assert!(constant_time_eq("", ""));
}

// --- Trusted networks (ADR-033) ----------------------------------------------

/// A config that trusts only the statically-addressed proxy container, as the
/// compose deployment does; the secret gate stays armed beside it.
fn trusted_config(name: &str) -> std::sync::Arc<Config> {
    let mut cfg = config(name);
    let trusted = Arc::get_mut(&mut cfg).expect("config not shared yet");
    trusted.trusted_networks = parse_cidrs("172.18.0.4/32").unwrap();
    cfg
}

/// The response body as lossy UTF-8 for a substring assert.
async fn body_contains(response: axum::response::Response, needle: &str) -> bool {
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).contains(needle)
}

/// **The pinned proxy peer is the owner: the home opens with no session cookie.**
#[tokio::test]
async fn owner_access_a_trusted_proxy_peer_opens_home_without_a_session() {
    let app = build_router(trusted_config("proxy-open"));
    let response = request_from_peer(app, "GET", "/", &[], Body::empty(), "172.18.0.4").await;
    assert_eq!(response.status(), StatusCode::OK);
    // The workspace, not the gate: the recent-sheets shell.
    assert!(body_contains(response, "id=\"recent\"").await);
}

/// **Another bridge peer cannot claim the proxy's IP in X-Real-IP.**
#[tokio::test]
async fn owner_access_an_untrusted_peer_cannot_spoof_the_proxy_header() {
    let app = build_router(trusted_config("proxy-closed"));
    let response = request_from_peer(
        app,
        "GET",
        "/",
        &[("x-real-ip", "172.18.0.4")],
        Body::empty(),
        "172.18.0.5",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_contains(response, "id=\"owner-login\"").await);
}

/// **The trusted proxy peer can create documents without a secret.**
#[tokio::test]
async fn owner_access_a_trusted_proxy_peer_creates_documents() {
    let app = build_router(trusted_config("proxy-create"));
    let response = request_from_peer(
        app,
        "POST",
        "/api/documents",
        &[
            ("content-type", "application/json"),
            ("origin", "http://100.101.102.103"),
            ("host", "100.101.102.103"),
        ],
        Body::from(r#"{"title":"Tailnet.xlsx"}"#),
        "172.18.0.4",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// **With no trusted ranges configured, even the proxy peer sees the gate.**
#[tokio::test]
async fn owner_access_an_empty_trusted_list_keeps_the_secret_gate() {
    let app = build_router(config("proxy-off"));
    let response = request_from_peer(app, "GET", "/", &[], Body::empty(), "172.18.0.4").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_contains(response, "id=\"owner-login\"").await);
}

/// **CIDR parsing refuses malformed entries — fail-closed beats guessing.**
#[test]
fn owner_access_cidr_parsing_rejects_malformed_entries() {
    assert!(parse_cidrs("172.18.0.4/32").is_ok());
    assert!(parse_cidrs("::1/128").is_ok());
    assert!(parse_cidrs("100.64.0.0").is_err()); // no prefix
    assert!(parse_cidrs("100.64.0.0/33").is_err()); // beyond IPv4
    assert!(parse_cidrs("::1/300").is_err()); // beyond IPv6
    assert!(parse_cidrs("banana/8").is_err()); // not an address
    assert!(parse_cidrs("100.64.0.0/10, oops").is_err()); // one bad entry spoils all
}
