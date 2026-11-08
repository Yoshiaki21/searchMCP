//! 使用量の計測とリミット判定（指示書 7章）。
//!
//! 仮押さえ方式: 「確定済み＋仮押さえ中＋今回の見積もり」が上限以内なら仮押さえを記録する。
//! 判定と記録は1回の `Db::call` の中で行う。DB接続は1本を Mutex で守っているので、
//! この区間は全リクエストで直列化され、並行リクエストでも上限を超えない。
//! 分あたりの回数はメモリ上で数える（同じ区間内でロックする）。
//!
//! 使用量管理層はプロバイダ固有の検索タイプ名を解釈しない。Deep回数は「検索モード Research か」で数える。

pub mod period;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, params};

use crate::clock::Clock;
use crate::db::Db;
use crate::db::clients::Client;
use crate::db::providers::get_setting;
use period::{Periods, day_str, parse_tz, periods};

/// グローバルのリミット設定（settings テーブル）
#[derive(Debug, Clone)]
pub struct GlobalLimits {
    pub tz: chrono_tz::Tz,
    pub monthly_reset_day: u32,
    pub monthly_micros: Option<i64>,
    pub daily_micros: Option<i64>,
    pub rpm: Option<i64>,
    pub deep_daily: Option<i64>,
    pub warn_pct: i64,
}

impl GlobalLimits {
    pub fn load(c: &Connection) -> Result<Self> {
        Ok(Self {
            tz: parse_tz(&get_setting::<String>(c, "tz")?.unwrap_or_default()),
            monthly_reset_day: get_setting::<u32>(c, "monthly_reset_day")?.unwrap_or(1),
            monthly_micros: get_setting(c, "limit_monthly_micros")?,
            daily_micros: get_setting(c, "limit_daily_micros")?,
            rpm: get_setting(c, "limit_rpm")?,
            deep_daily: get_setting(c, "limit_deep_daily")?,
            warn_pct: get_setting::<i64>(c, "warn_pct")?.unwrap_or(80),
        })
    }

    pub fn periods(&self, now: DateTime<Utc>) -> Periods {
        periods(now, self.tz, self.monthly_reset_day)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Global,
    Client,
    Provider,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Client => "client",
            Scope::Provider => "provider",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitKind {
    Monthly { resets_on: NaiveDate },
    Daily { resets_on: NaiveDate },
    PerMinute { retry_after_secs: u64 },
    DeepDaily { resets_on: NaiveDate },
}

/// リミットによる拒否
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitRejection {
    pub kind: LimitKind,
    pub scope: Scope,
    pub limit: i64,
    pub used: i64,
}

impl LimitRejection {
    /// 履歴に残す理由（日本語、管理者向け）
    pub fn reason(&self) -> String {
        let scope = match self.scope {
            Scope::Global => "全体",
            Scope::Client => "クライアント",
            Scope::Provider => "プロバイダ",
        };
        match &self.kind {
            LimitKind::Monthly { .. } => format!(
                "{scope}の月次予算超過（使用 {} / 上限 {} マイクロドル）",
                self.used, self.limit
            ),
            LimitKind::Daily { .. } => format!(
                "{scope}の日次予算超過（使用 {} / 上限 {} マイクロドル）",
                self.used, self.limit
            ),
            LimitKind::PerMinute { .. } => {
                format!("{scope}の分あたり上限（{}回/分）に到達", self.limit)
            }
            LimitKind::DeepDaily { .. } => {
                format!("{scope}のDeep検索の日次回数上限（{}回）に到達", self.limit)
            }
        }
    }

    /// LLM向けのメッセージ（再試行しても無駄であることが伝わるように）
    pub fn llm_message(&self, web_search_available: bool) -> String {
        match &self.kind {
            LimitKind::Monthly { resets_on } => format!(
                "The monthly web search budget has been reached. Web search is unavailable until the next reset on {resets_on}. Do not retry; answer with the information you already have."
            ),
            LimitKind::Daily { .. } => "The daily web search budget has been reached. Web search is unavailable until tomorrow. Do not retry; answer with the information you already have.".to_string(),
            LimitKind::PerMinute { retry_after_secs } => format!(
                "Web search is being called too frequently. It is unavailable for the next {retry_after_secs} seconds. Do not retry before then."
            ),
            LimitKind::DeepDaily { .. } => {
                if web_search_available {
                    "The daily limit for in-depth research searches (web_research) has been reached. Use web_search instead.".to_string()
                } else {
                    "The daily limit for in-depth research searches (web_research) has been reached. Do not retry; answer with the information you already have.".to_string()
                }
            }
        }
    }
}

/// 仮押さえの依頼
#[derive(Debug, Clone)]
pub struct ReserveRequest<'a> {
    pub client: &'a Client,
    pub provider_id: &'a str,
    pub provider_monthly_micros: Option<i64>,
    pub search_type: &'a str,
    pub is_research: bool,
    pub amount_micros: i64,
    /// 分あたりの回数に数えるか（事後の振り替えによる再送は数えない）
    pub count_rate: bool,
}

/// 記録済みの仮押さえ。commit か release のどちらかで必ず消す
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reservation {
    pub id: i64,
    pub client_id: i64,
    pub provider_id: String,
    pub search_type: String,
    pub is_research: bool,
    pub amount_micros: i64,
}

/// 確定後に警告しきい値を超えていたもの
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarnCrossing {
    pub scope: Scope,
    pub monthly: bool,
    pub period_start: NaiveDate,
    pub used: i64,
    pub limit: i64,
    pub pct: i64,
}

#[derive(Default)]
struct RateState {
    global: VecDeque<DateTime<Utc>>,
    clients: HashMap<i64, VecDeque<DateTime<Utc>>>,
}

fn prune(q: &mut VecDeque<DateTime<Utc>>, now: DateTime<Utc>) {
    let cutoff = now - chrono::Duration::seconds(60);
    while q.front().is_some_and(|t| *t <= cutoff) {
        q.pop_front();
    }
}

fn retry_after(q: &VecDeque<DateTime<Utc>>, now: DateTime<Utc>) -> u64 {
    q.front()
        .map(|t| {
            (*t + chrono::Duration::seconds(60) - now)
                .num_seconds()
                .max(1) as u64
        })
        .unwrap_or(1)
}

#[derive(Clone)]
pub struct Ledger {
    db: Db,
    clock: Arc<dyn Clock>,
    rate: Arc<Mutex<RateState>>,
}

/// 期間内の使用額（確定済み＋仮押さえ中）
fn spend(
    c: &Connection,
    from: &str,
    to: &str,
    client_id: Option<i64>,
    provider_id: Option<&str>,
) -> rusqlite::Result<i64> {
    let confirmed: i64 = c.query_row(
        "SELECT COALESCE(SUM(cost_micros), 0) FROM usage_daily
         WHERE day >= ?1 AND day < ?2
           AND (?3 IS NULL OR client_id = ?3) AND (?4 IS NULL OR provider_id = ?4)",
        params![from, to, client_id, provider_id],
        |r| r.get(0),
    )?;
    let reserved: i64 = c.query_row(
        "SELECT COALESCE(SUM(amount_micros), 0) FROM reservations
         WHERE (?1 IS NULL OR client_id = ?1) AND (?2 IS NULL OR provider_id = ?2)",
        params![client_id, provider_id],
        |r| r.get(0),
    )?;
    Ok(confirmed + reserved)
}

fn confirmed_spend(
    c: &Connection,
    from: &str,
    to: &str,
    client_id: Option<i64>,
) -> rusqlite::Result<i64> {
    c.query_row(
        "SELECT COALESCE(SUM(cost_micros), 0) FROM usage_daily
         WHERE day >= ?1 AND day < ?2 AND (?3 IS NULL OR client_id = ?3)",
        params![from, to, client_id],
        |r| r.get(0),
    )
}

/// 今日のDeep回数（確定済み＋仮押さえ中）
fn research_count(c: &Connection, day: &str, client_id: Option<i64>) -> rusqlite::Result<i64> {
    let confirmed: i64 = c.query_row(
        "SELECT COALESCE(SUM(research_count), 0) FROM usage_daily
         WHERE day = ?1 AND (?2 IS NULL OR client_id = ?2)",
        params![day, client_id],
        |r| r.get(0),
    )?;
    let reserved: i64 = c.query_row(
        "SELECT COUNT(*) FROM reservations WHERE is_research = 1 AND (?1 IS NULL OR client_id = ?1)",
        params![client_id],
        |r| r.get(0),
    )?;
    Ok(confirmed + reserved)
}

fn over(limit: Option<i64>, used_plus_new: i64) -> Option<i64> {
    limit.filter(|l| used_plus_new > *l)
}

impl Ledger {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            clock,
            rate: Arc::new(Mutex::new(RateState::default())),
        }
    }

    pub async fn reserve(
        &self,
        r: ReserveRequest<'_>,
    ) -> Result<Result<Reservation, LimitRejection>> {
        let now = self.clock.now();
        let client = r.client.clone();
        let provider_id = r.provider_id.to_string();
        let provider_monthly = r.provider_monthly_micros;
        let search_type = r.search_type.to_string();
        let (is_research, amount, count_rate) =
            (r.is_research, r.amount_micros.max(0), r.count_rate);
        let rate = self.rate.clone();
        self.db
            .call(move |c| {
                let g = GlobalLimits::load(c)?;
                let p = g.periods(now);
                let (ms, me) = (day_str(p.month_start), day_str(p.next_month_start));
                let (today, tomorrow) = (day_str(p.today), day_str(p.tomorrow));
                let reject = |kind, scope, limit, used| Ok(Err(LimitRejection { kind, scope, limit, used }));

                // 月次予算（全体・クライアント・プロバイダ）
                let monthly = LimitKind::Monthly { resets_on: p.next_month_start };
                let used = spend(c, &ms, &me, None, None)?;
                if let Some(l) = over(g.monthly_micros, used + amount) {
                    return reject(monthly, Scope::Global, l, used);
                }
                let used_c = spend(c, &ms, &me, Some(client.id), None)?;
                if let Some(l) = over(client.limit_monthly_micros, used_c + amount) {
                    return reject(monthly, Scope::Client, l, used_c);
                }
                let used_p = spend(c, &ms, &me, None, Some(&provider_id))?;
                if let Some(l) = over(provider_monthly, used_p + amount) {
                    return reject(monthly, Scope::Provider, l, used_p);
                }
                // 日次予算
                let daily = LimitKind::Daily { resets_on: p.tomorrow };
                let used = spend(c, &today, &tomorrow, None, None)?;
                if let Some(l) = over(g.daily_micros, used + amount) {
                    return reject(daily, Scope::Global, l, used);
                }
                let used_c = spend(c, &today, &tomorrow, Some(client.id), None)?;
                if let Some(l) = over(client.limit_daily_micros, used_c + amount) {
                    return reject(daily, Scope::Client, l, used_c);
                }
                // Deep検索の日次回数
                if is_research {
                    let deep = LimitKind::DeepDaily { resets_on: p.tomorrow };
                    let n = research_count(c, &today, None)?;
                    if let Some(l) = over(g.deep_daily, n + 1) {
                        return reject(deep, Scope::Global, l, n);
                    }
                    let n_c = research_count(c, &today, Some(client.id))?;
                    if let Some(l) = over(client.limit_deep_daily, n_c + 1) {
                        return reject(deep, Scope::Client, l, n_c);
                    }
                }
                // 分あたりの回数（最後に判定し、通ったら記録する）
                let mut rs = rate.lock().map_err(|_| anyhow::anyhow!("rate mutex poisoned"))?;
                if count_rate {
                    prune(&mut rs.global, now);
                    let cq = rs.clients.entry(client.id).or_default();
                    prune(cq, now);
                    let (cn, cretry) = (cq.len() as i64, retry_after(cq, now));
                    if let Some(l) = over(client.limit_rpm, cn + 1) {
                        return reject(LimitKind::PerMinute { retry_after_secs: cretry }, Scope::Client, l, cn);
                    }
                    let gn = rs.global.len() as i64;
                    if let Some(l) = over(g.rpm, gn + 1) {
                        let retry_after_secs = retry_after(&rs.global, now);
                        return reject(LimitKind::PerMinute { retry_after_secs }, Scope::Global, l, gn);
                    }
                }
                c.execute(
                    "INSERT INTO reservations (client_id, provider_id, search_type, amount_micros, created_at, is_research)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![client.id, provider_id, search_type, amount, now.to_rfc3339(), is_research],
                )?;
                let id = c.last_insert_rowid();
                if count_rate {
                    rs.global.push_back(now);
                    rs.clients.entry(client.id).or_default().push_back(now);
                }
                Ok(Ok(Reservation {
                    id,
                    client_id: client.id,
                    provider_id,
                    search_type,
                    is_research,
                    amount_micros: amount,
                }))
            })
            .await
    }

    /// 実コストで確定し、仮押さえを消す。警告しきい値を超えていればそれを返す
    pub async fn commit(
        &self,
        res: Reservation,
        amount_micros: i64,
        client: &Client,
    ) -> Result<Vec<WarnCrossing>> {
        let now = self.clock.now();
        let client = client.clone();
        let amount = amount_micros.max(0);
        self.db
            .call(move |c| {
                let g = GlobalLimits::load(c)?;
                let p = g.periods(now);
                let tx = c.transaction()?;
                tx.execute("DELETE FROM reservations WHERE id = ?1", [res.id])?;
                tx.execute(
                    "INSERT INTO usage_daily (day, client_id, provider_id, search_type, request_count, cost_micros, research_count)
                     VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6)
                     ON CONFLICT(day, client_id, provider_id, search_type) DO UPDATE SET
                       request_count = request_count + 1,
                       cost_micros = cost_micros + excluded.cost_micros,
                       research_count = research_count + excluded.research_count",
                    params![day_str(p.today), res.client_id, res.provider_id, res.search_type, amount, res.is_research as i64],
                )?;
                tx.commit()?;
                let (ms, me) = (day_str(p.month_start), day_str(p.next_month_start));
                let (today, tomorrow) = (day_str(p.today), day_str(p.tomorrow));
                let client_pct = client.warn_pct.unwrap_or(g.warn_pct);
                let checks = [
                    (Scope::Global, true, g.monthly_micros, g.warn_pct, None, p.month_start, &ms, &me),
                    (Scope::Global, false, g.daily_micros, g.warn_pct, None, p.today, &today, &tomorrow),
                    (Scope::Client, true, client.limit_monthly_micros, client_pct, Some(client.id), p.month_start, &ms, &me),
                    (Scope::Client, false, client.limit_daily_micros, client_pct, Some(client.id), p.today, &today, &tomorrow),
                ];
                let mut out = vec![];
                for (scope, monthly, limit, pct, cid, start, from, to) in checks {
                    let Some(limit) = limit.filter(|l| *l > 0) else { continue };
                    let used = confirmed_spend(c, from, to, cid)?;
                    if pct > 0 && used * 100 >= limit * pct {
                        out.push(WarnCrossing { scope, monthly, period_start: start, used, limit, pct });
                    }
                }
                Ok(out)
            })
            .await
    }

    /// 課金されないので仮押さえを消すだけ
    pub async fn release(&self, res: Reservation) -> Result<()> {
        self.db
            .call(move |c| {
                c.execute("DELETE FROM reservations WHERE id = ?1", [res.id])?;
                Ok(())
            })
            .await
    }

    /// リミットで拒否したことを日次集計に残す
    pub async fn record_rejection(
        &self,
        client_id: i64,
        provider_id: &str,
        search_type: &str,
    ) -> Result<()> {
        let now = self.clock.now();
        let (provider_id, search_type) = (provider_id.to_string(), search_type.to_string());
        self.db
            .call(move |c| {
                let g = GlobalLimits::load(c)?;
                let day = day_str(g.periods(now).today);
                c.execute(
                    "INSERT INTO usage_daily (day, client_id, provider_id, search_type, rejected_count)
                     VALUES (?1, ?2, ?3, ?4, 1)
                     ON CONFLICT(day, client_id, provider_id, search_type) DO UPDATE SET
                       rejected_count = rejected_count + 1",
                    params![day, client_id, provider_id, search_type],
                )?;
                Ok(())
            })
            .await
    }
}
