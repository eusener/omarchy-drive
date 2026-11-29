//! Caminho de um par → item remoto, para versões e links, nos dois modos.
//!
//! - Espelho: pela `base` (último estado sincronizado) e pelo arquivo local; a
//!   alteração pendente é conferida pelo conteúdo (hash), não só pela data.
//! - Sob demanda: pela visão (árvore remota + diário), pelo cache e pelo diário.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};

use crate::config::{Config, PairMode, SyncPair};
use crate::hash::hash_file;
use crate::model::{HashKind, RemoteItem};
use crate::ondemand::{journal, pair::build_view};
use crate::state::State;

/// Arquivo ainda sendo escrito (mtime mais recente que isso) conta como pendente.
const WRITING_WINDOW: Duration = Duration::from_secs(2);

/// Item remoto de um caminho e se há alteração local ainda não enviada.
#[derive(Debug, Clone)]
pub struct Located {
    pub item: RemoteItem,
    pub pending: bool,
}

/// Por que um caminho não serve para versões ou links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocateError {
    OutsidePairs,
    NotFound,
    Folder,
    Native,
    NotUploaded,
}

impl std::fmt::Display for LocateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            LocateError::OutsidePairs => "o caminho não está num par",
            LocateError::NotFound => "o item não existe no par",
            LocateError::Folder => "é uma pasta: versões só existem para arquivos",
            LocateError::Native => {
                "documento do Google: o histórico desses documentos fica no Google Docs"
            }
            LocateError::NotUploaded => "o arquivo ainda está sendo enviado",
        })
    }
}

impl std::error::Error for LocateError {}

/// Caminho absoluto e real (resolve `..` e links simbólicos da parte que existe).
pub fn canonical(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(c) = abs.canonicalize() {
        return c;
    }
    // Parte final ainda inexistente: canoniza o maior ancestral que existe.
    let mut rest = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            rest.push(name.to_os_string());
        }
        if let Ok(c) = parent.canonicalize() {
            let mut out = c;
            for n in rest.iter().rev() {
                out.push(n);
            }
            return out;
        }
        cur = parent;
    }
    abs
}

/// Par que contém o caminho (já canônico) e o caminho relativo dentro dele.
pub fn find_pair<'a>(cfg: &'a Config, abs: &Path) -> Result<(&'a SyncPair, String), LocateError> {
    cfg.pairs
        .iter()
        .find_map(|p| {
            let root = canonical(&p.local);
            abs.strip_prefix(&root)
                .ok()
                .map(|rel| (p, rel.to_string_lossy().trim_matches('/').to_string()))
        })
        .ok_or(LocateError::OutsidePairs)
}

/// Resolve `rel` dentro de `pair`. `kind` é o hash do provedor do par.
pub fn resolve(st: &State, pair: &SyncPair, rel: &str, kind: HashKind) -> Result<Located> {
    match pair.mode {
        PairMode::Mirror => resolve_mirror(st, pair, rel, kind),
        PairMode::OnDemand => resolve_ondemand(st, rel),
    }
}

/// Item remoto de qualquer tipo (arquivo, pasta ou documento nativo), para o
/// link. Recusa só o que não existe ou ainda não foi enviado.
pub fn resolve_item(st: &State, pair: &SyncPair, rel: &str) -> Result<RemoteItem> {
    match pair.mode {
        PairMode::Mirror => {
            if rel.is_empty() {
                let root = st
                    .get(crate::remote_sync::KV_ROOT)?
                    .ok_or(LocateError::NotFound)?;
                // A raiz nem sempre está na árvore salva: basta o id para o link.
                return Ok(st.remote_item(&root)?.unwrap_or(RemoteItem {
                    id: root,
                    parent_id: None,
                    name: String::new(),
                    is_dir: true,
                    size: 0,
                    mtime_ms: 0,
                    rev: String::new(),
                    hash: None,
                    native: false,
                }));
            }
            let base = st.load_base()?;
            match base.get(rel) {
                Some(b) => Ok(st.remote_item(&b.remote_id)?.ok_or(LocateError::NotFound)?),
                None if pair.local.join(rel).exists() => Err(LocateError::NotUploaded.into()),
                None => Err(LocateError::NotFound.into()),
            }
        }
        PairMode::OnDemand => {
            let view = build_view(st)?;
            let ino = view.resolve(rel).ok_or(LocateError::NotFound)?;
            let n = view.get(ino).ok_or(LocateError::NotFound)?;
            let id = n.remote_id.clone().ok_or(LocateError::NotUploaded)?;
            Ok(RemoteItem {
                id,
                parent_id: view.get(n.parent).and_then(|p| p.remote_id.clone()),
                name: n.name.clone(),
                is_dir: n.is_dir,
                size: n.size,
                mtime_ms: n.mtime_ms,
                rev: n.rev.clone().unwrap_or_default(),
                hash: n.hash.clone(),
                native: n.native,
            })
        }
    }
}

fn resolve_mirror(st: &State, pair: &SyncPair, rel: &str, kind: HashKind) -> Result<Located> {
    let local = pair.local.join(rel);
    let base = st.load_base()?;
    let Some(b) = base.get(rel) else {
        // Existe no disco mas não na base: novo, ou renomeado sem propagar.
        return Err(if local.exists() {
            LocateError::NotUploaded
        } else {
            LocateError::NotFound
        }
        .into());
    };
    let item = st.remote_item(&b.remote_id)?.ok_or(LocateError::NotFound)?;
    if item.is_dir || b.is_dir {
        return Err(LocateError::Folder.into());
    }
    if item.native {
        return Err(LocateError::Native.into());
    }
    let pending = match std::fs::symlink_metadata(&local) {
        // Apagado localmente sem propagar ainda: é uma alteração pendente.
        Err(_) => true,
        Ok(md) => local_differs(&local, &md, b.size, b.hash.as_deref(), kind)
            .with_context(|| format!("conferindo {}", local.display()))?,
    };
    Ok(Located { item, pending })
}

/// O arquivo local tem conteúdo diferente do último sincronizado?
fn local_differs(
    path: &Path,
    md: &std::fs::Metadata,
    size: u64,
    hash: Option<&str>,
    kind: HashKind,
) -> Result<bool> {
    let recent = md
        .modified()
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < WRITING_WINDOW);
    if recent {
        return Ok(true);
    }
    // Pelo conteúdo: uma edição pode preservar tamanho e data.
    match hash {
        Some(h) => Ok(hash_file(kind, path)? != h),
        None => Ok(md.size() != size),
    }
}

fn resolve_ondemand(st: &State, rel: &str) -> Result<Located> {
    let view = build_view(st)?;
    let ino = view.resolve(rel).ok_or(LocateError::NotFound)?;
    let n = view.get(ino).ok_or(LocateError::NotFound)?;
    if n.is_dir {
        return Err(LocateError::Folder.into());
    }
    if n.native {
        return Err(LocateError::Native.into());
    }
    let Some(id) = n.remote_id.clone() else {
        return Err(LocateError::NotUploaded.into());
    };
    let dirty = st.cache_get(ino)?.is_some_and(|e| e.dirty);
    let queued = journal::load(st)?.iter().any(|o| o.ino == ino);
    let parent_id = view.get(n.parent).and_then(|p| p.remote_id.clone());
    Ok(Located {
        item: RemoteItem {
            id,
            parent_id,
            name: n.name.clone(),
            is_dir: false,
            size: n.size,
            mtime_ms: n.mtime_ms,
            rev: n.rev.clone().unwrap_or_default(),
            hash: n.hash.clone(),
            native: false,
        },
        pending: dirty || queued,
    })
}

/// Conteúdo de uma pasta de um par espelho: o que está no disco (sem os
/// ignorados), cada arquivo `synced` ou `syncing`, pastas primeiro e depois
/// por nome, até `limit` itens.
pub fn list_mirror(
    st: &State,
    pair: &SyncPair,
    rel: &str,
    kind: HashKind,
    limit: usize,
) -> Result<crate::ondemand::availability::Listing> {
    use crate::ondemand::availability::{Availability, Entry, Listing};
    let dir = pair.local.join(rel);
    let ignore = crate::ignore::Ignore::new(&pair.ignore, &pair.include)?;
    let base = st.load_base()?;
    let mut items = Vec::new();
    for e in std::fs::read_dir(&dir).with_context(|| format!("lendo {}", dir.display()))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let path = crate::model::join(rel, &name);
        if ignore.is_ignored(&path) {
            continue;
        }
        let md = e.metadata()?;
        if md.is_dir() {
            items.push(Entry {
                name,
                dir: true,
                size: 0,
                state: Availability::Synced,
            });
            continue;
        }
        let synced = match base.get(&path) {
            None => false,
            Some(b) => {
                let remote_newer = st
                    .remote_item(&b.remote_id)?
                    .is_some_and(|r| r.rev != b.remote_rev);
                let same_meta =
                    md.size() == b.size && crate::engine::mtime_ns(&md) == b.local_mtime_ns;
                let recent = md
                    .modified()
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age < WRITING_WINDOW);
                // Lista rápida: hash só quando tamanho ou data mudaram.
                !remote_newer
                    && !recent
                    && (same_meta
                        || b.hash
                            .as_deref()
                            .is_some_and(|h| hash_file(kind, &e.path()).is_ok_and(|got| got == h)))
            }
        };
        items.push(Entry {
            name,
            dir: false,
            size: md.size(),
            state: if synced {
                Availability::Synced
            } else {
                Availability::Syncing
            },
        });
    }
    items.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let total = items.len();
    items.truncate(limit);
    Ok(Listing {
        path: rel.to_string(),
        state: Availability::Synced,
        total,
        items,
    })
}
