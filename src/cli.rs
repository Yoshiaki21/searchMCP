//! サーバを起動せずに行う管理コマンド（WebUIが使えない環境でもクライアントを作れるように）

use anyhow::{Result, bail};

use crate::auth;
use crate::config::ClientCommand;
use crate::db::{Db, clients};

pub async fn run_client_command(db: &Db, cmd: ClientCommand) -> Result<()> {
    match cmd {
        ClientCommand::Add {
            name,
            enable_research,
        } => {
            let name = name.trim().to_string();
            if name.is_empty() {
                bail!("client name must not be empty");
            }
            let issued = auth::issue_token();
            let mut tools: Vec<&str> = clients::DEFAULT_TOOLS.to_vec();
            if enable_research {
                tools.push(clients::TOOL_WEB_RESEARCH);
            }
            let now = chrono::Utc::now().to_rfc3339();
            let (hash, hint) = (issued.hash.clone(), issued.hint.clone());
            let tools: Vec<String> = tools.into_iter().map(String::from).collect();
            let created = db
                .call(move |c| {
                    if clients::get_by_name(c, &name)?.is_some() {
                        bail!("client '{name}' already exists");
                    }
                    let tools: Vec<&str> = tools.iter().map(String::as_str).collect();
                    clients::create(c, &name, &hash, &hint, &tools, &now)
                })
                .await?;
            println!("Created client '{}' (id {}).", created.name, created.id);
            println!("Tools: {}", created.tools.join(", "));
            println!("Token (shown only once): {}", issued.token);
        }
        ClientCommand::List => {
            let list = db.call(|c| clients::list(c)).await?;
            if list.is_empty() {
                println!("No clients.");
            }
            for cl in list {
                println!(
                    "{:<4} {:<20} {:<8} token=…{}  tools={}  last_used={}",
                    cl.id,
                    cl.name,
                    if cl.enabled { "enabled" } else { "paused" },
                    cl.token_hint,
                    cl.tools.join(","),
                    cl.last_used_at.as_deref().unwrap_or("-")
                );
            }
        }
        ClientCommand::Rotate { name } => {
            let issued = auth::issue_token();
            let (hash, hint) = (issued.hash.clone(), issued.hint.clone());
            db.call(move |c| {
                let Some(cl) = clients::get_by_name(c, &name)? else {
                    bail!("client '{name}' not found");
                };
                clients::set_token(c, cl.id, &hash, &hint)
            })
            .await?;
            println!("New token (shown only once): {}", issued.token);
        }
    }
    Ok(())
}
