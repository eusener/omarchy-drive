//! Árvore remota de um par: resolve a raiz e aplica o cursor incremental à
//! tabela `remote` do estado. Compartilhado pelo motor espelho e pelo modo sob
//! demanda (que precisa saber quais itens mudaram para avisar o kernel).

use std::sync::Mutex;

use anyhow::Result;
use tracing::info;

use crate::provider::{ListProgress, Provider};
use crate::state::State;
use crate::tree::RemoteTree;

pub const KV_ROOT: &str = "root_id";
pub const KV_CURSOR: &str = "cursor";
pub const KV_ROOT_PATH: &str = "root_path";

/// O que mudou na árvore remota numa atualização.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RemoteChanges {
    /// A árvore foi relistada inteira (primeira vez ou cursor invalidado):
    /// qualquer item pode ter mudado.
    pub relisted: bool,
    /// Ids criados ou alterados (inclui subárvores de pastas movidas para dentro).
    pub upserted: Vec<String>,
    /// Ids removidos.
    pub removed: Vec<String>,
}

impl RemoteChanges {
    pub fn any(&self) -> bool {
        self.relisted || !self.upserted.is_empty() || !self.removed.is_empty()
    }
}

pub struct RemoteSync<'a> {
    pub provider: &'a dyn Provider,
    pub state: &'a Mutex<State>,
    /// Nome do par (só para log).
    pub pair: &'a str,
    /// Caminho da raiz do par no drive.
    pub remote_path: &'a str,
}

impl RemoteSync<'_> {
    fn st<T>(&self, f: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        f(&mut self.state.lock().unwrap())
    }

    /// Id da pasta raiz do par. Se a raiz mudou de lugar na configuração, o
    /// cursor é descartado (a árvore antiga não vale mais).
    pub async fn root_id(&self) -> Result<String> {
        let saved = self.st(|s| Ok((s.get(KV_ROOT)?, s.get(KV_ROOT_PATH)?)))?;
        if let (Some(id), Some(path)) = saved
            && path == self.remote_path
        {
            return Ok(id);
        }
        let root = self.provider.resolve_folder(self.remote_path).await?;
        self.st(|s| {
            s.set(KV_ROOT, &root.id)?;
            s.set(KV_ROOT_PATH, self.remote_path)?;
            s.del(KV_CURSOR)
        })?;
        Ok(root.id)
    }

    async fn full_listing(&self, root_id: &str, on_batch: ListProgress<'_>) -> Result<()> {
        info!(pair = %self.pair, "listagem remota completa");
        // O cursor vem antes da listagem para não perder mudanças no meio.
        let cursor = self.provider.start_cursor(root_id).await?;
        let items = self.provider.list_tree_progress(root_id, on_batch).await?;
        info!(pair = %self.pair, itens = items.len(), "listagem remota concluída");
        self.st(|s| {
            s.replace_remote(&items)?;
            s.set(KV_CURSOR, &cursor)
        })
    }

    /// Aplica as mudanças remotas à árvore salva.
    pub async fn refresh(&self, root_id: &str) -> Result<RemoteChanges> {
        self.refresh_with_progress(root_id, &|_| {}).await
    }

    /// Como [`refresh`](Self::refresh); numa listagem completa, `on_batch`
    /// recebe cada lote de itens assim que chega.
    pub async fn refresh_with_progress(
        &self,
        root_id: &str,
        on_batch: ListProgress<'_>,
    ) -> Result<RemoteChanges> {
        let cursor = self.st(|s| s.get(KV_CURSOR))?;
        let Some(c) = cursor else {
            self.full_listing(root_id, on_batch).await?;
            return Ok(RemoteChanges {
                relisted: true,
                ..Default::default()
            });
        };
        let batch = self.provider.changes(root_id, &c).await?;
        if batch.reset {
            self.full_listing(root_id, on_batch).await?;
            return Ok(RemoteChanges {
                relisted: true,
                ..Default::default()
            });
        }
        if batch.upserts.is_empty() && batch.removed.is_empty() {
            if batch.cursor != c {
                self.st(|s| s.set(KV_CURSOR, &batch.cursor))?;
            }
            return Ok(RemoteChanges::default());
        }
        let mut out = RemoteChanges {
            relisted: false,
            upserted: batch.upserts.iter().map(|i| i.id.clone()).collect(),
            removed: batch.removed.clone(),
        };
        if !batch.upserts.iter().any(|i| i.is_dir) {
            self.st(|s| {
                s.remove_remote(&batch.removed)?;
                s.upsert_remote(&batch.upserts)?;
                s.set(KV_CURSOR, &batch.cursor)
            })?;
            return Ok(out);
        }
        let before = RemoteTree::new(root_id.to_string(), self.st(|s| s.load_remote())?);
        self.st(|s| {
            s.remove_remote(&batch.removed)?;
            s.upsert_remote(&batch.upserts)
        })?;
        // Pastas que entraram na raiz vindas de fora (movidas para dentro)
        // chegam sem os filhos: lista a subárvore delas.
        let after = RemoteTree::new(root_id.to_string(), self.st(|s| s.load_remote())?);
        for it in batch.upserts.iter().filter(|i| i.is_dir) {
            if before.path_of(&it.id).is_none() && after.path_of(&it.id).is_some() {
                let sub = self.provider.list_tree(&it.id).await?;
                out.upserted.extend(sub.iter().map(|i| i.id.clone()));
                self.st(|s| s.upsert_remote(&sub))?;
            }
        }
        self.st(|s| s.set(KV_CURSOR, &batch.cursor))?;
        Ok(out)
    }
}
