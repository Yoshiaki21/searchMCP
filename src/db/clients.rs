//! clients テーブル。トークンはハッシュだけを受け取り、平文は扱わない（生成は auth モジュール）

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};

/// クライアントが使えるツール名
pub const TOOL_WEB_SEARCH: &str = "web_search";
pub const TOOL_WEB_SEARCH_FRESH: &str = "web_search_fresh";
pub const TOOL_WEB_RESEARCH: &str = "web_research";
pub const TOOL_WEB_FETCH: &str = "web_fetch";
pub const ALL_TOOLS: &[&str] = &[
    TOOL_WEB_SEARCH,
    TOOL_WEB_SEARCH_FRESH,
    TOOL_WEB_RESEARCH,
    TOOL_WEB_FETCH,
];
/// 既定で公開するツール（web_research は既定で無効）
pub const DEFAULT_TOOLS: &[&str] = &[TOOL_WEB_SEARCH, TOOL_WEB_SEARCH_FRESH, TOOL_WEB_FETCH];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub id: i64,
    pub name: String,
    pub token_hash: Vec<u8>,
    pub token_hint: String,
    pub enabled: bool,
    pub tools: Vec<String>,
    pub limit_monthly_micros: Option<i64>,
    pub limit_daily_micros: Option<i64>,
    pub limit_rpm: Option<i64>,
    pub limit_deep_daily: Option<i64>,
    pub warn_pct: Option<i64>,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

impl Client {
    pub fn tool_enabled(&self, tool: &str) -> bool {
        self.tools.iter().any(|t| t == tool)
    }
}

const COLUMNS: &str = "id, name, token_hash, token_hint, enabled, tools, limit_monthly_micros,
    limit_daily_micros, limit_rpm, limit_deep_daily, warn_pct, created_at, last_used_at";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Client> {
    let tools: String = r.get(5)?;
    Ok(Client {
        id: r.get(0)?,
        name: r.get(1)?,
        token_hash: r.get(2)?,
        token_hint: r.get(3)?,
        enabled: r.get(4)?,
        tools: serde_json::from_str(&tools).unwrap_or_default(),
        limit_monthly_micros: r.get(6)?,
        limit_daily_micros: r.get(7)?,
        limit_rpm: r.get(8)?,
        limit_deep_daily: r.get(9)?,
        warn_pct: r.get(10)?,
        created_at: r.get(11)?,
        last_used_at: r.get(12)?,
    })
}

pub fn create(
    conn: &Connection,
    name: &str,
    token_hash: &[u8],
    token_hint: &str,
    tools: &[&str],
    now: &str,
) -> Result<Client> {
    conn.execute(
        "INSERT INTO clients (name, token_hash, token_hint, tools, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            name,
            token_hash,
            token_hint,
            serde_json::to_string(tools)?,
            now
        ],
    )?;
    let id = conn.last_insert_rowid();
    get(conn, id)?.ok_or_else(|| anyhow::anyhow!("client {id} vanished after insert"))
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Client>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM clients WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?)
}

pub fn get_by_name(conn: &Connection, name: &str) -> Result<Option<Client>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM clients WHERE name = ?1"),
            [name],
            from_row,
        )
        .optional()?)
}

pub fn find_by_token_hash(conn: &Connection, hash: &[u8]) -> Result<Option<Client>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM clients WHERE token_hash = ?1"),
            [hash],
            from_row,
        )
        .optional()?)
}

pub fn list(conn: &Connection) -> Result<Vec<Client>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM clients ORDER BY name"))?;
    Ok(stmt
        .query_map([], from_row)?
        .collect::<Result<Vec<_>, _>>()?)
}

pub fn set_token(conn: &Connection, id: i64, token_hash: &[u8], token_hint: &str) -> Result<()> {
    conn.execute(
        "UPDATE clients SET token_hash = ?1, token_hint = ?2 WHERE id = ?3",
        params![token_hash, token_hint, id],
    )?;
    Ok(())
}

pub fn set_enabled(conn: &Connection, id: i64, enabled: bool) -> Result<()> {
    conn.execute(
        "UPDATE clients SET enabled = ?1 WHERE id = ?2",
        params![enabled, id],
    )?;
    Ok(())
}

pub fn set_tools(conn: &Connection, id: i64, tools: &[String]) -> Result<()> {
    conn.execute(
        "UPDATE clients SET tools = ?1 WHERE id = ?2",
        params![serde_json::to_string(tools)?, id],
    )?;
    Ok(())
}

pub fn touch(conn: &Connection, id: i64, now: &str) -> Result<()> {
    conn.execute(
        "UPDATE clients SET last_used_at = ?1 WHERE id = ?2",
        params![now, id],
    )?;
    Ok(())
}

/// クライアントごとのリミット（None = 未設定）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientLimits {
    pub monthly_micros: Option<i64>,
    pub daily_micros: Option<i64>,
    pub rpm: Option<i64>,
    pub deep_daily: Option<i64>,
    pub warn_pct: Option<i64>,
}

pub fn set_limits(conn: &Connection, id: i64, l: &ClientLimits) -> Result<()> {
    conn.execute(
        "UPDATE clients SET limit_monthly_micros = ?1, limit_daily_micros = ?2, limit_rpm = ?3,
           limit_deep_daily = ?4, warn_pct = ?5 WHERE id = ?6",
        params![
            l.monthly_micros,
            l.daily_micros,
            l.rpm,
            l.deep_daily,
            l.warn_pct,
            id
        ],
    )?;
    Ok(())
}

pub fn rename(conn: &Connection, id: i64, name: &str) -> Result<()> {
    conn.execute(
        "UPDATE clients SET name = ?1 WHERE id = ?2",
        params![name, id],
    )?;
    Ok(())
}

/// 削除する。履歴の client_id は NULL になる（client_name は残る）。日次集計は残す
pub fn delete(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM clients WHERE id = ?1", [id])?;
    Ok(())
}
