//! 既定値の投入。起動のたびに `INSERT OR IGNORE` で流すので、WebUIで変更した値は上書きしない。
//! 新しい設定キーを足したときも、既存のDBに既定値が自動で入る。
//! プロバイダ固有の既定値（設定・単価表）は各プロバイダの実装が持つ（`providers::all_defaults`）。

use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::providers;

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

pub fn seed(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    for (key, value) in default_settings() {
        tx.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, value.to_string()],
        )?;
    }
    for p in providers::all_defaults() {
        let config = serde_json::to_value(&p.config)?;
        tx.execute(
            "INSERT OR IGNORE INTO providers (id, config) VALUES (?1, ?2)",
            params![p.id, config.to_string()],
        )?;
        merge_missing_config_keys(&tx, p.id, &config)?;
        for (item, per_units, price, currency, included) in &p.prices {
            tx.execute(
                "INSERT OR IGNORE INTO price_items
                   (provider_id, item, per_units, price_micros, currency, included_results)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![p.id, item, per_units, price, currency, included],
            )?;
        }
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
