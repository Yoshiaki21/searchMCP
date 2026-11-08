//! 段階4: 使用量とリミット、履歴、振り替え、エラー時の課金扱いのテスト（モックの Exa 経由）

mod common;

use std::sync::Arc;
use std::time::Duration;

use chrono::TimeZone;
use common::*;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, ResponseTemplate};

use searchmcp::clock::ManualClock;

/// costDollars なしの検索レスポンス（見積もり値で確定させたいとき）
fn response_without_cost(n: usize) -> Value {
    let mut r = exa_search_response(n);
    r.as_object_mut().unwrap().remove("costDollars");
    r
}

async fn mock_search_ok(app: &TestApp, body: Value) {
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&app.exa)
        .await;
}

async fn mock_search_status(app: &TestApp, status: u16, tag: &str, msg: &str) {
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_json(json!({"requestId": "r", "error": msg, "tag": tag})),
        )
        .mount(&app.exa)
        .await;
}

// ---- コストの確定 ----

#[tokio::test]
async fn cost_uses_cost_dollars_when_present_and_estimate_otherwise() {
    let app = TestApp::spawn().await;
    let mut with_cost = exa_search_response(1);
    with_cost["costDollars"] = json!({"total": 0.0055});
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_partial_json(json!({"query": "with-cost"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(with_cost))
        .mount(&app.exa)
        .await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_partial_json(json!({"query": "no-cost"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(response_without_cost(1)))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;

    call(&client, "web_search", json!({"query": "with-cost"})).await;
    assert_eq!(
        app.int("SELECT actual_micros FROM requests WHERE query = 'with-cost'")
            .await,
        5500
    );
    assert_eq!(
        app.int("SELECT cost_is_estimate FROM requests WHERE query = 'with-cost'")
            .await,
        0
    );

    call(
        &client,
        "web_search",
        json!({"query": "no-cost", "num_results": 10}),
    )
    .await;
    assert_eq!(
        app.int("SELECT actual_micros FROM requests WHERE query = 'no-cost'")
            .await,
        4000
    );
    assert_eq!(
        app.int("SELECT cost_is_estimate FROM requests WHERE query = 'no-cost'")
            .await,
        1
    );

    assert_eq!(
        app.int("SELECT SUM(cost_micros) FROM usage_daily").await,
        9500
    );
    assert_eq!(
        app.int("SELECT SUM(request_count) FROM usage_daily WHERE search_type = 'lite'")
            .await,
        2
    );
    assert_eq!(app.int("SELECT COUNT(*) FROM reservations").await, 0);
}

// ---- 月次・日次予算 ----

#[tokio::test]
async fn global_monthly_budget_rejects_without_calling_provider() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, response_without_cost(1)).await;
    app.set_setting("limit_monthly_micros", "8000").await; // lite 2回分
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;

    for _ in 0..2 {
        let (t, err) = call(&client, "web_search", json!({"query": "q"})).await;
        assert!(!err, "{t}");
    }
    let (text, err) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(err);
    assert!(
        text.contains("monthly web search budget has been reached"),
        "{text}"
    );
    assert!(text.contains("Do not retry"));
    assert_eq!(app.exa_bodies("/search").await.len(), 2);
    assert_eq!(
        app.int("SELECT COUNT(*) FROM requests WHERE status = 'limit_rejected'")
            .await,
        1
    );
    assert_eq!(
        app.int("SELECT SUM(rejected_count) FROM usage_daily").await,
        1
    );
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'limit_exceeded'")
            .await,
        1
    );
    // 同じ期間の拒否はイベント1件にまとめる
    call(&client, "web_search", json!({"query": "q"})).await;
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'limit_exceeded'")
            .await,
        1
    );
    assert_eq!(
        app.int("SELECT count FROM events WHERE kind = 'limit_exceeded'")
            .await,
        2
    );
}

#[tokio::test]
async fn client_budgets_only_stop_that_client() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, response_without_cost(1)).await;
    let (a_id, a_token) = app.add_default_client("a").await;
    let (_, b_token) = app.add_default_client("b").await;
    app.exec(format!(
        "UPDATE clients SET limit_monthly_micros = 4000 WHERE id = {a_id}"
    ))
    .await;
    let a = app.connect(&a_token).await;
    let b = app.connect(&b_token).await;

    assert!(!call(&a, "web_search", json!({"query": "q"})).await.1);
    let (text, err) = call(&a, "web_search", json!({"query": "q"})).await;
    assert!(err && text.contains("monthly"), "{text}");
    assert!(!call(&b, "web_search", json!({"query": "q"})).await.1);

    // クライアント別の日次予算
    app.exec(format!("UPDATE clients SET limit_monthly_micros = NULL, limit_daily_micros = 8000 WHERE id = {a_id}")).await;
    assert!(!call(&a, "web_search", json!({"query": "q"})).await.1);
    let (text, err) = call(&a, "web_search", json!({"query": "q"})).await;
    assert!(err && text.contains("daily web search budget"), "{text}");
    assert!(!call(&b, "web_search", json!({"query": "q"})).await.1);
}

#[tokio::test]
async fn global_daily_budget_boundary() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, response_without_cost(1)).await;
    app.set_setting("limit_daily_micros", "7999").await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    assert!(!call(&client, "web_search", json!({"query": "q"})).await.1);
    // 4000 + 4000 = 8000 > 7999
    let (text, err) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(err && text.contains("daily"), "{text}");
}

#[tokio::test]
async fn provider_monthly_budget() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, response_without_cost(1)).await;
    app.exec("UPDATE providers SET monthly_budget_micros = 4000 WHERE id = 'exa'")
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    assert!(!call(&client, "web_search", json!({"query": "q"})).await.1);
    assert!(call(&client, "web_search", json!({"query": "q"})).await.1);
    assert!(
        app.text("SELECT reason FROM requests WHERE status = 'limit_rejected'")
            .await
            .unwrap()
            .contains("プロバイダ")
    );
}

// ---- 分あたり ----

#[tokio::test]
async fn per_minute_limit_stops_only_the_runaway_client() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, response_without_cost(1)).await;
    let (a_id, a_token) = app.add_default_client("a").await;
    let (_, b_token) = app.add_default_client("b").await;
    app.exec(format!(
        "UPDATE clients SET limit_rpm = 2 WHERE id = {a_id}"
    ))
    .await;
    let a = app.connect(&a_token).await;
    let b = app.connect(&b_token).await;

    assert!(!call(&a, "web_search", json!({"query": "q"})).await.1);
    assert!(!call(&a, "web_search", json!({"query": "q"})).await.1);
    let (text, err) = call(&a, "web_search", json!({"query": "q"})).await;
    assert!(err);
    assert!(
        text.contains("too frequently") && text.contains("seconds"),
        "{text}"
    );
    assert!(!call(&b, "web_search", json!({"query": "q"})).await.1);
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'runaway'")
            .await,
        1
    );
}

#[tokio::test]
async fn per_minute_window_slides_with_clock() {
    let clock = Arc::new(ManualClock::new(
        chrono::Utc.with_ymd_and_hms(2026, 11, 8, 3, 0, 0).unwrap(),
    ));
    let app = TestApp::spawn_with_clock(clock.clone()).await;
    mock_search_ok(&app, response_without_cost(1)).await;
    app.set_setting("limit_rpm", "1").await; // 全体の分あたり上限
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    assert!(!call(&client, "web_search", json!({"query": "q"})).await.1);
    assert!(call(&client, "web_search", json!({"query": "q"})).await.1);
    clock.advance(chrono::Duration::seconds(61));
    assert!(!call(&client, "web_search", json!({"query": "q"})).await.1);
}

// ---- Deep ----

#[tokio::test]
async fn web_research_is_hidden_by_default_and_limited_per_day() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(response_without_cost(1)))
        .mount(&app.exa)
        .await;
    let (_, default_token) = app.add_default_client("default").await;
    let (r_id, r_token) = app
        .add_client(
            "research",
            &[
                "web_search",
                "web_search_fresh",
                "web_fetch",
                "web_research",
            ],
        )
        .await;
    app.exec(format!(
        "UPDATE clients SET limit_deep_daily = 1 WHERE id = {r_id}"
    ))
    .await;

    let d = app.connect(&default_token).await;
    assert!(!tool_names(&d).await.contains(&"web_research".to_string()));
    let r = app.connect(&r_token).await;
    assert!(tool_names(&r).await.contains(&"web_research".to_string()));

    let (text, err) = call(
        &r,
        "web_research",
        json!({"query": "topic", "additional_queries": ["a", "b", "c", "d"]}),
    )
    .await;
    assert!(!err, "{text}");
    let body = &app.exa_bodies("/search").await[0];
    assert_no_deprecated_params(body);
    assert_eq!(body["type"], "deep");
    // 追加クエリの上限（既定3）
    assert_eq!(body["additionalQueries"], json!(["a", "b", "c"]));
    assert_eq!(
        app.int("SELECT actual_micros FROM requests WHERE tool = 'web_research'")
            .await,
        12000
    );

    let (text, err) = call(&r, "web_research", json!({"query": "topic"})).await;
    assert!(err);
    assert!(text.contains("Use web_search instead"), "{text}");
    // ほかのツールは使える
    assert!(!call(&r, "web_search", json!({"query": "q"})).await.1);
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'deep_limit'")
            .await,
        1
    );
}

#[tokio::test]
async fn global_deep_limit() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, response_without_cost(1)).await;
    app.set_setting("limit_deep_daily", "1").await;
    let tools = ["web_search", "web_research"];
    let (_, a) = app.add_client("a", &tools).await;
    let (_, b) = app.add_client("b", &tools).await;
    let a = app.connect(&a).await;
    let b = app.connect(&b).await;
    assert!(!call(&a, "web_research", json!({"query": "q"})).await.1);
    assert!(call(&b, "web_research", json!({"query": "q"})).await.1);
}

// ---- 並行リクエスト ----

#[tokio::test]
async fn concurrent_requests_never_exceed_budget() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(response_without_cost(1))
                .set_delay(Duration::from_millis(200)),
        )
        .mount(&app.exa)
        .await;
    app.set_setting("limit_monthly_micros", "40000").await; // lite 10回分
    let (_, token) = app.add_client("c", &["web_search"]).await;
    app.exec("UPDATE clients SET limit_rpm = NULL").await;
    let client = Arc::new(app.connect(&token).await);

    let mut tasks = vec![];
    for i in 0..30 {
        let client = client.clone();
        tasks.push(tokio::spawn(async move {
            call(&client, "web_search", json!({"query": format!("q{i}")})).await
        }));
    }
    let mut ok = 0;
    for t in tasks {
        if !t.await.unwrap().1 {
            ok += 1;
        }
    }
    assert_eq!(ok, 10);
    assert_eq!(app.exa_bodies("/search").await.len(), 10);
    assert_eq!(
        app.int("SELECT SUM(cost_micros) FROM usage_daily").await,
        40000
    );
    assert_eq!(
        app.int("SELECT COUNT(*) FROM requests WHERE status = 'limit_rejected'")
            .await,
        20
    );
    assert_eq!(app.int("SELECT COUNT(*) FROM reservations").await, 0);
}

// ---- リセット ----

#[tokio::test]
async fn daily_and_monthly_limits_reset_at_local_boundaries() {
    // JST 2026-11-30 23:00
    let clock = Arc::new(ManualClock::new(
        chrono::Utc
            .with_ymd_and_hms(2026, 11, 30, 14, 0, 0)
            .unwrap(),
    ));
    let app = TestApp::spawn_with_clock(clock.clone()).await;
    mock_search_ok(&app, response_without_cost(1)).await;
    app.set_setting("limit_daily_micros", "4000").await;
    app.set_setting("limit_monthly_micros", "8000").await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;

    assert!(!call(&client, "web_search", json!({"query": "q"})).await.1);
    assert!(call(&client, "web_search", json!({"query": "q"})).await.1); // 日次超過
    clock.advance(chrono::Duration::minutes(59)); // JST 23:59
    assert!(call(&client, "web_search", json!({"query": "q"})).await.1);
    clock.advance(chrono::Duration::minutes(1)); // JST 12/1 0:00 → 日次も月次もリセット
    assert!(!call(&client, "web_search", json!({"query": "q"})).await.1);
    assert_eq!(
        app.int("SELECT COUNT(DISTINCT day) FROM usage_daily WHERE cost_micros > 0")
            .await,
        2
    );

    // 月次: 12月中に 8000 を使い切ったら、翌日になっても拒否
    clock.advance(chrono::Duration::days(1));
    assert!(!call(&client, "web_search", json!({"query": "q"})).await.1);
    clock.advance(chrono::Duration::days(1));
    let (text, err) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(err && text.contains("2027-01-01"), "{text}");
}

// ---- エラー時の課金扱い ----

#[tokio::test]
async fn overloaded_and_rate_limited_errors_are_released() {
    for (status, tag) in [
        (503, "SERVICE_OVERLOADED"),
        (429, "RATE_LIMIT_EXCEEDED"),
        (402, "NO_MORE_CREDITS"),
    ] {
        let app = TestApp::spawn().await;
        mock_search_status(&app, status, tag, "nope").await;
        let (_, token) = app.add_default_client("c").await;
        let client = app.connect(&token).await;
        let (_, err) = call(&client, "web_search", json!({"query": "q"})).await;
        assert!(err);
        assert_eq!(
            app.int("SELECT COALESCE(SUM(cost_micros), 0) FROM usage_daily")
                .await,
            0,
            "status {status}"
        );
        assert_eq!(app.int("SELECT COUNT(*) FROM reservations").await, 0);
        assert_eq!(app.int("SELECT actual_micros FROM requests").await, 0);
        assert_eq!(
            app.int("SELECT http_status FROM requests").await,
            status as i64
        );
        assert_eq!(
            app.text("SELECT error_tag FROM requests").await.as_deref(),
            Some(tag)
        );
        // 429 でも自動で再試行しない
        assert_eq!(app.exa_bodies("/search").await.len(), 1);
    }
}

#[tokio::test]
async fn other_errors_are_billed_by_default_and_switchable() {
    let app = TestApp::spawn().await;
    mock_search_status(&app, 400, "INVALID_REQUEST", "bad combination").await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    assert!(call(&client, "web_search", json!({"query": "q"})).await.1);
    assert_eq!(
        app.int("SELECT SUM(cost_micros) FROM usage_daily").await,
        4000
    );
    assert_eq!(app.int("SELECT cost_is_estimate FROM requests").await, 1);
    assert_eq!(app.int("SELECT actual_micros FROM requests").await, 4000);

    app.exec("UPDATE providers SET bill_unknown_errors = 0")
        .await;
    assert!(call(&client, "web_search", json!({"query": "q"})).await.1);
    assert_eq!(
        app.int("SELECT SUM(cost_micros) FROM usage_daily").await,
        4000
    );
    assert_eq!(app.int("SELECT COUNT(*) FROM reservations").await, 0);
}

// ---- 振り替え ----

#[tokio::test]
async fn post_reroute_is_recorded_as_two_linked_rows() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_partial_json(json!({"type": "lite"})))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "requestId": "r", "error": "includeDomains is not supported for lite search", "tag": "INVALID_REQUEST_BODY"
        })))
        .mount(&app.exa)
        .await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_partial_json(json!({"type": "auto"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(response_without_cost(1)))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, err) = call(
        &client,
        "web_search",
        json!({"query": "q", "include_domains": ["a.com"]}),
    )
    .await;
    assert!(!err, "{text}");

    assert_eq!(app.int("SELECT COUNT(*) FROM requests").await, 2);
    let first = app
        .int("SELECT id FROM requests WHERE search_type = 'lite'")
        .await;
    assert_eq!(
        app.text("SELECT status FROM requests WHERE search_type = 'lite'")
            .await
            .as_deref(),
        Some("provider_error")
    );
    assert_eq!(
        app.int("SELECT retry_of FROM requests WHERE search_type = 'auto'")
            .await,
        first
    );
    assert_eq!(
        app.text("SELECT reroute FROM requests WHERE search_type = 'auto'")
            .await
            .as_deref(),
        Some("post")
    );
    assert_eq!(
        app.text("SELECT reroute_reason FROM requests WHERE search_type = 'auto'")
            .await
            .as_deref(),
        Some("includeDomains")
    );
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'reroute_post'")
            .await,
        1
    );
    // 最初の400は既定で課金扱い（4000）＋ auto（7000）
    assert_eq!(
        app.int("SELECT SUM(cost_micros) FROM usage_daily").await,
        11000
    );
    // 再送は分あたりの回数に数えない
    assert_eq!(
        app.int("SELECT SUM(request_count) FROM usage_daily").await,
        2
    );
}

#[tokio::test]
async fn post_reroute_is_skipped_when_budget_is_insufficient() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_partial_json(json!({"type": "lite"})))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "requestId": "r", "error": "includeDomains is not supported for lite search", "tag": "INVALID_REQUEST"
        })))
        .mount(&app.exa)
        .await;
    app.set_setting("limit_monthly_micros", "10000").await; // lite 4000 (課金扱い) + auto 7000 > 10000
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, err) = call(
        &client,
        "web_search",
        json!({"query": "q", "include_domains": ["a.com"]}),
    )
    .await;
    assert!(err);
    assert!(text.contains("monthly"), "{text}");
    assert_eq!(app.exa_bodies("/search").await.len(), 1);
    let first = app
        .int("SELECT id FROM requests WHERE status = 'provider_error'")
        .await;
    assert_eq!(
        app.int("SELECT retry_of FROM requests WHERE status = 'limit_rejected'")
            .await,
        first
    );
}

// ---- warnings / notices ----

#[tokio::test]
async fn warnings_go_to_history_and_events_notices_to_llm_and_history() {
    let app = TestApp::spawn().await;
    let mut resp = exa_search_response(1);
    resp["warnings"] =
        json!([{"code": "IGNORED_FIELD", "path": "startCrawlDate", "message": "ignored"}]);
    resp["notices"] = json!([{"code": "RESTRICTIONS_RELAXED", "path": "query", "message": "relaxed restrictions", "details": {"k": 1}}]);
    mock_search_ok(&app, resp).await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, _) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(text.contains("relaxed restrictions"));
    assert!(!text.contains("IGNORED_FIELD") && !text.contains("ignored"));

    let w = app
        .text("SELECT warnings_json FROM requests")
        .await
        .unwrap();
    assert!(w.contains("IGNORED_FIELD"));
    let n = app.text("SELECT notices_json FROM requests").await.unwrap();
    assert!(n.contains("RESTRICTIONS_RELAXED") && n.contains("\"details\""));
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'provider_warning'")
            .await,
        1
    );
    // notices はイベントにしない
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE message LIKE '%RESTRICTIONS_RELAXED%'")
            .await,
        0
    );
    // 同じ code と path の警告はまとめる
    call(&client, "web_search", json!({"query": "q"})).await;
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'provider_warning'")
            .await,
        1
    );
    assert_eq!(
        app.int("SELECT count FROM events WHERE kind = 'provider_warning'")
            .await,
        2
    );
}

// ---- 履歴・警告しきい値・その他 ----

#[tokio::test]
async fn history_records_details_and_auth_errors() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, exa_search_response(2)).await;
    let (id, token) = app.add_default_client("opencode").await;
    let client = app.connect(&token).await;
    call(&client, "web_search", json!({"query": "rust"})).await;

    assert_eq!(app.int("SELECT client_id FROM requests").await, id);
    assert_eq!(
        app.text("SELECT client_name FROM requests")
            .await
            .as_deref(),
        Some("opencode")
    );
    assert_eq!(
        app.text("SELECT provider_id FROM requests")
            .await
            .as_deref(),
        Some("exa")
    );
    assert_eq!(
        app.text("SELECT search_type FROM requests")
            .await
            .as_deref(),
        Some("lite")
    );
    assert_eq!(app.int("SELECT result_count FROM requests").await, 2);
    assert!(
        app.text("SELECT results_json FROM requests")
            .await
            .unwrap()
            .contains("https://example.com/1")
    );
    assert!(
        app.text("SELECT mcp_client_name FROM requests")
            .await
            .is_some()
    );
    // 既定ではレスポンス本文を保存しない
    assert!(
        app.text("SELECT response_body FROM requests")
            .await
            .is_none()
    );

    app.set_setting("store_response_body", "true").await;
    call(&client, "web_search", json!({"query": "body"})).await;
    assert!(
        app.text("SELECT response_body FROM requests WHERE query = 'body'")
            .await
            .unwrap()
            .contains("requestId")
    );

    reqwest::Client::new()
        .post(app.mcp_url())
        .header("authorization", "Bearer smcp_bad")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        app.int("SELECT COUNT(*) FROM requests WHERE status = 'auth_error'")
            .await,
        1
    );
    // 一時停止中の拒否も記録する
    app.exec(format!("UPDATE clients SET enabled = 0 WHERE id = {id}"))
        .await;
    call(&client, "web_search", json!({"query": "q"})).await;
    assert_eq!(
        app.int("SELECT COUNT(*) FROM requests WHERE status = 'limit_rejected'")
            .await,
        1
    );
}

#[tokio::test]
async fn warn_threshold_emits_one_event_per_period() {
    let app = TestApp::spawn().await;
    mock_search_ok(&app, response_without_cost(1)).await;
    app.set_setting("limit_monthly_micros", "10000").await;
    app.set_setting("warn_pct", "50").await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    call(&client, "web_search", json!({"query": "q"})).await; // 40%
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'warn_threshold'")
            .await,
        0
    );
    call(&client, "web_search", json!({"query": "q"})).await; // 80%
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'warn_threshold'")
            .await,
        1
    );
    assert_eq!(
        app.int("SELECT COUNT(*) FROM events WHERE kind = 'warn_threshold' AND client_id IS NULL")
            .await,
        1
    );
}

#[tokio::test]
async fn web_fetch_costs_per_page() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/contents"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{"id": "https://a.com/", "url": "https://a.com/", "text": "x"}],
            "statuses": [{"id": "https://a.com/", "status": "success"}, {"id": "https://b.com/", "status": "error", "error": {"tag": "CRAWL_TIMEOUT"}}]
        })))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    call(
        &client,
        "web_fetch",
        json!({"urls": ["https://a.com/", "https://b.com/"]}),
    )
    .await;
    assert_eq!(
        app.text("SELECT search_type FROM requests")
            .await
            .as_deref(),
        Some("contents")
    );
    assert_eq!(app.int("SELECT actual_micros FROM requests").await, 2000);
    assert_eq!(app.int("SELECT result_count FROM requests").await, 1);
}

#[tokio::test]
async fn purge_removes_old_history_but_keeps_daily_totals() {
    let clock = Arc::new(ManualClock::new(
        chrono::Utc.with_ymd_and_hms(2026, 11, 8, 3, 0, 0).unwrap(),
    ));
    let app = TestApp::spawn_with_clock(clock.clone()).await;
    mock_search_ok(&app, response_without_cost(1)).await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    call(&client, "web_search", json!({"query": "q"})).await;
    clock.advance(chrono::Duration::days(91));
    let service = searchmcp::service::SearchService::new(
        app.db.clone(),
        clock.clone(),
        searchmcp::providers::build_registry(reqwest::Client::new()),
        Default::default(),
    );
    let (removed, _) = service.purge_history().await.unwrap();
    assert_eq!(removed, 1);
    assert_eq!(app.int("SELECT COUNT(*) FROM requests").await, 0);
    assert_eq!(
        app.int("SELECT SUM(cost_micros) FROM usage_daily").await,
        4000
    );
}
