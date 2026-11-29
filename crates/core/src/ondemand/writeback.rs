//! Worker do diário: aplica no provedor as operações feitas na montagem.
//!
//! Ordem: uma operação só roda quando nada anterior está pendente para o mesmo
//! item (nem para a pasta de destino, em criações e moves). Itens
//! independentes rodam em paralelo, até `parallel` por vez. Falta de rede
//! interrompe a rodada sem gastar tentativa; outros erros esperam com recuo
//! exponencial sem travar o resto da fila.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures::StreamExt;
use tracing::{info, warn};

use super::ROOT_INO;
use super::cache::ContentCache;
use super::journal::{self, Op};
use super::store::CacheEntry;
use super::view::ViewOp;
use crate::engine::{FAIL_RETRY_BASE, FAIL_RETRY_MAX, conflict_name, now_ms};
use crate::http::looks_offline;
use crate::model::RemoteItem;
use crate::provider::Provider;
use crate::remote_sync::RemoteSync;
use crate::state::State;

/// Resultado de uma rodada do worker.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Round {
    /// Operações concluídas.
    pub done: usize,
    /// Operações que falharam (vão esperar o recuo).
    pub failed: usize,
    /// A rodada parou por falta de rede.
    pub offline: bool,
    /// Inodes cujo conteúdo ou lugar mudou (o kernel precisa reler).
    pub changed: Vec<u64>,
    /// Último erro que não é de rede.
    pub last_error: Option<String>,
}

pub struct Writeback {
    pub provider: Arc<dyn Provider>,
    pub state: Arc<Mutex<State>>,
    pub cache: Arc<ContentCache>,
    pub pair: String,
    pub remote_path: String,
    pub parallel: usize,
}

enum Outcome {
    Done(Vec<u64>),
    /// Conteúdo mudou durante o envio: a operação fica para a próxima rodada.
    Retry,
}

fn backoff(attempts: u32) -> Duration {
    FAIL_RETRY_BASE
        .saturating_mul(1 << attempts.min(16))
        .min(FAIL_RETRY_MAX)
}

fn file_sig(p: &Path) -> Option<(u64, std::time::SystemTime)> {
    let md = std::fs::metadata(p).ok()?;
    Some((md.len(), md.modified().ok()?))
}

impl Writeback {
    fn st<T>(&self, f: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        f(&mut self.state.lock().unwrap())
    }

    fn remote_sync(&self) -> RemoteSync<'_> {
        RemoteSync {
            provider: self.provider.as_ref(),
            state: &self.state,
            pair: &self.pair,
            remote_path: &self.remote_path,
        }
    }

    /// Operações que podem rodar agora, em ordem.
    fn runnable(&self, ops: &[Op], now: i64) -> Vec<Op> {
        let mut busy: HashSet<u64> = HashSet::new();
        // Pastas ainda por criar no provedor: nada pode entrar nelas antes,
        // mesmo que a operação tenha sido registrada antes (um arquivo criado
        // e depois movido para uma pasta nova, por exemplo).
        let creating: HashSet<u64> = ops
            .iter()
            .filter(|o| matches!(o.op, ViewOp::Create { .. }))
            .map(|o| o.ino)
            .collect();
        let mut out = Vec::new();
        for o in ops {
            let mut deps = vec![o.ino];
            if let ViewOp::Create { parent, .. } | ViewOp::Move { parent, .. } = &o.op {
                deps.push(*parent);
                if *parent != o.ino && creating.contains(parent) {
                    busy.insert(o.ino);
                    continue;
                }
            }
            let content = matches!(
                o.op,
                ViewOp::Write { .. } | ViewOp::Create { is_dir: false, .. }
            );
            let blocked = deps.iter().any(|d| busy.contains(d))
                || o.running
                || o.held
                || o.next_try > now
                || (content && self.cache.is_open(o.ino));
            if !blocked {
                out.push(o.clone());
            }
            busy.insert(o.ino);
        }
        out
    }

    /// Uma rodada: aplica tudo o que pode rodar agora.
    pub async fn run_round(&self) -> Result<Round> {
        let now = now_ms();
        let ops = self.st(|s| journal::load(s))?;
        let todo = self.runnable(&ops, now);
        let mut round = Round::default();
        if todo.is_empty() {
            return Ok(round);
        }
        for o in &todo {
            self.st(|s| s.op_set_running(o.seq, true))?;
        }
        let results: Vec<(Op, Result<Outcome>)> = futures::stream::iter(todo)
            .map(|o| async move {
                let r = self.exec(&o).await;
                (o, r)
            })
            .buffer_unordered(self.parallel.max(1))
            .collect()
            .await;
        for (o, r) in results {
            match r {
                Ok(Outcome::Done(changed)) => {
                    self.st(|s| s.op_remove(o.seq))?;
                    round.done += 1;
                    round.changed.extend(changed);
                }
                Ok(Outcome::Retry) => {
                    self.st(|s| s.op_set_running(o.seq, false))?;
                }
                Err(e) if looks_offline(&e) => {
                    self.st(|s| s.op_set_running(o.seq, false))?;
                    round.offline = true;
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    warn!(pair = %self.pair, ino = o.ino, "envio falhou: {msg}");
                    let next = now + backoff(o.attempts).as_millis() as i64;
                    self.st(|s| {
                        s.op_set_running(o.seq, false)?;
                        s.op_failed(o.seq, next, &msg)
                    })?;
                    round.failed += 1;
                    round.last_error = Some(msg);
                }
            }
        }
        Ok(round)
    }

    fn remote_id(&self, ino: u64) -> Result<String> {
        self.st(|s| s.remote_of_ino(ino))?
            .with_context(|| format!("inode {ino} ainda não existe no provedor"))
    }

    async fn exec(&self, o: &Op) -> Result<Outcome> {
        match &o.op {
            ViewOp::Create {
                parent,
                name,
                is_dir: true,
                ..
            } => {
                let parent_id = self.remote_id(*parent)?;
                let it = self.provider.create_folder(&parent_id, name).await?;
                self.st(|s| {
                    s.bind_pending(o.ino, &it.id)?;
                    s.upsert_remote(std::slice::from_ref(&it))
                })?;
                Ok(Outcome::Done(vec![o.ino]))
            }
            ViewOp::Create {
                parent,
                name,
                mtime_ms,
                ..
            } => {
                let parent_id = self.remote_id(*parent)?;
                self.upload_new(o.ino, &parent_id, name, *mtime_ms).await
            }
            ViewOp::Write { mtime_ms, .. } => self.write(o, *mtime_ms).await,
            ViewOp::Move { parent, name } => {
                let id = self.remote_id(o.ino)?;
                let parent_id = self.remote_id(*parent)?;
                let it = self.provider.move_item(&id, &parent_id, name).await?;
                self.st(|s| s.upsert_remote(std::slice::from_ref(&it)))?;
                Ok(Outcome::Done(vec![o.ino]))
            }
            ViewOp::Delete { .. } => {
                if let Some(id) = self.st(|s| s.remote_of_ino(o.ino))? {
                    self.provider.trash(&id).await?;
                    self.st(|s| s.remove_remote(std::slice::from_ref(&id)))?;
                }
                let _ = std::fs::remove_file(self.cache.path(o.ino));
                self.st(|s| s.forget_ino(o.ino))?;
                Ok(Outcome::Done(vec![o.ino]))
            }
        }
    }

    /// Envia o conteúdo do cache de `ino` como item novo e liga o inode ao id.
    async fn upload_new(
        &self,
        ino: u64,
        parent_id: &str,
        name: &str,
        mtime_ms: i64,
    ) -> Result<Outcome> {
        let path = self.cache.path(ino);
        if !path.exists() {
            std::fs::write(&path, b"")?;
        }
        let before = file_sig(&path);
        let it = self
            .provider
            .upload(parent_id, name, &path, mtime_ms, None)
            .await?;
        self.st(|s| {
            s.bind_pending(ino, &it.id)?;
            s.upsert_remote(std::slice::from_ref(&it))
        })?;
        self.settle_cache(ino, &path, &it, before)?;
        Ok(Outcome::Done(vec![ino]))
    }

    /// Depois de um envio: o cache passa a limpo na revisão nova, a menos que
    /// o arquivo tenha mudado durante o envio (aí uma gravação nova entra).
    fn settle_cache(
        &self,
        ino: u64,
        path: &Path,
        it: &RemoteItem,
        before: Option<(u64, std::time::SystemTime)>,
    ) -> Result<()> {
        let changed = file_sig(path) != before;
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        self.st(|s| {
            s.cache_put(&CacheEntry {
                ino,
                rev: Some(it.rev.clone()),
                hash: it.hash.clone(),
                size,
                last_access: now_ms(),
                dirty: changed,
                base_rev: changed.then(|| it.rev.clone()),
            })?;
            if changed {
                let now = now_ms();
                journal::push(
                    s,
                    ino,
                    ViewOp::Write {
                        size,
                        mtime_ms: now,
                    },
                    Some(&it.rev),
                    now,
                    now + 2000,
                )?;
            }
            Ok(())
        })
    }

    /// O remoto mudou desde a versão em que a edição local se baseou? Revisão
    /// diferente só conta se o conteúdo também for outro: o Drive sobe a
    /// revisão sozinho logo depois do envio. Sem hash dos dois lados, vale a
    /// revisão. Base vazia (edição órfã da queda) é sempre conflito.
    fn edited_remotely(&self, o: &Op, cur: &RemoteItem) -> Result<bool> {
        let Some(base) = &o.base_rev else {
            return Ok(false);
        };
        if base.is_empty() {
            return Ok(true);
        }
        if *base == cur.rev {
            return Ok(false);
        }
        let base_hash = self.st(|s| s.cache_get(o.ino))?.and_then(|e| e.hash);
        Ok(match (base_hash, &cur.hash) {
            (Some(a), Some(b)) => a != *b,
            _ => true,
        })
    }

    /// Gravação num item que já existe no provedor, com conferência de
    /// conflito logo antes do envio (o upload dos provedores não tem
    /// pré-condição de revisão).
    async fn write(&self, o: &Op, mtime_ms: i64) -> Result<Outcome> {
        let id = self.remote_id(o.ino)?;
        let known = self.st(|s| s.remote_item(&id))?;
        let root = self.remote_sync().root_id().await?;
        self.remote_sync().refresh(&root).await?;
        let current = self.st(|s| s.remote_item(&id))?;
        let path = self.cache.path(o.ino);
        if !path.exists() {
            bail!("conteúdo local de {id} sumiu do cache");
        }
        let before = file_sig(&path);

        let Some(cur) = current else {
            // Apagado no remoto: a edição vence e volta como item novo.
            let k = known.context("item apagado no remoto e sem lugar conhecido")?;
            let parent = k.parent_id.clone().unwrap_or(root.clone());
            let parent = if self.st(|s| s.remote_item(&parent))?.is_some() || parent == root {
                parent
            } else {
                root.clone()
            };
            info!(pair = %self.pair, name = %k.name, "editado aqui e apagado no remoto: enviado de novo");
            let it = self
                .provider
                .upload(&parent, &k.name, &path, mtime_ms, None)
                .await?;
            self.st(|s| {
                s.bind_pending(o.ino, &it.id)?;
                s.upsert_remote(std::slice::from_ref(&it))
            })?;
            self.settle_cache(o.ino, &path, &it, before)?;
            return Ok(Outcome::Done(vec![o.ino]));
        };

        let parent = cur.parent_id.clone().unwrap_or(root.clone());
        if self.edited_remotely(o, &cur)? {
            // Editado nos dois lados: a versão remota fica com o nome original
            // e a local vira a cópia de conflito.
            let cname = conflict_name(&cur.name);
            info!(pair = %self.pair, name = %cur.name, cópia = %cname, "conflito: mantidas as duas versões");
            let it = self
                .provider
                .upload(&parent, &cname, &path, mtime_ms, None)
                .await?;
            let copy = self.st(|s| {
                let copy = s.ino_for_remote(&it.id)?;
                s.upsert_remote(std::slice::from_ref(&it))?;
                Ok(copy)
            })?;
            std::fs::rename(&path, self.cache.path(copy))?;
            let size = std::fs::metadata(self.cache.path(copy))?.len();
            self.st(|s| {
                s.cache_remove(o.ino)?;
                s.cache_put(&CacheEntry {
                    ino: copy,
                    rev: Some(it.rev.clone()),
                    hash: it.hash.clone(),
                    size,
                    last_access: now_ms(),
                    dirty: false,
                    base_rev: None,
                })
            })?;
            return Ok(Outcome::Done(vec![o.ino, copy]));
        }

        let it = self
            .provider
            .upload(&parent, &cur.name, &path, mtime_ms, Some(&id))
            .await?;
        self.st(|s| s.upsert_remote(std::slice::from_ref(&it)))?;
        if file_sig(&path) != before {
            self.settle_cache(o.ino, &path, &it, before)?;
            return Ok(Outcome::Retry);
        }
        self.settle_cache(o.ino, &path, &it, before)?;
        Ok(Outcome::Done(vec![o.ino]))
    }
}

/// Na partida: um arquivo com edição local no cache e sem operação no diário
/// (queda entre a gravação e o fechamento) é enviado como cópia de conflito,
/// nunca por cima do remoto. Devolve os inodes recuperados.
pub fn recover_orphans(st: &State) -> Result<Vec<u64>> {
    st.ops_reset_running()?;
    let ops = journal::load(st)?;
    let with_op: HashSet<u64> = ops.iter().map(|o| o.ino).collect();
    let mut out = Vec::new();
    let now = now_ms();
    for e in st.cache_all_by_access()? {
        if !e.dirty || with_op.contains(&e.ino) || e.ino == ROOT_INO {
            continue;
        }
        if st.remote_of_ino(e.ino)?.is_none() {
            warn!(
                ino = e.ino,
                "edição local sem item remoto nem operação: mantida no cache para recuperação manual"
            );
            continue;
        }
        // Revisão-base impossível: força o caminho do conflito.
        journal::push(
            st,
            e.ino,
            ViewOp::Write {
                size: e.size,
                mtime_ms: now,
            },
            Some(""),
            now,
            now,
        )?;
        out.push(e.ino);
    }
    Ok(out)
}
