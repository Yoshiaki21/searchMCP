//! 段階3: プロバイダとMCPのエンドツーエンドテスト（モックの Exa 経由）

mod common;

use common::*;
use serde_json::json;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, ResponseTemplate};

#[tokio::test]
async fn web_search_uses_lite_and_formats_results() {
    let app = TestApp::spawn().await;
    let mut resp = exa_search_response(2);
    resp["warnings"] =
        json!([{"code": "IGNORED_FIELD", "path": "x", "message": "WARNING-SHOULD-NOT-REACH-LLM"}]);
    resp["notices"] = json!([{"code": "RESTRICTIONS_RELAXED", "path": "query", "message": "Site restriction was relaxed.", "details": {"x": "DETAILS-HIDDEN"}}]);
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(header("x-api-key", "test-key"))
        .and(body_partial_json(
            json!({"type": "lite", "query": "rust async"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(resp))
        .expect(1)
        .mount(&app.exa)
        .await;

    let (_, token) = app.add_default_client("opencode").await;
    let client = app.connect(&token).await;
    let (text, is_error) = call(
        &client,
        "web_search",
        json!({"query": "rust async", "include_domains": ["docs.rs"], "start_published_date": "2026-01-01"}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(
        text.starts_with("[Notice] Site restriction was relaxed."),
        "{text}"
    );
    assert!(text.contains(
        "1. Result 0\nURL: https://example.com/0\nPublished: 2026-11-01T00:00:00.000Z\nhighlight 0"
    ));
    assert!(!text.contains("WARNING-SHOULD-NOT-REACH-LLM"));
    assert!(!text.contains("DETAILS-HIDDEN"));

    let bodies = app.exa_bodies("/search").await;
    assert_eq!(bodies.len(), 1);
    let b = &bodies[0];
    assert_no_deprecated_params(b);
    assert_eq!(b["numResults"], 5);
    assert_eq!(b["includeDomains"], json!(["docs.rs"]));
    assert_eq!(b["contents"]["highlights"]["maxCharacters"], 2000);
}

#[tokio::test]
async fn web_search_fresh_uses_auto_with_max_age() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, is_error) = call(
        &client,
        "web_search_fresh",
        json!({"query": "news", "max_age_hours": 6}),
    )
    .await;
    assert!(!is_error, "{text}");
    let b = &app.exa_bodies("/search").await[0];
    assert_no_deprecated_params(b);
    assert_eq!(b["type"], "auto");
    assert_eq!(b["contents"]["maxAgeHours"], 6);

    let (_, _) = call(&client, "web_search_fresh", json!({"query": "news"})).await;
    let b = &app.exa_bodies("/search").await[1];
    assert_eq!(b["contents"]["maxAgeHours"], 24);
}

#[tokio::test]
async fn web_fetch_reports_per_url_failures() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/contents"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "requestId": "r",
            "results": [{"id": "https://ok.example/", "url": "https://ok.example/", "title": "OK page", "text": "body text"}],
            "statuses": [
                {"id": "https://ok.example/", "status": "success", "source": "cached"},
                {"id": "https://gone.example/", "status": "error", "error": {"tag": "CRAWL_NOT_FOUND", "httpStatusCode": 404}}
            ],
            "costDollars": {"total": 0.001}
        })))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, is_error) = call(
        &client,
        "web_fetch",
        json!({"urls": ["https://ok.example/", "https://gone.example/"], "max_age_hours": 0}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(
        text.contains("## https://ok.example/\nTitle: OK page\n\nbody text"),
        "{text}"
    );
    assert!(text.contains("## https://gone.example/\nError: could not fetch this page (CRAWL_NOT_FOUND (HTTP 404))."), "{text}");
    let b = &app.exa_bodies("/contents").await[0];
    assert_no_deprecated_params(b);
    assert_eq!(b["maxAgeHours"], 0);
    assert_eq!(b["text"]["maxCharacters"], 3000);
}

#[tokio::test]
async fn tools_list_follows_client_settings() {
    let app = TestApp::spawn().await;
    let (_, default_token) = app.add_default_client("default").await;
    let (_, limited_token) = app.add_client("limited", &["web_search"]).await;

    let c = app.connect(&default_token).await;
    // web_research は既定で無効
    assert_eq!(
        tool_names(&c).await,
        vec!["web_fetch", "web_search", "web_search_fresh"]
    );

    let c = app.connect(&limited_token).await;
    assert_eq!(tool_names(&c).await, vec!["web_search"]);
    // 無効化したツールを直接呼んでも拒否され、プロバイダは呼ばれない
    let (text, is_error) = call(&c, "web_fetch", json!({"urls": ["https://a.com"]})).await;
    assert!(is_error);
    assert!(text.contains("not enabled"), "{text}");
    assert!(app.exa_bodies("/contents").await.is_empty());
}

#[tokio::test]
async fn missing_or_invalid_token_is_rejected() {
    let app = TestApp::spawn().await;
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}});
    let http = reqwest::Client::new();
    for auth in [None, Some("Bearer smcp_wrong"), Some("Basic Zm9vOmJhcg==")] {
        let mut req = http
            .post(app.mcp_url())
            .header("accept", "application/json, text/event-stream")
            .json(&init);
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let res = req.send().await.unwrap();
        assert_eq!(res.status(), 401, "auth={auth:?}");
    }
}

#[tokio::test]
async fn paused_client_is_rejected_immediately() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .mount(&app.exa)
        .await;
    let (id, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (_, is_error) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(!is_error);

    // 接続を張ったまま一時停止しても、次の呼び出しから拒否される
    app.db
        .call(move |c| searchmcp::db::clients::set_enabled(c, id, false))
        .await
        .unwrap();
    let (text, is_error) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(is_error);
    assert!(text.contains("paused by the administrator"), "{text}");
    assert_eq!(app.exa_bodies("/search").await.len(), 1);

    // 緊急停止
    app.db
        .call(move |c| searchmcp::db::clients::set_enabled(c, id, true))
        .await
        .unwrap();
    app.exec("UPDATE settings SET value = 'true' WHERE key = 'emergency_stop'")
        .await;
    let (text, is_error) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(is_error);
    assert!(text.contains("stopped by the administrator"), "{text}");
    assert_eq!(app.exa_bodies("/search").await.len(), 1);
}

#[tokio::test]
async fn url_token_is_disabled_by_default() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let url = format!("{}/{}", app.mcp_url(), token);
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}});
    let http = reqwest::Client::new();
    let res = http
        .post(&url)
        .header("accept", "application/json, text/event-stream")
        .json(&init)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);

    app.exec("UPDATE settings SET value = 'true' WHERE key = 'allow_url_token'")
        .await;
    let transport = rmcp::transport::StreamableHttpClientTransport::from_config(
        rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig::with_uri(url),
    );
    let client: McpClient =
        rmcp::ServiceExt::serve(rmcp::model::ClientConfig::default(), transport)
            .await
            .unwrap();
    let (text, is_error) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(!is_error, "{text}");
}

#[tokio::test]
async fn lite_rejection_is_retried_once_with_auto() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_partial_json(json!({"type": "lite"})))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "requestId": "r1",
            "error": "Parameter includeDomains is not supported for type lite",
            "tag": "INVALID_REQUEST"
        })))
        .expect(1)
        .mount(&app.exa)
        .await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .and(body_partial_json(json!({"type": "auto"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .expect(1)
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, is_error) = call(
        &client,
        "web_search",
        json!({"query": "q", "include_domains": ["a.com"]}),
    )
    .await;
    assert!(!is_error, "{text}");
    // LLM への返り値には振り替えの有無を含めない
    assert!(!text.to_lowercase().contains("lite"));
    assert_eq!(app.exa_bodies("/search").await.len(), 2);
}

#[tokio::test]
async fn other_bad_requests_are_not_rerouted() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "requestId": "r1",
            "error": "startPublishedDate is not supported with category company",
            "tag": "INVALID_REQUEST"
        })))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, is_error) = call(&client, "web_search", json!({"query": "q"})).await;
    assert!(is_error);
    assert!(text.contains("rejected the arguments"), "{text}");
    assert_eq!(app.exa_bodies("/search").await.len(), 1);
}

#[tokio::test]
async fn invalid_arguments_return_tool_error_without_provider_call() {
    let app = TestApp::spawn().await;
    let (_, token) = app.add_default_client("c").await;
    let client = app.connect(&token).await;
    let (text, is_error) = call(&client, "web_search", json!({"query": ""})).await;
    assert!(is_error, "{text}");
    let (text, is_error) = call(&client, "web_search", json!({"q": "x"})).await;
    assert!(is_error, "{text}");
    assert!(text.contains("Invalid arguments"));
    let (text, is_error) = call(&client, "web_research", json!({"query": "x"})).await;
    assert!(is_error, "{text}");
    assert!(app.exa.received_requests().await.unwrap().is_empty());
}
