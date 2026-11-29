//! Versões e links de um arquivo, executados pela tarefa do par (entre as
//! passadas, com o provedor e o token do daemon) ou pela CLI quando o daemon
//! está parado. A resposta é JSON, para a CLI e o painel.

use std::path::{Path, PathBuf};

use anyhow::Result;
use omarchy_drive_core::config::SyncPair;
use omarchy_drive_core::provider::Provider;
use omarchy_drive_core::state::State;
use omarchy_drive_core::{locate, versions};
use serde_json::json;

#[derive(Debug, Clone)]
pub enum FileOp {
    Versions {
        rel: String,
    },
    Restore {
        rel: String,
        version: String,
        expect: Option<String>,
    },
    Save {
        rel: String,
        version: String,
        dest: Option<PathBuf>,
    },
    Link {
        rel: String,
    },
}

impl FileOp {
    pub fn is_restore(&self) -> bool {
        matches!(self, FileOp::Restore { .. })
    }

    pub fn with_rel(mut self, r: String) -> Self {
        match &mut self {
            FileOp::Versions { rel }
            | FileOp::Restore { rel, .. }
            | FileOp::Save { rel, .. }
            | FileOp::Link { rel } => *rel = r,
        }
        self
    }
}

/// Quanto um pedido espera na fila do par antes de virar "par ocupado".
pub const QUEUE_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

pub type Reply = std::result::Result<String, String>;

/// Pedido levado à tarefa do par, com o canal da resposta.
pub struct FileOpCmd {
    pub op: FileOp,
    pub db: PathBuf,
    pub all_pairs: Vec<SyncPair>,
    /// Depois disso o pedido é descartado sem executar: quem pediu já recebeu
    /// "par ocupado" e não pode ver a restauração acontecer mais tarde.
    pub deadline: tokio::time::Instant,
    pub reply: tokio::sync::oneshot::Sender<Reply>,
}

impl FileOpCmd {
    /// Executa se o pedido ainda vale. Devolve `true` se restaurou uma versão
    /// (a tarefa do par roda uma passada em seguida).
    pub async fn run(self, provider: &dyn Provider, pair: &SyncPair) -> bool {
        if self.reply.is_closed() || tokio::time::Instant::now() > self.deadline {
            return false;
        }
        let restore = self.op.is_restore();
        let r = execute(&self.op, provider, &self.db, pair, &self.all_pairs)
            .await
            .map_err(|e| describe(&e));
        let ok = r.is_ok();
        let _ = self.reply.send(r);
        restore && ok
    }
}

/// Mensagem de erro para a CLI e o painel.
pub fn describe(e: &anyhow::Error) -> String {
    if omarchy_drive_core::token_store::is_keyring_locked(e) {
        return "chaveiro bloqueado: desbloqueie a sessão e tente de novo".into();
    }
    format!("{e:#}")
}

pub async fn execute(
    op: &FileOp,
    provider: &dyn Provider,
    db: &Path,
    pair: &SyncPair,
    all_pairs: &[SyncPair],
) -> Result<String> {
    // O estado é lido e fechado antes de qualquer chamada de rede.
    let st = State::open(db)?;
    let out = match op {
        FileOp::Link { rel } => {
            let it = locate::resolve_item(&st, pair, rel)?;
            drop(st);
            json!({ "pair": pair.name, "path": rel, "link": provider.web_link(&it).await? })
        }
        FileOp::Versions { rel } => {
            let loc = locate::resolve(&st, pair, rel, provider.hash_kind())?;
            drop(st);
            let vs = versions::list(provider, &loc).await?;
            json!({
                "pair": pair.name,
                "path": rel,
                "name": loc.item.name,
                "pending": loc.pending,
                "versions": vs,
            })
        }
        FileOp::Restore {
            rel,
            version,
            expect,
        } => {
            let loc = locate::resolve(&st, pair, rel, provider.hash_kind())?;
            drop(st);
            let it = versions::restore(provider, pair, &loc, version, expect.as_deref()).await?;
            json!({ "pair": pair.name, "path": rel, "restored": version, "rev": it.rev })
        }
        FileOp::Save { rel, version, dest } => {
            let loc = locate::resolve(&st, pair, rel, provider.hash_kind())?;
            drop(st);
            let p = versions::save(provider, &loc, version, dest.as_deref(), all_pairs).await?;
            json!({ "pair": pair.name, "path": rel, "saved": p })
        }
    };
    Ok(out.to_string())
}
