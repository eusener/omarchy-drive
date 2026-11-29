//! Fachada de um par sob demanda: o que o sistema de arquivos FUSE chama.
//! Traduz criar, gravar, renomear e apagar em operações do diário e mantém a
//! visão em memória atualizada. Sem FUSE aqui: testável com o provedor em
//! memória.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};

use anyhow::{Context, Result};

use super::ROOT_INO;
use super::cache::ContentCache;
use super::journal::{self, Pushed};
use super::store::CacheEntry;
use super::view::{Node, View, ViewOp};
use crate::engine::now_ms;
use crate::model::join;
use crate::provider::Provider;
use crate::state::State;

/// Gravações esperam este tempo sem novas escritas antes de serem enviadas.
pub const QUIET_MS: i64 = 2000;

/// Erros de sistema de arquivos (o FUSE converte em errno).
#[derive(Debug)]
pub enum FsError {
    NotFound,
    Exists,
    NotEmpty,
    NotDir,
    IsDir,
    ReadOnly,
    InvalidName(String),
    /// Conteúdo indisponível (sem rede, hash divergente).
    Unavailable(String),
    /// Leitor em segundo plano (miniaturas, indexadores) não pode baixar.
    /// Vira "permissão negada": um erro de E/S faz alguns desses programas
    /// quebrarem (o extrator do localsearch termina com segfault).
    Denied,
    Other(anyhow::Error),
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FsError::NotFound => f.write_str("não encontrado"),
            FsError::Exists => f.write_str("já existe"),
            FsError::NotEmpty => f.write_str("pasta não está vazia"),
            FsError::NotDir => f.write_str("não é uma pasta"),
            FsError::IsDir => f.write_str("é uma pasta"),
            FsError::ReadOnly => f.write_str("par somente leitura"),
            FsError::InvalidName(m) => write!(f, "nome inválido: {m}"),
            FsError::Unavailable(m) => write!(f, "conteúdo indisponível: {m}"),
            FsError::Denied => f.write_str("leitor em segundo plano não baixa arquivos"),
            FsError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<anyhow::Error> for FsError {
    fn from(e: anyhow::Error) -> Self {
        FsError::Other(e)
    }
}

pub type FsResult<T> = std::result::Result<T, FsError>;

/// Eventos de transferência para quem acompanha o par (status e notificações).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transfer {
    /// Download ao abrir começou (`path` relativo ao par).
    Started {
        path: String,
        size: u64,
    },
    Finished {
        path: String,
    },
}

pub type TransferHook = Box<dyn Fn(Transfer) + Send + Sync>;

/// Visão da montagem direto do estado do par (árvore remota salva + diário).
/// Usada também pela CLI, sem o daemon.
pub fn build_view(s: &State) -> Result<View> {
    let root_id = s
        .remote_of_ino(ROOT_INO)?
        .context("par sob demanda ainda não foi montado nenhuma vez")?;
    let items = s.load_remote()?;
    let mut with_ino = Vec::with_capacity(items.len());
    for i in items {
        if i.id == root_id {
            continue;
        }
        with_ino.push((s.ino_for_remote(&i.id)?, i));
    }
    Ok(View::build(&root_id, with_ino, &journal::view_ops(s)?))
}

/// Resumo de um "Liberar espaço".
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FreeReport {
    pub freed_files: usize,
    pub freed_bytes: u64,
    /// Abertos: saem quando fecharem.
    pub on_close: usize,
    /// Com edição pendente: ficam até o envio.
    pub kept_dirty: usize,
}

pub struct OnDemandPair {
    pub name: String,
    pub provider: Arc<dyn Provider>,
    pub state: Arc<Mutex<State>>,
    pub cache: Arc<ContentCache>,
    pub root_id: String,
    pub download_only: bool,
    pub max_deletes: usize,
    cache_limit: AtomicU64,
    view: RwLock<View>,
    /// O último despejo não conseguiu voltar ao limite.
    pub cache_over_limit: AtomicBool,
    /// A última passada falhou por falta de rede: abrir o que não está em
    /// cache falha na hora, em vez de esperar as novas tentativas do HTTP.
    pub offline: AtomicBool,
    /// Última cota conhecida do provedor (o `statfs` não vai à rede).
    pub quota: Mutex<Option<crate::provider::Quota>>,
    /// Sinal para o laço do par: o diário mudou (envio, status e proteção
    /// contra exclusão em massa não esperam a próxima consulta).
    pub journal_changed: tokio::sync::Notify,
    /// Recebe início e fim dos downloads feitos ao abrir.
    pub on_transfer: Mutex<Option<TransferHook>>,
    seq: AtomicU64,
}

impl OnDemandPair {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        provider: Arc<dyn Provider>,
        state: Arc<Mutex<State>>,
        cache: Arc<ContentCache>,
        root_id: String,
        download_only: bool,
        max_deletes: usize,
        cache_limit: u64,
    ) -> Result<Self> {
        let p = Self {
            name,
            provider,
            state,
            cache,
            root_id,
            download_only,
            max_deletes,
            cache_limit: AtomicU64::new(cache_limit),
            view: RwLock::new(View::default()),
            cache_over_limit: AtomicBool::new(false),
            offline: AtomicBool::new(false),
            quota: Mutex::new(None),
            journal_changed: tokio::sync::Notify::new(),
            on_transfer: Mutex::new(None),
            seq: AtomicU64::new(0),
        };
        p.rebuild_view()?;
        Ok(p)
    }

    fn st<T>(&self, f: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        f(&mut self.state.lock().unwrap())
    }

    /// Remonta a visão a partir da árvore remota salva e do diário.
    pub fn rebuild_view(&self) -> Result<()> {
        let v = self.st(|s| build_view(s))?;
        *self.view.write().unwrap() = v;
        Ok(())
    }

    /// Depois de uma operação na montagem: visão nova e aviso ao laço.
    fn after_change(&self) -> Result<()> {
        self.rebuild_view()?;
        self.journal_changed.notify_one();
        Ok(())
    }

    pub fn view(&self) -> RwLockReadGuard<'_, View> {
        self.view.read().unwrap()
    }

    pub fn get(&self, ino: u64) -> Option<Node> {
        self.view().get(ino).cloned()
    }

    pub fn lookup(&self, parent: u64, name: &str) -> Option<Node> {
        self.view().lookup(parent, name).cloned()
    }

    pub fn children(&self, ino: u64) -> Vec<Node> {
        self.view().children(ino).into_iter().cloned().collect()
    }

    fn writable(&self) -> FsResult<()> {
        if self.download_only {
            return Err(FsError::ReadOnly);
        }
        Ok(())
    }

    fn dir(&self, ino: u64) -> FsResult<Node> {
        let n = self.get(ino).ok_or(FsError::NotFound)?;
        if !n.is_dir {
            return Err(FsError::NotDir);
        }
        Ok(n)
    }

    /// Tamanho e data do arquivo de cache (o que a visão mostra para itens
    /// com conteúdo local).
    fn local_attrs(&self, ino: u64) -> (u64, i64) {
        match std::fs::metadata(self.cache.path(ino)) {
            Ok(md) => (
                md.len(),
                md.modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or_else(now_ms),
            ),
            Err(_) => (0, now_ms()),
        }
    }

    // ---- leitura ----

    /// Garante o conteúdo no disco para leitura. `allow_download` falso
    /// (leitores em segundo plano) só serve o que já está em cache.
    pub async fn open_read(&self, ino: u64, allow_download: bool) -> FsResult<PathBuf> {
        let n = self.get(ino).ok_or(FsError::NotFound)?;
        if n.is_dir {
            return Err(FsError::IsDir);
        }
        if !allow_download && !n.native && !self.cache.is_fresh(&n)? {
            return Err(FsError::Denied);
        }
        let p = self.hydrate_reporting(&n).await?;
        if !n.native {
            let prot = self.cache.pinned_files(&self.view())?;
            let ev = self.cache.evict(self.cache_limit(), &prot)?;
            self.cache_over_limit
                .store(ev.over_limit, Ordering::Relaxed);
        }
        Ok(p)
    }

    // ---- escrita ----

    /// Abre para escrita: garante o conteúdo (a menos que vá truncar).
    pub async fn open_write(&self, ino: u64, truncate: bool) -> FsResult<PathBuf> {
        self.writable()?;
        let n = self.get(ino).ok_or(FsError::NotFound)?;
        if n.is_dir {
            return Err(FsError::IsDir);
        }
        if n.native {
            // Atalhos de documentos nativos não têm conteúdo editável.
            return Err(FsError::ReadOnly);
        }
        let path = self.cache.path(ino);
        if truncate || (n.remote_id.is_none() && path.exists()) {
            if !path.exists() {
                std::fs::write(&path, b"").map_err(|e| FsError::Other(e.into()))?;
            }
            return Ok(path);
        }
        self.hydrate_reporting(&n).await
    }

    /// Hidrata avisando início e fim quando há download de verdade.
    async fn hydrate_reporting(&self, n: &Node) -> FsResult<PathBuf> {
        let downloads = !n.native && !self.cache.is_fresh(n)?;
        if downloads && self.offline.load(Ordering::Relaxed) {
            return Err(FsError::Unavailable("sem rede".into()));
        }
        let path = self.view().path_of(n.ino).unwrap_or_else(|| n.name.clone());
        let emit = |t: Transfer| {
            if let Some(h) = self.on_transfer.lock().unwrap().as_ref() {
                h(t);
            }
        };
        if downloads {
            emit(Transfer::Started {
                path: path.clone(),
                size: n.size,
            });
        }
        let mut r = self.cache.hydrate(n).await;
        if let Err(e) = &r
            && format!("{e:#}").contains("hash do download não confere")
        {
            // O conteúdo baixado é o atual; quem pode estar atrasado é o
            // metadado (o feed de mudanças do Drive às vezes traz a revisão
            // nova com o hash antigo). Relê as mudanças e tenta uma vez mais.
            tracing::info!(pair = %self.name, path = %path, "hash divergente; relendo o remoto e tentando de novo");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let refreshed = crate::remote_sync::RemoteSync {
                provider: self.provider.as_ref(),
                state: &self.state,
                pair: &self.name,
                remote_path: "",
            }
            .refresh(&self.root_id)
            .await;
            if refreshed.is_ok() {
                self.rebuild_view()?;
                if let Some(fresh) = self.get(n.ino) {
                    r = self.cache.hydrate(&fresh).await;
                }
            }
        }
        if downloads {
            emit(Transfer::Finished { path });
        }
        r.map_err(|e| FsError::Unavailable(format!("{e:#}")))
    }

    /// Primeira escrita (ou truncamento) num item: a cópia em cache passa a
    /// ser a única daquela versão e guarda a revisão em que se baseou.
    pub fn begin_write(&self, ino: u64) -> FsResult<()> {
        self.writable()?;
        let n = self.get(ino).ok_or(FsError::NotFound)?;
        let (size, _) = self.local_attrs(ino);
        self.st(|s| {
            let e = s.cache_get(ino)?;
            if e.as_ref().is_some_and(|e| e.dirty) {
                return Ok(());
            }
            // Numa entrada suja, `hash` é o da versão-base (quem lê o hash de
            // uma entrada confere `dirty` antes): o envio usa para distinguir
            // edição remota de revisão que só subiu (o Drive faz isso).
            s.cache_put(&CacheEntry {
                ino,
                rev: e.as_ref().and_then(|e| e.rev.clone()).or(n.rev.clone()),
                hash: n.hash.clone(),
                size,
                last_access: now_ms(),
                dirty: true,
                base_rev: n.rev.clone(),
            })
        })?;
        Ok(())
    }

    /// Conteúdo local mudou (escrita fechada, fsync, truncamento): registra a
    /// gravação no diário, adiada pelo período de estabilidade.
    pub fn content_changed(&self, ino: u64) -> FsResult<()> {
        self.writable()?;
        let n = self.get(ino).ok_or(FsError::NotFound)?;
        let (size, mtime_ms) = self.local_attrs(ino);
        let now = now_ms();
        self.st(|s| {
            if let Some(mut e) = s.cache_get(ino)? {
                e.size = size;
                e.last_access = now;
                s.cache_put(&e)?;
            }
            let base = s.cache_get(ino)?.and_then(|e| e.base_rev).or(n.rev.clone());
            journal::push(
                s,
                ino,
                ViewOp::Write { size, mtime_ms },
                base.as_deref(),
                now,
                now + QUIET_MS,
            )?;
            Ok(())
        })?;
        self.after_change()?;
        Ok(())
    }

    fn check_name(&self, parent: u64, name: &str) -> FsResult<()> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(FsError::InvalidName(name.to_string()));
        }
        let rel = join(&self.view().path_of(parent).unwrap_or_default(), name);
        self.provider
            .validate_name(&rel)
            .map_err(FsError::InvalidName)
    }

    fn pending_key(&self) -> String {
        format!(
            "{}-{}-{}",
            now_ms(),
            std::process::id(),
            self.seq.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// Cria arquivo ou pasta. O item aparece na hora; o envio vem depois.
    pub fn create(&self, parent: u64, name: &str, is_dir: bool) -> FsResult<Node> {
        self.writable()?;
        self.dir(parent)?;
        if self.lookup(parent, name).is_some() {
            return Err(FsError::Exists);
        }
        self.check_name(parent, name)?;
        let now = now_ms();
        let key = self.pending_key();
        let ino = self.st(|s| {
            let ino = s.ino_for_pending(&key)?;
            if !is_dir {
                std::fs::write(self.cache.path(ino), b"")?;
                s.cache_put(&CacheEntry {
                    ino,
                    rev: None,
                    hash: None,
                    size: 0,
                    last_access: now,
                    dirty: true,
                    base_rev: None,
                })?;
            }
            journal::push(
                s,
                ino,
                ViewOp::Create {
                    parent,
                    name: name.to_string(),
                    is_dir,
                    size: 0,
                    mtime_ms: now,
                },
                None,
                now,
                if is_dir { now } else { now + QUIET_MS },
            )?;
            Ok(ino)
        })?;
        self.after_change()?;
        self.get(ino).ok_or(FsError::NotFound)
    }

    fn delete_node(&self, n: &Node) -> FsResult<()> {
        let files = self.view().files_under(n.ino).len() as u64;
        // Itens que nunca chegaram ao provedor: a exclusão só anula a criação,
        // e o conteúdo local deles não tem mais para onde ir.
        let local_only: Vec<u64> = if n.remote_id.is_none() {
            let v = self.view();
            let mut all = v.files_under(n.ino);
            all.push(n.ino);
            all.into_iter()
                .filter(|i| v.get(*i).is_some_and(|x| x.remote_id.is_none()))
                .collect()
        } else {
            Vec::new()
        };
        let now = now_ms();
        self.st(|s| {
            journal::push_delete(s, n.ino, n.parent, &n.name, files, now, self.max_deletes)?;
            let pending: std::collections::HashSet<u64> =
                journal::load(s)?.iter().map(|o| o.ino).collect();
            for ino in &local_only {
                if !pending.contains(ino) {
                    let _ = std::fs::remove_file(self.cache.path(*ino));
                    s.forget_ino(*ino)?;
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn unlink(&self, parent: u64, name: &str) -> FsResult<()> {
        self.writable()?;
        let n = self.lookup(parent, name).ok_or(FsError::NotFound)?;
        if n.is_dir {
            return Err(FsError::IsDir);
        }
        self.delete_node(&n)?;
        self.after_change()?;
        Ok(())
    }

    pub fn rmdir(&self, parent: u64, name: &str) -> FsResult<()> {
        self.writable()?;
        let n = self.lookup(parent, name).ok_or(FsError::NotFound)?;
        if !n.is_dir {
            return Err(FsError::NotDir);
        }
        if !self.children(n.ino).is_empty() {
            return Err(FsError::NotEmpty);
        }
        self.delete_node(&n)?;
        self.after_change()?;
        Ok(())
    }

    /// Rename/move. Um destino existente é substituído (como no POSIX): ele
    /// vai para a lixeira, a menos que seja o padrão de editor (temporário
    /// novo por cima do original), que vira gravação no original.
    /// Devolve o inode que ficou no destino.
    pub fn rename(&self, parent: u64, name: &str, newparent: u64, newname: &str) -> FsResult<u64> {
        self.writable()?;
        let src = self.lookup(parent, name).ok_or(FsError::NotFound)?;
        self.dir(newparent)?;
        if parent == newparent && name == newname {
            return Ok(src.ino);
        }
        self.check_name(newparent, newname)?;
        if let Some(dst) = self.lookup(newparent, newname) {
            if dst.is_dir != src.is_dir {
                return Err(if dst.is_dir {
                    FsError::IsDir
                } else {
                    FsError::NotDir
                });
            }
            if dst.is_dir && !self.children(dst.ino).is_empty() {
                return Err(FsError::NotEmpty);
            }
            self.delete_node(&dst)?;
        }
        let now = now_ms();
        let pushed = self.st(|s| {
            journal::push(
                s,
                src.ino,
                ViewOp::Move {
                    parent: newparent,
                    name: newname.to_string(),
                },
                None,
                now,
                now,
            )
        })?;
        let mut result = src.ino;
        if let Pushed::Merged { from, into } = pushed {
            // Padrão de editor: o temporário (`from`) toma o lugar do original
            // (`into`) e herda o id remoto dele. O inode que fica é o do
            // temporário, porque é a ele que o kernel ligou o nome depois do
            // rename; o conteúdo vira uma gravação no item original.
            let (remote_id, base) = self.st(|s| {
                let id = s.remote_of_ino(into)?.context("original sem id remoto")?;
                let rev = s.remote_item(&id)?.map(|i| i.rev);
                Ok((id, rev))
            })?;
            let pinned = self.st(|s| Ok(s.pinned()?.contains(&into)))?;
            self.st(|s| {
                let _ = std::fs::remove_file(self.cache.path(into));
                s.forget_ino(into)?;
                s.bind_pending(from, &remote_id)?;
                if pinned {
                    s.set_pinned(from, true)?;
                }
                s.cache_put(&CacheEntry {
                    ino: from,
                    rev: base.clone(),
                    hash: None,
                    size: 0,
                    last_access: now,
                    dirty: true,
                    base_rev: base.clone(),
                })?;
                Ok(())
            })?;
            self.after_change()?;
            self.content_changed(from)?;
            result = from;
        }
        self.after_change()?;
        Ok(result)
    }

    /// Aplica as mudanças remotas. Numa listagem completa (primeira montagem
    /// ou cursor invalidado), cada lote é gravado assim que chega e a visão é
    /// refeita a cada 2 s: a pasta vai se preenchendo em vez de ficar vazia
    /// até o fim. `on_count` recebe o total de itens listados até o momento.
    pub async fn refresh_remote(
        &self,
        remote_path: &str,
        on_count: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<crate::remote_sync::RemoteChanges> {
        let count = AtomicU64::new(0);
        // Primeiro lote aparece na hora; depois, a cada 2 s.
        let last_view: Mutex<Option<std::time::Instant>> = Mutex::new(None);
        let on_batch = |batch: &[crate::model::RemoteItem]| {
            let n = count.fetch_add(batch.len() as u64, Ordering::Relaxed) + batch.len() as u64;
            on_count(n);
            if self.st(|s| s.upsert_remote(batch)).is_err() {
                return;
            }
            let mut last = last_view.lock().unwrap();
            if last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2)) {
                *last = Some(std::time::Instant::now());
                let _ = self.rebuild_view();
            }
        };
        crate::remote_sync::RemoteSync {
            provider: self.provider.as_ref(),
            state: &self.state,
            pair: &self.name,
            remote_path,
        }
        .refresh_with_progress(&self.root_id, &on_batch)
        .await
    }

    /// Limite atual do cache (pode mudar sem remontar).
    pub fn cache_limit(&self) -> u64 {
        self.cache_limit.load(Ordering::Relaxed)
    }

    /// Novo limite do cache; o despejo passa a usá-lo na próxima abertura.
    pub fn set_cache_limit(&self, bytes: u64) {
        self.cache_limit.store(bytes, Ordering::Relaxed);
    }

    fn facts(&self) -> Result<super::availability::Facts> {
        let dir = self.cache.path(0);
        let dir = dir.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        self.st(|s| super::availability::Facts::load(s, &dir))
    }

    /// Disponibilidade de um item (na nuvem, offline, sempre offline, enviando).
    pub fn availability(&self, ino: u64) -> Result<Option<super::availability::Availability>> {
        let f = self.facts()?;
        Ok(super::availability::state_of(&self.view(), &f, ino))
    }

    /// Conteúdo de uma pasta com o estado de cada item.
    pub fn list_dir(&self, ino: u64, limit: usize) -> Result<Option<super::availability::Listing>> {
        let f = self.facts()?;
        Ok(super::availability::list_dir(&self.view(), &f, ino, limit))
    }

    /// "Sempre manter offline": fixa e acorda o laço do par, que baixa o que
    /// faltar na hora.
    pub fn keep_offline(&self, ino: u64) -> FsResult<()> {
        self.set_pinned(ino, true)?;
        self.journal_changed.notify_one();
        Ok(())
    }

    /// "Liberar espaço": desafixa o item e os fixados abaixo dele, e tira do
    /// cache o que pode ser baixado de novo (abertos saem ao fechar; editados
    /// ficam). Devolve o resumo.
    pub fn free(&self, ino: u64) -> FsResult<FreeReport> {
        let files = {
            let v = self.view();
            if v.get(ino).is_none() {
                return Err(FsError::NotFound);
            }
            v.files_under(ino)
        };
        let pins = self.st(|s| s.pinned())?;
        for p in pins {
            if p == ino || self.is_under(p, ino) {
                self.st(|s| s.set_pinned(p, false))?;
            }
        }
        let mut r = FreeReport::default();
        for f in files {
            match self.cache.free_file(f)? {
                super::cache::Freed::Now(b) => {
                    r.freed_files += 1;
                    r.freed_bytes += b;
                }
                super::cache::Freed::OnClose => r.on_close += 1,
                super::cache::Freed::KeptDirty => r.kept_dirty += 1,
                super::cache::Freed::NotCached => {}
            }
        }
        Ok(r)
    }

    /// `ino` está abaixo de `ancestor` na visão?
    fn is_under(&self, ino: u64, ancestor: u64) -> bool {
        let v = self.view();
        let mut cur = ino;
        for _ in 0..1024 {
            match v.get(cur) {
                Some(n) if n.ino != ROOT_INO => {
                    if n.parent == ancestor {
                        return true;
                    }
                    cur = n.parent;
                }
                _ => return false,
            }
        }
        false
    }

    /// Fixa ou desafixa (CLI `pin`/`unpin`).
    pub fn set_pinned(&self, ino: u64, pinned: bool) -> FsResult<()> {
        self.get(ino).ok_or(FsError::NotFound)?;
        self.cache.set_pinned(ino, pinned)?;
        Ok(())
    }

    /// Arquivos com exclusão retida.
    pub fn held_deletes(&self) -> Result<u64> {
        self.st(|s| journal::held_deletes(s))
    }

    /// Operações ainda não aplicadas no provedor.
    pub fn pending(&self) -> Result<usize> {
        self.st(|s| Ok(journal::load(s)?.len()))
    }

    pub fn root(&self) -> Node {
        self.get(ROOT_INO).expect("raiz sempre existe na visão")
    }
}
