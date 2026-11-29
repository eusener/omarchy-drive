//! Tabelas do modo sob demanda no SQLite do par: inodes estáveis, cache de
//! conteúdo, itens fixados e diário de operações pendentes.

use anyhow::{Result, bail};
use rusqlite::{OptionalExtension, params};

use super::ROOT_INO;
use crate::state::State;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS od_inode (
    ino INTEGER PRIMARY KEY AUTOINCREMENT,
    remote_id TEXT UNIQUE,
    pending_key TEXT UNIQUE
);
CREATE TABLE IF NOT EXISTS od_cache (
    ino INTEGER PRIMARY KEY,
    rev TEXT,
    hash TEXT,
    size INTEGER NOT NULL,
    last_access INTEGER NOT NULL,
    dirty INTEGER NOT NULL DEFAULT 0,
    base_rev TEXT
);
CREATE TABLE IF NOT EXISTS od_pin (ino INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS od_ops (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    ino INTEGER NOT NULL,
    kind TEXT NOT NULL,
    args TEXT NOT NULL,
    base_rev TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_try INTEGER NOT NULL DEFAULT 0,
    held INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    running INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL DEFAULT 0,
    weight INTEGER NOT NULL DEFAULT 1
);
"#;

/// Conteúdo de um item no cache local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub ino: u64,
    /// Revisão remota do conteúdo (None para item ainda não enviado).
    pub rev: Option<String>,
    pub hash: Option<String>,
    pub size: u64,
    /// Último acesso, em milissegundos desde a época Unix.
    pub last_access: i64,
    /// Editado localmente e ainda não enviado.
    pub dirty: bool,
    /// Revisão remota em que a edição local se baseou.
    pub base_rev: Option<String>,
}

/// Operação pendente no diário, como gravada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpRow {
    pub seq: i64,
    pub ino: u64,
    pub kind: String,
    /// Argumentos da operação (JSON).
    pub args: String,
    pub base_rev: Option<String>,
    pub attempts: u32,
    /// Próxima tentativa, em milissegundos desde a época Unix.
    pub next_try: i64,
    /// Retida pela proteção contra exclusão em massa.
    pub held: bool,
    pub last_error: Option<String>,
    /// Em execução pelo worker (não pode ser compactada).
    pub running: bool,
    /// Quando entrou no diário, em milissegundos desde a época Unix.
    pub created: i64,
    /// Arquivos afetados (exclusão de pasta conta a subárvore).
    pub weight: u64,
}

impl State {
    /// Cria as tabelas do modo sob demanda (só nos pares sob demanda) e fixa
    /// o inode 1 na pasta raiz do par.
    pub fn enable_on_demand(&self, root_remote_id: &str) -> Result<()> {
        self.conn.execute_batch(SCHEMA)?;
        let cur: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT remote_id FROM od_inode WHERE ino = ?1",
                [ROOT_INO as i64],
                |r| r.get(0),
            )
            .optional()?;
        match cur {
            Some(Some(id)) if id == root_remote_id => {}
            // Raiz mudou de lugar: os inodes antigos não valem mais.
            Some(_) => {
                self.conn.execute_batch(
                    "DELETE FROM od_inode; DELETE FROM od_cache; DELETE FROM od_pin; \
                     DELETE FROM sqlite_sequence WHERE name = 'od_inode';",
                )?;
                self.insert_root(root_remote_id)?;
            }
            None => self.insert_root(root_remote_id)?,
        }
        Ok(())
    }

    /// Remove as tabelas do modo sob demanda (o par voltou a ser espelho).
    pub fn disable_on_demand(&self) -> Result<()> {
        self.conn.execute_batch(
            "DROP TABLE IF EXISTS od_inode; DROP TABLE IF EXISTS od_cache; \
             DROP TABLE IF EXISTS od_pin; DROP TABLE IF EXISTS od_ops;",
        )?;
        Ok(())
    }

    fn insert_root(&self, root_remote_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO od_inode (ino, remote_id) VALUES (?1, ?2)",
            params![ROOT_INO as i64, root_remote_id],
        )?;
        Ok(())
    }

    // ---- inodes ----

    /// Inode de um item remoto, alocado na primeira consulta e estável depois.
    pub fn ino_for_remote(&self, remote_id: &str) -> Result<u64> {
        if let Some(ino) = self
            .conn
            .query_row(
                "SELECT ino FROM od_inode WHERE remote_id = ?1",
                [remote_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        {
            return Ok(ino as u64);
        }
        self.conn
            .execute("INSERT INTO od_inode (remote_id) VALUES (?1)", [remote_id])?;
        Ok(self.conn.last_insert_rowid() as u64)
    }

    /// Inode de um item criado localmente, ainda sem id remoto.
    pub fn ino_for_pending(&self, key: &str) -> Result<u64> {
        if let Some(ino) = self
            .conn
            .query_row(
                "SELECT ino FROM od_inode WHERE pending_key = ?1",
                [key],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        {
            return Ok(ino as u64);
        }
        self.conn
            .execute("INSERT INTO od_inode (pending_key) VALUES (?1)", [key])?;
        Ok(self.conn.last_insert_rowid() as u64)
    }

    /// O provedor confirmou a criação: o item passa a ter id remoto, com o
    /// mesmo inode.
    pub fn bind_pending(&self, ino: u64, remote_id: &str) -> Result<()> {
        if let Some(other) = self.ino_of_remote(remote_id)?
            && other != ino
        {
            bail!("o id remoto {remote_id} já pertence ao inode {other}");
        }
        let n = self.conn.execute(
            "UPDATE od_inode SET remote_id = ?2, pending_key = NULL WHERE ino = ?1",
            params![ino as i64, remote_id],
        )?;
        if n == 0 {
            bail!("inode {ino} não existe");
        }
        Ok(())
    }

    /// Inode já alocado para um id remoto, sem alocar.
    pub fn ino_of_remote(&self, remote_id: &str) -> Result<Option<u64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT ino FROM od_inode WHERE remote_id = ?1",
                [remote_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|i| i as u64))
    }

    /// Id remoto de um inode (None se o item ainda não foi enviado).
    pub fn remote_of_ino(&self, ino: u64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT remote_id FROM od_inode WHERE ino = ?1",
                [ino as i64],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Esquece o inode (item apagado em definitivo da visão).
    pub fn forget_ino(&self, ino: u64) -> Result<()> {
        self.conn
            .execute("DELETE FROM od_inode WHERE ino = ?1", [ino as i64])?;
        self.conn
            .execute("DELETE FROM od_cache WHERE ino = ?1", [ino as i64])?;
        self.conn
            .execute("DELETE FROM od_pin WHERE ino = ?1", [ino as i64])?;
        Ok(())
    }

    // ---- cache ----

    pub fn cache_get(&self, ino: u64) -> Result<Option<CacheEntry>> {
        Ok(self
            .conn
            .query_row(
                "SELECT ino,rev,hash,size,last_access,dirty,base_rev FROM od_cache WHERE ino = ?1",
                [ino as i64],
                row_to_cache,
            )
            .optional()?)
    }

    pub fn cache_put(&self, e: &CacheEntry) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO od_cache VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                e.ino as i64,
                e.rev,
                e.hash,
                e.size as i64,
                e.last_access,
                e.dirty,
                e.base_rev
            ],
        )?;
        Ok(())
    }

    pub fn cache_remove(&self, ino: u64) -> Result<()> {
        self.conn
            .execute("DELETE FROM od_cache WHERE ino = ?1", [ino as i64])?;
        Ok(())
    }

    /// Entradas do cache, das usadas há mais tempo para as mais recentes.
    pub fn cache_all_by_access(&self) -> Result<Vec<CacheEntry>> {
        let mut st = self.conn.prepare(
            "SELECT ino,rev,hash,size,last_access,dirty,base_rev FROM od_cache \
             ORDER BY last_access, ino",
        )?;
        let rows = st.query_map([], row_to_cache)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn cache_used(&self) -> Result<u64> {
        let n: i64 =
            self.conn
                .query_row("SELECT COALESCE(SUM(size),0) FROM od_cache", [], |r| {
                    r.get(0)
                })?;
        Ok(n as u64)
    }

    // ---- fixados ----

    pub fn set_pinned(&self, ino: u64, pinned: bool) -> Result<()> {
        if pinned {
            self.conn
                .execute("INSERT OR IGNORE INTO od_pin VALUES (?1)", [ino as i64])?;
        } else {
            self.conn
                .execute("DELETE FROM od_pin WHERE ino = ?1", [ino as i64])?;
        }
        Ok(())
    }

    pub fn pinned(&self) -> Result<Vec<u64>> {
        let mut st = self.conn.prepare("SELECT ino FROM od_pin ORDER BY ino")?;
        let rows = st.query_map([], |r| r.get::<_, i64>(0))?;
        Ok(rows
            .map(|r| r.map(|i| i as u64))
            .collect::<rusqlite::Result<_>>()?)
    }

    // ---- diário ----

    /// Acrescenta uma operação ao fim do diário. Devolve o `seq`.
    /// `next_try` adia a execução (período de estabilidade depois de gravar).
    pub fn op_push(
        &self,
        ino: u64,
        kind: &str,
        args: &str,
        base_rev: Option<&str>,
        created: i64,
        next_try: i64,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO od_ops (ino, kind, args, base_rev, created, next_try) \
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![ino as i64, kind, args, base_rev, created, next_try],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Diário inteiro, na ordem em que as operações foram feitas.
    pub fn ops(&self) -> Result<Vec<OpRow>> {
        let mut st = self.conn.prepare(
            "SELECT seq,ino,kind,args,base_rev,attempts,next_try,held,last_error,running,created,weight \
             FROM od_ops ORDER BY seq",
        )?;
        let rows = st.query_map([], |r| {
            Ok(OpRow {
                seq: r.get(0)?,
                ino: r.get::<_, i64>(1)? as u64,
                kind: r.get(2)?,
                args: r.get(3)?,
                base_rev: r.get(4)?,
                attempts: r.get::<_, i64>(5)? as u32,
                next_try: r.get(6)?,
                held: r.get(7)?,
                last_error: r.get(8)?,
                running: r.get(9)?,
                created: r.get(10)?,
                weight: r.get::<_, i64>(11)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Adia uma operação (nova gravação reinicia o período de estabilidade).
    pub fn op_defer(&self, seq: i64, next_try: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE od_ops SET next_try = MAX(next_try, ?2) WHERE seq = ?1",
            params![seq, next_try],
        )?;
        Ok(())
    }

    pub fn op_set_running(&self, seq: i64, running: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE od_ops SET running = ?2 WHERE seq = ?1",
            params![seq, running],
        )?;
        Ok(())
    }

    /// "Sincronizar agora": operações em espera (estabilidade ou recuo) podem
    /// rodar já. Exclusões retidas continuam retidas, e as recentes esperam a
    /// janela da proteção.
    pub fn ops_expedite(&self) -> Result<()> {
        // Exclusões recentes continuam esperando a janela da proteção contra
        // exclusão em massa; só as que estão em recuo por falha adiantam.
        self.conn.execute(
            "UPDATE od_ops SET next_try = 0 WHERE kind != 'delete' OR attempts > 0",
            [],
        )?;
        Ok(())
    }

    /// Adianta tudo, inclusive exclusões recentes (só para testes: no uso
    /// normal as exclusões esperam a janela da proteção).
    pub fn ops_expedite_all(&self) -> Result<()> {
        self.conn.execute("UPDATE od_ops SET next_try = 0", [])?;
        Ok(())
    }

    /// Na partida: nada está em execução (o processo anterior morreu).
    pub fn ops_reset_running(&self) -> Result<()> {
        self.conn.execute("UPDATE od_ops SET running = 0", [])?;
        Ok(())
    }

    pub fn op_remove(&self, seq: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM od_ops WHERE seq = ?1", [seq])?;
        Ok(())
    }

    /// Substitui argumentos e revisão-base de uma operação (compactação).
    pub fn op_update(&self, seq: i64, args: &str, base_rev: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE od_ops SET args = ?2, base_rev = ?3 WHERE seq = ?1",
            params![seq, args, base_rev],
        )?;
        Ok(())
    }

    /// Registra uma falha: mais uma tentativa, próxima em `next_try`.
    pub fn op_failed(&self, seq: i64, next_try: i64, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE od_ops SET attempts = attempts + 1, next_try = ?2, last_error = ?3 \
             WHERE seq = ?1",
            params![seq, next_try, error],
        )?;
        Ok(())
    }

    pub fn op_set_weight(&self, seq: i64, weight: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE od_ops SET weight = ?2 WHERE seq = ?1",
            params![seq, weight as i64],
        )?;
        Ok(())
    }

    pub fn op_set_held(&self, seq: i64, held: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE od_ops SET held = ?2 WHERE seq = ?1",
            params![seq, held],
        )?;
        Ok(())
    }
}

fn row_to_cache(r: &rusqlite::Row<'_>) -> rusqlite::Result<CacheEntry> {
    Ok(CacheEntry {
        ino: r.get::<_, i64>(0)? as u64,
        rev: r.get(1)?,
        hash: r.get(2)?,
        size: r.get::<_, i64>(3)? as u64,
        last_access: r.get(4)?,
        dirty: r.get(5)?,
        base_rev: r.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inode_estavel_entre_aberturas_do_banco() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("s.sqlite");
        let (a, b) = {
            let s = State::open(&db).unwrap();
            s.enable_on_demand("raiz").unwrap();
            assert_eq!(s.ino_for_remote("raiz").unwrap(), ROOT_INO);
            (
                s.ino_for_remote("id-a").unwrap(),
                s.ino_for_remote("id-b").unwrap(),
            )
        };
        assert_ne!(a, b);
        assert!(a > ROOT_INO && b > ROOT_INO);
        let s = State::open(&db).unwrap();
        s.enable_on_demand("raiz").unwrap();
        assert_eq!(s.ino_for_remote("id-a").unwrap(), a);
        assert_eq!(s.ino_for_remote("id-b").unwrap(), b);
        assert_eq!(s.remote_of_ino(a).unwrap().as_deref(), Some("id-a"));
    }

    #[test]
    fn pendente_ganha_id_remoto_sem_mudar_o_inode() {
        let s = State::open_in_memory().unwrap();
        s.enable_on_demand("raiz").unwrap();
        let ino = s.ino_for_pending("novo-1").unwrap();
        assert_eq!(s.ino_for_pending("novo-1").unwrap(), ino);
        assert_eq!(s.remote_of_ino(ino).unwrap(), None);
        s.bind_pending(ino, "id-novo").unwrap();
        assert_eq!(s.ino_for_remote("id-novo").unwrap(), ino);
        assert_eq!(s.remote_of_ino(ino).unwrap().as_deref(), Some("id-novo"));
        // A chave pendente foi liberada.
        assert_ne!(s.ino_for_pending("novo-1").unwrap(), ino);
    }

    #[test]
    fn id_remoto_de_outro_inode_e_recusado() {
        let s = State::open_in_memory().unwrap();
        s.enable_on_demand("raiz").unwrap();
        let existente = s.ino_for_remote("id-x").unwrap();
        let ino = s.ino_for_pending("p").unwrap();
        assert!(s.bind_pending(ino, "id-x").is_err());
        assert_eq!(s.ino_for_remote("id-x").unwrap(), existente);
    }

    #[test]
    fn raiz_trocada_descarta_inodes() {
        let s = State::open_in_memory().unwrap();
        s.enable_on_demand("raiz-1").unwrap();
        let a = s.ino_for_remote("id-a").unwrap();
        s.enable_on_demand("raiz-2").unwrap();
        assert_eq!(s.ino_for_remote("raiz-2").unwrap(), ROOT_INO);
        assert_eq!(s.ino_of_remote("id-a").unwrap(), None);
        assert!(s.ino_for_remote("id-a").unwrap() >= a.min(2));
    }

    #[test]
    fn cache_diario_e_fixados() {
        let s = State::open_in_memory().unwrap();
        s.enable_on_demand("raiz").unwrap();
        let e = CacheEntry {
            ino: 5,
            rev: Some("r1".into()),
            hash: Some("h".into()),
            size: 10,
            last_access: 2,
            dirty: false,
            base_rev: None,
        };
        s.cache_put(&e).unwrap();
        s.cache_put(&CacheEntry {
            ino: 6,
            size: 5,
            last_access: 1,
            ..e.clone()
        })
        .unwrap();
        assert_eq!(s.cache_get(5).unwrap(), Some(e));
        assert_eq!(s.cache_used().unwrap(), 15);
        let ordem: Vec<u64> = s
            .cache_all_by_access()
            .unwrap()
            .iter()
            .map(|c| c.ino)
            .collect();
        assert_eq!(ordem, vec![6, 5]);

        s.set_pinned(5, true).unwrap();
        s.set_pinned(5, true).unwrap();
        assert_eq!(s.pinned().unwrap(), vec![5]);
        s.set_pinned(5, false).unwrap();
        assert!(s.pinned().unwrap().is_empty());

        let a = s.op_push(5, "upload", "{}", Some("r1"), 0, 0).unwrap();
        let b = s.op_push(6, "delete", "{}", None, 0, 0).unwrap();
        s.op_failed(a, 99, "falhou").unwrap();
        s.op_set_held(b, true).unwrap();
        let ops = s.ops().unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!((ops[0].attempts, ops[0].next_try), (1, 99));
        assert_eq!(ops[0].last_error.as_deref(), Some("falhou"));
        assert!(ops[1].held);
        s.op_remove(a).unwrap();
        assert_eq!(s.ops().unwrap().len(), 1);
    }
}
