//! リミット（全体のリミット・リセット日・タイムゾーン・為替レートなど）、パスワード変更、プロバイダ設定

use askama::Template;
use axum::Extension;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Redirect};
use serde_json::{Value, json};

use super::dashboard::FlashQuery;
use super::fmt::{opt_int, parse_int, parse_usd, usd, usd_input};
use super::session::{self, AdminSession, MIN_PASSWORD_CHARS};
use super::{Layout, Posted, WebResult, redirect_with, render};
use crate::app::AppState;
use crate::db::providers::{get_setting, load_prices, load_provider, set_setting};
use crate::providers::ProviderConfig;

// ---- リミット ----

#[derive(Template)]
#[template(path = "limits.html")]
struct LimitsPage {
    layout: Layout,
    monthly: String,
    daily: String,
    rpm: String,
    deep: String,
    warn: String,
    reset_day: String,
    tz: String,
    fx: String,
    retention: String,
    store_body: bool,
    url_token: bool,
}

/// 入力値（エラー時に入力を保ったまま再表示するため、文字列で持つ）
struct LimitsInput {
    monthly: String,
    daily: String,
    rpm: String,
    deep: String,
    warn: String,
    reset_day: String,
    tz: String,
    fx: String,
    retention: String,
    store_body: bool,
    url_token: bool,
}

async fn limits_render(
    state: &AppState,
    session: &AdminSession,
    input: LimitsInput,
    flash: Option<&str>,
    error: Option<String>,
) -> WebResult {
    let mut layout = Layout::new(state, Some(session), "リミット", "limits")
        .await?
        .flash(flash);
    layout.error = error;
    render(&LimitsPage {
        layout,
        monthly: input.monthly,
        daily: input.daily,
        rpm: input.rpm,
        deep: input.deep,
        warn: input.warn,
        reset_day: input.reset_day,
        tz: input.tz,
        fx: input.fx,
        retention: input.retention,
        store_body: input.store_body,
        url_token: input.url_token,
    })
}

pub async fn limits_page(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> WebResult {
    let input = state
        .db
        .call(|c| {
            Ok(LimitsInput {
                monthly: usd_input(get_setting(c, "limit_monthly_micros")?),
                daily: usd_input(get_setting(c, "limit_daily_micros")?),
                rpm: opt_int(get_setting(c, "limit_rpm")?),
                deep: opt_int(get_setting(c, "limit_deep_daily")?),
                warn: opt_int(get_setting(c, "warn_pct")?),
                reset_day: opt_int(get_setting(c, "monthly_reset_day")?),
                tz: get_setting::<String>(c, "tz")?.unwrap_or_default(),
                fx: get_setting::<f64>(c, "fx_jpy_per_usd")?
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                retention: opt_int(get_setting(c, "history_retention_days")?),
                store_body: get_setting::<bool>(c, "store_response_body")?.unwrap_or(false),
                url_token: get_setting::<bool>(c, "allow_url_token")?.unwrap_or(false),
            })
        })
        .await?;
    limits_render(&state, &session, input, q.ok_code(), q.password_error()).await
}

fn parse_limits(f: &Posted) -> Result<Vec<(&'static str, Value)>, String> {
    let tz = f.get("tz").trim().to_string();
    if tz.parse::<chrono_tz::Tz>().is_err() {
        return Err(format!(
            "タイムゾーン「{tz}」が分かりません（例: Asia/Tokyo）。"
        ));
    }
    let fx: f64 = f
        .get("fx")
        .trim()
        .parse()
        .ok()
        .filter(|v: &f64| v.is_finite() && *v > 0.0)
        .ok_or("為替レートは正の数で指定してください。")?;
    let required = |v: Option<i64>, label: &str| v.ok_or(format!("{label}を入力してください。"));
    Ok(vec![
        ("limit_monthly_micros", json!(parse_usd(f.get("monthly"))?)),
        ("limit_daily_micros", json!(parse_usd(f.get("daily"))?)),
        (
            "limit_rpm",
            json!(parse_int(f.get("rpm"), "分あたりリクエスト数", 1, 100_000)?),
        ),
        (
            "limit_deep_daily",
            json!(parse_int(f.get("deep"), "Deep検索の日次回数", 0, 100_000)?),
        ),
        (
            "warn_pct",
            json!(required(
                parse_int(f.get("warn"), "警告しきい値", 1, 100)?,
                "警告しきい値"
            )?),
        ),
        (
            "monthly_reset_day",
            json!(required(
                parse_int(f.get("reset_day"), "月次のリセット日", 1, 31)?,
                "月次のリセット日"
            )?),
        ),
        ("tz", json!(tz)),
        ("fx_jpy_per_usd", json!(fx)),
        (
            "history_retention_days",
            json!(required(
                parse_int(f.get("retention"), "履歴の保持日数", 1, 36_500)?,
                "履歴の保持日数"
            )?),
        ),
        ("store_response_body", json!(f.checked("store_body"))),
        ("allow_url_token", json!(f.checked("url_token"))),
    ])
}

pub async fn limits_save(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    form: Posted,
) -> WebResult {
    match parse_limits(&form) {
        Ok(values) => {
            state
                .db
                .call(move |c| {
                    let tx = c.transaction()?;
                    for (k, v) in &values {
                        set_setting(&tx, k, v)?;
                    }
                    tx.commit()?;
                    Ok(())
                })
                .await?;
            Ok(redirect_with("/limits", "saved"))
        }
        Err(e) => {
            let input = LimitsInput {
                monthly: form.get("monthly").into(),
                daily: form.get("daily").into(),
                rpm: form.get("rpm").into(),
                deep: form.get("deep").into(),
                warn: form.get("warn").into(),
                reset_day: form.get("reset_day").into(),
                tz: form.get("tz").into(),
                fx: form.get("fx").into(),
                retention: form.get("retention").into(),
                store_body: form.checked("store_body"),
                url_token: form.checked("url_token"),
            };
            limits_render(&state, &session, input, None, Some(e)).await
        }
    }
}

/// パスワード変更。成功したら全セッションを無効にしてログインし直してもらう
pub async fn password_change(State(state): State<AppState>, form: Posted) -> WebResult {
    let back =
        |code: &str| Ok(Redirect::to(&format!("/limits?pwerr={code}#password")).into_response());
    let Some(hash) = session::admin_password_hash(&state.db).await? else {
        return Ok(Redirect::to("/setup").into_response());
    };
    let current = form.get("current").to_string();
    let ok = tokio::task::spawn_blocking(move || session::verify_password(&current, &hash)).await?;
    if !ok {
        return back("current");
    }
    let new = form.get("new");
    if new.chars().count() < MIN_PASSWORD_CHARS {
        return back("short");
    }
    if new != form.get("confirm") {
        return back("mismatch");
    }
    session::set_admin_password(&state.db, new).await?;
    session::delete_all_sessions(&state.db).await?;
    tracing::info!("admin password changed");
    Ok((
        [(header::SET_COOKIE, session::clear_cookie_header())],
        Redirect::to("/login?ok=password"),
    )
        .into_response())
}

// ---- プロバイダ ----

pub struct PriceView {
    pub item: String,
    pub per_units: i64,
    pub price: String,
    pub price_label: String,
    pub included: String,
}

pub struct ProviderView {
    pub id: String,
    pub key_status: String,
    pub env_override: bool,
    pub env_name: String,
    pub bill_unknown: bool,
    pub budget: String,
    pub cfg: ProviderConfig,
    pub max_additional: u32,
    pub prices: Vec<PriceView>,
}

#[derive(Template)]
#[template(path = "providers.html")]
struct ProvidersPage {
    layout: Layout,
    providers: Vec<ProviderView>,
    test_result: Option<String>,
}

fn key_hint(k: &str) -> String {
    let n = k.chars().count();
    if n <= 4 {
        "登録済み".into()
    } else {
        format!(
            "登録済み（末尾 …{}）",
            k.chars().skip(n - 4).collect::<String>()
        )
    }
}

async fn providers_render(
    state: &AppState,
    session: &AdminSession,
    flash: Option<&str>,
    error: Option<String>,
    test_result: Option<String>,
) -> WebResult {
    let mut views = vec![];
    let mut ids: Vec<&'static str> = state.service.providers.keys().copied().collect();
    ids.sort();
    for id in ids {
        let p = state.service.providers[id].clone();
        let (row, prices) = state
            .db
            .call(move |c| Ok((load_provider(c, id)?, load_prices(c, id)?)))
            .await?;
        let Some(row) = row else { continue };
        let mut items: Vec<_> = prices
            .items()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        views.push(ProviderView {
            id: id.to_string(),
            key_status: row
                .api_key
                .as_deref()
                .map(key_hint)
                .unwrap_or_else(|| "未登録".into()),
            env_override: state.service.has_api_key_override(id),
            env_name: p.api_key_env().to_string(),
            bill_unknown: row.bill_unknown_errors,
            budget: usd_input(row.monthly_budget_micros),
            max_additional: p.capabilities().max_additional_queries,
            cfg: row.config,
            prices: items
                .into_iter()
                .map(|(item, v)| PriceView {
                    price_label: format!("{} 単位あたり {}", v.per_units, usd(v.price_micros)),
                    price: usd_input(Some(v.price_micros)),
                    included: opt_int(v.included_results),
                    per_units: v.per_units,
                    item,
                })
                .collect(),
        });
    }
    let mut layout = Layout::new(state, Some(session), "プロバイダ", "providers")
        .await?
        .flash(flash);
    layout.error = error;
    render(&ProvidersPage {
        layout,
        providers: views,
        test_result,
    })
}

pub async fn providers_page(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(q): Query<FlashQuery>,
) -> WebResult {
    providers_render(&state, &session, q.ok_code(), None, None).await
}

fn num<T: std::str::FromStr>(
    f: &Posted,
    key: &str,
    label: &str,
    min: i64,
    max: i64,
) -> Result<T, String> {
    let v =
        parse_int(f.get(key), label, min, max)?.ok_or(format!("{label}を入力してください。"))?;
    v.to_string()
        .parse::<T>()
        .map_err(|_| format!("{label}の値が不正です。"))
}

pub async fn providers_save(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    form: Posted,
) -> WebResult {
    let id = form.get("provider").to_string();
    let Some(provider) = state.service.providers.get(id.as_str()).cloned() else {
        return providers_render(
            &state,
            &session,
            None,
            Some("不明なプロバイダです。".into()),
            None,
        )
        .await;
    };
    let max_additional = provider.capabilities().max_additional_queries;
    let parsed: Result<_, String> = (|| {
        let base_url = form
            .get("base_url")
            .trim()
            .trim_end_matches('/')
            .to_string();
        match url::Url::parse(&base_url) {
            Ok(u) if u.scheme() == "http" || u.scheme() == "https" => {}
            _ => return Err("ベースURLは http(s):// で始まるURLにしてください。".to_string()),
        }
        let cfg = ProviderConfig {
            base_url,
            default_results: num(&form, "default_results", "既定の結果件数", 1, 100)?,
            max_results: num(&form, "max_results", "結果件数の上限", 1, 100)?,
            max_chars_per_result: num(
                &form,
                "max_chars_per_result",
                "1件あたりの文字数上限",
                100,
                100_000,
            )?,
            request_timeout_secs: num(&form, "request_timeout_secs", "通常のタイムアウト", 1, 600)?,
            fresh_max_age_hours: num(
                &form,
                "fresh_max_age_hours",
                "web_search_fresh の max_age_hours 既定値",
                0,
                720,
            )?,
            research_timeout_secs: num(
                &form,
                "research_timeout_secs",
                "web_research のタイムアウト",
                1,
                600,
            )?,
            research_max_additional_queries: num(
                &form,
                "research_max_additional_queries",
                "追加クエリ数の上限",
                0,
                i64::from(max_additional),
            )?,
            fetch_max_urls: num(&form, "fetch_max_urls", "web_fetch のURL数の上限", 1, 100)?,
            fetch_default_chars: num(
                &form,
                "fetch_default_chars",
                "web_fetch の既定の文字数",
                100,
                1_000_000,
            )?,
            fetch_max_chars: num(
                &form,
                "fetch_max_chars",
                "web_fetch の文字数の上限",
                100,
                1_000_000,
            )?,
        };
        if cfg.default_results > cfg.max_results {
            return Err("既定の結果件数は上限以下にしてください。".into());
        }
        if cfg.fetch_default_chars > cfg.fetch_max_chars {
            return Err("web_fetch の既定の文字数は上限以下にしてください。".into());
        }
        let budget = parse_usd(form.get("budget"))?;
        let mut prices = vec![];
        for item in form.all("price_item") {
            let price = parse_usd(form.get(&format!("price_{item}")))?
                .ok_or(format!("{item} の単価を入力してください。"))?;
            let included = parse_int(
                form.get(&format!("included_{item}")),
                "基本料金に含まれる件数",
                0,
                1000,
            )?;
            prices.push((item, price, included));
        }
        Ok((cfg, budget, prices))
    })();
    let (cfg, budget, prices) = match parsed {
        Ok(v) => v,
        Err(e) => return providers_render(&state, &session, None, Some(e), None).await,
    };
    let bill_unknown = form.checked("bill_unknown");
    let new_key = form.get("api_key").trim().to_string();
    let clear_key = form.checked("clear_key");
    state
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            tx.execute(
                "UPDATE providers SET config = ?1, bill_unknown_errors = ?2, monthly_budget_micros = ?3 WHERE id = ?4",
                rusqlite::params![serde_json::to_string(&cfg)?, bill_unknown, budget, id],
            )?;
            if clear_key {
                tx.execute("UPDATE providers SET api_key = NULL WHERE id = ?1", [&id])?;
            } else if !new_key.is_empty() {
                tx.execute("UPDATE providers SET api_key = ?1 WHERE id = ?2", rusqlite::params![new_key, id])?;
            }
            for (item, price, included) in prices {
                tx.execute(
                    "UPDATE price_items SET price_micros = ?1, included_results = ?2 WHERE provider_id = ?3 AND item = ?4",
                    rusqlite::params![price, included, id, item],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
    Ok(redirect_with("/providers", "saved"))
}

/// 接続テスト: 実際に Lite 検索を1回行う（予算・履歴の対象になる）
pub async fn providers_test(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    _form: Posted,
) -> WebResult {
    let msg = match state.service.connection_test().await {
        Ok(m) => format!("成功: {m}"),
        Err(e) => format!("失敗: {}", e.0),
    };
    providers_render(&state, &session, None, None, Some(msg)).await
}
