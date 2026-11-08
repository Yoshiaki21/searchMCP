//! ダッシュボード・クライアント一覧用の集計（usage_daily と events）

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{Connection, params};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Totals {
    pub cost_micros: i64,
    pub request_count: i64,
    pub rejected_count: i64,
    pub research_count: i64,
}

/// 期間 [from, to) の合計（client_id を指定すればそのクライアントだけ）
pub fn totals(c: &Connection, from: &str, to: &str, client_id: Option<i64>) -> Result<Totals> {
    Ok(c.query_row(
        "SELECT COALESCE(SUM(cost_micros),0), COALESCE(SUM(request_count),0),
                COALESCE(SUM(rejected_count),0), COALESCE(SUM(research_count),0)
         FROM usage_daily WHERE day >= ?1 AND day < ?2 AND (?3 IS NULL OR client_id = ?3)",
        params![from, to, client_id],
        |r| {
            Ok(Totals {
                cost_micros: r.get(0)?,
                request_count: r.get(1)?,
                rejected_count: r.get(2)?,
                research_count: r.get(3)?,
            })
        },
    )?)
}

/// 検索タイプ別の内訳
pub fn by_search_type(c: &Connection, from: &str, to: &str) -> Result<Vec<(String, Totals)>> {
    let mut stmt = c.prepare(
        "SELECT search_type, SUM(cost_micros), SUM(request_count), SUM(rejected_count), SUM(research_count)
         FROM usage_daily WHERE day >= ?1 AND day < ?2
         GROUP BY search_type ORDER BY SUM(cost_micros) DESC, search_type",
    )?;
    let rows = stmt
        .query_map(params![from, to], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Totals {
                    cost_micros: r.get(1)?,
                    request_count: r.get(2)?,
                    rejected_count: r.get(3)?,
                    research_count: r.get(4)?,
                },
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// クライアント別の内訳（client_id → 合計）。削除済みのクライアントも含む
pub fn by_client(c: &Connection, from: &str, to: &str) -> Result<HashMap<i64, Totals>> {
    let mut stmt = c.prepare(
        "SELECT client_id, SUM(cost_micros), SUM(request_count), SUM(rejected_count), SUM(research_count)
         FROM usage_daily WHERE day >= ?1 AND day < ?2 GROUP BY client_id",
    )?;
    let rows = stmt
        .query_map(params![from, to], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                Totals {
                    cost_micros: r.get(1)?,
                    request_count: r.get(2)?,
                    rejected_count: r.get(3)?,
                    research_count: r.get(4)?,
                },
            ))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(rows)
}

/// 日別の推移（day → 合計）
pub fn daily(c: &Connection, from: &str, to: &str) -> Result<HashMap<String, Totals>> {
    let mut stmt = c.prepare(
        "SELECT day, SUM(cost_micros), SUM(request_count), SUM(rejected_count), SUM(research_count)
         FROM usage_daily WHERE day >= ?1 AND day < ?2 GROUP BY day",
    )?;
    let rows = stmt
        .query_map(params![from, to], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Totals {
                    cost_micros: r.get(1)?,
                    request_count: r.get(2)?,
                    rejected_count: r.get(3)?,
                    research_count: r.get(4)?,
                },
            ))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(rows)
}

#[derive(Debug, Clone)]
pub struct EventRow {
    pub id: i64,
    pub first_ts: String,
    pub last_ts: String,
    pub kind: String,
    pub severity: String,
    pub client_id: Option<i64>,
    pub message: String,
    pub count: i64,
}

pub fn recent_events(c: &Connection, limit: i64) -> Result<Vec<EventRow>> {
    let mut stmt = c.prepare(
        "SELECT id, first_ts, last_ts, kind, severity, client_id, message, count
         FROM events ORDER BY last_ts DESC, id DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit], |r| {
            Ok(EventRow {
                id: r.get(0)?,
                first_ts: r.get(1)?,
                last_ts: r.get(2)?,
                kind: r.get(3)?,
                severity: r.get(4)?,
                client_id: r.get(5)?,
                message: r.get(6)?,
                count: r.get(7)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
