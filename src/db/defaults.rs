//! 既定値の投入。起動のたびに `INSERT OR IGNORE` で流すので、WebUIで変更した値は上書きしない。
//! 新しい設定キーを足したときも、既存のDBに既定値が自動で入る。

use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

/// グローバル設定の既定値（指示書 7.1, 7.3, 8, 9章）
pub fn default_settings() -> Vec<(&'static str, Value)> {
    vec![
        ("tz", json!("Asia/Tokyo")),
        ("monthly_reset_day", json!(1)),
        ("fx_jpy_per_usd", json!(150.0)),
        ("limit_monthly_micros", json!(10_000_000)),
        ("limit_daily_micros", Value::Null),
        ("limit_rpm", Value::Null),
        ("limit_deep_daily", json!(20)),
        ("warn_pct", json!(80)),
        ("allow_url_token", json!(false)),
        ("history_retention_days", json!(90)),
        ("store_response_body", json!(false)),
        ("emergency_stop", json!(false)),
    ]
}

/// Exa のプロバイダ設定の既定値（指示書 6章, 11章）
pub fn default_exa_config() -> Value {
    json!({
        "base_url": "https://api.exa.ai",
        "default_results": 5,
        "max_results": 10,
        "max_chars_per_result": 2000,
        "request_timeout_secs": 30,
        "fresh_max_age_hours": 24,
        "research_timeout_secs": 60,
        "research_max_additional_queries": 3,
        "fetch_max_urls": 5,
        "fetch_default_chars": 3000,
        "fetch_max_chars": 10000
    })
}

/// Exa の単価表の既定値（指示書 5.2節、2026-11-08 に公式料金ページで確認）。
/// (item, per_units, price_micros, included_results)
pub const EXA_PRICES: &[(&str, i64, i64, Option<i64>)] = &[
    ("search_lite", 1000, 4_000_000, Some(10)),
    ("search_auto", 1000, 7_000_000, Some(10)),
    ("search_deep", 1000, 12_000_000, Some(10)),
    ("extra_result", 1000, 1_000_000, None),
    ("summary", 1000, 1_000_000, None),
    ("contents_page", 1000, 1_000_000, None),
];

pub fn seed(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    for (key, value) in default_settings() {
        tx.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, value.to_string()],
        )?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO providers (id, config) VALUES ('exa', ?1)",
        params![default_exa_config().to_string()],
    )?;
    merge_missing_config_keys(&tx, "exa", &default_exa_config())?;
    for (item, per_units, price, included) in EXA_PRICES {
        tx.execute(
            "INSERT OR IGNORE INTO price_items
               (provider_id, item, per_units, price_micros, currency, included_results)
             VALUES ('exa', ?1, ?2, ?3, 'USD', ?4)",
            params![item, per_units, price, included],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// 既存のプロバイダ設定JSONに、後から追加された既定キーだけを足す
fn merge_missing_config_keys(conn: &Connection, provider: &str, defaults: &Value) -> Result<()> {
    let raw: String = conn.query_row(
        "SELECT config FROM providers WHERE id = ?1",
        [provider],
        |r| r.get(0),
    )?;
    let mut current: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    let (Some(cur), Some(def)) = (current.as_object_mut(), defaults.as_object()) else {
        return Ok(());
    };
    let mut changed = false;
    for (k, v) in def {
        if !cur.contains_key(k) {
            cur.insert(k.clone(), v.clone());
            changed = true;
        }
    }
    if changed {
        conn.execute(
            "UPDATE providers SET config = ?1 WHERE id = ?2",
            params![current.to_string(), provider],
        )?;
    }
    Ok(())
}
