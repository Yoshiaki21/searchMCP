//! 検索履歴（requests テーブル）。リクエスト1件につき1行。リミットで拒否したものも記録する

use anyhow::Result;
use rusqlite::{Connection, params};

/// 状態
pub const STATUS_OK: &str = "ok";
pub const STATUS_PROVIDER_ERROR: &str = "provider_error";
pub const STATUS_LIMIT_REJECTED: &str = "limit_rejected";
pub const STATUS_AUTH_ERROR: &str = "auth_error";
/// 引数の誤りでプロバイダを呼ばなかったもの
pub const STATUS_INVALID_REQUEST: &str = "invalid_request";

#[derive(Debug, Clone, Default)]
pub struct NewRequest {
    pub ts: String,
    pub client_id: Option<i64>,
    pub client_name: Option<String>,
    pub mcp_client_name: Option<String>,
    pub mcp_client_version: Option<String>,
    pub provider_id: Option<String>,
    pub tool: String,
    pub search_type: Option<String>,
    pub reroute: Option<String>,
    pub reroute_reason: Option<String>,
    pub retry_of: Option<i64>,
    pub query: Option<String>,
    pub args_json: String,
    pub status: String,
    pub reason: Option<String>,
    pub http_status: Option<u16>,
    pub error_tag: Option<String>,
    pub estimated_micros: i64,
    pub actual_micros: i64,
    pub cost_is_estimate: bool,
    pub latency_ms: Option<i64>,
    pub result_count: Option<i64>,
    pub results_json: Option<String>,
    pub warnings_json: Option<String>,
    pub notices_json: Option<String>,
    pub response_body: Option<String>,
}

pub fn insert(c: &Connection, r: &NewRequest) -> Result<i64> {
    c.execute(
        "INSERT INTO requests (ts, client_id, client_name, mcp_client_name, mcp_client_version,
           provider_id, tool, search_type, reroute, reroute_reason, retry_of, query, args_json,
           status, reason, http_status, error_tag, estimated_micros, actual_micros, cost_is_estimate,
           latency_ms, result_count, results_json, warnings_json, notices_json, response_body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
           ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
        params![
            r.ts,
            r.client_id,
            r.client_name,
            r.mcp_client_name,
            r.mcp_client_version,
            r.provider_id,
            r.tool,
            r.search_type,
            r.reroute,
            r.reroute_reason,
            r.retry_of,
            r.query,
            r.args_json,
            r.status,
            r.reason,
            r.http_status,
            r.error_tag,
            r.estimated_micros,
            r.actual_micros,
            r.cost_is_estimate,
            r.latency_ms,
            r.result_count,
            r.results_json,
            r.warnings_json,
            r.notices_json,
            r.response_body,
        ],
    )?;
    Ok(c.last_insert_rowid())
}

/// 保持期間を過ぎた履歴とイベントを消す。日次集計（usage_daily）は消さない
pub fn purge_older_than(c: &Connection, cutoff_rfc3339: &str) -> Result<(usize, usize)> {
    let r = c.execute("DELETE FROM requests WHERE ts < ?1", [cutoff_rfc3339])?;
    let e = c.execute("DELETE FROM events WHERE last_ts < ?1", [cutoff_rfc3339])?;
    Ok((r, e))
}

/// 履歴一覧の絞り込み条件
#[derive(Debug, Clone, Default)]
pub struct HistoryFilter {
    pub client_id: Option<i64>,
    /// UTC の RFC3339。ts >= from
    pub from: Option<String>,
    /// UTC の RFC3339。ts < to
    pub to: Option<String>,
    pub status: Option<String>,
    pub tool: Option<String>,
    pub search_type: Option<String>,
    /// クエリ・理由・結果のURL/タイトルの部分一致
    pub keyword: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RequestRow {
    pub id: i64,
    pub ts: String,
    pub client_id: Option<i64>,
    pub client_name: Option<String>,
    pub mcp_client_name: Option<String>,
    pub mcp_client_version: Option<String>,
    pub provider_id: Option<String>,
    pub tool: String,
    pub search_type: Option<String>,
    pub reroute: Option<String>,
    pub reroute_reason: Option<String>,
    pub retry_of: Option<i64>,
    pub query: Option<String>,
    pub args_json: String,
    pub status: String,
    pub reason: Option<String>,
    pub http_status: Option<i64>,
    pub error_tag: Option<String>,
    pub estimated_micros: i64,
    pub actual_micros: i64,
    pub cost_is_estimate: bool,
    pub latency_ms: Option<i64>,
    pub result_count: Option<i64>,
    pub results_json: Option<String>,
    pub warnings_json: Option<String>,
    pub notices_json: Option<String>,
    pub response_body: Option<String>,
}

const ROW_COLUMNS: &str = "id, ts, client_id, client_name, mcp_client_name, mcp_client_version,
    provider_id, tool, search_type, reroute, reroute_reason, retry_of, query, args_json, status,
    reason, http_status, error_tag, estimated_micros, actual_micros, cost_is_estimate, latency_ms,
    result_count, results_json, warnings_json, notices_json, response_body";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RequestRow> {
    Ok(RequestRow {
        id: r.get(0)?,
        ts: r.get(1)?,
        client_id: r.get(2)?,
        client_name: r.get(3)?,
        mcp_client_name: r.get(4)?,
        mcp_client_version: r.get(5)?,
        provider_id: r.get(6)?,
        tool: r.get(7)?,
        search_type: r.get(8)?,
        reroute: r.get(9)?,
        reroute_reason: r.get(10)?,
        retry_of: r.get(11)?,
        query: r.get(12)?,
        args_json: r.get(13)?,
        status: r.get(14)?,
        reason: r.get(15)?,
        http_status: r.get(16)?,
        error_tag: r.get(17)?,
        estimated_micros: r.get(18)?,
        actual_micros: r.get(19)?,
        cost_is_estimate: r.get(20)?,
        latency_ms: r.get(21)?,
        result_count: r.get(22)?,
        results_json: r.get(23)?,
        warnings_json: r.get(24)?,
        notices_json: r.get(25)?,
        response_body: r.get(26)?,
    })
}

fn where_clause(f: &HistoryFilter) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let mut conds: Vec<&str> = vec![];
    let mut vals: Vec<Value> = vec![];
    if let Some(v) = f.client_id {
        conds.push("client_id = ?");
        vals.push(Value::Integer(v));
    }
    if let Some(v) = &f.from {
        conds.push("ts >= ?");
        vals.push(Value::Text(v.clone()));
    }
    if let Some(v) = &f.to {
        conds.push("ts < ?");
        vals.push(Value::Text(v.clone()));
    }
    if let Some(v) = &f.status {
        conds.push("status = ?");
        vals.push(Value::Text(v.clone()));
    }
    if let Some(v) = &f.tool {
        conds.push("tool = ?");
        vals.push(Value::Text(v.clone()));
    }
    if let Some(v) = &f.search_type {
        conds.push("search_type = ?");
        vals.push(Value::Text(v.clone()));
    }
    if let Some(v) = &f.keyword {
        conds.push(
            "(instr(lower(COALESCE(query,'')), lower(?)) > 0
              OR instr(lower(COALESCE(reason,'')), lower(?)) > 0
              OR instr(lower(COALESCE(results_json,'')), lower(?)) > 0)",
        );
        for _ in 0..3 {
            vals.push(Value::Text(v.clone()));
        }
    }
    let sql = if conds.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conds.join(" AND "))
    };
    (sql, vals)
}

/// 新しい順に1ページ分と、条件に合う総件数
pub fn search(
    c: &Connection,
    f: &HistoryFilter,
    limit: i64,
    offset: i64,
) -> Result<(Vec<RequestRow>, i64)> {
    let (w, vals) = where_clause(f);
    let total: i64 = c.query_row(
        &format!("SELECT COUNT(*) FROM requests {w}"),
        rusqlite::params_from_iter(vals.iter()),
        |r| r.get(0),
    )?;
    let mut all = vals;
    all.push(rusqlite::types::Value::Integer(limit));
    all.push(rusqlite::types::Value::Integer(offset));
    let mut stmt = c.prepare(&format!(
        "SELECT {ROW_COLUMNS} FROM requests {w} ORDER BY id DESC LIMIT ? OFFSET ?"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(all.iter()), row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok((rows, total))
}

pub fn get(c: &Connection, id: i64) -> Result<Option<RequestRow>> {
    use rusqlite::OptionalExtension;
    Ok(c.query_row(
        &format!("SELECT {ROW_COLUMNS} FROM requests WHERE id = ?1"),
        [id],
        row,
    )
    .optional()?)
}

/// この行を再送元とする行（事後の振り替えの再送）
pub fn retries_of(c: &Connection, id: i64) -> Result<Vec<i64>> {
    let mut stmt = c.prepare("SELECT id FROM requests WHERE retry_of = ?1 ORDER BY id")?;
    Ok(stmt
        .query_map([id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?)
}

/// 絞り込みの選択肢に使う、記録済みの値
pub fn distinct_values(c: &Connection, column: &str) -> Result<Vec<String>> {
    let column = match column {
        "tool" | "search_type" | "status" => column,
        _ => anyhow::bail!("unsupported column {column}"),
    };
    let mut stmt = c.prepare(&format!(
        "SELECT DISTINCT {column} FROM requests WHERE {column} IS NOT NULL ORDER BY {column}"
    ))?;
    Ok(stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?)
}
