//! 段階5: WebUI のテスト（初期設定・ログイン・CSRF・各画面・クライアント操作がMCPに即反映されること）

mod common;

use common::*;
use reqwest::StatusCode;
use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

const PASSWORD: &str = "correct-horse-battery";

/// リダイレクトを追わず、Cookie を手で持ち回るブラウザ代わり
struct Browser {
    http: reqwest::Client,
    base: String,
    cookie: Option<String>,
}

impl Browser {
    fn new(app: &TestApp) -> Self {
        Self {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base: format!("http://{}", app.addr),
            cookie: None,
        }
    }

    fn remember(&mut self, res: &reqwest::Response) {
        if let Some(c) = res.headers().get(SET_COOKIE) {
            let v = c.to_str().unwrap().split(';').next().unwrap().to_string();
            self.cookie = if v.ends_with('=') { None } else { Some(v) };
        }
    }

    async fn get(&mut self, p: &str) -> reqwest::Response {
        let mut req = self.http.get(format!("{}{p}", self.base));
        if let Some(c) = &self.cookie {
            req = req.header(COOKIE, c);
        }
        let res = req.send().await.unwrap();
        self.remember(&res);
        res
    }

    async fn page(&mut self, p: &str) -> String {
        let res = self.get(p).await;
        assert_eq!(res.status(), StatusCode::OK, "GET {p}");
        res.text().await.unwrap()
    }

    async fn post(&mut self, p: &str, form: &[(&str, &str)]) -> reqwest::Response {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in form {
            ser.append_pair(k, v);
        }
        let mut req = self
            .http
            .post(format!("{}{p}", self.base))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(ser.finish());
        if let Some(c) = &self.cookie {
            req = req.header(COOKIE, c);
        }
        let res = req.send().await.unwrap();
        self.remember(&res);
        res
    }

    /// ページから CSRF トークンを取り出す
    async fn csrf(&mut self) -> String {
        let html = self.page("/").await;
        extract_csrf(&html)
    }

    /// 初期設定を済ませてログイン状態にする
    async fn setup(app: &TestApp) -> Self {
        let mut b = Self::new(app);
        let res = b
            .post("/setup", &[("password", PASSWORD), ("confirm", PASSWORD)])
            .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert!(b.cookie.is_some());
        b
    }
}

fn extract_csrf(html: &str) -> String {
    let marker = "name=\"csrf\" value=\"";
    let i = html.find(marker).expect("csrf field") + marker.len();
    html[i..].split('"').next().unwrap().to_string()
}

fn location(res: &reqwest::Response) -> String {
    res.headers()
        .get(LOCATION)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default()
}

#[tokio::test]
async fn first_run_requires_setup_then_login() {
    let app = TestApp::spawn().await;
    let mut b = Browser::new(&app);
    let res = b.get("/").await;
    assert_eq!(location(&res), "/setup");
    assert_eq!(location(&b.get("/login").await), "/setup");
    assert!(b.page("/setup").await.contains("初回起動です"));

    // 短いパスワード・不一致は拒否
    let html = b
        .post("/setup", &[("password", "short"), ("confirm", "short")])
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("8文字以上"));
    let html = b
        .post(
            "/setup",
            &[("password", PASSWORD), ("confirm", "different-pass")],
        )
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("一致しません"));

    let res = b
        .post("/setup", &[("password", PASSWORD), ("confirm", PASSWORD)])
        .await;
    assert_eq!(location(&res), "/");
    assert!(b.page("/").await.contains("当月の使用額"));
    // DB にはハッシュだけ
    let stored = app
        .text("SELECT value FROM settings WHERE key = 'admin_password_hash'")
        .await
        .unwrap();
    assert!(stored.contains("$argon2id$") && !stored.contains(PASSWORD));

    // 初期設定は二度とできない
    let mut other = Browser::new(&app);
    let res = other
        .post(
            "/setup",
            &[("password", "attacker-pass"), ("confirm", "attacker-pass")],
        )
        .await;
    assert_eq!(location(&res), "/login");
    assert!(other.cookie.is_none());

    // ログアウト → ログイン
    let csrf = b.csrf().await;
    let res = b.post("/logout", &[("csrf", &csrf)]).await;
    assert_eq!(location(&res), "/login");
    assert!(b.cookie.is_none());
    assert_eq!(location(&b.get("/").await), "/login");
    let html = b
        .post("/login", &[("password", "wrong")])
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("パスワードが違います"));
    let res = b.post("/login", &[("password", PASSWORD)]).await;
    assert_eq!(location(&res), "/");
    assert_eq!(b.get("/").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn login_attempts_are_limited() {
    let app = TestApp::spawn().await;
    Browser::setup(&app).await;
    let mut b = Browser::new(&app);
    for _ in 0..5 {
        let html = b
            .post("/login", &[("password", "nope")])
            .await
            .text()
            .await
            .unwrap();
        assert!(html.contains("パスワードが違います"));
    }
    // 正しいパスワードでも、制限中は受け付けない
    let res = b.post("/login", &[("password", PASSWORD)]).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.text().await.unwrap().contains("しばらく受け付けません"));
    assert!(b.cookie.is_none());
}

#[tokio::test]
async fn state_changes_require_csrf_token() {
    let app = TestApp::spawn().await;
    let mut b = Browser::setup(&app).await;
    let res = b
        .post("/clients", &[("name", "evil"), ("tools", "web_search")])
        .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = b
        .post("/emergency", &[("csrf", "wrong"), ("stop", "1")])
        .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(app.int("SELECT COUNT(*) FROM clients").await, 0);
    assert_eq!(
        app.text("SELECT value FROM settings WHERE key = 'emergency_stop'")
            .await
            .as_deref(),
        Some("false")
    );
    // 未ログインの POST はログインへ
    let mut anon = Browser::new(&app);
    assert_eq!(
        location(&anon.post("/emergency", &[("stop", "1")]).await),
        "/login"
    );
}

#[tokio::test]
async fn all_pages_render_with_security_headers() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(2)))
        .mount(&app.exa)
        .await;
    let (id, token) = app.add_default_client("opencode").await;
    let client = app.connect(&token).await;
    call(
        &client,
        "web_search",
        json!({"query": "<script>alert(1)</script>"}),
    )
    .await;
    app.exec("INSERT INTO events (first_ts, last_ts, kind, severity, message) VALUES ('2026-11-08T00:00:00+00:00', '2026-11-08T00:00:00+00:00', 'runaway', 'warn', 'テスト<b>イベント</b>')").await;

    let mut b = Browser::setup(&app).await;
    for p in [
        "/",
        "/clients",
        &format!("/clients/{id}"),
        "/history",
        "/history/1",
        "/limits",
        "/providers",
        "/connect",
    ] {
        let res = b.get(p).await;
        assert_eq!(res.status(), StatusCode::OK, "{p}");
        let csp = res
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(csp.contains("script-src 'self'"), "{p}");
        assert_eq!(res.headers().get("x-frame-options").unwrap(), "DENY");
        let html = res.text().await.unwrap();
        // テンプレートはエスケープする
        assert!(!html.contains("<script>alert(1)</script>"), "{p}");
        assert!(!html.contains("<b>イベント</b>"), "{p}");
    }
    let dash = b.page("/").await;
    assert!(dash.contains("lite") && dash.contains("opencode") && dash.contains("暴走検知"));
    let hist = b.page("/history").await;
    assert!(
        hist.contains("&lt;script&gt;") || hist.contains("&#60;script&#62;"),
        "{hist}"
    );
    let detail = b.page("/history/1").await;
    assert!(detail.contains("https://example.com/1"));

    let css = b.get("/static/app.css").await;
    assert_eq!(css.status(), StatusCode::OK);
    assert!(
        css.headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/css")
    );
    assert_eq!(
        b.get("/static/nope.js").await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn client_lifecycle_from_webui_takes_effect_on_mcp() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .mount(&app.exa)
        .await;
    let mut b = Browser::setup(&app).await;
    let csrf = b.csrf().await;

    // 作成するとトークンが1度だけ表示される
    let res = b
        .post(
            "/clients",
            &[
                ("csrf", &csrf),
                ("name", "open-webui"),
                ("tools", "web_search"),
                ("tools", "web_fetch"),
            ],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = res.text().await.unwrap();
    let start = html.find("smcp_").unwrap();
    let token: String = html[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let id = app
        .int("SELECT id FROM clients WHERE name = 'open-webui'")
        .await;
    assert!(!b.page("/clients").await.contains(&token));
    assert!(!b.page(&format!("/clients/{id}")).await.contains(&token));

    // 同名は作れない
    let html = b
        .post("/clients", &[("csrf", &csrf), ("name", "open-webui")])
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("既にあります"));

    let mcp = app.connect(&token).await;
    assert_eq!(tool_names(&mcp).await, vec!["web_fetch", "web_search"]);
    assert!(!call(&mcp, "web_search", json!({"query": "q"})).await.1);

    // ツールとリミットの変更
    let res = b
        .post(
            &format!("/clients/{id}"),
            &[
                ("csrf", &csrf),
                ("name", "open-webui"),
                ("tools", "web_search"),
                ("tools", "web_research"),
                ("monthly", "1.5"),
                ("daily", ""),
                ("rpm", "30"),
                ("deep", "3"),
                ("warn", ""),
            ],
        )
        .await;
    assert_eq!(location(&res), format!("/clients/{id}?ok=saved"));
    assert_eq!(tool_names(&mcp).await, vec!["web_research", "web_search"]);
    assert_eq!(
        app.int(format!(
            "SELECT limit_monthly_micros FROM clients WHERE id = {id}"
        ))
        .await,
        1_500_000
    );
    assert_eq!(
        app.int(format!("SELECT limit_rpm FROM clients WHERE id = {id}"))
            .await,
        30
    );
    assert_eq!(
        app.int(format!(
            "SELECT limit_deep_daily FROM clients WHERE id = {id}"
        ))
        .await,
        3
    );
    assert_eq!(
        app.int(format!(
            "SELECT COUNT(*) FROM clients WHERE id = {id} AND warn_pct IS NULL"
        ))
        .await,
        1
    );

    // 入力の誤りは保存しない
    let html = b
        .post(
            &format!("/clients/{id}"),
            &[("csrf", &csrf), ("name", "open-webui"), ("monthly", "-3")],
        )
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("読めません"), "{html}");
    assert_eq!(
        app.int(format!(
            "SELECT limit_monthly_micros FROM clients WHERE id = {id}"
        ))
        .await,
        1_500_000
    );

    // 一時停止すると即座に拒否される
    b.post(
        &format!("/clients/{id}/toggle"),
        &[("csrf", &csrf), ("enable", "0")],
    )
    .await;
    let (text, err) = call(&mcp, "web_search", json!({"query": "q"})).await;
    assert!(err && text.contains("paused"), "{text}");
    b.post(
        &format!("/clients/{id}/toggle"),
        &[("csrf", &csrf), ("enable", "1")],
    )
    .await;
    assert!(!call(&mcp, "web_search", json!({"query": "q"})).await.1);

    // 再発行で古いトークンは使えなくなる
    let html = b
        .post(&format!("/clients/{id}/rotate"), &[("csrf", &csrf)])
        .await
        .text()
        .await
        .unwrap();
    let start = html.find("smcp_").unwrap();
    let new_token: String = html[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    assert_ne!(new_token, token);
    let status = reqwest::Client::new()
        .post(app.mcp_url())
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mcp2 = app.connect(&new_token).await;
    assert!(!call(&mcp2, "web_search", json!({"query": "q"})).await.1);

    // 削除しても履歴と集計は残る
    let res = b
        .post(&format!("/clients/{id}/delete"), &[("csrf", &csrf)])
        .await;
    assert_eq!(location(&res), "/clients?ok=deleted");
    assert_eq!(app.int("SELECT COUNT(*) FROM clients").await, 0);
    assert!(
        app.int("SELECT COUNT(*) FROM requests WHERE client_name = 'open-webui'")
            .await
            > 0
    );
    assert!(b.page("/").await.contains(&format!("(削除済み #{id})")));
}

#[tokio::test]
async fn emergency_stop_from_dashboard() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .mount(&app.exa)
        .await;
    let (_, token) = app.add_default_client("c").await;
    let mcp = app.connect(&token).await;
    let mut b = Browser::setup(&app).await;
    let csrf = b.csrf().await;
    b.post("/emergency", &[("csrf", &csrf), ("stop", "1")])
        .await;
    assert!(b.page("/").await.contains("緊急停止中です"));
    let (text, err) = call(&mcp, "web_search", json!({"query": "q"})).await;
    assert!(
        err && text.contains("stopped by the administrator"),
        "{text}"
    );
    b.post("/emergency", &[("csrf", &csrf), ("stop", "0")])
        .await;
    assert!(!call(&mcp, "web_search", json!({"query": "q"})).await.1);
}

#[tokio::test]
async fn limits_page_saves_and_validates() {
    let app = TestApp::spawn().await;
    let mut b = Browser::setup(&app).await;
    let csrf = b.csrf().await;
    let mut form = vec![
        ("csrf", csrf.as_str()),
        ("monthly", "5"),
        ("daily", "0.5"),
        ("rpm", "60"),
        ("deep", "7"),
        ("warn", "75"),
        ("reset_day", "15"),
        ("tz", "UTC"),
        ("fx", "155.5"),
        ("retention", "30"),
        ("store_body", "1"),
    ];
    let res = b.post("/limits", &form).await;
    assert_eq!(location(&res), "/limits?ok=saved");
    let get = |k: &'static str| app.text(format!("SELECT value FROM settings WHERE key = '{k}'"));
    assert_eq!(
        get("limit_monthly_micros").await.as_deref(),
        Some("5000000")
    );
    assert_eq!(get("limit_daily_micros").await.as_deref(), Some("500000"));
    assert_eq!(get("limit_rpm").await.as_deref(), Some("60"));
    assert_eq!(get("monthly_reset_day").await.as_deref(), Some("15"));
    assert_eq!(get("tz").await.as_deref(), Some("\"UTC\""));
    assert_eq!(get("fx_jpy_per_usd").await.as_deref(), Some("155.5"));
    assert_eq!(get("store_response_body").await.as_deref(), Some("true"));
    assert_eq!(get("allow_url_token").await.as_deref(), Some("false"));
    let html = b.page("/limits").await;
    assert!(html.contains("value=\"5\"") && html.contains("value=\"155.5\""));

    // 不正なタイムゾーンは保存しない（入力は保つ）
    form[7] = ("tz", "Mars/Olympus");
    let html = b.post("/limits", &form).await.text().await.unwrap();
    assert!(html.contains("タイムゾーン「Mars/Olympus」"));
    assert_eq!(get("tz").await.as_deref(), Some("\"UTC\""));
}

#[tokio::test]
async fn password_change_logs_out_everywhere() {
    let app = TestApp::spawn().await;
    let mut b = Browser::setup(&app).await;
    let mut other = Browser::new(&app);
    other.post("/login", &[("password", PASSWORD)]).await;
    assert_eq!(other.get("/").await.status(), StatusCode::OK);
    let csrf = b.csrf().await;

    let res = b
        .post(
            "/password",
            &[
                ("csrf", &csrf),
                ("current", "wrong-pass"),
                ("new", "new-password-1"),
                ("confirm", "new-password-1"),
            ],
        )
        .await;
    assert_eq!(location(&res), "/limits?pwerr=current#password");
    let res = b
        .post(
            "/password",
            &[
                ("csrf", &csrf),
                ("current", PASSWORD),
                ("new", "new-password-1"),
                ("confirm", "new-password-1"),
            ],
        )
        .await;
    assert_eq!(location(&res), "/login?ok=password");
    assert_eq!(location(&other.get("/").await), "/login");
    let mut c = Browser::new(&app);
    assert_eq!(
        location(&c.post("/login", &[("password", "new-password-1")]).await),
        "/"
    );
}

#[tokio::test]
async fn providers_page_hides_key_and_saves_settings() {
    let app = TestApp::spawn().await;
    let mut b = Browser::setup(&app).await;
    let html = b.page("/providers").await;
    // テスト用に登録したキーは末尾以外を表示しない（"test-key" → 末尾 "-key"）
    assert!(html.contains("…-key"));
    assert!(!html.contains("test-key"));
    let csrf = extract_csrf(&html);
    let base_url = app.exa.uri();
    let res = b
        .post(
            "/providers",
            &[
                ("csrf", &csrf),
                ("provider", "exa"),
                ("api_key", "new-secret-key-9999"),
                ("budget", "3"),
                ("price_item", "search_lite"),
                ("price_search_lite", "5"),
                ("included_search_lite", "10"),
                ("default_results", "3"),
                ("max_results", "8"),
                ("max_chars_per_result", "1500"),
                ("request_timeout_secs", "20"),
                ("fresh_max_age_hours", "12"),
                ("research_timeout_secs", "90"),
                ("research_max_additional_queries", "5"),
                ("fetch_max_urls", "4"),
                ("fetch_default_chars", "2000"),
                ("fetch_max_chars", "8000"),
                ("base_url", &base_url),
            ],
        )
        .await;
    assert_eq!(location(&res), "/providers?ok=saved");
    assert_eq!(
        app.text("SELECT api_key FROM providers").await.as_deref(),
        Some("new-secret-key-9999")
    );
    // チェックを外したので「不明なエラー」は課金しない扱いになる
    assert_eq!(
        app.int("SELECT bill_unknown_errors FROM providers").await,
        0
    );
    assert_eq!(
        app.int("SELECT monthly_budget_micros FROM providers").await,
        3_000_000
    );
    assert_eq!(
        app.int("SELECT price_micros FROM price_items WHERE item = 'search_lite'")
            .await,
        5_000_000
    );
    assert_eq!(
        app.int("SELECT json_extract(config, '$.max_results') FROM providers")
            .await,
        8
    );
    let html = b.page("/providers").await;
    assert!(html.contains("…9999") && !html.contains("new-secret-key"));

    // Exaの上限（追加クエリ10件）を超える値は保存しない
    let html = b
        .post(
            "/providers",
            &[
                ("csrf", &csrf),
                ("provider", "exa"),
                ("default_results", "3"),
                ("max_results", "8"),
                ("max_chars_per_result", "1500"),
                ("request_timeout_secs", "20"),
                ("fresh_max_age_hours", "12"),
                ("research_timeout_secs", "90"),
                ("research_max_additional_queries", "11"),
                ("fetch_max_urls", "4"),
                ("fetch_default_chars", "2000"),
                ("fetch_max_chars", "8000"),
                ("base_url", &base_url),
            ],
        )
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("追加クエリ数の上限は 0〜10"), "{html}");
}

#[tokio::test]
async fn connection_test_runs_one_search_and_is_recorded() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .expect(1)
        .mount(&app.exa)
        .await;
    let mut b = Browser::setup(&app).await;
    let csrf = b.csrf().await;
    let html = b
        .post("/providers/test", &[("csrf", &csrf)])
        .await
        .text()
        .await
        .unwrap();
    assert!(html.contains("接続テスト 成功"), "{html}");
    let body = &app.exa_bodies("/search").await[0];
    assert_eq!(body["type"], "lite");
    assert_eq!(body["numResults"], 1);
    assert_eq!(
        app.text("SELECT tool FROM requests").await.as_deref(),
        Some("connection_test")
    );
    assert_eq!(
        app.int("SELECT SUM(cost_micros) FROM usage_daily WHERE client_id = 0")
            .await,
        4000
    );
    assert!(b.page("/").await.contains("(接続テスト)"));
}

#[tokio::test]
async fn history_filters() {
    let app = TestApp::spawn().await;
    Mock::given(method("POST"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(exa_search_response(1)))
        .mount(&app.exa)
        .await;
    let (a_id, a) = app.add_default_client("alpha").await;
    let (_, bt) = app.add_default_client("beta").await;
    let a = app.connect(&a).await;
    let bc = app.connect(&bt).await;
    call(&a, "web_search", json!({"query": "rust tokio"})).await;
    call(&bc, "web_search_fresh", json!({"query": "news today"})).await;
    call(&a, "web_search", json!({"query": ""})).await; // invalid_request

    let mut b = Browser::setup(&app).await;
    let all = b.page("/history").await;
    assert!(all.contains("3件"));
    let html = b.page(&format!("/history?client={a_id}")).await;
    assert!(html.contains("2件") && html.contains("rust tokio") && !html.contains("news today"));
    let html = b.page("/history?search_type=auto").await;
    assert!(html.contains("1件") && html.contains("news today"));
    let html = b.page("/history?status=invalid_request").await;
    assert!(html.contains("1件") && html.contains("引数エラー"));
    let html = b.page("/history?q=TOKIO").await;
    assert!(html.contains("1件"));
    let html = b.page("/history?tool=web_search_fresh").await;
    assert!(html.contains("1件"));
    let html = b.page("/history?from=2000-01-01&to=2000-01-02").await;
    assert!(html.contains("0件"));
    assert_eq!(b.get("/history/9999").await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn admin_password_from_env_skips_setup() {
    let app = TestApp::spawn().await;
    searchmcp::web::session::bootstrap_admin(&app.db, Some("env-initial-pass"))
        .await
        .unwrap();
    let mut b = Browser::new(&app);
    assert_eq!(location(&b.get("/").await), "/login");
    assert_eq!(
        location(&b.post("/login", &[("password", "env-initial-pass")]).await),
        "/"
    );
    // 既に設定済みなら環境変数で上書きしない
    searchmcp::web::session::bootstrap_admin(&app.db, Some("another-pass-1"))
        .await
        .unwrap();
    let mut c = Browser::new(&app);
    assert_eq!(
        location(&c.post("/login", &[("password", "env-initial-pass")]).await),
        "/"
    );
}
