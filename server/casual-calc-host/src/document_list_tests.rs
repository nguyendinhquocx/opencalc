//! `document_list_*` — the owner workspace's bounded recent/catalog API.
//!
//! The host and MCP agree on exactly one record shape: an `.xlsx` next to a
//! `.json` whose id matches the filename. The public route is owner-only;
//! the result is ordered by workbook mtime and contains no storage paths or
//! private grant state.

use super::*;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use std::sync::Arc;
use tower::ServiceExt;

fn config(name: &str) -> Arc<Config> {
    let dir = std::env::temp_dir().join(format!(
        "opencalc-document-list-{name}-{}-{}",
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

async fn list(app: Router, uri: &str, cookie: Option<&str>) -> axum::response::Response {
    let mut request = Request::builder().method("GET").uri(uri);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    app.oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn result_ids(app: Router, cookie: &str, query: &str) -> Vec<String> {
    let response = list(app, &format!("/api/documents?q={query}"), Some(cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    json["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|doc| doc["id"].as_str().unwrap().to_owned())
        .collect()
}

async fn put(config: &Config, id: &str, title: &str, mtime_secs: u64) {
    tokio::fs::write(config.store.join(format!("{id}.xlsx")), b"xlsx")
        .await
        .unwrap();
    tokio::fs::write(
        config.store.join(format!("{id}.json")),
        serde_json::to_vec(&serde_json::json!({"id": id, "title": title})).unwrap(),
    )
    .await
    .unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(config.store.join(format!("{id}.xlsx")))
        .unwrap();
    let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime_secs);
    file.set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

/// **No owner session means no list, even if the store contains a document.**
#[tokio::test]
async fn document_list_is_owner_only() {
    let cfg = config("private");
    put(&cfg, "secret-id", "Secret.xlsx", 10).await;
    let app = build_router(Arc::clone(&cfg));

    let response = list(app, "/api/documents", None).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// **Only matching top-level workbook/metadata pairs are returned, newest first.**
#[tokio::test]
async fn document_list_sorts_by_workbook_mtime_and_ignores_non_documents() {
    let cfg = config("sorting");
    put(&cfg, "older", "Older.xlsx", 10).await;
    put(&cfg, "newer", "Newer.xlsx", 20).await;

    // Things in the same store that are deliberately not list entries.
    tokio::fs::create_dir(cfg.store.join("older.versions"))
        .await
        .unwrap();
    tokio::fs::write(cfg.store.join("older.versions/1.xlsx"), b"version")
        .await
        .unwrap();
    tokio::fs::write(cfg.store.join("half.xlsx.part"), b"partial")
        .await
        .unwrap();
    tokio::fs::write(
        cfg.store.join("newer.private"),
        br#"{"token_hash":"secret"}"#,
    )
    .await
    .unwrap();
    tokio::fs::write(
        cfg.store.join("orphan.json"),
        br#"{"id":"orphan","title":"Orphan"}"#,
    )
    .await
    .unwrap();
    tokio::fs::write(cfg.store.join("settings.json"), br#"{"banner":"no"}"#)
        .await
        .unwrap();
    tokio::fs::write(
        cfg.store.join("wrong.json"),
        br#"{"id":"different","title":"Wrong"}"#,
    )
    .await
    .unwrap();
    tokio::fs::write(cfg.store.join("wrong.xlsx"), b"wrong")
        .await
        .unwrap();

    let app = build_router(Arc::clone(&cfg));
    let cookie = owner_cookie(&app).await;
    let response = list(app, "/api/documents", Some(&cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["total"], 2);
    assert_eq!(json["documents"][0]["id"], "newer");
    assert_eq!(json["documents"][1]["id"], "older");
    assert_eq!(json["documents"][0]["title"], "Newer.xlsx");
    assert_eq!(json["documents"][0]["last_modified"], 20_000);
    assert!(
        !body
            .windows(cfg.store.to_string_lossy().len())
            .any(|window| { window == cfg.store.to_string_lossy().as_bytes() }),
        "the list leaked an absolute path: {}",
        String::from_utf8_lossy(&body)
    );
    assert!(
        !body
            .windows(b"token_hash".len())
            .any(|window| window == b"token_hash")
    );
}

/// **An actual MCP create/save lands in the exact catalog the host lists.**
#[tokio::test]
async fn document_list_includes_mcp_created_and_saved_workbooks() {
    let cfg = config("mcp-catalog");
    put(&cfg, "older", "Older.xlsx", 1_000).await;
    let sandbox = casual_calc_mcp::sandbox::Sandbox::new(std::slice::from_ref(&cfg.store))
        .expect("the same data root is a valid MCP sandbox");
    let mut mcp = casual_calc_mcp::tools::Tools::new(sandbox);
    let created = match mcp.call(
        "create_workbook",
        &serde_json::json!({"title":"Agent budget"}),
    ) {
        casual_calc_mcp::tools::Call::Done(Ok(value)) => value,
        other => panic!("MCP create_workbook failed: {other:?}"),
    };
    let id = created["id"].as_str().unwrap().to_owned();
    let title = created["title"].as_str().unwrap();
    let handle = created["handle"].as_str().unwrap();
    let written = mcp.call(
        "write_cells",
        &serde_json::json!({"handle":handle,"anchor":"A1","values":[["=1+2"]]}),
    );
    assert!(matches!(written, casual_calc_mcp::tools::Call::Done(Ok(_))));
    let saved = mcp.call("save", &serde_json::json!({"handle":handle}));
    assert!(matches!(saved, casual_calc_mcp::tools::Call::Done(Ok(_))));

    let app = build_router(Arc::clone(&cfg));
    let cookie = owner_cookie(&app).await;
    let response = list(app, "/api/documents", Some(&cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["documents"][0]["id"], id);
    assert_eq!(json["documents"][0]["title"], title);
    assert!(json["documents"][0]["last_modified"].as_u64().unwrap() > 1_000_000);
}

/// **Search and offset keep each page bounded while exposing whether more exist.**
#[tokio::test]
async fn document_list_search_and_offset_are_bounded() {
    let cfg = config("search");
    for index in 0..13 {
        put(
            &cfg,
            &format!("id-{index:02}"),
            &format!("Budget {index:02}.xlsx"),
            index,
        )
        .await;
    }
    let app = build_router(Arc::clone(&cfg));
    let cookie = owner_cookie(&app).await;

    let first = list(
        app.clone(),
        "/api/documents?q=Budget&limit=999&offset=0",
        Some(&cookie),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first_body = axum::body::to_bytes(first.into_body(), 1 << 20)
        .await
        .unwrap();
    let first_json: serde_json::Value = serde_json::from_slice(&first_body).unwrap();
    assert_eq!(first_json["total"], 13);
    assert_eq!(first_json["limit"], 50, "limit was not clamped");
    assert_eq!(first_json["documents"].as_array().unwrap().len(), 13);
    assert_eq!(first_json["has_more"], false);

    let page = list(
        app,
        "/api/documents?q=budget&limit=5&offset=5",
        Some(&cookie),
    )
    .await;
    assert_eq!(page.status(), StatusCode::OK);
    let page_body = axum::body::to_bytes(page.into_body(), 1 << 20)
        .await
        .unwrap();
    let page_json: serde_json::Value = serde_json::from_slice(&page_body).unwrap();
    assert_eq!(page_json["documents"].as_array().unwrap().len(), 5);
    assert_eq!(page_json["offset"], 5);
    assert_eq!(page_json["has_more"], true);
}

/// **Search ignores Vietnamese accents/case and permits one bounded typo.**
#[tokio::test]
async fn document_list_search_normalizes_vietnamese_and_matches_fuzzy_typos() {
    let cfg = config("search-fuzzy");
    put(&cfg, "phcn-sheet", "Giá Gói PHCN Máy Mới T9.xlsx", 3).await;
    put(&cfg, "home-sheet", "Đồ Nội Thất.xlsx", 2).await;
    put(&cfg, "noise-sheet", "Giá Gói CNC Máy Mới T9.xlsx", 1).await;
    put(&cfg, "exact-sheet", "Gia Goi PHCM May Moi T9.xlsx", 0).await;
    let app = build_router(Arc::clone(&cfg));
    let cookie = owner_cookie(&app).await;

    assert_eq!(
        result_ids(app.clone(), &cookie, "GIA+goi").await,
        vec!["phcn-sheet", "noise-sheet", "exact-sheet"],
        "case and Vietnamese accents are normalized; exact title fragments remain searchable",
    );
    assert_eq!(
        result_ids(app.clone(), &cookie, "do+noi+that").await,
        vec!["home-sheet"],
        "Vietnamese đ and vowel diacritics are removed consistently",
    );
    assert_eq!(
        result_ids(app.clone(), &cookie, "gia+goi+phcm+may+moi+t9").await,
        vec!["exact-sheet", "phcn-sheet"],
        "the exact title ranks before a one-typo token match; the less-similar neighbor stays out",
    );
    assert!(
        result_ids(app.clone(), &cookie, "gia+goi+phxnm+may+moi")
            .await
            .is_empty(),
        "a query beyond the typo threshold must not return a false positive",
    );
    assert!(
        result_ids(app, &cookie, "phcn-sheet").await.is_empty(),
        "search matches workbook names, not hidden document IDs",
    );
}
