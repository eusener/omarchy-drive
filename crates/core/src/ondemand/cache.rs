//! Cache de conteúdo de um par sob demanda: hidratação (download conferido
//! pelo hash, uma vez por item mesmo com aberturas simultâneas), despejo dos
//! menos usados, itens fixados e invalidação por revisão remota nova.
//!
//! Fica no diretório de estado (não em `~/.cache`): um arquivo com edição
//! pendente é a única cópia daquela versão.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};

use super::store::CacheEntry;
use super::view::{Node, View};
use crate::engine::{fetch_verified, now_ms, tmp_suffix};
use crate::model::RemoteItem;
use crate::provider::Provider;
use crate::state::State;

/// Resultado de um despejo.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Eviction {
    /// Inodes que saíram do cache.
    pub evicted: Vec<u64>,
    /// Bytes em cache depois do despejo.
    pub used: u64,
    /// Ainda acima do limite (só sobraram itens protegidos).
    pub over_limit: bool,
}

pub struct ContentCache {
    dir: PathBuf,
    provider: Arc<dyn Provider>,
    state: Arc<Mutex<State>>,
    /// Uma trava por item: aberturas simultâneas esperam o mesmo download.
    locks: Mutex<HashMap<u64, Arc<tokio::sync::Mutex<()>>>>,
    /// Descritores abertos por item (nunca despejados).
    open: Mutex<HashMap<u64, usize>>,
    /// "Liberar espaço" pedido com o arquivo aberto: sai quando fechar.
    free_on_close: Mutex<HashSet<u64>>,
}

/// Resultado de liberar o espaço de um arquivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freed {
    /// Saiu do cache (bytes liberados).
    Now(u64),
    /// Aberto: sai quando o último descritor fechar.
    OnClose,
    /// Edição ainda não enviada: fica.
    KeptDirty,
    /// Não estava em cache.
    NotCached,
}

impl ContentCache {
    pub fn new(
        dir: PathBuf,
        provider: Arc<dyn Provider>,
        state: Arc<Mutex<State>>,
    ) -> Result<Self> {
        std::fs::create_dir_all(dir.join("natives"))
            .with_context(|| format!("criando {}", dir.display()))?;
        Ok(Self {
            dir,
            provider,
            state,
            locks: Mutex::new(HashMap::new()),
            open: Mutex::new(HashMap::new()),
            free_on_close: Mutex::new(HashSet::new()),
        })
    }

    fn st<T>(&self, f: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        f(&mut self.state.lock().unwrap())
    }

    /// Arquivo de cache do item.
    pub fn path(&self, ino: u64) -> PathBuf {
        self.dir.join(ino.to_string())
    }

    fn native_path(&self, ino: u64) -> PathBuf {
        self.dir.join("natives").join(ino.to_string())
    }

    fn lock_for(&self, ino: u64) -> Arc<tokio::sync::Mutex<()>> {
        self.locks.lock().unwrap().entry(ino).or_default().clone()
    }

    /// Cópia em cache utilizável para o item na revisão atual da visão?
    pub fn is_fresh(&self, node: &Node) -> Result<bool> {
        let Some(e) = self.st(|s| s.cache_get(node.ino))? else {
            return Ok(false);
        };
        Ok((e.dirty || same_content(&e, node)) && self.path(node.ino).exists())
    }

    /// Garante o conteúdo do arquivo no disco e devolve o caminho dele.
    /// Documentos nativos são gerados localmente, fora da contabilidade do cache.
    pub async fn hydrate(&self, node: &Node) -> Result<PathBuf> {
        if node.is_dir {
            bail!("{} é uma pasta", node.name);
        }
        let lock = self.lock_for(node.ino);
        let _g = lock.lock().await;

        if node.native {
            let dst = self.native_path(node.ino);
            self.fetch_into(node, &dst).await?;
            return Ok(dst);
        }
        if self.is_fresh(node)? {
            self.touch(node.ino)?;
            return Ok(self.path(node.ino));
        }
        if node.remote_id.is_none() {
            bail!("{} ainda não tem conteúdo no provedor", node.name);
        }
        let dst = self.path(node.ino);
        let hash = self.fetch_into(node, &dst).await?;
        self.st(|s| {
            s.cache_put(&CacheEntry {
                ino: node.ino,
                rev: node.rev.clone(),
                hash: Some(hash),
                size: std::fs::metadata(&dst)?.len(),
                last_access: now_ms(),
                dirty: false,
                base_rev: None,
            })
        })?;
        Ok(dst)
    }

    async fn fetch_into(&self, node: &Node, dst: &Path) -> Result<String> {
        let item = RemoteItem {
            id: node.remote_id.clone().context("item sem id remoto")?,
            parent_id: None,
            name: node.name.clone(),
            is_dir: false,
            size: node.size,
            mtime_ms: node.mtime_ms,
            rev: node.rev.clone().unwrap_or_default(),
            hash: node.hash.clone(),
            native: node.native,
        };
        let tmp = self.dir.join(format!(".tmp-{}", tmp_suffix()));
        let hash = fetch_verified(self.provider.as_ref(), &item, &tmp).await?;
        if let Err(e) = std::fs::rename(&tmp, dst) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e).with_context(|| format!("gravando {}", dst.display()));
        }
        Ok(hash)
    }

    /// Marca o item como usado agora (ordem do despejo).
    pub fn touch(&self, ino: u64) -> Result<()> {
        self.st(|s| {
            if let Some(mut e) = s.cache_get(ino)? {
                e.last_access = now_ms();
                s.cache_put(&e)?;
            }
            Ok(())
        })
    }

    pub fn opened(&self, ino: u64) {
        *self.open.lock().unwrap().entry(ino).or_default() += 1;
    }

    pub fn closed(&self, ino: u64) {
        let last = {
            let mut o = self.open.lock().unwrap();
            match o.get_mut(&ino) {
                Some(n) => {
                    *n = n.saturating_sub(1);
                    if *n == 0 {
                        o.remove(&ino);
                        true
                    } else {
                        false
                    }
                }
                None => false,
            }
        };
        if last && self.free_on_close.lock().unwrap().remove(&ino) {
            // Liberado enquanto aberto; só sai se não foi editado nesse meio.
            let _ = self.free_file(ino);
        }
    }

    /// "Liberar espaço" de um arquivo: sai do cache se estiver limpo e
    /// fechado; aberto, sai ao fechar; editado, fica.
    pub fn free_file(&self, ino: u64) -> Result<Freed> {
        let Some(e) = self.st(|s| s.cache_get(ino))? else {
            return Ok(Freed::NotCached);
        };
        if e.dirty {
            return Ok(Freed::KeptDirty);
        }
        if self.is_open(ino) {
            self.free_on_close.lock().unwrap().insert(ino);
            return Ok(Freed::OnClose);
        }
        self.drop_copy(ino)?;
        Ok(Freed::Now(e.size))
    }

    pub fn is_open(&self, ino: u64) -> bool {
        self.open.lock().unwrap().contains_key(&ino)
    }

    /// Libera espaço até caber em `limit`, removendo primeiro os usados há
    /// mais tempo. Itens com edição pendente, abertos ou em `protected`
    /// (fixados) nunca saem.
    pub fn evict(&self, limit: u64, protected: &HashSet<u64>) -> Result<Eviction> {
        let entries = self.st(|s| s.cache_all_by_access())?;
        let mut used: u64 = entries.iter().map(|e| e.size).sum();
        let mut out = Eviction::default();
        for e in entries {
            if used <= limit {
                break;
            }
            if e.dirty || protected.contains(&e.ino) || self.is_open(e.ino) {
                continue;
            }
            self.drop_copy(e.ino)?;
            used -= e.size;
            out.evicted.push(e.ino);
        }
        out.used = used;
        out.over_limit = used > limit;
        Ok(out)
    }

    fn drop_copy(&self, ino: u64) -> Result<()> {
        match std::fs::remove_file(self.path(ino)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        self.st(|s| s.cache_remove(ino))
    }

    /// Arquivos protegidos do despejo por estarem fixados (direta ou por pasta).
    pub fn pinned_files(&self, view: &View) -> Result<HashSet<u64>> {
        self.st(|s| pinned_files(s, view))
    }

    /// Fixa ou desafixa um arquivo ou pasta. Fixar não baixa nada aqui: quem
    /// baixa é [`sync_pins`](Self::sync_pins).
    pub fn set_pinned(&self, ino: u64, pinned: bool) -> Result<()> {
        self.st(|s| s.set_pinned(ino, pinned))
    }

    /// Baixa o que estiver fixado e não estiver em dia no cache (inclusive
    /// arquivos novos em pastas fixadas e revisões remotas novas). Devolve os
    /// inodes baixados; falhas individuais não interrompem os demais.
    pub async fn sync_pins(&self, view: &View) -> Result<(Vec<u64>, Vec<(u64, String)>)> {
        let mut done = Vec::new();
        let mut failed = Vec::new();
        let mut files: Vec<u64> = self.pinned_files(view)?.into_iter().collect();
        files.sort();
        for ino in files {
            let Some(node) = view.get(ino) else { continue };
            if self.is_fresh(node)? {
                continue;
            }
            match self.hydrate(node).await {
                Ok(_) => done.push(ino),
                Err(e) => failed.push((ino, format!("{e:#}"))),
            }
        }
        Ok((done, failed))
    }

    /// Descarta cópias limpas que não correspondem mais à visão (revisão
    /// remota nova ou item apagado). Devolve os inodes invalidados, para o
    /// kernel esquecer o que tinha em memória.
    pub fn invalidate_stale(&self, view: &View) -> Result<Vec<u64>> {
        let entries = self.st(|s| s.cache_all_by_access())?;
        let mut out = Vec::new();
        for e in entries {
            if e.dirty {
                continue;
            }
            let stale = match view.get(e.ino) {
                None => true,
                Some(n) => !same_content(&e, n),
            };
            if stale {
                self.drop_copy(e.ino)?;
                out.push(e.ino);
            }
        }
        Ok(out)
    }

    pub fn used(&self) -> Result<u64> {
        self.st(|s| s.cache_used())
    }
}

/// A cópia em cache tem o conteúdo do item remoto? Pelo hash quando os dois
/// lados o têm: o provedor pode trocar a revisão sem mudar o conteúdo (o Drive
/// incrementa a versão depois de processar um envio), e isso não pode custar
/// um download nem tirar o arquivo do uso offline.
pub(crate) fn same_content(e: &CacheEntry, n: &Node) -> bool {
    match (&e.hash, &n.hash) {
        (Some(a), Some(b)) => a == b,
        _ => e.rev == n.rev,
    }
}

/// Arquivos fixados, direta ou por pasta.
pub fn pinned_files(st: &State, view: &View) -> Result<HashSet<u64>> {
    Ok(st
        .pinned()?
        .into_iter()
        .flat_map(|p| view.files_under(p))
        .filter(|i| view.get(*i).is_some_and(|n| !n.native))
        .collect())
}

/// `cache --clear`: remove do cache tudo o que pode ser baixado de novo
/// (nunca edições pendentes nem itens em `protected`). Devolve itens e bytes.
pub fn clear_clean(st: &State, dir: &Path, protected: &HashSet<u64>) -> Result<(usize, u64)> {
    let mut n = 0;
    let mut bytes = 0;
    for e in st.cache_all_by_access()? {
        if e.dirty || protected.contains(&e.ino) {
            continue;
        }
        match std::fs::remove_file(dir.join(e.ino.to_string())) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        st.cache_remove(e.ino)?;
        n += 1;
        bytes += e.size;
    }
    Ok((n, bytes))
}

/// "Liberar espaço" sem o daemon (sem montagem, logo sem arquivos abertos):
/// desafixa `ino` e os fixados abaixo e remove do cache os arquivos limpos da
/// subárvore. Devolve (arquivos liberados, bytes, editados mantidos).
pub fn free_offline(st: &State, view: &View, dir: &Path, ino: u64) -> Result<(usize, u64, usize)> {
    for p in st.pinned()? {
        if p == ino || super::availability::pinned_by(view, &HashSet::from([ino]), p) {
            st.set_pinned(p, false)?;
        }
    }
    let (mut n, mut bytes, mut kept) = (0, 0, 0);
    for f in view.files_under(ino) {
        let Some(e) = st.cache_get(f)? else { continue };
        if e.dirty {
            kept += 1;
            continue;
        }
        match std::fs::remove_file(dir.join(f.to_string())) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        st.cache_remove(f)?;
        n += 1;
        bytes += e.size;
    }
    Ok((n, bytes, kept))
}
