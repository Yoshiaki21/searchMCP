//! 起動時の設定（CLI引数 / 環境変数）。起動に必要な最小限だけを扱い、それ以外はDBに保存する。
//! プロバイダのAPIキー（`EXA_API_KEY` など）は各プロバイダが `api_key_env()` で名前を示し、呼び出し時に読む。

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "searchmcp",
    version,
    about = "MCP search server with usage limits"
)]
pub struct Cli {
    /// Address to bind (MCP endpoint, WebUI, API)
    #[arg(
        long,
        env = "SEARCHMCP_BIND",
        default_value = "0.0.0.0:8787",
        global = true
    )]
    pub bind: SocketAddr,

    /// Directory for the SQLite database
    #[arg(long, env = "SEARCHMCP_DATA_DIR", global = true)]
    pub data_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the server (default)
    Serve,
    /// Manage MCP clients (also available in the WebUI)
    #[command(subcommand)]
    Client(ClientCommand),
}

#[derive(Debug, Subcommand)]
pub enum ClientCommand {
    /// Create a client and print its token (shown only once)
    Add {
        name: String,
        /// Also expose web_research (deep search) to this client
        #[arg(long)]
        enable_research: bool,
    },
    /// List clients
    List,
    /// Issue a new token for a client (the old token stops working)
    Rotate { name: String },
}

/// 起動時に確定する設定。秘密情報は clap を通さず環境変数から直接読む（`--help` に値が出ないように）。
#[derive(Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    /// `SEARCHMCP_ADMIN_PASSWORD`。管理者パスワードが未設定のときの初期値
    pub admin_password: Option<String>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("bind", &self.bind)
            .field("data_dir", &self.data_dir)
            .field(
                "admin_password",
                &self.admin_password.as_ref().map(|_| "<set>"),
            )
            .finish()
    }
}

impl Config {
    pub fn from_cli(cli: &Cli) -> Self {
        Self {
            bind: cli.bind,
            data_dir: cli.data_dir.clone().unwrap_or_else(default_data_dir),
            admin_password: non_empty_env("SEARCHMCP_ADMIN_PASSWORD"),
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("searchmcp.sqlite3")
    }
}

pub fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// OSごとの標準的なデータディレクトリ（Linux: `~/.local/share/searchmcp`、Windows: `%APPDATA%\searchmcp\data`）。
/// ホームディレクトリが分からない環境（systemd の DynamicUser など）では `./data` を使う。
fn default_data_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "searchmcp")
        .map(|d| d.data_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("data"))
}
