//! `share_grant_*` — the guest capability lifecycle (ADR-032, docs/104).
//!
//! Drives the served router, like `owner_access_tests`: mint as the owner,
//! exchange as a guest, and then check what that cookie does and does not
//! open. The refusal-shape assertions matter as much as the access ones — a
//! guest must not be able to tell a live document from a dead link by any
//! difference in the response.

use super::super::*;
use crate::auth::{LoginLimiter, OwnerSessions};
use crate::build_router;
use crate::share::hash_token;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use std::sync::Arc;
use tower::ServiceExt;

fn config(name: &str) -> Arc<Config> {
    let dir = std::env::temp_dir().join(format!("opencalc-share-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Arc::new(Config {
        store: dir,
        secret: "collab-secret".into(),
        share_base_url: String::new(),
        internal_base: "http://host:8080".into(),
        max_upload: 1 << 20,
        max_versions: 3,
        collab_ws: String::new(),
        audience: "a".into(),
        admin_token: None,
        owner_secret: Some("t-sec-ret".into()),
        trusted_networks: Vec::new(),
        owner_sessions: Arc::new(OwnerSessions::new()),
        login_limiter: Arc::new(LoginLimiter::new()),
    })
}

/// A live document in the store, the way create would have left it.
async fn put(config: &Config, id: &str, title: &str) {
    tokio::fs::write(config.store.join(format!("{id}.xlsx")), b"workbook")
        .await
        .unwrap();
    let meta = serde_json::json!({ "id": id, "title": title });
    tokio::fs::write(
        config.store.join(format!("{id}.json")),
        serde_json::to_vec(&meta).unwrap(),
    )
    .await
    .unwrap();
}

async fn login_owner(app: &axum::Router) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/owner/login")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"secret":"t-sec-ret"}"#))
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
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

/// Mint a grant through the owner API; returns the raw token.
async fn mint_grant(app: &axum::Router, cookie: &str, id: &str, role: &str) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/documents/{id}/share"))
                .header("content-type", "application/json")
                .header(header::COOKIE, cookie)
                .body(Body::from(format!(r#"{{"role":"{role}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "minting failed for {id}");
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["role"], role);
    json["token"].as_str().unwrap().to_owned()
}

/// POST /share/exchange with a token; returns (status, set-cookie, body).
async fn exchange(
    app: &axum::Router,
    token: &str,
) -> (StatusCode, Option<String>, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/share/exchange")
                .header("content-type", "application/json")
                .body(Body::from(format!(r#"{{"token":"{token}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(|c| c.split(';').next().unwrap().to_owned());
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    (status, cookie, json)
}

/// **Minting stores a hash, never the token.**
#[tokio::test]
async fn share_grant_owner_mints_a_token_and_the_sidecar_holds_only_its_hash() {
    let cfg = config("mint");
    put(&cfg, "doc", "Quarter.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let token = mint_grant(&app, &cookie, "doc", "edit").await;

    assert!(
        token.len() >= 32,
        "a grant token below 128 bits: len={}",
        token.len()
    );
    let sidecar = tokio::fs::read_to_string(cfg.store.join("doc.private"))
        .await
        .unwrap();
    assert!(
        !sidecar.contains(&token),
        "the raw token was stored in the sidecar: {sidecar}"
    );
    assert!(
        sidecar.contains(&hash_token(&token)),
        "the sidecar holds no hash"
    );
    assert!(sidecar.contains("\"edit\""), "the sidecar lost its role");
}

/// **A wrong token and no token get the same refusal.**
#[tokio::test]
async fn share_grant_a_wrong_token_gets_the_generic_refusal() {
    let cfg = config("wrong-token");
    put(&cfg, "doc", "Quarter.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let _token = mint_grant(&app, &cookie, "doc", "edit").await;

    let (status, _, wrong_body) = exchange(&app, "not-the-token").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (_, _, bare_body) = exchange(&app, "").await;
    assert_eq!(
        wrong_body, bare_body,
        "a wrong token said something different"
    );
}

/// **Exchange succeeds once the right token arrives, and scopes the cookie.**
#[tokio::test]
async fn share_grant_exchange_turns_the_token_into_a_scoped_cookie() {
    let cfg = config("exchange");
    put(&cfg, "doc", "Quarter.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let token = mint_grant(&app, &cookie, "doc", "edit").await;

    let (status, set_cookie, body) = exchange(&app, &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["document"], "doc");
    let guest = set_cookie.expect("no guest cookie set");
    assert!(guest.starts_with("oc_share="));
    assert_eq!(
        guest,
        format!("oc_share={token}"),
        "the cookie is the token"
    );

    // The guest cookie opens exactly this document's shell.
    let response = get(app, "/d/doc", Some(&guest)).await;
    assert_eq!(response.status(), StatusCode::OK);
}

async fn get(app: axum::Router, uri: &str, cookie: Option<&str>) -> axum::response::Response {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    app.oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// **A grant for one document is refused everywhere else.**
#[tokio::test]
async fn share_grant_a_guest_opens_only_its_own_document() {
    let cfg = config("scoped");
    put(&cfg, "mine", "Mine.xlsx").await;
    put(&cfg, "other", "Other.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let token = mint_grant(&app, &cookie, "mine", "edit").await;
    let (_, guest, _) = exchange(&app, &token).await;
    let guest = guest.unwrap();

    let refused = get(app.clone(), "/d/other", Some(&guest)).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(refused.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        !body.contains("other"),
        "the denial echoed the other id: {body}"
    );
    assert!(
        !body.contains("Mine"),
        "the denial leaked the guest's own title: {body}"
    );

    // And the session endpoint for the other document refuses identically.
    let session = get(app, "/api/documents/other/session", Some(&guest)).await;
    assert_eq!(session.status(), StatusCode::UNAUTHORIZED);
}

/// **`view` mints a view session and cannot download; `edit` can.**
#[tokio::test]
async fn share_grant_a_view_grant_mints_view_and_cannot_download() {
    let cfg = config("view");
    put(&cfg, "doc", "Report.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let view_token = mint_grant(&app, &cookie, "doc", "view").await;
    let (_, view_cookie, _) = exchange(&app, &view_token).await;
    let view_cookie = view_cookie.unwrap();

    let session = get(
        app.clone(),
        "/api/documents/doc/session",
        Some(&view_cookie),
    )
    .await;
    assert_eq!(session.status(), StatusCode::OK);
    let body = axum::body::to_bytes(session.into_body(), 1 << 20)
        .await
        .unwrap();
    let session: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(session["role"], "view", "a view grant minted an edit token");
    assert_eq!(session["editable"], false);

    let download = get(
        app.clone(),
        "/api/documents/doc/download",
        Some(&view_cookie),
    )
    .await;
    assert_eq!(
        download.status(),
        StatusCode::UNAUTHORIZED,
        "a view guest downloaded"
    );

    // An edit grant on the same document downloads.
    let edit_token = mint_grant(&app, &cookie, "doc", "edit").await;
    let (_, edit_cookie, _) = exchange(&app, &edit_token).await;
    let edit_cookie = edit_cookie.unwrap();
    let download = get(app, "/api/documents/doc/download", Some(&edit_cookie)).await;
    assert_eq!(download.status(), StatusCode::OK);
}

/// **The client cannot downgrade (or upgrade) its own role in the URL.**
#[tokio::test]
async fn share_grant_the_client_cannot_choose_its_role_in_the_url() {
    let cfg = config("url-role");
    put(&cfg, "doc", "Report.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let edit_token = mint_grant(&app, &cookie, "doc", "edit").await;
    let (_, guest, _) = exchange(&app, &edit_token).await;
    let guest = guest.unwrap();

    // The old `?view=1` downgrade attempt: ignored, the grant decides.
    let session = get(
        app,
        "/api/documents/doc/session?view=1&name=Sneaky",
        Some(&guest),
    )
    .await;
    assert_eq!(session.status(), StatusCode::OK);
    let body = axum::body::to_bytes(session.into_body(), 1 << 20)
        .await
        .unwrap();
    let session: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        session["role"], "edit",
        "a query parameter changed the grant's role"
    );
}

/// **Rotate replaces the grant; the old link stops exchanging.**
#[tokio::test]
async fn share_grant_rotate_kills_the_old_link() {
    let cfg = config("rotate");
    put(&cfg, "doc", "Report.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let first = mint_grant(&app, &cookie, "doc", "edit").await;

    // Rotate = mint again on the same document.
    let second = mint_grant(&app, &cookie, "doc", "edit").await;
    assert_ne!(first, second);

    let (status, _, _) = exchange(&app, &first).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the rotated-out token still exchanged"
    );
    let (status, _, _) = exchange(&app, &second).await;
    assert_eq!(status, StatusCode::OK);

    // Exactly one sidecar remains.
    let mut sidecars = 0;
    let mut entries = tokio::fs::read_dir(&cfg.store).await.unwrap();
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name().to_string_lossy().ends_with(".private") {
            sidecars += 1;
        }
    }
    assert_eq!(sidecars, 1, "rotation left grant files behind");
}

/// **Revoke blocks the exchange and the already-exchanged session endpoint.**
#[tokio::test]
async fn share_grant_revoke_blocks_exchange_and_the_session_endpoint() {
    let cfg = config("revoke");
    put(&cfg, "doc", "Report.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let token = mint_grant(&app, &cookie, "doc", "edit").await;
    let (_, guest, _) = exchange(&app, &token).await;
    let guest = guest.unwrap();

    // Pre-revoke, the guest opens the shell and mints a session.
    assert_eq!(
        get(app.clone(), "/d/doc", Some(&guest)).await.status(),
        StatusCode::OK
    );

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/documents/doc/share/revoke")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // The link no longer exchanges...
    let (status, _, _) = exchange(&app, &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // ...and the cookie no longer mints — evidence is re-checked per request,
    // so there is no cache for a revoked grant to hide in.
    assert_eq!(
        get(app.clone(), "/d/doc", Some(&guest)).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(app, "/api/documents/doc/session", Some(&guest))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

/// **History, restore, list, create and upload stay owner-only with a guest
/// cookie present.**
#[tokio::test]
async fn share_grant_owner_routes_stay_closed_to_guests() {
    let cfg = config("guest-owner-routes");
    put(&cfg, "doc", "Report.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = login_owner(&app).await;
    let token = mint_grant(&app, &cookie, "doc", "edit").await;
    let (_, guest, _) = exchange(&app, &token).await;
    let guest = guest.unwrap();

    // A grant never turns the owner home into a guest surface.
    assert_eq!(
        get(app.clone(), "/", Some(&guest)).await.status(),
        StatusCode::FORBIDDEN
    );

    for (method, uri) in [
        ("GET", "/api/documents/doc/versions"),
        ("GET", "/api/documents/doc/versions/123/restore"),
        ("POST", "/api/documents"),
        ("POST", "/api/upload"),
        ("POST", "/api/documents/doc/share"),
        ("POST", "/api/documents/doc/share/revoke"),
        ("GET", "/admin"),
        ("GET", "/api/admin/state"),
    ] {
        let refused = request(app.clone(), method, uri, Some(&guest)).await;
        assert_eq!(
            refused.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri} answered a guest cookie"
        );
    }
}

async fn request(
    app: axum::Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    app.oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

/// **A `.private` sidecar is not a document to the integrity scan.**
#[tokio::test]
async fn share_grant_the_sidecar_is_invisible_to_the_integrity_scan() {
    let cfg = config("integrity");
    // A whole document plus a grant beside it.
    tokio::fs::write(cfg.store.join("doc.xlsx"), b"w")
        .await
        .unwrap();
    tokio::fs::write(cfg.store.join("doc.json"), b"{}")
        .await
        .unwrap();
    tokio::fs::write(
        cfg.store.join("doc.private"),
        br#"{"token_hash":"ab","role":"edit","created_at":1}"#,
    )
    .await
    .unwrap();

    let found = scan_integrity(&cfg).await;
    assert!(
        found.is_sound(),
        "a grant sidecar broke the integrity report: {found:?}"
    );
}

/// **The share page is static and names no document.**
#[tokio::test]
async fn share_grant_the_share_page_carries_no_metadata() {
    let cfg = config("share-page");
    put(&cfg, "secretive", "Top secret.xlsx").await;
    let app = build_router(cfg);
    let response = get(app, "/share", None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        !body.contains("secretive"),
        "the share page leaked a document id"
    );
    assert!(
        !body.contains("Top secret"),
        "the share page leaked a title"
    );
}
