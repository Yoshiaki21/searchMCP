//! クライアントトークンの発行・照合
//! トークンは高エントロピーの乱数なので、保存は SHA-256 で十分（argon2 は管理者パスワードにだけ使う）。

use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::db::{Db, clients};

pub const TOKEN_PREFIX: &str = "smcp_";

/// 新しいトークン（平文）と、そのハッシュ・表示用の末尾
pub struct IssuedToken {
    pub token: String,
    pub hash: Vec<u8>,
    pub hint: String,
}

pub fn issue_token() -> IssuedToken {
    let bytes: [u8; 32] = rand::random();
    let token = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    let hash = hash_token(&token);
    let hint = token[token.len() - 4..].to_string();
    IssuedToken { token, hash, hint }
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// 認証済みのクライアント。HTTPリクエストの extensions に入れて MCP 層へ渡す
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthedClient {
    pub id: i64,
}

/// トークンからクライアントを特定する。比較は定数時間で行う
pub async fn authenticate(db: &Db, token: &str) -> Result<Option<clients::Client>> {
    let token = token.trim();
    if token.is_empty() || token.len() > 256 {
        return Ok(None);
    }
    let hash = hash_token(token);
    db.call(move |c| {
        let found = clients::find_by_token_hash(c, &hash)?;
        Ok(found.filter(|cl| bool::from(cl.token_hash.as_slice().ct_eq(hash.as_slice()))))
    })
    .await
}

/// `Authorization: Bearer <token>` からトークンを取り出す
pub fn bearer_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    let v = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = v.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
        .filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_unique_and_hashed() {
        let a = issue_token();
        let b = issue_token();
        assert_ne!(a.token, b.token);
        assert!(a.token.starts_with(TOKEN_PREFIX));
        assert_eq!(a.hash, hash_token(&a.token));
        assert_eq!(a.hash.len(), 32);
        assert!(a.token.ends_with(&a.hint));
    }

    #[test]
    fn parses_bearer() {
        let mut h = axum::http::HeaderMap::new();
        h.insert("authorization", "Bearer abc".parse().unwrap());
        assert_eq!(bearer_token(&h), Some("abc"));
        h.insert("authorization", "Basic abc".parse().unwrap());
        assert_eq!(bearer_token(&h), None);
        h.insert("authorization", "Bearer ".parse().unwrap());
        assert_eq!(bearer_token(&h), None);
    }
}
