//! 検索履歴: 一覧（クライアント・期間・状態・ツール・検索タイプ・キーワードで絞り込み）と詳細

use std::collections::HashMap;

use askama::Template;
use axum::Extension;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use chrono::{NaiveDate, TimeZone};
use serde::Deserialize;

use super::dashboard::client_label;
use super::fmt::{group, local_time, usd};
use super::session::AdminSession;
use super::{Layout, WebResult, render};
use crate::app::AppState;
use crate::db::clients;
use crate::db::history::{self, HistoryFilter, RequestRow};
use crate::usage::GlobalLimits;

const PAGE_SIZE: i64 = 50;

#[derive(Debug, Default, Deserialize)]
pub struct HistoryQuery {
    #[serde(default)]
    client: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    tool: String,
    #[serde(default)]
    search_type: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: Option<i64>,
}

pub struct Opt {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

pub struct RowView {
    pub id: i64,
    pub time: String,
    pub client: String,
    pub tool: String,
    pub search_type: String,
    pub reroute: String,
    pub query: String,
    pub status: String,
    pub status_label: &'static str,
    pub reason: String,
    pub cost: String,
    pub estimated: bool,
    pub latency: String,
    pub results: String,
}

#[derive(Template)]
#[template(path = "history.html")]
struct ListPage {
    layout: Layout,
    rows: Vec<RowView>,
    total: String,
    clients: Vec<Opt>,
    statuses: Vec<Opt>,
    tools: Vec<Opt>,
    search_types: Vec<Opt>,
    from: String,
    to: String,
    q: String,
    prev: Option<String>,
    next: Option<String>,
    page_label: String,
}

pub struct Field {
    pub label: &'static str,
    pub value: String,
}

pub struct Link {
    pub title: String,
    pub url: String,
    /// http(s) のときだけリンクにする（javascript: などを踏ませない）
    pub href: String,
    pub error: String,
}

#[derive(Template)]
#[template(path = "history_detail.html")]
struct DetailPage {
    layout: Layout,
    fields: Vec<Field>,
    retry_of: Option<i64>,
    retries: Vec<i64>,
    results: Vec<Link>,
    args: String,
    warnings: String,
    notices: String,
    body: String,
}

pub fn status_label(s: &str) -> &'static str {
    match s {
        history::STATUS_OK => "成功",
        history::STATUS_PROVIDER_ERROR => "プロバイダエラー",
        history::STATUS_LIMIT_REJECTED => "リミット拒否",
        history::STATUS_AUTH_ERROR => "認証エラー",
        history::STATUS_INVALID_REQUEST => "引数エラー",
        _ => "不明",
    }
}

fn reroute_label(r: Option<&str>) -> &'static str {
    match r {
        Some("pre") => "事前振替",
        Some("post") => "事後振替",
        _ => "",
    }
}

fn opts(values: Vec<String>, selected: &str, label: impl Fn(&str) -> String) -> Vec<Opt> {
    values
        .into_iter()
        .map(|v| Opt {
            label: label(&v),
            selected: v == selected,
            value: v,
        })
        .collect()
}

/// 期間（設定タイムゾーンの日付）を UTC の RFC3339 に変換する。to はその日の終わりまで含める
fn day_bound(s: &str, tz: chrono_tz::Tz, end: bool) -> Option<String> {
    let d = NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()?;
    let d = if end { d.succ_opt()? } else { d };
    let local = tz
        .from_local_datetime(&d.and_hms_opt(0, 0, 0)?)
        .earliest()?;
    Some(local.with_timezone(&chrono::Utc).to_rfc3339())
}

fn non_empty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn pretty(json: &str) -> String {
    serde_json::from_str::<serde_json::Value>(json)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or_else(|_| json.to_string())
}

fn truncate(s: &str, n: usize) -> String {
    crate::providers::truncate_chars(s, n)
}

pub async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(q): Query<HistoryQuery>,
    RawQuery(raw): RawQuery,
) -> WebResult {
    let page = q.page.unwrap_or(1).max(1);
    let tz = state.db.call(|c| Ok(GlobalLimits::load(c)?.tz)).await?;
    let filter = HistoryFilter {
        client_id: q.client.trim().parse().ok(),
        from: day_bound(&q.from, tz, false),
        to: day_bound(&q.to, tz, true),
        status: non_empty(&q.status),
        tool: non_empty(&q.tool),
        search_type: non_empty(&q.search_type),
        keyword: non_empty(&q.q),
    };
    let f = filter.clone();
    let (rows, total, client_list, tools, types) = state
        .db
        .call(move |c| {
            let (rows, total) = history::search(c, &f, PAGE_SIZE, (page - 1) * PAGE_SIZE)?;
            Ok((
                rows,
                total,
                clients::list(c)?,
                history::distinct_values(c, "tool")?,
                history::distinct_values(c, "search_type")?,
            ))
        })
        .await?;
    let names: HashMap<i64, String> = client_list.iter().map(|c| (c.id, c.name.clone())).collect();

    let views = rows
        .iter()
        .map(|r| RowView {
            id: r.id,
            time: local_time(&r.ts, tz),
            client: match (r.client_id, &r.client_name) {
                (Some(id), _) => client_label(id, &names),
                (None, Some(n)) => n.clone(),
                (None, None) => "-".into(),
            },
            tool: r.tool.clone(),
            search_type: r.search_type.clone().unwrap_or_default(),
            reroute: reroute_label(r.reroute.as_deref()).into(),
            query: truncate(r.query.as_deref().unwrap_or(""), 80),
            status: r.status.clone(),
            status_label: status_label(&r.status),
            reason: truncate(r.reason.as_deref().unwrap_or(""), 80),
            cost: usd(r.actual_micros),
            estimated: r.cost_is_estimate,
            latency: r.latency_ms.map(|l| format!("{l} ms")).unwrap_or_default(),
            results: r.result_count.map(|n| n.to_string()).unwrap_or_default(),
        })
        .collect();

    // ページ送りのリンク（ほかの絞り込み条件は保つ）
    let base: Vec<(String, String)> =
        url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
            .into_owned()
            .filter(|(k, _)| k != "page")
            .collect();
    let link = |p: i64| {
        let mut s = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in &base {
            s.append_pair(k, v);
        }
        s.append_pair("page", &p.to_string());
        format!("/history?{}", s.finish())
    };
    let pages = ((total + PAGE_SIZE - 1) / PAGE_SIZE).max(1);

    let mut client_opts: Vec<Opt> = client_list
        .iter()
        .map(|c| Opt {
            value: c.id.to_string(),
            label: c.name.clone(),
            selected: q.client.trim() == c.id.to_string(),
        })
        .collect();
    client_opts.sort_by(|a, b| a.label.cmp(&b.label));
    let statuses = [
        history::STATUS_OK,
        history::STATUS_PROVIDER_ERROR,
        history::STATUS_LIMIT_REJECTED,
        history::STATUS_AUTH_ERROR,
        history::STATUS_INVALID_REQUEST,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let layout = Layout::new(&state, Some(&session), "履歴", "history").await?;
    render(&ListPage {
        layout,
        rows: views,
        total: group(total),
        clients: client_opts,
        statuses: opts(statuses, q.status.trim(), |s| status_label(s).to_string()),
        tools: opts(tools, q.tool.trim(), |s| s.to_string()),
        search_types: opts(types, q.search_type.trim(), |s| s.to_string()),
        from: q.from.trim().to_string(),
        to: q.to.trim().to_string(),
        q: q.q.clone(),
        prev: (page > 1).then(|| link(page - 1)),
        next: (page < pages).then(|| link(page + 1)),
        page_label: format!("{page} / {pages} ページ"),
    })
}

fn fields(r: &RequestRow, tz: chrono_tz::Tz, client: String) -> Vec<Field> {
    let f = |label, value: String| Field { label, value };
    let o = |v: &Option<String>| v.clone().unwrap_or_default();
    vec![
        f("日時", local_time(&r.ts, tz)),
        f("クライアント", client),
        f(
            "MCPクライアント",
            match (&r.mcp_client_name, &r.mcp_client_version) {
                (Some(n), Some(v)) => format!("{n} {v}"),
                (Some(n), None) => n.clone(),
                _ => String::new(),
            },
        ),
        f("プロバイダ", o(&r.provider_id)),
        f("ツール", r.tool.clone()),
        f("検索タイプ", o(&r.search_type)),
        f(
            "振り替え",
            match r.reroute.as_deref() {
                Some(k) => format!(
                    "{}（理由: {}）",
                    reroute_label(Some(k)),
                    o(&r.reroute_reason)
                ),
                None => "なし".into(),
            },
        ),
        f("クエリ / URL", o(&r.query)),
        f("状態", status_label(&r.status).into()),
        f("理由", o(&r.reason)),
        f(
            "HTTPステータス",
            r.http_status.map(|s| s.to_string()).unwrap_or_default(),
        ),
        f("エラータグ", o(&r.error_tag)),
        f("見積もりコスト", usd(r.estimated_micros)),
        f(
            "実コスト",
            format!(
                "{}{}",
                usd(r.actual_micros),
                if r.cost_is_estimate {
                    "（推定課金）"
                } else {
                    ""
                }
            ),
        ),
        f(
            "応答時間",
            r.latency_ms.map(|l| format!("{l} ms")).unwrap_or_default(),
        ),
        f(
            "結果の件数",
            r.result_count.map(|n| n.to_string()).unwrap_or_default(),
        ),
    ]
}

pub async fn detail(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
) -> WebResult {
    let found = state
        .db
        .call(move |c| {
            let Some(r) = history::get(c, id)? else {
                return Ok(None);
            };
            let names: HashMap<i64, String> = clients::list(c)?
                .into_iter()
                .map(|cl| (cl.id, cl.name))
                .collect();
            Ok(Some((
                r,
                history::retries_of(c, id)?,
                names,
                GlobalLimits::load(c)?.tz,
            )))
        })
        .await?;
    let Some((r, retries, names, tz)) = found else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let client = match (r.client_id, &r.client_name) {
        (Some(id), _) => client_label(id, &names),
        (None, Some(n)) => n.clone(),
        _ => "-".into(),
    };
    let results = r
        .results_json
        .as_deref()
        .and_then(|j| serde_json::from_str::<Vec<serde_json::Value>>(j).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|v| {
            let url = v["url"].as_str().unwrap_or("").to_string();
            let href = if url.starts_with("https://") || url.starts_with("http://") {
                url.clone()
            } else {
                String::new()
            };
            Link {
                title: v["title"].as_str().unwrap_or("").to_string(),
                url,
                href,
                error: v["error"].as_str().unwrap_or("").to_string(),
            }
        })
        .collect();
    let layout = Layout::new(&state, Some(&session), &format!("履歴 #{id}"), "history").await?;
    render(&DetailPage {
        layout,
        fields: fields(&r, tz, client),
        retry_of: r.retry_of,
        retries,
        results,
        args: pretty(&r.args_json),
        warnings: r.warnings_json.as_deref().map(pretty).unwrap_or_default(),
        notices: r.notices_json.as_deref().map(pretty).unwrap_or_default(),
        body: r.response_body.as_deref().map(pretty).unwrap_or_default(),
    })
}
