//! Disponibilidade de cada item de um par sob demanda: na nuvem, offline (em
//! cache), sempre offline (fixado) ou enviando. Função pura sobre a visão, o
//! cache, os fixados e o diário: a CLI, o painel e o atributo estendido da
//! montagem usam o mesmo cálculo.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::ROOT_INO;
use super::cache::same_content;
use super::journal;
use super::store::CacheEntry;
use super::view::View;
use crate::state::State;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    /// Só no provedor; abrir baixa.
    Cloud,
    /// Conteúdo em cache, pode sair dele se o espaço for preciso.
    Offline,
    /// Fixado (por ele ou por uma pasta acima): sempre no disco.
    Pinned,
    /// Alteração local ainda não enviada.
    Syncing,
    /// Espelho: no disco e em dia com o provedor.
    Synced,
}

impl Availability {
    pub fn as_str(self) -> &'static str {
        match self {
            Availability::Cloud => "cloud",
            Availability::Offline => "offline",
            Availability::Pinned => "pinned",
            Availability::Syncing => "syncing",
            Availability::Synced => "synced",
        }
    }
}

/// O que o cálculo precisa saber além da visão.
#[derive(Debug, Default, Clone)]
pub struct Facts {
    /// Inodes fixados diretamente.
    pub pins: HashSet<u64>,
    /// Entradas do cache cujo arquivo existe no disco.
    pub cache: HashMap<u64, CacheEntry>,
    /// Inodes com operação no diário.
    pub pending: HashSet<u64>,
}

impl Facts {
    /// Lê do estado do par (o arquivo de cache precisa existir em `cache_dir`).
    pub fn load(st: &State, cache_dir: &Path) -> Result<Self> {
        let pins = st.pinned()?.into_iter().collect();
        let cache = st
            .cache_all_by_access()?
            .into_iter()
            .filter(|e| cache_dir.join(e.ino.to_string()).exists())
            .map(|e| (e.ino, e))
            .collect();
        let pending = journal::load(st)?.into_iter().map(|o| o.ino).collect();
        Ok(Self {
            pins,
            cache,
            pending,
        })
    }
}

/// O item ou uma pasta acima dele está fixado?
pub fn pinned_by(view: &View, pins: &HashSet<u64>, mut ino: u64) -> bool {
    for _ in 0..1024 {
        if pins.contains(&ino) {
            return true;
        }
        match view.get(ino) {
            Some(n) if n.ino != ROOT_INO => ino = n.parent,
            _ => return false,
        }
    }
    false
}

/// Estado de um item. Pastas: fixadas ou na nuvem.
pub fn state_of(view: &View, f: &Facts, ino: u64) -> Option<Availability> {
    let n = view.get(ino)?;
    if n.is_dir {
        return Some(if pinned_by(view, &f.pins, ino) {
            Availability::Pinned
        } else {
            Availability::Cloud
        });
    }
    let cached = f.cache.get(&ino);
    if f.pending.contains(&ino) || cached.is_some_and(|e| e.dirty) {
        return Some(Availability::Syncing);
    }
    if pinned_by(view, &f.pins, ino) {
        return Some(Availability::Pinned);
    }
    // Atalhos de documentos nativos são gerados localmente, sem rede.
    if n.native || cached.is_some_and(|e| same_content(e, n)) {
        return Some(Availability::Offline);
    }
    Some(Availability::Cloud)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub state: Availability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    /// Caminho relativo à raiz do par.
    pub path: String,
    pub state: Availability,
    /// Itens na pasta (pode ser maior que `items.len()`).
    pub total: usize,
    pub items: Vec<Entry>,
}

/// Conteúdo de uma pasta (pastas primeiro, depois por nome), até `limit` itens.
pub fn list_dir(view: &View, f: &Facts, ino: u64, limit: usize) -> Option<Listing> {
    let dir = view.get(ino)?;
    if !dir.is_dir {
        return None;
    }
    let mut kids = view.children(ino);
    kids.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let total = kids.len();
    let items = kids
        .into_iter()
        .take(limit)
        .filter_map(|k| {
            Some(Entry {
                name: k.name.clone(),
                dir: k.is_dir,
                size: k.size,
                state: state_of(view, f, k.ino)?,
            })
        })
        .collect();
    Some(Listing {
        path: view.path_of(ino).unwrap_or_default(),
        state: state_of(view, f, ino)?,
        total,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RemoteItem;
    use crate::ondemand::view::ViewOp;

    fn item(id: &str, parent: &str, name: &str, dir: bool) -> RemoteItem {
        RemoteItem {
            id: id.into(),
            parent_id: Some(parent.into()),
            name: name.into(),
            is_dir: dir,
            size: if dir { 0 } else { 10 },
            mtime_ms: 1,
            rev: format!("r-{id}"),
            hash: (!dir).then(|| format!("h-{id}")),
            native: false,
        }
    }

    fn cache(ino: u64, hash: &str, dirty: bool) -> CacheEntry {
        CacheEntry {
            ino,
            rev: Some("x".into()),
            hash: Some(hash.into()),
            size: 10,
            last_access: 0,
            dirty,
            base_rev: None,
        }
    }

    /// raiz ─ nuvem.txt(2) offline.txt(3) editado.txt(4) Fixa(5) ─ Sub(6) ─ f.txt(7)
    fn view() -> View {
        View::build(
            "root",
            vec![
                (2, item("a", "root", "nuvem.txt", false)),
                (3, item("b", "root", "offline.txt", false)),
                (4, item("c", "root", "editado.txt", false)),
                (5, item("d", "root", "Fixa", true)),
                (6, item("e", "d", "Sub", true)),
                (7, item("f", "e", "f.txt", false)),
            ],
            &[(
                8,
                ViewOp::Create {
                    parent: ROOT_INO,
                    name: "novo.txt".into(),
                    is_dir: false,
                    size: 1,
                    mtime_ms: 1,
                },
            )],
        )
    }

    fn facts() -> Facts {
        Facts {
            pins: HashSet::from([5]),
            cache: HashMap::from([(3, cache(3, "h-b", false)), (4, cache(4, "h-c", true))]),
            pending: HashSet::from([8]),
        }
    }

    #[test]
    fn precedencia_dos_estados() {
        let (v, f) = (view(), facts());
        assert_eq!(state_of(&v, &f, 2), Some(Availability::Cloud));
        assert_eq!(state_of(&v, &f, 3), Some(Availability::Offline));
        assert_eq!(state_of(&v, &f, 4), Some(Availability::Syncing));
        assert_eq!(state_of(&v, &f, 8), Some(Availability::Syncing));
        // Fixação herdada de pasta acima, inclusive fora do cache.
        assert_eq!(state_of(&v, &f, 7), Some(Availability::Pinned));
        assert_eq!(state_of(&v, &f, 6), Some(Availability::Pinned));
        assert_eq!(state_of(&v, &f, ROOT_INO), Some(Availability::Cloud));
        assert_eq!(state_of(&v, &f, 99), None);
    }

    #[test]
    fn copia_desatualizada_nao_conta_como_offline() {
        let v = view();
        let mut f = facts();
        f.cache.insert(2, cache(2, "hash-velho", false));
        assert_eq!(state_of(&v, &f, 2), Some(Availability::Cloud));
    }

    #[test]
    fn edicao_pendente_vence_a_fixacao() {
        let v = view();
        let mut f = facts();
        f.pending.insert(7);
        assert_eq!(state_of(&v, &f, 7), Some(Availability::Syncing));
    }

    #[test]
    fn listagem_com_pastas_primeiro_e_limite() {
        let (v, f) = (view(), facts());
        let l = list_dir(&v, &f, ROOT_INO, 3).unwrap();
        assert_eq!(l.total, 5);
        let names: Vec<&str> = l.items.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Fixa", "editado.txt", "novo.txt"]);
        assert!(l.items[0].dir);
        let json = serde_json::to_value(&l).unwrap();
        assert_eq!(json["items"][0]["state"], "pinned");
        assert!(list_dir(&v, &f, 2, 10).is_none(), "arquivo não é pasta");
    }
}
