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
