//! WebUI（日本語）。サーバ側テンプレート（askama）とプレーンなフォーム（POST → リダイレクト）で構成する。
//! JS はコピー・確認ダイアログ程度の最小限、グラフはサーバ側で SVG を描く（外部JSライブラリを埋め込まない）。
//!
//! 状態を変える操作はすべて POST で、`Posted` 抽出子がセッションの CSRF トークンを照合する。

mod clients;
mod connect;
mod dashboard;
pub mod fmt;
mod history;
mod login;
pub mod session;
mod settings;

use std::net::SocketAddr;

use askama::Template;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{FromRequest, Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use rust_embed::RustEmbed;

use crate::app::AppState;
use crate::db::providers::get_setting;
use session::{AdminSession, csrf_matches};

#[derive(RustEmbed)]
#[folder = "static/"]
struct Assets;

/// ハンドラのエラー（500 を返し、詳細はログにだけ出す）
pub struct WebError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for WebError {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        tracing::error!(error = %self.0, "webui handler failed");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "内部エラーが発生しました。サーバのログを確認してください。",
        )
            .into_response()
    }
}

pub type WebResult = Result<Response, WebError>;

pub fn render<T: Template>(t: &T) -> WebResult {
    Ok(Html(t.render()?).into_response())
}

/// 全ページ共通の表示情報
pub struct Layout {
    pub title: String,
    pub nav: &'static str,
    pub csrf: String,
    pub logged_in: bool,
    pub emergency: bool,
    pub flash: Option<String>,
    pub error: Option<String>,
}

impl Layout {
    pub async fn new(
        state: &AppState,
        session: Option<&AdminSession>,
        title: &str,
        nav: &'static str,
    ) -> Result<Self, WebError> {
        let emergency = state
            .db
            .call(|c| get_setting::<bool>(c, "emergency_stop"))
            .await?
            .unwrap_or(false);
        Ok(Self {
            title: title.to_string(),
            nav,
            csrf: session.map(|s| s.csrf.clone()).unwrap_or_default(),
            logged_in: session.is_some(),
            emergency,
            flash: None,
            error: None,
        })
    }

    pub fn flash(mut self, msg: Option<&str>) -> Self {
        self.flash = msg.map(flash_message).map(String::from);
        self
    }

    pub fn error(mut self, msg: impl Into<String>) -> Self {
        self.error = Some(msg.into());
        self
    }
}

/// リダイレクト先で表示する完了メッセージ（任意の文字列を表示しないよう、コードで受け渡す）
fn flash_message(code: &str) -> &'static str {
    match code {
        "saved" => "保存しました。",
        "created" => "作成しました。",
        "deleted" => "削除しました。",
        "paused" => "一時停止しました。",
        "resumed" => "再開しました。",
        "stopped" => "緊急停止しました。全クライアントの検索を拒否します。",
        "released" => "緊急停止を解除しました。",
        "password" => "パスワードを変更しました。もう一度ログインしてください。",
        "test_ok" => "接続テストに成功しました。",
        _ => "完了しました。",
    }
}

pub fn redirect_with(path: &str, flash: &str) -> Response {
    Redirect::to(&format!(
        "{path}{}ok={flash}",
        if path.contains('?') { "&" } else { "?" }
    ))
    .into_response()
}

/// CSRF トークンを照合済みのフォーム（application/x-www-form-urlencoded）
pub struct Posted {
    fields: Vec<(String, String)>,
}

impl Posted {
    pub fn get(&self, key: &str) -> &str {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }

    pub fn checked(&self, key: &str) -> bool {
        self.fields.iter().any(|(k, v)| k == key && !v.is_empty())
    }

    pub fn all(&self, key: &str) -> Vec<String> {
        self.fields
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .collect()
    }
}

pub fn parse_form(body: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

impl<S: Send + Sync> FromRequest<S> for Posted {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let session = req
            .extensions()
            .get::<AdminSession>()
            .cloned()
            .ok_or_else(|| StatusCode::FORBIDDEN.into_response())?;
        let body = Bytes::from_request(req, state)
            .await
            .map_err(IntoResponse::into_response)?;
        let fields = parse_form(&body);
        let submitted = fields
            .iter()
            .find(|(k, _)| k == "csrf")
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        if !csrf_matches(&session, submitted) {
            return Err((
                StatusCode::FORBIDDEN,
                "フォームの有効期限が切れています。ページを再読み込みしてやり直してください。",
            )
                .into_response());
        }
        Ok(Posted { fields })
    }
}

/// ログイン必須のページ用。未設定なら初期設定へ、未ログインならログインへ
async fn require_admin(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    match session::admin_password_hash(&state.db).await {
        Ok(None) => return Redirect::to("/setup").into_response(),
        Err(e) => return WebError(e).into_response(),
        Ok(Some(_)) => {}
    }
    let Some(id) = session::session_cookie_value(req.headers()) else {
        return Redirect::to("/login").into_response();
    };
    match session::load_session(&state.db, &id, state.clock.now()).await {
        Ok(Some(s)) => {
            req.extensions_mut().insert(s);
            next.run(req).await
        }
        Ok(None) => Redirect::to("/login").into_response(),
        Err(e) => WebError(e).into_response(),
    }
}

/// WebUI の全レスポンスに付けるセキュリティヘッダ
async fn security_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; frame-ancestors 'none'; form-action 'self'; base-uri 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    if !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

async fn static_file(Path(path): Path<String>) -> Response {
    match Assets::get(&path) {
        Some(f) => {
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            (
                [
                    (header::CONTENT_TYPE, mime.as_ref().to_string()),
                    (header::CACHE_CONTROL, "public, max-age=3600".to_string()),
                ],
                f.data.into_owned(),
            )
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// クライアントのIP（ログイン試行の制限に使う）
pub fn client_ip(req: &Request) -> std::net::IpAddr {
    req.extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(std::net::IpAddr::from([0, 0, 0, 0]))
}

pub fn routes(state: AppState) -> Router<AppState> {
    let protected = Router::new()
        .route("/", get(dashboard::page))
        .route("/emergency", post(dashboard::emergency))
        .route("/logout", post(login::logout))
        .route("/clients", get(clients::list).post(clients::create))
        .route("/clients/{id}", get(clients::edit).post(clients::update))
        .route("/clients/{id}/toggle", post(clients::toggle))
        .route("/clients/{id}/rotate", post(clients::rotate))
        .route("/clients/{id}/delete", post(clients::delete))
        .route("/history", get(history::list))
        .route("/history/{id}", get(history::detail))
        .route(
            "/limits",
            get(settings::limits_page).post(settings::limits_save),
        )
        .route("/password", post(settings::password_change))
        .route(
            "/providers",
            get(settings::providers_page).post(settings::providers_save),
        )
        .route("/providers/test", post(settings::providers_test))
        .route("/connect", get(connect::page))
        .layer(middleware::from_fn_with_state(state, require_admin));
    Router::new()
        .merge(protected)
        .route("/login", get(login::login_page).post(login::login_submit))
        .route("/setup", get(login::setup_page).post(login::setup_submit))
        .route("/static/{*path}", get(static_file))
        .layer(middleware::from_fn(security_headers))
}
