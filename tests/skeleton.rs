//! 段階2（骨格）のテスト: マイグレーション、既定値の投入、仮押さえの掃除、/healthz

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use searchmcp::app::{self, AppState};
use searchmcp::clock::SystemClock;
use searchmcp::config::Config;
use searchmcp::db::{Db, migrations};

fn test_config(dir: &std::path::Path) -> Config {
    Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.to_path_buf(),
        admin_password: None,
    }
}

#[tokio::test]
async fn migrations_are_idempotent_and_data_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = test_config(dir.path()).db_path();

    let db = Db::open(&path).unwrap();
    db.call(|c| {
        c.execute(
            "UPDATE price_items SET price_micros = 5000000 WHERE item = 'search_lite'",
            [],
        )?;
        c.execute(
            "UPDATE settings SET value = '20' WHERE key = 'warn_pct'",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    drop(db);

    // 再起動相当: マイグレーションが再適用されず、WebUIで変えた値も上書きされない
    let db = Db::open(&path).unwrap();
    let (version, lite, warn): (i64, i64, String) = db
        .call(|c| {
            Ok((
                migrations::current_version(c)?,
                c.query_row(
                    "SELECT price_micros FROM price_items WHERE item = 'search_lite'",
                    [],
                    |r| r.get(0),
                )?,
                c.query_row(
                    "SELECT value FROM settings WHERE key = 'warn_pct'",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(version, migrations::latest_version());
    assert_eq!(lite, 5_000_000);
    assert_eq!(warn, "20");
}

#[tokio::test]
async fn defaults_are_seeded() {
    let db = Db::open_in_memory().unwrap();
    let (prices, monthly, tz): (Vec<(String, i64)>, String, String) = db
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT item, price_micros FROM price_items WHERE provider_id = 'exa' ORDER BY item",
            )?;
            let prices = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            let get = |k: &str| -> rusqlite::Result<String> {
                c.query_row("SELECT value FROM settings WHERE key = ?1", [k], |r| r.get(0))
            };
            Ok((prices, get("limit_monthly_micros")?, get("tz")?))
        })
        .await
        .unwrap();
    let price = |item: &str| prices.iter().find(|(i, _)| i == item).unwrap().1;
    assert_eq!(price("search_lite"), 4_000_000);
    assert_eq!(price("search_auto"), 7_000_000);
    assert_eq!(price("search_deep"), 12_000_000);
    assert_eq!(price("extra_result"), 1_000_000);
    assert_eq!(price("contents_page"), 1_000_000);
    assert_eq!(monthly, "10000000");
    assert_eq!(tz, "\"Asia/Tokyo\"");
}

#[tokio::test]
async fn stale_reservations_are_cleared() {
    let db = Db::open_in_memory().unwrap();
    db.call(|c| {
        c.execute(
            "INSERT INTO reservations (client_id, provider_id, search_type, amount_micros, created_at)
             VALUES (1, 'exa', 'lite', 4000, '2026-11-08T00:00:00Z')",
            [],
        )?;
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(db.clear_stale_reservations().await.unwrap(), 1);
    assert_eq!(db.clear_stale_reservations().await.unwrap(), 0);
}

#[tokio::test]
async fn healthz_returns_ok_without_auth() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::new(
        test_config(dir.path()),
        Db::open_in_memory().unwrap(),
        Arc::new(SystemClock),
        searchmcp::providers::build_registry(reqwest::Client::new()),
        Default::default(),
        tokio_util::sync::CancellationToken::new(),
    );
    let res = app::router(state)
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["status"], "ok");
}
