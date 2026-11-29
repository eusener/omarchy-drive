//! Socket de controle do daemon: uma requisição JSON por linha.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    SyncNow {
        pair: Option<String>,
    },
    Pause {
        pair: Option<String>,
    },
    Resume {
        pair: Option<String>,
    },
    ConfirmDeletes {
        pair: String,
    },
    /// Desiste das exclusões retidas de um par sob demanda.
    UndoDeletes {
        pair: String,
    },
    /// Conteúdo de uma pasta de um par sob demanda, com o estado de cada item
    /// (resposta em JSON na mensagem).
    ListDir {
        path: String,
        limit: usize,
    },
    /// `pin`, `unpin` ou `free` de um caminho absoluto num par sob demanda.
    Availability {
        path: String,
        action: String,
    },
    /// Troca o modo do par (`mirror`/`on-demand`); `dry_run` só estima.
    SwitchMode {
        pair: String,
        mode: String,
        dry_run: bool,
    },
    /// Novo limite do cache de um par sob demanda (aplicado sem remontar).
    SetCacheLimit {
        pair: String,
        bytes: u64,
    },
    ClearConflicts {
        pair: Option<String>,
    },
    Reload,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    pub message: String,
}

pub async fn call(socket: &Path, req: &Request) -> Result<Response> {
    let stream = UnixStream::connect(socket)
        .await
        .context("daemon não está rodando (inicie com `systemctl --user start omarchy-drive`)")?;
    let (r, mut w) = stream.into_split();
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    w.write_all(line.as_bytes()).await?;
    let mut lines = BufReader::new(r).lines();
    let resp = lines
        .next_line()
        .await?
        .context("daemon fechou a conexão")?;
    Ok(serde_json::from_str(&resp)?)
}
