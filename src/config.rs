//! 起動時の設定（CLI引数 / 環境変数）。起動に必要な最小限だけを扱い、それ以外はDBに保存する。

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "searchmcp",
    version,
    about = "MCP search server with usage limits"
)]
pub struct Cli {
    /// Address to bind (MCP endpoint, WebUI, API)
    #[arg(long, env = "SEARCHMCP_BIND", default_value = "0.0.0.0:8787")]
    pub bind: SocketAddr,

    /// Directory for the SQLite database
    #[arg(long, env = "SEARCHMCP_DATA_DIR")]
    pub data_dir: Option<PathBuf>,
}

/// 起動時に確定する設定。秘密情報は clap を通さず環境変数から直接読む（`--help` に値が出ないように）。
#[derive(Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    /// `EXA_API_KEY`。設定されていればDBの値より優先する
    pub exa_api_key: Option<String>,
    /// `SEARCHMCP_ADMIN_PASSWORD`。管理者パスワードが未設定のときの初期値
    pub admin_password: Option<String>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("bind", &self.bind)
            .field("data_dir", &self.data_dir)
            .field("exa_api_key", &self.exa_api_key.as_ref().map(|_| "<set>"))
            .field(
                "admin_password",
                &self.admin_password.as_ref().map(|_| "<set>"),
            )
            .finish()
    }
}

impl Config {
    pub fn from_cli(cli: Cli) -> Self {
        Self {
            bind: cli.bind,
            data_dir: cli.data_dir.unwrap_or_else(default_data_dir),
            exa_api_key: non_empty_env("EXA_API_KEY"),
            admin_password: non_empty_env("SEARCHMCP_ADMIN_PASSWORD"),
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("searchmcp.sqlite3")
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// OSごとの標準的なデータディレクトリ（Linux: `~/.local/share/searchmcp`、Windows: `%APPDATA%\searchmcp\data`）。
/// ホームディレクトリが分からない環境（systemd の DynamicUser など）では `./data` を使う。
fn default_data_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "searchmcp")
        .map(|d| d.data_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("data"))
}
