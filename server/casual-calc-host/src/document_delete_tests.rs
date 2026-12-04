//! `document_delete_*` — the owner's way to remove a workbook for good.
//!
//! A delete is three files gone: the workbook, the metadata that lists it
//! and the version history beside them. The route lives on the owner-only
//! sub-router like every privileged path (ADR-032); a missing document is a
//! 404 and a non-id is a 400, never a path traversal.

use super::*;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use std::sync::Arc;
use tower::ServiceExt;

fn config(name: &str) -> Arc<Config> {
    let dir = std::env::temp_dir().join(format!(
        "opencalc-document-delete-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    Arc::new(Config {
        store: dir,
        secret: "collab-secret".into(),
        internal_base: "http://host:8080".into(),
        max_upload: 1 << 20,
        max_versions: 3,
        collab_ws: String::new(),
        share_base_url: String::new(),
        audience: "a".into(),
        admin_token: None,
        owner_secret: Some("owner-secret".into()),
        trusted_networks: Vec::new(),
        owner_sessions: Arc::new(auth::OwnerSessions::new()),
        login_limiter: Arc::new(auth::LoginLimiter::new()),
    })
}

async fn owner_cookie(app: &Router) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/owner/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"secret":"owner-secret"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn remove(app: Router, id: &str, cookie: Option<&str>) -> axum::response::Response {
    let mut request = Request::builder()
        .method("DELETE")
        .uri(format!("/api/documents/{id}"));
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    app.oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn put_document(config: &Config, id: &str, title: &str) {
    tokio::fs::write(config.store.join(format!("{id}.xlsx")), b"xlsx")
        .await
        .unwrap();
    tokio::fs::write(
        config.store.join(format!("{id}.json")),
        serde_json::to_vec(&serde_json::json!({ "id": id, "title": title })).unwrap(),
    )
    .await
    .unwrap();
}

/// **No owner session means no delete, and the workbook survives the refusal.**
#[tokio::test]
async fn document_delete_is_owner_only() {
    let cfg = config("private");
    put_document(&cfg, "secret", "Secret.xlsx").await;
    let app = build_router(Arc::clone(&cfg));

    let response = remove(app, "secret", None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        cfg.store.join("secret.json").exists(),
        "the workbook must survive a refused delete"
    );
    assert!(cfg.store.join("secret.xlsx").exists());
}

/// **A delete removes the workbook, its metadata, its versions and any stray `.part`.**
#[tokio::test]
async fn document_delete_removes_workbook_meta_versions_and_parts() {
    let cfg = config("gone");
    put_document(&cfg, "gone", "Gone.xlsx").await;
    tokio::fs::create_dir(cfg.store.join("gone.versions"))
        .await
        .unwrap();
    tokio::fs::write(cfg.store.join("gone.versions/20261203T120000.xlsx"), b"old")
        .await
        .unwrap();
    tokio::fs::write(cfg.store.join("gone.part"), b"partial")
        .await
        .unwrap();
    let app = build_router(Arc::clone(&cfg));
    let cookie = owner_cookie(&app).await;

    let response = remove(app.clone(), "gone", Some(&cookie)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(!cfg.store.join("gone.json").exists());
    assert!(!cfg.store.join("gone.xlsx").exists());
    assert!(
        !cfg.store.join("gone.versions").exists(),
        "the version history is part of the document; it goes too"
    );
    assert!(
        !cfg.store.join("gone.part").exists(),
        "a stranded .part beside a deleted document is swept, not left to rot"
    );

    // and the list no longer offers it
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/documents")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let ids = json["documents"].as_array().unwrap();
    assert!(
        ids.iter().all(|doc| doc["id"] != "gone"),
        "a deleted document must leave the owner's list"
    );
}

/// **A delete of something that is not there is a 404, not a silent success.**
#[tokio::test]
async fn document_delete_missing_is_not_found() {
    let cfg = config("missing");
    let app = build_router(Arc::clone(&cfg));
    let cookie = owner_cookie(&app).await;

    let response = remove(app, "ghost", Some(&cookie)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// **A non-id is refused before any lookup — no traversal, no probing.**
#[tokio::test]
async fn document_delete_refuses_non_ids() {
    let cfg = config("paths");
    put_document(&cfg, "safe", "Safe.xlsx").await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = owner_cookie(&app).await;

    let traversal = remove(app.clone(), "..%2Fsafe", Some(&cookie)).await;
    assert_eq!(traversal.status(), StatusCode::BAD_REQUEST);
    let odd = remove(app, "a%2Bb", Some(&cookie)).await;
    assert_eq!(odd.status(), StatusCode::BAD_REQUEST);
    assert!(
        cfg.store.join("safe.json").exists(),
        "an unrelated document must survive a refused id"
    );
}
