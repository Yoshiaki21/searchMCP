//! providers / price_items / settings の読み出し

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::de::DeserializeOwned;

use crate::providers::{PriceItem, PriceTable, ProviderConfig};

#[derive(Debug, Clone)]
pub struct ProviderRow {
    pub id: String,
    pub api_key: Option<String>,
    pub bill_unknown_errors: bool,
    pub monthly_budget_micros: Option<i64>,
    pub config: ProviderConfig,
}

pub fn load_provider(conn: &Connection, id: &str) -> Result<Option<ProviderRow>> {
    let row = conn
        .query_row(
            "SELECT id, api_key, bill_unknown_errors, monthly_budget_micros, config
             FROM providers WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((id, api_key, bill_unknown_errors, monthly_budget_micros, config)) = row else {
        return Ok(None);
    };
    let config: ProviderConfig = serde_json::from_str(&config).unwrap_or_default();
    Ok(Some(ProviderRow {
        id,
        api_key: api_key.filter(|k| !k.is_empty()),
        bill_unknown_errors,
        monthly_budget_micros,
        config,
    }))
}

pub fn load_prices(conn: &Connection, provider_id: &str) -> Result<PriceTable> {
    let mut stmt = conn.prepare(
        "SELECT item, per_units, price_micros, currency, included_results
         FROM price_items WHERE provider_id = ?1",
    )?;
    let items = stmt
        .query_map([provider_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                PriceItem {
                    per_units: r.get(1)?,
                    price_micros: r.get(2)?,
                    currency: r.get(3)?,
                    included_results: r.get(4)?,
                },
            ))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(PriceTable::new(items))
}

/// settings の値を読む。キーがない・型が合わない場合は None
pub fn get_setting<T: DeserializeOwned>(conn: &Connection, key: &str) -> Result<Option<T>> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(raw.and_then(|s| serde_json::from_str::<Option<T>>(&s).ok().flatten()))
}

pub fn set_setting(conn: &Connection, key: &str, value: &serde_json::Value) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value.to_string()],
    )?;
    Ok(())
}
