//! Visão da montagem: a árvore remota com as operações locais pendentes
//! aplicadas por cima. Função pura: quem chama traz os itens remotos (já com
//! inode) e o diário; nada aqui toca disco nem rede.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::ROOT_INO;
use crate::model::RemoteItem;
use crate::tree::dedup_name;

/// Item como aparece na montagem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub ino: u64,
    pub parent: u64,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ms: i64,
    /// Id remoto (None enquanto a criação não foi enviada).
    pub remote_id: Option<String>,
    /// Revisão remota conhecida (None para item só local).
    pub rev: Option<String>,
    pub hash: Option<String>,
    /// Documento nativo do Google (atalho gerado localmente).
    pub native: bool,
}

/// Efeito de uma operação pendente sobre a visão.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ViewOp {
    /// Item novo, criado localmente.
    Create {
        parent: u64,
        name: String,
        is_dir: bool,
        #[serde(default)]
        size: u64,
        mtime_ms: i64,
    },
    /// Rename e/ou move.
    Move { parent: u64, name: String },
    /// Conteúdo local novo (tamanho e data vêm do arquivo de cache).
    Write { size: u64, mtime_ms: i64 },
    /// Apagado (pastas levam a subárvore junto). Guarda de onde saiu, para
    /// reconhecer o padrão "grava temporário, apaga e renomeia" dos editores.
    Delete { parent: u64, name: String },
}

#[derive(Debug, Default, Clone)]
pub struct View {
    nodes: HashMap<u64, Node>,
    children: HashMap<u64, BTreeMap<String, u64>>,
    /// Caminhos com nomes repetidos no remoto (mostrados com sufixo do id).
    pub dups: Vec<String>,
}

impl View {
    /// Monta a visão. `remote` traz cada item remoto com o inode já alocado;
    /// `root_id` é o id da pasta raiz do par (inode [`ROOT_INO`]); `ops` é o
    /// diário na ordem em que as operações foram feitas.
    pub fn build(root_id: &str, remote: Vec<(u64, RemoteItem)>, ops: &[(u64, ViewOp)]) -> Self {
        let mut v = View::default();
        v.nodes.insert(
            ROOT_INO,
            Node {
                ino: ROOT_INO,
                parent: ROOT_INO,
                name: String::new(),
                is_dir: true,
                size: 0,
                mtime_ms: 0,
                remote_id: Some(root_id.to_string()),
                rev: None,
                hash: None,
                native: false,
            },
        );
        v.children.insert(ROOT_INO, BTreeMap::new());

        let ino_of: HashMap<String, u64> = remote
            .iter()
            .map(|(ino, it)| (it.id.clone(), *ino))
            .chain([(root_id.to_string(), ROOT_INO)])
            .collect();
        let mut by_parent: HashMap<u64, Vec<(u64, RemoteItem)>> = HashMap::new();
        for (ino, it) in remote {
            if ino == ROOT_INO {
                continue;
            }
            let Some(parent) = it.parent_id.as_deref().and_then(|p| ino_of.get(p)) else {
                continue;
            };
            by_parent.entry(*parent).or_default().push((ino, it));
        }
        // Só entra o que está sob a raiz: desce a partir dela.
        let mut stack = vec![(ROOT_INO, String::new())];
        while let Some((dir, rel)) = stack.pop() {
            let Some(mut kids) = by_parent.remove(&dir) else {
                continue;
            };
            kids.sort_by(|a, b| a.1.id.cmp(&b.1.id));
            let mut count: HashMap<String, usize> = HashMap::new();
            for (_, k) in &kids {
                *count.entry(k.name.clone()).or_default() += 1;
            }
            for (ino, k) in kids {
                if k.name.is_empty() || k.name.contains('/') || k.name == "." || k.name == ".." {
                    continue;
                }
                let name = if count[&k.name] > 1 {
                    let p = crate::model::join(&rel, &k.name);
                    if !v.dups.contains(&p) {
                        v.dups.push(p);
                    }
                    dedup_name(&k.name, &k.id)
                } else {
                    k.name.clone()
                };
                if k.is_dir {
                    stack.push((ino, crate::model::join(&rel, &name)));
                }
                v.insert(Node {
                    ino,
                    parent: dir,
                    name,
                    is_dir: k.is_dir,
                    size: if k.is_dir { 0 } else { k.size },
                    mtime_ms: k.mtime_ms,
                    remote_id: Some(k.id),
                    rev: Some(k.rev),
                    hash: k.hash,
                    native: k.native,
                });
            }
        }

        for (ino, op) in ops {
            v.apply(*ino, op);
        }
        v
    }

    fn insert(&mut self, n: Node) {
        if n.is_dir {
            self.children.entry(n.ino).or_default();
        }
        self.children
            .entry(n.parent)
            .or_default()
            .insert(n.name.clone(), n.ino);
        self.nodes.insert(n.ino, n);
    }

    fn detach(&mut self, ino: u64) -> Option<Node> {
        let n = self.nodes.remove(&ino)?;
        if let Some(c) = self.children.get_mut(&n.parent)
            && c.get(&n.name) == Some(&ino)
        {
            c.remove(&n.name);
        }
        Some(n)
    }

    fn remove_subtree(&mut self, ino: u64) {
        let mut stack = vec![ino];
        while let Some(i) = stack.pop() {
            if let Some(kids) = self.children.remove(&i) {
                stack.extend(kids.into_values());
            }
            self.nodes.remove(&i);
        }
    }

    /// Aplica uma operação pendente. Operações sobre itens que não existem
    /// mais (ou com pai ausente) são ignoradas: o diário é reconciliado pelo
    /// worker, não pela visão.
    pub fn apply(&mut self, ino: u64, op: &ViewOp) {
        match op {
            ViewOp::Create {
                parent,
                name,
                is_dir,
                size,
                mtime_ms,
            } => {
                if !self.is_dir(*parent) || ino == ROOT_INO {
                    return;
                }
                // Um item com o mesmo nome no lugar é substituído na visão
                // (o diário já registrou a exclusão ou o rename dele).
                if let Some(old) = self.lookup(*parent, name).map(|n| n.ino)
                    && old != ino
                {
                    self.detach(old);
                    self.remove_subtree(old);
                }
                self.detach(ino);
                self.insert(Node {
                    ino,
                    parent: *parent,
                    name: name.clone(),
                    is_dir: *is_dir,
                    size: if *is_dir { 0 } else { *size },
                    mtime_ms: *mtime_ms,
                    remote_id: None,
                    rev: None,
                    hash: None,
                    native: false,
                });
            }
            ViewOp::Move { parent, name } => {
                if !self.is_dir(*parent) || ino == ROOT_INO || self.is_ancestor(ino, *parent) {
                    return;
                }
                let Some(mut n) = self.detach(ino) else {
                    return;
                };
                if let Some(old) = self.lookup(*parent, name).map(|x| x.ino) {
                    self.detach(old);
                    self.remove_subtree(old);
                }
                n.parent = *parent;
                n.name = name.clone();
                self.insert(n);
            }
            ViewOp::Write { size, mtime_ms } => {
                if let Some(n) = self.nodes.get_mut(&ino)
                    && !n.is_dir
                {
                    n.size = *size;
                    n.mtime_ms = *mtime_ms;
                }
            }
            ViewOp::Delete { .. } => {
                if ino != ROOT_INO {
                    self.detach(ino);
                    self.remove_subtree(ino);
                }
            }
        }
    }

    /// `anc` é `ino` ou está acima dele?
    fn is_ancestor(&self, anc: u64, mut ino: u64) -> bool {
        for _ in 0..1024 {
            if ino == anc {
                return true;
            }
            match self.nodes.get(&ino) {
                Some(n) if n.ino != ROOT_INO => ino = n.parent,
                _ => return false,
            }
        }
        false
    }

    fn is_dir(&self, ino: u64) -> bool {
        self.nodes.get(&ino).is_some_and(|n| n.is_dir)
    }

    pub fn get(&self, ino: u64) -> Option<&Node> {
        self.nodes.get(&ino)
    }

    pub fn lookup(&self, parent: u64, name: &str) -> Option<&Node> {
        let ino = self.children.get(&parent)?.get(name)?;
        self.nodes.get(ino)
    }

    /// Filhos de uma pasta, em ordem de nome.
    pub fn children(&self, ino: u64) -> Vec<&Node> {
        self.children
            .get(&ino)
            .map(|c| c.values().filter_map(|i| self.nodes.get(i)).collect())
            .unwrap_or_default()
    }

    /// Caminho relativo à raiz do par.
    pub fn path_of(&self, ino: u64) -> Option<String> {
        let mut parts = Vec::new();
        let mut cur = self.nodes.get(&ino)?;
        for _ in 0..1024 {
            if cur.ino == ROOT_INO {
                parts.reverse();
                return Some(parts.join("/"));
            }
            parts.push(cur.name.as_str());
            cur = self.nodes.get(&cur.parent)?;
        }
        None
    }

    /// Inode do caminho relativo (`""` é a raiz).
    pub fn resolve(&self, path: &str) -> Option<u64> {
        let mut ino = ROOT_INO;
        for seg in path.split('/').filter(|s| !s.is_empty()) {
            ino = self.lookup(ino, seg)?.ino;
        }
        Some(ino)
    }

    /// Inodes de todos os arquivos abaixo de `ino` (inclusive, se for arquivo).
    pub fn files_under(&self, ino: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut stack = vec![ino];
        while let Some(i) = stack.pop() {
            match self.nodes.get(&i) {
                Some(n) if n.is_dir => stack.extend(self.children(i).iter().map(|c| c.ino)),
                Some(n) => out.push(n.ino),
                None => {}
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, parent: &str, name: &str, is_dir: bool, size: u64) -> RemoteItem {
        RemoteItem {
            id: id.into(),
            parent_id: Some(parent.into()),
            name: name.into(),
            is_dir,
            size,
            mtime_ms: 1000,
            rev: format!("rev-{id}"),
            hash: (!is_dir).then(|| format!("h-{id}")),
            native: false,
        }
    }

    /// raiz ─ Docs(2) ─ a.txt(3)
    ///      └ b.txt(4)
    fn base() -> Vec<(u64, RemoteItem)> {
        vec![
            (2, item("docs", "root", "Docs", true, 0)),
            (3, item("a", "docs", "a.txt", false, 10)),
            (4, item("b", "root", "b.txt", false, 20)),
            // Fora da raiz: não aparece.
            (9, item("x", "outra-pasta", "x.txt", false, 1)),
        ]
    }

    fn names(v: &View, ino: u64) -> Vec<String> {
        v.children(ino).iter().map(|n| n.name.clone()).collect()
    }

    #[test]
    fn arvore_remota_sem_operacoes() {
        let v = View::build("root", base(), &[]);
        assert_eq!(names(&v, ROOT_INO), vec!["Docs", "b.txt"]);
        let a = v.lookup(2, "a.txt").unwrap();
        assert_eq!((a.ino, a.size, a.remote_id.as_deref()), (3, 10, Some("a")));
        assert_eq!(v.path_of(3).as_deref(), Some("Docs/a.txt"));
        assert_eq!(v.resolve("Docs/a.txt"), Some(3));
        assert!(v.get(9).is_none());
    }

    #[test]
    fn criacao_pendente_aparece() {
        let ops = [
            (
                20,
                ViewOp::Create {
                    parent: 2,
                    name: "novo".into(),
                    is_dir: true,
                    size: 0,
                    mtime_ms: 5,
                },
            ),
            (
                21,
                ViewOp::Create {
                    parent: 20,
                    name: "n.md".into(),
                    is_dir: false,
                    size: 0,
                    mtime_ms: 5,
                },
            ),
            (
                21,
                ViewOp::Write {
                    size: 7,
                    mtime_ms: 6,
                },
            ),
        ];
        let v = View::build("root", base(), &ops);
        assert_eq!(names(&v, 2), vec!["a.txt", "novo"]);
        let n = v.lookup(20, "n.md").unwrap();
        assert_eq!((n.size, n.mtime_ms, n.remote_id.clone()), (7, 6, None));
        assert_eq!(v.path_of(21).as_deref(), Some("Docs/novo/n.md"));
    }

    #[test]
    fn rename_e_move_pendentes() {
        let ops = [
            (
                3,
                ViewOp::Move {
                    parent: ROOT_INO,
                    name: "movido.txt".into(),
                },
            ),
            (
                2,
                ViewOp::Move {
                    parent: ROOT_INO,
                    name: "Documentos".into(),
                },
            ),
        ];
        let v = View::build("root", base(), &ops);
        assert_eq!(
            names(&v, ROOT_INO),
            vec!["Documentos", "b.txt", "movido.txt"]
        );
        assert!(v.children(2).is_empty());
        // O inode e o id remoto acompanham o item.
        let m = v.lookup(ROOT_INO, "movido.txt").unwrap();
        assert_eq!((m.ino, m.remote_id.as_deref()), (3, Some("a")));
    }

    #[test]
    fn mover_pasta_para_dentro_de_si_e_ignorado() {
        let ops = [
            (
                20,
                ViewOp::Create {
                    parent: 2,
                    name: "sub".into(),
                    is_dir: true,
                    size: 0,
                    mtime_ms: 0,
                },
            ),
            (
                2,
                ViewOp::Move {
                    parent: 20,
                    name: "Docs".into(),
                },
            ),
        ];
        let v = View::build("root", base(), &ops);
        assert_eq!(v.path_of(2).as_deref(), Some("Docs"));
    }

    #[test]
    fn exclusao_pendente_leva_a_subarvore() {
        let v = View::build(
            "root",
            base(),
            &[(
                2,
                ViewOp::Delete {
                    parent: ROOT_INO,
                    name: "Docs".into(),
                },
            )],
        );
        assert_eq!(names(&v, ROOT_INO), vec!["b.txt"]);
        assert!(v.get(3).is_none());
        assert_eq!(v.resolve("Docs/a.txt"), None);
    }

    #[test]
    fn padrao_de_editor_temporario_mais_rename() {
        // Editor grava `.a.txt.swp`, apaga o original e renomeia o temporário.
        let ops = [
            (
                30,
                ViewOp::Create {
                    parent: 2,
                    name: ".a.txt.swp".into(),
                    is_dir: false,
                    size: 0,
                    mtime_ms: 9,
                },
            ),
            (
                30,
                ViewOp::Write {
                    size: 12,
                    mtime_ms: 9,
                },
            ),
            (
                3,
                ViewOp::Delete {
                    parent: 2,
                    name: "a.txt".into(),
                },
            ),
            (
                30,
                ViewOp::Move {
                    parent: 2,
                    name: "a.txt".into(),
                },
            ),
        ];
        let v = View::build("root", base(), &ops);
        assert_eq!(names(&v, 2), vec!["a.txt"]);
        assert_eq!(v.lookup(2, "a.txt").unwrap().size, 12);
    }

    #[test]
    fn documento_nativo_aparece_como_atalho() {
        let mut d = item("doc", "root", "Relatório.gdoc", false, 187);
        d.native = true;
        d.hash = Some("md5-do-json".into());
        let v = View::build("root", vec![(5, d)], &[]);
        let n = v.lookup(ROOT_INO, "Relatório.gdoc").unwrap();
        assert!(n.native);
        assert_eq!(n.size, 187);
    }

    #[test]
    fn nomes_repetidos_ganham_sufixo_e_aviso() {
        let v = View::build(
            "root",
            vec![
                (5, item("id-aaaaaaaa1", "root", "x.txt", false, 1)),
                (6, item("id-bbbbbbbb2", "root", "x.txt", false, 2)),
            ],
            &[],
        );
        assert_eq!(v.children(ROOT_INO).len(), 2);
        assert_eq!(v.dups, vec!["x.txt".to_string()]);
    }

    #[test]
    fn arquivos_abaixo_de_pasta() {
        let v = View::build("root", base(), &[]);
        let mut f = v.files_under(ROOT_INO);
        f.sort();
        assert_eq!(f, vec![3, 4]);
    }
}
