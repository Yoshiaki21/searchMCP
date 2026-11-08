//! 通知（指示書 10章）。イベントは必ず `EventHub::emit` を通して発行する。
//! 初期実装は events テーブルに書いて WebUI に表示するだけ。重複の抑制もここで行い、
//! 新しいイベントだけを外部の通知先（将来の Matrix など、`Notifier` の実装）へ転送する。
//! 通知先を足すときは `EventHub::with_sink` で登録するだけで、呼び出し側は変更しない。

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use crate::clock::Clock;
use crate::db::Db;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// 警告しきい値の到達
    WarnThreshold,
    /// リミット超過（予算）
    LimitExceeded,
    /// クライアントの暴走検知（分あたり上限への到達）
    Runaway,
    /// Deep検索の日次回数上限への到達
    DeepLimit,
    /// lite から auto への事後の振り替え
    ReroutePost,
    /// プロバイダからの warnings
    ProviderWarning,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::WarnThreshold => "warn_threshold",
            EventKind::LimitExceeded => "limit_exceeded",
            EventKind::Runaway => "runaway",
            EventKind::DeepLimit => "deep_limit",
            EventKind::ReroutePost => "reroute_post",
            EventKind::ProviderWarning => "provider_warning",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warn,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warn => "warn",
            Severity::Error => "error",
        }
    }
}

/// 重複の抑制方法
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dedupe {
    /// 抑制しない
    None,
    /// 同じキーのイベントが期間内にあれば、そのイベントの回数を増やすだけにする
    Window(chrono::Duration),
    /// 同じキーのイベントが1件でもあれば増やすだけにする（キーに期間を含めて使う）
    Forever,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub kind: EventKind,
    pub severity: Severity,
    pub client_id: Option<i64>,
    pub message: String,
    pub dedupe_key: Option<String>,
    pub dedupe: Dedupe,
    pub data: Option<Value>,
}

impl Event {
    pub fn new(kind: EventKind, severity: Severity, message: impl Into<String>) -> Self {
        Self {
            kind,
            severity,
            client_id: None,
            message: message.into(),
            dedupe_key: None,
            dedupe: Dedupe::None,
            data: None,
        }
    }

    pub fn client(mut self, id: i64) -> Self {
        self.client_id = Some(id);
        self
    }

    pub fn dedupe(mut self, key: impl Into<String>, how: Dedupe) -> Self {
        self.dedupe_key = Some(key.into());
        self.dedupe = how;
        self
    }

    pub fn data(mut self, v: Value) -> Self {
        self.data = Some(v);
        self
    }
}

/// 外部の通知先
#[async_trait]
pub trait Notifier: Send + Sync + 'static {
    async fn notify(&self, event: &Event) -> Result<()>;
}

#[derive(Clone)]
pub struct EventHub {
    db: Db,
    clock: Arc<dyn Clock>,
    sinks: Vec<Arc<dyn Notifier>>,
}

impl EventHub {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            clock,
            sinks: vec![],
        }
    }

    pub fn with_sink(mut self, sink: Arc<dyn Notifier>) -> Self {
        self.sinks.push(sink);
        self
    }

    /// イベントを記録する。失敗してもツール呼び出しは止めない（ログに残すだけ）
    pub async fn emit(&self, event: Event) {
        match self.store(&event).await {
            Ok(true) => {
                tracing::info!(kind = event.kind.as_str(), message = %event.message, "event");
                for s in &self.sinks {
                    if let Err(e) = s.notify(&event).await {
                        tracing::warn!(error = %e, "notifier failed");
                    }
                }
            }
            Ok(false) => {}
            Err(e) => tracing::error!(error = %e, "failed to store event"),
        }
    }

    /// events テーブルに書く。新しい行を作ったら true、既存の行の回数を増やしただけなら false
    async fn store(&self, e: &Event) -> Result<bool> {
        let now = self.clock.now();
        let now_s = now.to_rfc3339();
        let since = match e.dedupe {
            Dedupe::None => None,
            Dedupe::Window(w) => Some((now - w).to_rfc3339()),
            Dedupe::Forever => Some(String::new()),
        };
        let e = e.clone();
        self.db
            .call(move |c| {
                if let (Some(key), Some(since)) = (&e.dedupe_key, &since) {
                    let existing: Option<i64> = c
                        .query_row(
                            "SELECT id FROM events WHERE dedupe_key = ?1 AND last_ts >= ?2
                             ORDER BY last_ts DESC LIMIT 1",
                            params![key, since],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(id) = existing {
                        c.execute(
                            "UPDATE events SET count = count + 1, last_ts = ?1 WHERE id = ?2",
                            params![now_s, id],
                        )?;
                        return Ok(false);
                    }
                }
                c.execute(
                    "INSERT INTO events (first_ts, last_ts, kind, severity, client_id, message, dedupe_key, data_json)
                     VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        now_s,
                        e.kind.as_str(),
                        e.severity.as_str(),
                        e.client_id,
                        e.message,
                        e.dedupe_key,
                        e.data.as_ref().map(|d| d.to_string())
                    ],
                )?;
                Ok(true)
            })
            .await
    }
}
