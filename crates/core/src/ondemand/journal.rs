//! Diário de operações locais ainda não aplicadas no provedor, com
//! compactação na entrada: gravações repetidas viram uma só, criar e apagar
//! antes do envio se anulam, renames seguidos viram um, e o padrão
//! "grava temporário, apaga o original, renomeia" dos editores vira uma
//! gravação no item original (preserva o id remoto e o histórico de versões).

use anyhow::{Context, Result};

use super::view::ViewOp;
use crate::state::State;

/// Operação do diário, já decodificada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Op {
    pub seq: i64,
    pub ino: u64,
    pub op: ViewOp,
    pub base_rev: Option<String>,
    pub attempts: u32,
    pub next_try: i64,
    pub held: bool,
    pub running: bool,
    pub created: i64,
    pub weight: u64,
    pub last_error: Option<String>,
}

/// O que aconteceu com uma operação enfileirada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    /// Entrou no diário (ou atualizou uma operação equivalente já pendente).
    Queued,
    /// Anulou operações pendentes (ex.: apagar algo que nunca foi enviado).
    Dropped,
    /// Padrão de editor: o conteúdo de `from` (temporário recém-criado) passa
    /// a ser uma gravação em `into` (o original). Quem chama move o arquivo de
    /// cache e enfileira o `Write` em `into` com a revisão-base dele.
    Merged { from: u64, into: u64 },
}

fn kind(op: &ViewOp) -> &'static str {
    match op {
        ViewOp::Create { .. } => "create",
        ViewOp::Move { .. } => "move",
        ViewOp::Write { .. } => "write",
        ViewOp::Delete { .. } => "delete",
    }
}

/// Diário inteiro, na ordem em que as operações foram feitas.
pub fn load(st: &State) -> Result<Vec<Op>> {
    st.ops()?
        .into_iter()
        .map(|r| {
            Ok(Op {
                op: serde_json::from_str(&r.args)
                    .with_context(|| format!("operação {} ilegível: {}", r.seq, r.args))?,
                seq: r.seq,
                ino: r.ino,
                base_rev: r.base_rev,
                attempts: r.attempts,
                next_try: r.next_try,
                held: r.held,
                running: r.running,
                created: r.created,
                weight: r.weight,
                last_error: r.last_error,
            })
        })
        .collect()
}

/// Operações para montar a visão.
pub fn view_ops(st: &State) -> Result<Vec<(u64, ViewOp)>> {
    Ok(load(st)?.into_iter().map(|o| (o.ino, o.op)).collect())
}

fn save(st: &State, o: &Op) -> Result<()> {
    st.op_update(o.seq, &serde_json::to_string(&o.op)?, o.base_rev.as_deref())
}

fn insert(
    st: &State,
    ino: u64,
    op: &ViewOp,
    base_rev: Option<&str>,
    now: i64,
    ready_at: i64,
) -> Result<i64> {
    st.op_push(
        ino,
        kind(op),
        &serde_json::to_string(op)?,
        base_rev,
        now,
        ready_at,
    )
}

/// Remove do diário todas as operações pendentes de `ino` e, se ele foi
/// criado localmente, as dos itens criados dentro dele.
fn drop_item(st: &State, ops: &[Op], ino: u64) -> Result<()> {
    let mut gone = vec![ino];
    let mut i = 0;
    while i < gone.len() {
        let dir = gone[i];
        for o in ops {
            if let ViewOp::Create { parent, .. } = o.op
                && parent == dir
                && !gone.contains(&o.ino)
            {
                gone.push(o.ino);
            }
        }
        i += 1;
    }
    for o in ops.iter().filter(|o| gone.contains(&o.ino) && !o.running) {
        st.op_remove(o.seq)?;
    }
    Ok(())
}

/// Enfileira `op` sobre `ino`, compactando com o que já está pendente.
/// `ready_at` é quando a operação pode ser executada (gravações esperam o
/// arquivo ficar estável); operações em execução nunca são alteradas.
pub fn push(
    st: &State,
    ino: u64,
    op: ViewOp,
    base_rev: Option<&str>,
    now: i64,
    ready_at: i64,
) -> Result<Pushed> {
    let ops = load(st)?;
    let mine = |pred: &dyn Fn(&ViewOp) -> bool| {
        ops.iter()
            .rev()
            .find(|o| o.ino == ino && !o.running && pred(&o.op))
            .cloned()
    };
    let pending_create = mine(&|o| matches!(o, ViewOp::Create { .. }));
    match op {
        ViewOp::Write { size, mtime_ms } => {
            if let Some(mut c) = pending_create {
                if let ViewOp::Create {
                    size: s,
                    mtime_ms: m,
                    ..
                } = &mut c.op
                {
                    *s = size;
                    *m = mtime_ms;
                }
                save(st, &c)?;
                st.op_defer(c.seq, ready_at)?;
                return Ok(Pushed::Queued);
            }
            if let Some(mut w) = mine(&|o| matches!(o, ViewOp::Write { .. })) {
                // Mantém a revisão-base da primeira gravação.
                w.op = ViewOp::Write { size, mtime_ms };
                save(st, &w)?;
                st.op_defer(w.seq, ready_at)?;
                return Ok(Pushed::Queued);
            }
            insert(st, ino, &op, base_rev, now, ready_at)?;
            Ok(Pushed::Queued)
        }
        ViewOp::Move { parent, ref name } => {
            if let Some(mut c) = pending_create {
                let is_file = matches!(c.op, ViewOp::Create { is_dir: false, .. });
                if let ViewOp::Create {
                    parent: p, name: n, ..
                } = &mut c.op
                {
                    *p = parent;
                    *n = name.clone();
                }
                // Padrão de editor: o temporário toma o lugar de um original
                // (já enviado) cuja exclusão ainda está pendente.
                if is_file
                    && let Some(del) = ops.iter().rev().find(|o| {
                        o.ino != ino
                            && !o.running
                            && matches!(&o.op, ViewOp::Delete { parent: p, name: n }
                                if *p == parent && n == name)
                    })
                    && st.remote_of_ino(del.ino)?.is_some()
                {
                    let into = del.ino;
                    st.op_remove(del.seq)?;
                    drop_item(st, &ops, ino)?;
                    return Ok(Pushed::Merged { from: ino, into });
                }
                save(st, &c)?;
                return Ok(Pushed::Queued);
            }
            if let Some(mut m) = mine(&|o| matches!(o, ViewOp::Move { .. })) {
                m.op = op;
                save(st, &m)?;
                return Ok(Pushed::Queued);
            }
            insert(st, ino, &op, base_rev, now, now)?;
            Ok(Pushed::Queued)
        }
        ViewOp::Delete { .. } => {
            if pending_create.is_some() {
                drop_item(st, &ops, ino)?;
                return Ok(Pushed::Dropped);
            }
            // Gravações e renames pendentes de algo que vai para a lixeira
            // não precisam mais ser enviados.
            for o in ops.iter().filter(|o| {
                o.ino == ino
                    && !o.running
                    && matches!(o.op, ViewOp::Write { .. } | ViewOp::Move { .. })
            }) {
                st.op_remove(o.seq)?;
            }
            insert(st, ino, &op, base_rev, now, ready_at)?;
            Ok(Pushed::Queued)
        }
        ViewOp::Create { .. } => {
            insert(st, ino, &op, base_rev, now, ready_at)?;
            Ok(Pushed::Queued)
        }
    }
}

/// Janela em que exclusões seguidas contam juntas para a proteção.
pub const DELETE_WINDOW_MS: i64 = 10_000;

/// Enfileira a exclusão de `ino` (que estava em `parent`/`name` e tinha
/// `files` arquivos, contando a subárvore) e aplica a proteção contra exclusão
/// em massa. Devolve quantos arquivos estão retidos aguardando confirmação.
pub fn push_delete(
    st: &State,
    ino: u64,
    parent: u64,
    name: &str,
    files: u64,
    now: i64,
    max: usize,
) -> Result<u64> {
    // A exclusão só pode ser executada depois da janela: assim todas as
    // exclusões dela continuam no diário e contam juntas para a proteção
    // (um `rm -r` lento não escapa com o worker rodando no meio).
    let r = push(
        st,
        ino,
        ViewOp::Delete {
            parent,
            name: name.to_string(),
        },
        None,
        now,
        now + DELETE_WINDOW_MS,
    )?;
    if r == Pushed::Queued
        && let Some(o) = load(st)?
            .into_iter()
            .rev()
            .find(|o| o.ino == ino && matches!(o.op, ViewOp::Delete { .. }))
    {
        st.op_set_weight(o.seq, files.max(1))?;
    }
    guard_mass_delete(st, now, max)
}

/// Retém as exclusões recentes se, juntas, passarem de `max` arquivos (ou se
/// já houver exclusões retidas). Devolve o total retido.
pub fn guard_mass_delete(st: &State, now: i64, max: usize) -> Result<u64> {
    let ops = load(st)?;
    let window: Vec<&Op> = ops
        .iter()
        .filter(|o| {
            matches!(o.op, ViewOp::Delete { .. })
                && !o.running
                && (o.held || o.created >= now - DELETE_WINDOW_MS)
        })
        .collect();
    let total: u64 = window.iter().map(|o| o.weight).sum();
    let already = window.iter().any(|o| o.held);
    if already || total > max as u64 {
        for o in &window {
            if !o.held {
                st.op_set_held(o.seq, true)?;
            }
        }
        return Ok(total);
    }
    Ok(0)
}

/// Arquivos com exclusão retida.
pub fn held_deletes(st: &State) -> Result<u64> {
    Ok(load(st)?.iter().filter(|o| o.held).map(|o| o.weight).sum())
}

/// `confirm <par>`: libera as exclusões retidas.
pub fn release_held(st: &State) -> Result<u64> {
    let mut n = 0;
    for o in load(st)?.into_iter().filter(|o| o.held) {
        st.op_set_held(o.seq, false)?;
        n += o.weight;
    }
    Ok(n)
}

/// `confirm <par> --undo`: desiste das exclusões retidas; os itens voltam a
/// aparecer na montagem. Devolve os inodes restaurados.
pub fn undo_held(st: &State) -> Result<Vec<u64>> {
    let mut out = Vec::new();
    for o in load(st)?.into_iter().filter(|o| o.held) {
        st.op_remove(o.seq)?;
        out.push(o.ino);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ondemand::ROOT_INO;

    fn st() -> State {
        let s = State::open_in_memory().unwrap();
        s.enable_on_demand("root").unwrap();
        s
    }

    fn create(parent: u64, name: &str, is_dir: bool) -> ViewOp {
        ViewOp::Create {
            parent,
            name: name.into(),
            is_dir,
            size: 0,
            mtime_ms: 1,
        }
    }

    fn kinds(s: &State) -> Vec<(u64, &'static str)> {
        load(s)
            .unwrap()
            .iter()
            .map(|o| (o.ino, kind(&o.op)))
            .collect()
    }

    #[test]
    fn gravacoes_repetidas_viram_uma() {
        let s = st();
        let a = s.ino_for_remote("id-a").unwrap();
        for (i, size) in [10, 20, 30].into_iter().enumerate() {
            let r = push(
                &s,
                a,
                ViewOp::Write {
                    size,
                    mtime_ms: i as i64,
                },
                Some(&format!("rev-{i}")),
                0,
                100 + i as i64,
            );
            assert_eq!(r.unwrap(), Pushed::Queued);
        }
        let ops = load(&s).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(
            ops[0].op,
            ViewOp::Write {
                size: 30,
                mtime_ms: 2
            }
        );
        assert_eq!(ops[0].base_rev.as_deref(), Some("rev-0"));
        assert_eq!(ops[0].next_try, 102);
    }

    #[test]
    fn gravacao_em_item_novo_entra_na_criacao() {
        let s = st();
        let n = s.ino_for_pending("p1").unwrap();
        push(&s, n, create(ROOT_INO, "n.txt", false), None, 0, 10).unwrap();
        push(
            &s,
            n,
            ViewOp::Write {
                size: 7,
                mtime_ms: 5,
            },
            None,
            0,
            50,
        )
        .unwrap();
        let ops = load(&s).unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(
            ops[0].op,
            ViewOp::Create {
                size: 7,
                mtime_ms: 5,
                ..
            }
        ));
        assert_eq!(ops[0].next_try, 50);
    }

    #[test]
    fn criar_e_apagar_antes_do_envio_se_anulam() {
        let s = st();
        let d = s.ino_for_pending("d").unwrap();
        let f = s.ino_for_pending("f").unwrap();
        push(&s, d, create(ROOT_INO, "pasta", true), None, 0, 0).unwrap();
        push(&s, f, create(d, "x.txt", false), None, 0, 0).unwrap();
        let r = push(
            &s,
            d,
            ViewOp::Delete {
                parent: ROOT_INO,
                name: "pasta".into(),
            },
            None,
            0,
            0,
        );
        assert_eq!(r.unwrap(), Pushed::Dropped);
        assert!(load(&s).unwrap().is_empty());
    }

    #[test]
    fn renames_seguidos_viram_um() {
        let s = st();
        let a = s.ino_for_remote("id-a").unwrap();
        for name in ["b", "c", "d"] {
            push(
                &s,
                a,
                ViewOp::Move {
                    parent: ROOT_INO,
                    name: name.into(),
                },
                None,
                0,
                0,
            )
            .unwrap();
        }
        let ops = load(&s).unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(
            ops[0].op,
            ViewOp::Move {
                parent: ROOT_INO,
                name: "d".into()
            }
        );
    }

    #[test]
    fn apagar_descarta_gravacao_pendente() {
        let s = st();
        let a = s.ino_for_remote("id-a").unwrap();
        push(
            &s,
            a,
            ViewOp::Write {
                size: 1,
                mtime_ms: 1,
            },
            Some("r"),
            0,
            0,
        )
        .unwrap();
        push(
            &s,
            a,
            ViewOp::Delete {
                parent: ROOT_INO,
                name: "a".into(),
            },
            None,
            0,
            0,
        )
        .unwrap();
        assert_eq!(kinds(&s), vec![(a, "delete")]);
    }

    #[test]
    fn operacao_em_execucao_nao_e_compactada() {
        let s = st();
        let a = s.ino_for_remote("id-a").unwrap();
        push(
            &s,
            a,
            ViewOp::Write {
                size: 1,
                mtime_ms: 1,
            },
            Some("r1"),
            0,
            0,
        )
        .unwrap();
        let seq = load(&s).unwrap()[0].seq;
        s.op_set_running(seq, true).unwrap();
        push(
            &s,
            a,
            ViewOp::Write {
                size: 2,
                mtime_ms: 2,
            },
            Some("r1"),
            0,
            0,
        )
        .unwrap();
        let ops = load(&s).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(
            ops[0].op,
            ViewOp::Write {
                size: 1,
                mtime_ms: 1
            }
        );
    }

    #[test]
    fn sequencia_do_libreoffice_preserva_o_id_remoto() {
        // O LibreOffice grava `lu1234.tmp`, apaga `plano.odt` e renomeia o
        // temporário para `plano.odt` (no FUSE: rename sobre o destino gera
        // a exclusão do destino seguida do move).
        let s = st();
        let original = s.ino_for_remote("id-plano").unwrap();
        let tmp = s.ino_for_pending("tmp").unwrap();
        push(&s, tmp, create(ROOT_INO, "lu1234.tmp", false), None, 0, 0).unwrap();
        push(
            &s,
            tmp,
            ViewOp::Write {
                size: 900,
                mtime_ms: 9,
            },
            None,
            0,
            0,
        )
        .unwrap();
        push(
            &s,
            original,
            ViewOp::Delete {
                parent: ROOT_INO,
                name: "plano.odt".into(),
            },
            None,
            0,
            0,
        )
        .unwrap();
        let r = push(
            &s,
            tmp,
            ViewOp::Move {
                parent: ROOT_INO,
                name: "plano.odt".into(),
            },
            None,
            0,
            0,
        )
        .unwrap();
        assert_eq!(
            r,
            Pushed::Merged {
                from: tmp,
                into: original
            }
        );
        // Nada de criar item novo nem de mandar o original para a lixeira.
        assert!(load(&s).unwrap().is_empty());
        assert_eq!(
            s.remote_of_ino(original).unwrap().as_deref(),
            Some("id-plano")
        );
    }

    #[test]
    fn rename_sobre_item_que_so_existe_localmente_nao_mescla() {
        let s = st();
        let a = s.ino_for_pending("a").unwrap();
        let t = s.ino_for_pending("t").unwrap();
        push(&s, a, create(ROOT_INO, "a.txt", false), None, 0, 0).unwrap();
        push(&s, t, create(ROOT_INO, "t.tmp", false), None, 0, 0).unwrap();
        // Apagar `a` (nunca enviado) anula a criação dele.
        push(
            &s,
            a,
            ViewOp::Delete {
                parent: ROOT_INO,
                name: "a.txt".into(),
            },
            None,
            0,
            0,
        )
        .unwrap();
        let r = push(
            &s,
            t,
            ViewOp::Move {
                parent: ROOT_INO,
                name: "a.txt".into(),
            },
            None,
            0,
            0,
        )
        .unwrap();
        assert_eq!(r, Pushed::Queued);
        let ops = load(&s).unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(&ops[0].op, ViewOp::Create { name, .. } if name == "a.txt"));
    }
}
