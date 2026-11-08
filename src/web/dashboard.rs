//! ダッシュボード: 当月・当日の使用額と回数、予算の進捗、検索タイプ別・クライアント別の内訳、日別の推移、直近のイベント

use std::collections::HashMap;

use askama::Template;
use axum::Extension;
use axum::extract::{Query, State};
use chrono::Days;

use super::fmt::{group, jpy, local_time, usd};
use super::session::AdminSession;
use super::{Layout, Posted, WebResult, redirect_with, render};
use crate::app::AppState;
use crate::db::clients;
use crate::db::providers::{get_setting, set_setting};
use crate::db::stats::{self, Totals};
use crate::usage::GlobalLimits;
use crate::usage::period::day_str;

pub struct Summary {
    pub cost: String,
    pub cost_jpy: String,
    pub count: String,
    pub rejected: String,
}

fn summary(t: &Totals, fx: f64) -> Summary {
    Summary {
        cost: usd(t.cost_micros),
        cost_jpy: jpy(t.cost_micros, fx),
        count: group(t.request_count),
        rejected: group(t.rejected_count),
    }
}

/// 予算の進捗バー（<meter> で表示する）
pub struct Meter {
    pub label: String,
    pub used: String,
    pub limit: String,
    /// 表示用（10%未満は小数1桁）
    pub pct_label: String,
    pub value: i64,
    pub max: i64,
    pub high: i64,
    pub warn: bool,
}

pub fn meter(label: &str, used: i64, limit: i64, warn_pct: i64, fx: f64, money: bool) -> Meter {
    let pct = if limit > 0 { used * 100 / limit } else { 0 };
    let fmt = |v: i64| {
        if money {
            format!("{}（{}）", usd(v), jpy(v, fx))
        } else {
            format!("{}回", group(v))
        }
    };
    Meter {
        label: label.to_string(),
        used: fmt(used),
        limit: fmt(limit),
        pct_label: pct_label(used, limit),
        value: used.min(limit.max(1)),
        max: limit.max(1),
        high: limit * warn_pct / 100,
        warn: pct >= warn_pct,
    }
}

fn pct_label(used: i64, limit: i64) -> String {
    if limit <= 0 {
        return "-".into();
    }
    let p = used as f64 * 100.0 / limit as f64;
    if p < 10.0 {
        format!("{p:.1}%")
    } else {
        format!("{}%", p.floor() as i64)
    }
}

pub struct Row {
    pub name: String,
    pub count: String,
    pub cost: String,
    pub cost_jpy: String,
    pub rejected: String,
    pub research: String,
}

fn row(name: String, t: &Totals, fx: f64) -> Row {
    Row {
        name,
        count: group(t.request_count),
        cost: usd(t.cost_micros),
        cost_jpy: jpy(t.cost_micros, fx),
        rejected: group(t.rejected_count),
        research: group(t.research_count),
    }
}

pub struct Bar {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
    pub title: String,
}

pub struct Tick {
    pub x: i64,
    pub label: String,
}

pub struct EventView {
    pub time: String,
    pub kind: &'static str,
    pub severity: String,
    pub message: String,
    pub count: i64,
}

pub fn event_label(kind: &str) -> &'static str {
    match kind {
        "warn_threshold" => "警告しきい値",
        "limit_exceeded" => "リミット超過",
        "runaway" => "暴走検知",
        "deep_limit" => "Deep回数上限",
        "reroute_post" => "振り替え",
        "provider_warning" => "プロバイダ警告",
        _ => "その他",
    }
}

#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardPage {
    layout: Layout,
    period: String,
    today_label: String,
    month: Summary,
    today: Summary,
    meters: Vec<Meter>,
    reserved: i64,
    types: Vec<Row>,
    clients: Vec<Row>,
    bars: Vec<Bar>,
    ticks: Vec<Tick>,
    chart_max: String,
    events: Vec<EventView>,
}

pub const CHART_W: i64 = 720;
pub const CHART_H: i64 = 160;

/// クライアントIDの表示名（削除済み・接続テストを含む）
pub fn client_label(id: i64, names: &HashMap<i64, String>) -> String {
    match names.get(&id) {
        Some(n) => n.clone(),
        None if id == 0 => "(接続テスト)".to_string(),
        None => format!("(削除済み #{id})"),
    }
}

#[derive(serde::Deserialize, Default)]
pub struct FlashQuery {
    ok: Option<String>,
    pwerr: Option<String>,
}

impl FlashQuery {
    pub fn ok_code(&self) -> Option<&str> {
        self.ok.as_deref()
    }

    /// パスワード変更のエラー（コード → メッセージ）
    pub fn password_error(&self) -> Option<String> {
        self.pwerr.as_deref().map(|c| match c {
            "current" => "現在のパスワードが違います。".to_string(),
            "short" => format!(
                "新しいパスワードは{}文字以上にしてください。",
                super::session::MIN_PASSWORD_CHARS
            ),
            "mismatch" => "確認用のパスワードが一致しません。".to_string(),
            _ => "パスワードを変更できませんでした。".to_string(),
        })
    }
}

pub async fn page(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> WebResult {
    let now = state.clock.now();
    let layout = Layout::new(&state, Some(&session), "ダッシュボード", "dashboard")
        .await?
        .flash(q.ok_code());
    let data = state
        .db
        .call(move |c| {
            let g = GlobalLimits::load(c)?;
            let p = g.periods(now);
            let (ms, me) = (day_str(p.month_start), day_str(p.next_month_start));
            let (td, tm) = (day_str(p.today), day_str(p.tomorrow));
            let fx = get_setting::<f64>(c, "fx_jpy_per_usd")?.unwrap_or(150.0);
            let month = stats::totals(c, &ms, &me, None)?;
            let today = stats::totals(c, &td, &tm, None)?;
            let types = stats::by_search_type(c, &ms, &me)?;
            let by_client = stats::by_client(c, &ms, &me)?;
            let daily = stats::daily(c, &ms, &tm)?;
            let events = stats::recent_events(c, 20)?;
            let names: HashMap<i64, String> = clients::list(c)?
                .into_iter()
                .map(|cl| (cl.id, cl.name))
                .collect();
            let reserved: i64 =
                c.query_row("SELECT COUNT(*) FROM reservations", [], |r| r.get(0))?;
            Ok((
                g, p, fx, month, today, types, by_client, daily, events, names, reserved,
            ))
        })
        .await?;
    let (g, p, fx, month, today, types, by_client, daily, events, names, reserved) = data;

    let mut meters = vec![];
    if let Some(l) = g.monthly_micros {
        meters.push(meter(
            "月次予算（全体）",
            month.cost_micros,
            l,
            g.warn_pct,
            fx,
            true,
        ));
    }
    if let Some(l) = g.daily_micros {
        meters.push(meter(
            "日次予算（全体）",
            today.cost_micros,
            l,
            g.warn_pct,
            fx,
            true,
        ));
    }
    if let Some(l) = g.deep_daily {
        meters.push(meter(
            "Deep検索（本日・全体）",
            today.research_count,
            l,
            g.warn_pct,
            fx,
            false,
        ));
    }

    let mut client_rows: Vec<(i64, Totals)> = by_client.into_iter().collect();
    client_rows.sort_by(|a, b| b.1.cost_micros.cmp(&a.1.cost_micros).then(a.0.cmp(&b.0)));

    // 日別の推移（当月の期間の初日〜今日）
    let mut days = vec![];
    let mut d = p.month_start;
    while d <= p.today {
        days.push(d);
        d = d + Days::new(1);
    }
    let max = days
        .iter()
        .filter_map(|d| daily.get(&day_str(*d)).map(|t| t.cost_micros))
        .max()
        .unwrap_or(0)
        .max(1);
    let slot = (CHART_W / (days.len() as i64).max(1)).max(1);
    let mut bars = vec![];
    let mut ticks = vec![];
    for (i, day) in days.iter().enumerate() {
        let t = daily.get(&day_str(*day)).cloned().unwrap_or_default();
        let h = t.cost_micros * (CHART_H - 20) / max;
        let x = i as i64 * slot;
        bars.push(Bar {
            x: x + 1,
            y: CHART_H - 20 - h,
            w: (slot - 2).max(1),
            h,
            title: format!(
                "{}: {}（{}回、拒否{}回）",
                day.format("%m/%d"),
                usd(t.cost_micros),
                t.request_count,
                t.rejected_count
            ),
        });
        if i == 0 || i == days.len() - 1 || i % 7 == 0 {
            ticks.push(Tick {
                x: x + slot / 2,
                label: day.format("%m/%d").to_string(),
            });
        }
    }

    render(&DashboardPage {
        layout,
        period: format!(
            "{} 〜 {}（次のリセット: {}）",
            p.month_start,
            p.next_month_start - Days::new(1),
            p.next_month_start
        ),
        today_label: p.today.to_string(),
        month: summary(&month, fx),
        today: summary(&today, fx),
        meters,
        reserved,
        types: types.iter().map(|(n, t)| row(n.clone(), t, fx)).collect(),
        clients: client_rows
            .iter()
            .map(|(id, t)| row(client_label(*id, &names), t, fx))
            .collect(),
        bars,
        ticks,
        chart_max: usd(max),
        events: events
            .into_iter()
            .map(|e| EventView {
                time: local_time(&e.last_ts, g.tz),
                kind: event_label(&e.kind),
                severity: e.severity,
                message: e.message,
                count: e.count,
            })
            .collect(),
    })
}

/// 緊急停止ボタン（全クライアントの検索を止める / 解除する）
pub async fn emergency(State(state): State<AppState>, form: Posted) -> WebResult {
    let stop = form.get("stop") == "1";
    state
        .db
        .call(move |c| set_setting(c, "emergency_stop", &serde_json::json!(stop)))
        .await?;
    tracing::warn!(stop, "emergency stop toggled from WebUI");
    Ok(redirect_with(
        "/",
        if stop { "stopped" } else { "released" },
    ))
}
