//! WebUI の管理者認証: パスワード（argon2）、セッション（Cookie、DBにはハッシュのみ）、CSRF、ログイン試行の制限

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use anyhow::Result;
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use axum::http::HeaderMap;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, params};
use subtle::ConstantTimeEq;

use crate::auth::hash_token;
use crate::db::Db;
use crate::db::providers::{get_setting, set_setting};

pub const COOKIE_NAME: &str = "smcp_session";
pub const SESSION_DAYS: i64 = 7;
pub const MIN_PASSWORD_CHARS: usize = 8;

/// ログイン済みのセッション（リクエストの extensions に入れる）
#[derive(Debug, Clone)]
pub struct AdminSession {
    pub csrf: String,
}

fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn hash_password(password: &str) -> Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("password hashing failed: {e}"))
}

pub fn verify_password(password: &str, phc: &str) -> bool {
    PasswordHash::new(phc)
        .map(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
        .unwrap_or(false)
}

pub async fn admin_password_hash(db: &Db) -> Result<Option<String>> {
    db.call(|c| get_setting::<String>(c, "admin_password_hash"))
        .await
}

pub async fn set_admin_password(db: &Db, password: &str) -> Result<()> {
    let hash = hash_password(password)?;
    db.call(move |c| set_setting(c, "admin_password_hash", &serde_json::json!(hash)))
        .await
}

/// 起動時: パスワードが未設定で `SEARCHMCP_ADMIN_PASSWORD` があれば、それを初期値にする
pub async fn bootstrap_admin(db: &Db, initial: Option<&str>) -> Result<()> {
    if admin_password_hash(db).await?.is_some() {
        return Ok(());
    }
    match initial {
        Some(p) if p.chars().count() >= MIN_PASSWORD_CHARS => {
            set_admin_password(db, p).await?;
            tracing::info!("admin password initialized from SEARCHMCP_ADMIN_PASSWORD");
        }
        Some(_) => tracing::warn!(
            "SEARCHMCP_ADMIN_PASSWORD is shorter than {MIN_PASSWORD_CHARS} characters; ignored"
        ),
        None => tracing::warn!("admin password is not set; open the WebUI to complete setup"),
    }
    Ok(())
}

/// セッションを作り、Cookie に入れる値を返す
pub async fn create_session(db: &Db, now: DateTime<Utc>) -> Result<String> {
    let id = random_token();
    let hash = hash_token(&id);
    let csrf = random_token();
    let expires = (now + Duration::days(SESSION_DAYS)).to_rfc3339();
    let created = now.to_rfc3339();
    db.call(move |c| {
        c.execute(
            "INSERT INTO sessions (id_hash, csrf_token, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash, csrf, created, expires],
        )?;
        Ok(())
    })
    .await?;
    Ok(id)
}

pub async fn load_session(db: &Db, id: &str, now: DateTime<Utc>) -> Result<Option<AdminSession>> {
    let hash = hash_token(id);
    let now = now.to_rfc3339();
    db.call(move |c| {
        Ok(c.query_row(
            "SELECT csrf_token FROM sessions WHERE id_hash = ?1 AND expires_at > ?2",
            params![hash, now],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|csrf| AdminSession { csrf }))
    })
    .await
}

pub async fn delete_session(db: &Db, id: &str) -> Result<()> {
    let hash = hash_token(id);
    db.call(move |c| {
        c.execute("DELETE FROM sessions WHERE id_hash = ?1", [hash])?;
        Ok(())
    })
    .await
}

/// パスワード変更時など、すべてのセッションを無効にする
pub async fn delete_all_sessions(db: &Db) -> Result<()> {
    db.call(|c| {
        c.execute("DELETE FROM sessions", [])?;
        Ok(())
    })
    .await
}

pub async fn purge_expired(db: &Db, now: DateTime<Utc>) -> Result<usize> {
    let now = now.to_rfc3339();
    db.call(move |c| Ok(c.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now])?))
        .await
}

pub fn session_cookie_value(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE_NAME)
        .map(|(_, v)| v.to_string())
}

/// LAN内の平文HTTPで使う前提のため Secure は付けない（TLS はリバースプロキシで終端する）
pub fn set_cookie_header(id: &str) -> String {
    format!(
        "{COOKIE_NAME}={id}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        SESSION_DAYS * 86400
    )
}

pub fn clear_cookie_header() -> String {
    format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")
}

pub fn csrf_matches(session: &AdminSession, submitted: &str) -> bool {
    bool::from(session.csrf.as_bytes().ct_eq(submitted.as_bytes()))
}

/// ログイン試行の制限: IPごとに15分あたり5回、全体で15分あたり30回の失敗まで
pub struct LoginLimiter {
    state: Mutex<LimiterState>,
}

#[derive(Default)]
struct LimiterState {
    per_ip: HashMap<IpAddr, Vec<DateTime<Utc>>>,
    global: Vec<DateTime<Utc>>,
}

pub const LOGIN_WINDOW_MINUTES: i64 = 15;
pub const LOGIN_MAX_PER_IP: usize = 5;
pub const LOGIN_MAX_GLOBAL: usize = 30;

impl Default for LoginLimiter {
    fn default() -> Self {
        Self {
            state: Mutex::new(LimiterState::default()),
        }
    }
}

impl LoginLimiter {
    fn prune(v: &mut Vec<DateTime<Utc>>, now: DateTime<Utc>) {
        let cutoff = now - Duration::minutes(LOGIN_WINDOW_MINUTES);
        v.retain(|t| *t > cutoff);
    }

    /// 試行してよいか
    pub fn allowed(&self, ip: IpAddr, now: DateTime<Utc>) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune(&mut s.global, now);
        let global_ok = s.global.len() < LOGIN_MAX_GLOBAL;
        let v = s.per_ip.entry(ip).or_default();
        Self::prune(v, now);
        global_ok && v.len() < LOGIN_MAX_PER_IP
    }

    pub fn record_failure(&self, ip: IpAddr, now: DateTime<Utc>) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.global.push(now);
        s.per_ip.entry(ip).or_default().push(now);
    }

    pub fn record_success(&self, ip: IpAddr) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.per_ip.remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_roundtrip() {
        let h = hash_password("correct horse").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("correct horse", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "not-a-hash"));
    }

    #[test]
    fn limiter_blocks_after_failures() {
        let l = LoginLimiter::default();
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let other: IpAddr = "10.0.0.2".parse().unwrap();
        let now = Utc::now();
        for _ in 0..LOGIN_MAX_PER_IP {
            assert!(l.allowed(ip, now));
            l.record_failure(ip, now);
        }
        assert!(!l.allowed(ip, now));
        assert!(l.allowed(other, now));
        assert!(l.allowed(ip, now + Duration::minutes(LOGIN_WINDOW_MINUTES + 1)));
    }

    #[test]
    fn parses_cookie() {
        let mut h = HeaderMap::new();
        h.insert("cookie", "a=1; smcp_session=abc; b=2".parse().unwrap());
        assert_eq!(session_cookie_value(&h).as_deref(), Some("abc"));
    }
}
