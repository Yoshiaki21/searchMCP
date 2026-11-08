//! クライアント: 一覧、作成、トークン発行（1度だけ表示）、リミット設定、公開するツールの選択、一時停止、削除

use std::collections::HashMap;

use askama::Template;
use axum::Extension;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;

use super::dashboard::{FlashQuery, Meter, meter};
use super::fmt::{group, jpy, local_time, opt_int, parse_int, parse_usd, usd, usd_input};
use super::session::AdminSession;
use super::{Layout, Posted, WebResult, redirect_with, render};
use crate::app::AppState;
use crate::auth;
use crate::db::clients::{self, ALL_TOOLS, Client, ClientLimits, DEFAULT_TOOLS};
use crate::db::providers::get_setting;
use crate::db::stats::{self, Totals};
use crate::usage::GlobalLimits;
use crate::usage::period::day_str;

pub struct ToolOption {
    pub name: &'static str,
    pub label: &'static str,
    pub checked: bool,
}

pub fn tool_label(name: &str) -> &'static str {
    match name {
        clients::TOOL_WEB_SEARCH => "web_search（通常検索・lite）",
        clients::TOOL_WEB_SEARCH_FRESH => "web_search_fresh（最新情報・auto）",
        clients::TOOL_WEB_RESEARCH => "web_research（調査・deep。高価なので必要なときだけ）",
        clients::TOOL_WEB_FETCH => "web_fetch（URL本文の取得）",
        _ => "",
    }
}

fn tool_options(enabled: &[String]) -> Vec<ToolOption> {
    ALL_TOOLS
        .iter()
        .map(|t| ToolOption {
            name: t,
            label: tool_label(t),
            checked: enabled.iter().any(|e| e == t),
        })
        .collect()
}

pub struct ClientView {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub tools: String,
    pub token_hint: String,
    pub month_cost: String,
    pub month_jpy: String,
    pub month_count: String,
    pub month_rejected: String,
    pub limits: String,
    pub last_used: String,
}

#[derive(Template)]
#[template(path = "clients.html")]
struct ListPage {
    layout: Layout,
    clients: Vec<ClientView>,
    new_tools: Vec<ToolOption>,
    new_name: String,
}

#[derive(Template)]
#[template(path = "client_edit.html")]
struct EditPage {
    layout: Layout,
    id: i64,
    name: String,
    enabled: bool,
    token_hint: String,
    created_at: String,
    last_used: String,
    tools: Vec<ToolOption>,
    monthly: String,
    daily: String,
    rpm: String,
    deep: String,
    warn: String,
    meters: Vec<Meter>,
}

#[derive(Template)]
#[template(path = "token.html")]
struct TokenPage {
    layout: Layout,
    name: String,
    token: String,
    id: i64,
}

fn limits_summary(c: &Client) -> String {
    let mut parts = vec![];
    if let Some(v) = c.limit_monthly_micros {
        parts.push(format!("月 {}", usd(v)));
    }
    if let Some(v) = c.limit_daily_micros {
        parts.push(format!("日 {}", usd(v)));
    }
    if let Some(v) = c.limit_rpm {
        parts.push(format!("{v}回/分"));
    }
    if let Some(v) = c.limit_deep_daily {
        parts.push(format!("Deep {v}回/日"));
    }
    if parts.is_empty() {
        "全体のリミットのみ".into()
    } else {
        parts.join(" / ")
    }
}

async fn list_page(
    state: &AppState,
    session: &AdminSession,
    flash: Option<&str>,
    error: Option<String>,
    new_name: String,
) -> WebResult {
    let now = state.clock.now();
    let (list, usage, fx, tz) = state
        .db
        .call(move |c| {
            let g = GlobalLimits::load(c)?;
            let p = g.periods(now);
            let usage: HashMap<i64, Totals> =
                stats::by_client(c, &day_str(p.month_start), &day_str(p.next_month_start))?;
            Ok((
                clients::list(c)?,
                usage,
                get_setting::<f64>(c, "fx_jpy_per_usd")?.unwrap_or(150.0),
                g.tz,
            ))
        })
        .await?;
    let mut layout = Layout::new(state, Some(session), "クライアント", "clients")
        .await?
        .flash(flash);
    layout.error = error;
    let views = list
        .iter()
        .map(|c| {
            let u = usage.get(&c.id).cloned().unwrap_or_default();
            ClientView {
                id: c.id,
                name: c.name.clone(),
                enabled: c.enabled,
                tools: c.tools.join(", "),
                token_hint: c.token_hint.clone(),
                month_cost: usd(u.cost_micros),
                month_jpy: jpy(u.cost_micros, fx),
                month_count: group(u.request_count),
                month_rejected: group(u.rejected_count),
                limits: limits_summary(c),
                last_used: c
                    .last_used_at
                    .as_deref()
                    .map(|t| local_time(t, tz))
                    .unwrap_or_else(|| "-".into()),
            }
        })
        .collect();
    let defaults: Vec<String> = DEFAULT_TOOLS.iter().map(|s| s.to_string()).collect();
    render(&ListPage {
        layout,
        clients: views,
        new_tools: tool_options(&defaults),
        new_name,
    })
}

pub async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> WebResult {
    list_page(&state, &session, q.ok_code(), None, String::new()).await
}

fn validate_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err("名前は1〜64文字で指定してください。".into());
    }
    Ok(name.to_string())
}

fn selected_tools(form: &Posted) -> Vec<String> {
    let chosen = form.all("tools");
    ALL_TOOLS
        .iter()
        .filter(|t| chosen.iter().any(|c| c == *t))
        .map(|t| t.to_string())
        .collect()
}

pub async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    form: Posted,
) -> WebResult {
    let name = match validate_name(form.get("name")) {
        Ok(n) => n,
        Err(e) => {
            return list_page(
                &state,
                &session,
                None,
                Some(e),
                form.get("name").to_string(),
            )
            .await;
        }
    };
    let tools = selected_tools(&form);
    let issued = auth::issue_token();
    let (hash, hint) = (issued.hash.clone(), issued.hint.clone());
    let now = state.clock.now().to_rfc3339();
    let n = name.clone();
    let created = state
        .db
        .call(move |c| {
            if clients::get_by_name(c, &n)?.is_some() {
                return Ok(None);
            }
            let t: Vec<&str> = tools.iter().map(String::as_str).collect();
            Ok(Some(clients::create(c, &n, &hash, &hint, &t, &now)?))
        })
        .await?;
    let Some(created) = created else {
        return list_page(
            &state,
            &session,
            None,
            Some(format!(
                "「{name}」という名前のクライアントは既にあります。"
            )),
            name,
        )
        .await;
    };
    tracing::info!(client = %created.name, "client created from WebUI");
    let layout = Layout::new(&state, Some(&session), "トークン発行", "clients").await?;
    render(&TokenPage {
        layout,
        name: created.name,
        token: issued.token,
        id: created.id,
    })
}

async fn load(state: &AppState, id: i64) -> Result<Option<Client>, super::WebError> {
    Ok(state.db.call(move |c| clients::get(c, id)).await?)
}

async fn edit_page(
    state: &AppState,
    session: &AdminSession,
    c: Client,
    flash: Option<&str>,
    error: Option<String>,
) -> WebResult {
    let now = state.clock.now();
    let id = c.id;
    let (g, month, today, fx) = state
        .db
        .call(move |db| {
            let g = GlobalLimits::load(db)?;
            let p = g.periods(now);
            let month = stats::totals(
                db,
                &day_str(p.month_start),
                &day_str(p.next_month_start),
                Some(id),
            )?;
            let today = stats::totals(db, &day_str(p.today), &day_str(p.tomorrow), Some(id))?;
            Ok((
                g,
                month,
                today,
                get_setting::<f64>(db, "fx_jpy_per_usd")?.unwrap_or(150.0),
            ))
        })
        .await?;
    let warn = c.warn_pct.unwrap_or(g.warn_pct);
    let mut meters = vec![];
    if let Some(l) = c.limit_monthly_micros {
        meters.push(meter("月次予算", month.cost_micros, l, warn, fx, true));
    }
    if let Some(l) = c.limit_daily_micros {
        meters.push(meter("日次予算", today.cost_micros, l, warn, fx, true));
    }
    if let Some(l) = c.limit_deep_daily {
        meters.push(meter(
            "Deep検索（本日）",
            today.research_count,
            l,
            warn,
            fx,
            false,
        ));
    }
    let mut layout = Layout::new(
        state,
        Some(session),
        &format!("クライアント: {}", c.name),
        "clients",
    )
    .await?
    .flash(flash);
    layout.error = error;
    render(&EditPage {
        layout,
        id: c.id,
        name: c.name.clone(),
        enabled: c.enabled,
        token_hint: c.token_hint.clone(),
        created_at: local_time(&c.created_at, g.tz),
        last_used: c
            .last_used_at
            .as_deref()
            .map(|t| local_time(t, g.tz))
            .unwrap_or_else(|| "-".into()),
        tools: tool_options(&c.tools),
        monthly: usd_input(c.limit_monthly_micros),
        daily: usd_input(c.limit_daily_micros),
        rpm: opt_int(c.limit_rpm),
        deep: opt_int(c.limit_deep_daily),
        warn: opt_int(c.warn_pct),
        meters,
    })
}

pub async fn edit(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Query(q): Query<FlashQuery>,
) -> WebResult {
    match load(&state, id).await? {
        Some(c) => edit_page(&state, &session, c, q.ok_code(), None).await,
        None => Ok(StatusCode::NOT_FOUND.into_response()),
    }
}

fn parse_limits(form: &Posted) -> Result<ClientLimits, String> {
    Ok(ClientLimits {
        monthly_micros: parse_usd(form.get("monthly"))?,
        daily_micros: parse_usd(form.get("daily"))?,
        rpm: parse_int(form.get("rpm"), "分あたりリクエスト数", 1, 100_000)?,
        deep_daily: parse_int(form.get("deep"), "Deep検索の日次回数", 0, 100_000)?,
        warn_pct: parse_int(form.get("warn"), "警告しきい値", 1, 100)?,
    })
}

pub async fn update(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    form: Posted,
) -> WebResult {
    let Some(current) = load(&state, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let name = match validate_name(form.get("name")) {
        Ok(n) => n,
        Err(e) => return edit_page(&state, &session, current, None, Some(e)).await,
    };
    let limits = match parse_limits(&form) {
        Ok(l) => l,
        Err(e) => return edit_page(&state, &session, current, None, Some(e)).await,
    };
    let tools = selected_tools(&form);
    let n = name.clone();
    let renamed = state
        .db
        .call(move |c| {
            if let Some(other) = clients::get_by_name(c, &n)?
                && other.id != id
            {
                return Ok(false);
            }
            let tx = c.transaction()?;
            clients::rename(&tx, id, &n)?;
            clients::set_tools(&tx, id, &tools)?;
            clients::set_limits(&tx, id, &limits)?;
            tx.commit()?;
            Ok(true)
        })
        .await?;
    if !renamed {
        return edit_page(
            &state,
            &session,
            current,
            None,
            Some(format!(
                "「{name}」という名前のクライアントは既にあります。"
            )),
        )
        .await;
    }
    Ok(redirect_with(&format!("/clients/{id}"), "saved"))
}

/// 一時停止 / 再開（次のツール呼び出しから即座に反映される）
pub async fn toggle(State(state): State<AppState>, Path(id): Path<i64>, form: Posted) -> WebResult {
    let enable = form.get("enable") == "1";
    let found = state
        .db
        .call(move |c| {
            if clients::get(c, id)?.is_none() {
                return Ok(false);
            }
            clients::set_enabled(c, id, enable)?;
            Ok(true)
        })
        .await?;
    if !found {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let back = if form.get("back") == "list" {
        "/clients".to_string()
    } else {
        format!("/clients/{id}")
    };
    Ok(redirect_with(
        &back,
        if enable { "resumed" } else { "paused" },
    ))
}

pub async fn rotate(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    _form: Posted,
) -> WebResult {
    let Some(c) = load(&state, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let issued = auth::issue_token();
    let (hash, hint) = (issued.hash.clone(), issued.hint.clone());
    state
        .db
        .call(move |db| clients::set_token(db, id, &hash, &hint))
        .await?;
    tracing::info!(client = %c.name, "client token rotated from WebUI");
    let layout = Layout::new(&state, Some(&session), "トークン再発行", "clients").await?;
    render(&TokenPage {
        layout,
        name: c.name,
        token: issued.token,
        id,
    })
}

pub async fn delete(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    _form: Posted,
) -> WebResult {
    state.db.call(move |c| clients::delete(c, id)).await?;
    tracing::info!(client_id = id, "client deleted from WebUI");
    Ok(redirect_with("/clients", "deleted"))
}
