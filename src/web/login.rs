//! 初期設定・ログイン・ログアウト

use askama::Template;
use axum::body::Bytes;
use axum::extract::{FromRequest, Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Redirect, Response};

use super::session::{self, MIN_PASSWORD_CHARS};
use super::{Layout, Posted, WebResult, client_ip, parse_form, render};
use crate::app::AppState;

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    layout: Layout,
    setup: bool,
}

fn field<'a>(fields: &'a [(String, String)], key: &str) -> &'a str {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

async fn login_form(state: &AppState, setup: bool, error: Option<String>) -> WebResult {
    let title = if setup {
        "初期設定"
    } else {
        "ログイン"
    };
    let mut layout = Layout::new(state, None, title, "").await?;
    layout.error = error;
    render(&LoginPage { layout, setup })
}

fn with_session_cookie(id: &str) -> Response {
    (
        [(header::SET_COOKIE, session::set_cookie_header(id))],
        Redirect::to("/"),
    )
        .into_response()
}

pub async fn setup_page(State(state): State<AppState>) -> WebResult {
    if session::admin_password_hash(&state.db).await?.is_some() {
        return Ok(Redirect::to("/login").into_response());
    }
    login_form(&state, true, None).await
}

pub async fn setup_submit(State(state): State<AppState>, req: Request) -> WebResult {
    // 管理者パスワードが既にあるなら、初期設定は二度とできない
    if session::admin_password_hash(&state.db).await?.is_some() {
        return Ok(Redirect::to("/login").into_response());
    }
    let body = Bytes::from_request(req, &())
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let fields = parse_form(&body);
    let (pw, confirm) = (field(&fields, "password"), field(&fields, "confirm"));
    if pw.chars().count() < MIN_PASSWORD_CHARS {
        return login_form(
            &state,
            true,
            Some(format!(
                "パスワードは{MIN_PASSWORD_CHARS}文字以上にしてください。"
            )),
        )
        .await;
    }
    if pw != confirm {
        return login_form(
            &state,
            true,
            Some("確認用のパスワードが一致しません。".into()),
        )
        .await;
    }
    session::set_admin_password(&state.db, pw).await?;
    let id = session::create_session(&state.db, state.clock.now()).await?;
    Ok(with_session_cookie(&id))
}

pub async fn login_page(State(state): State<AppState>) -> WebResult {
    if session::admin_password_hash(&state.db).await?.is_none() {
        return Ok(Redirect::to("/setup").into_response());
    }
    login_form(&state, false, None).await
}

pub async fn login_submit(State(state): State<AppState>, req: Request) -> WebResult {
    let Some(hash) = session::admin_password_hash(&state.db).await? else {
        return Ok(Redirect::to("/setup").into_response());
    };
    let ip = client_ip(&req);
    let now = state.clock.now();
    if !state.login_limiter.allowed(ip, now) {
        tracing::warn!(%ip, "login rate limited");
        return login_form(
            &state,
            false,
            Some(format!(
                "ログインの失敗が続いたため、しばらく受け付けません。{}分ほど待ってから再度お試しください。",
                session::LOGIN_WINDOW_MINUTES
            )),
        )
        .await;
    }
    let body = Bytes::from_request(req, &())
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let fields = parse_form(&body);
    let pw = field(&fields, "password").to_string();
    // argon2 の検証は重いのでブロッキングスレッドで行う
    let ok = tokio::task::spawn_blocking(move || session::verify_password(&pw, &hash)).await?;
    if !ok {
        state.login_limiter.record_failure(ip, now);
        tracing::warn!(%ip, "login failed");
        return login_form(&state, false, Some("パスワードが違います。".into())).await;
    }
    state.login_limiter.record_success(ip);
    let id = session::create_session(&state.db, now).await?;
    Ok(with_session_cookie(&id))
}

pub async fn logout(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    _form: Posted,
) -> WebResult {
    if let Some(id) = session::session_cookie_value(&headers) {
        session::delete_session(&state.db, &id).await?;
    }
    Ok((
        [(header::SET_COOKIE, session::clear_cookie_header())],
        Redirect::to("/login"),
    )
        .into_response())
}
