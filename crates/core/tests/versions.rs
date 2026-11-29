//! Versões e links no provedor em memória (base dos testes de restaurar).

mod common;

use common::MemProvider;
use omarchy_drive_core::{Provider, validate_version_id};

fn item(mem: &MemProvider, path: &str) -> omarchy_drive_core::RemoteItem {
    let g = mem.inner.lock().unwrap();
    let id = MemProvider::find(&g, path).unwrap();
    g.items[&id].0.clone()
}

#[tokio::test]
async fn tres_escritas_geram_tres_versoes_com_a_atual_marcada() {
    let mem = MemProvider::new();
    mem.remote_write("a.txt", b"v1");
    mem.remote_write("a.txt", b"v2");
    mem.remote_write("a.txt", b"v3");
    let it = item(&mem, "a.txt");
    let vs = mem.versions(&it).await.unwrap();
    assert_eq!(vs.len(), 3);
    assert!(vs[0].current);
    assert!(vs[1..].iter().all(|v| !v.current));
    assert!(
        vs.windows(2).all(|w| w[0].modified_ms >= w[1].modified_ms),
        "mais recente primeiro"
    );
    let dir = tempfile::tempdir().unwrap();
    for (v, esperado) in vs.iter().zip([b"v3", b"v2", b"v1"]) {
        let p = dir.path().join(&v.id);
        mem.download_version(&it, &v.id, &p).await.unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), esperado);
    }
}

#[tokio::test]
async fn versao_inexistente_e_recusada() {
    let mem = MemProvider::new();
    mem.remote_write("a.txt", b"v1");
    let it = item(&mem, "a.txt");
    let dir = tempfile::tempdir().unwrap();
    let err = mem
        .download_version(&it, "999", &dir.path().join("x"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("não encontrada"), "{err}");
    assert!(mem.restore_version(&it, "999").await.is_err());
}

#[tokio::test]
async fn restaurar_cria_versao_nova_e_mantem_o_historico() {
    let mem = MemProvider::new();
    mem.remote_write("a.txt", b"original");
    mem.remote_write("a.txt", b"editado");
    let it = item(&mem, "a.txt");
    let antiga = mem.versions(&it).await.unwrap()[1].id.clone();
    let novo = mem.restore_version(&it, &antiga).await.unwrap();
    assert_eq!(mem.remote_read("a.txt").unwrap(), b"original");
    let vs = mem.versions(&novo).await.unwrap();
    assert_eq!(vs.len(), 3, "a restauração não apaga versões");
    assert_ne!(novo.rev, it.rev);
}

#[test]
fn formato_do_id_de_versao() {
    for ok in ["1", "0B8VR9IfoiqS", "7.0", "abc=_-!x"] {
        assert!(validate_version_id(ok).is_ok(), "{ok}");
    }
    for ruim in ["", "a b", "../x", "x;rm", &"a".repeat(201), "$(id)"] {
        assert!(validate_version_id(ruim).is_err(), "{ruim}");
    }
}

// ---------------------------------------------------------------------------
// Restaurar e salvar (núcleo), nos dois modos
// ---------------------------------------------------------------------------

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use omarchy_drive_core::config::{PairMode, Settings, SyncPair};
use omarchy_drive_core::engine::PairEngine;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::StatusHub;
use omarchy_drive_core::versions;

struct Env {
    dir: tempfile::TempDir,
    mem: Arc<MemProvider>,
    pair: SyncPair,
}

impl Env {
    fn db(&self) -> PathBuf {
        self.dir.path().join("par.sqlite")
    }
    fn root(&self) -> &Path {
        &self.pair.local
    }
    fn engine(&self) -> PairEngine {
        PairEngine::new(
            self.pair.clone(),
            self.mem.clone(),
            State::open(&self.db()).unwrap(),
            Settings::default(),
            Arc::new(StatusHub::new(None)),
        )
        .unwrap()
        .with_trash_dir(self.dir.path().join("Trash"))
    }
    async fn settle(&self) {
        let e = self.engine();
        for _ in 0..5 {
            if e.sync_once(false).await.unwrap().executed == 0 {
                return;
            }
        }
        panic!("não estabilizou");
    }
    fn st(&self) -> State {
        State::open(&self.db()).unwrap()
    }
    async fn versions(&self, rel: &str) -> Vec<omarchy_drive_core::FileVersion> {
        shim::list(self.mem.as_ref(), &self.st(), &self.pair, rel)
            .await
            .unwrap()
            .1
    }
}

/// Espelho sincronizado com `a.txt` em duas versões (v1 → v2) e `Docs/b.txt`.
async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Drive");
    std::fs::create_dir_all(&root).unwrap();
    let mem = MemProvider::new();
    mem.remote_write("a.txt", b"v1 original");
    mem.remote_write("a.txt", b"v2 editado");
    mem.remote_write("Docs/b.txt", b"b1");
    mem.remote_write("Docs/b.txt", b"b2");
    let pair = SyncPair {
        name: "t".into(),
        account: "a".into(),
        local: root,
        remote: "".into(),
        include: vec![],
        ignore: vec![],
        download_only: false,
        full_scan_only: false,
        paused: false,
        mode: PairMode::Mirror,
        cache_max_bytes: None,
    };
    let e = Env { dir, mem, pair };
    e.settle().await;
    e
}

fn write_old(path: &Path, data: &[u8]) {
    std::fs::write(path, data).unwrap();
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
}

async fn restore_err(e: &Env, rel: &str, id: &str, expect: Option<&str>) -> String {
    shim::restore(e.mem.as_ref(), &e.st(), &e.pair, rel, id, expect)
        .await
        .unwrap_err()
        .to_string()
}

#[tokio::test]
async fn restaurar_recusas() {
    let mut e = env().await;
    let vs = e.versions("a.txt").await;
    let (atual, antiga) = (vs[0].id.clone(), vs[1].id.clone());
    assert!(
        restore_err(&e, "a.txt", "999", None)
            .await
            .contains("não encontrada")
    );
    assert!(
        restore_err(&e, "a.txt", &atual, None)
            .await
            .contains("já é a versão atual")
    );
    assert!(
        restore_err(&e, "a.txt", "../x", None)
            .await
            .contains("inválido")
    );
    // Remoto mudou depois da listagem.
    e.mem.remote_write("a.txt", b"v3 de outra maquina");
    assert!(
        restore_err(&e, "a.txt", &antiga, Some(&atual))
            .await
            .contains("mudou no provedor")
    );
    e.settle().await;
    // Edição local pendente.
    write_old(&e.root().join("a.txt"), b"edicao local!");
    assert!(
        restore_err(&e, "a.txt", &antiga, None)
            .await
            .contains("edição local")
    );
    // Somente download.
    e.pair.download_only = true;
    assert!(
        restore_err(&e, "Docs/b.txt", "1", None)
            .await
            .contains("somente download")
    );
}

#[tokio::test]
async fn restaurar_no_espelho_sem_conflito_e_mantendo_o_historico() {
    let e = env().await;
    let vs = e.versions("a.txt").await;
    shim::restore(
        e.mem.as_ref(),
        &e.st(),
        &e.pair,
        "a.txt",
        &vs[1].id,
        Some(&vs[0].id),
    )
    .await
    .unwrap();
    e.settle().await;
    assert_eq!(
        std::fs::read(e.root().join("a.txt")).unwrap(),
        b"v1 original"
    );
    assert_eq!(e.versions("a.txt").await.len(), 3, "histórico mantido");
    assert!(
        !std::fs::read_dir(e.root()).unwrap().any(|d| d
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("conflito")),
        "nenhuma cópia de conflito"
    );
}

#[tokio::test]
async fn edicao_local_logo_depois_da_restauracao_vira_conflito_com_as_duas() {
    let e = env().await;
    let vs = e.versions("a.txt").await;
    shim::restore(e.mem.as_ref(), &e.st(), &e.pair, "a.txt", &vs[1].id, None)
        .await
        .unwrap();
    write_old(&e.root().join("a.txt"), b"editei antes do ciclo");
    e.settle().await;
    assert_eq!(
        std::fs::read(e.root().join("a.txt")).unwrap(),
        b"v1 original"
    );
    let copia = std::fs::read_dir(e.root())
        .unwrap()
        .map(|d| d.unwrap().path())
        .find(|p| p.to_string_lossy().contains("conflito"))
        .expect("cópia de conflito");
    assert_eq!(std::fs::read(copia).unwrap(), b"editei antes do ciclo");
}

#[tokio::test]
async fn restaurar_no_sob_demanda_invalida_o_cache_e_rebaixa_o_fixado() {
    use omarchy_drive_core::convert::mirror_to_on_demand;
    use omarchy_drive_core::ondemand::cache::ContentCache;
    use omarchy_drive_core::ondemand::pair::OnDemandPair;
    let mut e = env().await;
    let cache_dir = e.dir.path().join("cache");
    mirror_to_on_demand(
        &e.st(),
        e.root(),
        &cache_dir,
        &e.dir.path().join("sobras"),
        None,
    )
    .unwrap();
    e.pair.mode = PairMode::OnDemand;
    let st = Arc::new(Mutex::new(e.st()));
    let root = st.lock().unwrap().get("root_id").unwrap().unwrap();
    let cache = Arc::new(ContentCache::new(cache_dir, e.mem.clone(), st.clone()).unwrap());
    let od = OnDemandPair::new(
        "t".into(),
        e.mem.clone(),
        st.clone(),
        cache.clone(),
        root,
        false,
        50,
        1 << 30,
    )
    .unwrap();
    let b = od.view().resolve("Docs/b.txt").unwrap();
    od.set_pinned(b, true).unwrap();

    for rel in ["a.txt", "Docs/b.txt"] {
        let vs = e.versions(rel).await;
        shim::restore(
            e.mem.as_ref(),
            &e.st(),
            &e.pair,
            rel,
            &vs[1].id,
            Some(&vs[0].id),
        )
        .await
        .unwrap();
    }
    // Passada do laço: relê o remoto, descarta cópias velhas, baixa fixados.
    od.refresh_remote("", &|_| {}).await.unwrap();
    od.rebuild_view().unwrap();
    cache.invalidate_stale(&od.view()).unwrap();
    let downloads = e.mem.downloads.load(Ordering::SeqCst);
    let v = od.view().clone();
    let (pulled, _) = cache.sync_pins(&v).await.unwrap();
    assert_eq!(pulled, vec![b], "fixado baixado de novo");
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), downloads + 1);
    let a = od.view().resolve("a.txt").unwrap();
    assert_eq!(
        std::fs::read(od.open_read(a, true).await.unwrap()).unwrap(),
        b"v1 original"
    );
    assert_eq!(std::fs::read(cache.path(b)).unwrap(), b"b1");
}

#[tokio::test]
async fn salvar_versao_antiga_fora_dos_pares() {
    let e = env().await;
    let vs = e.versions("a.txt").await;
    let out = e.dir.path().join("Saida");
    std::fs::create_dir_all(&out).unwrap();
    let dest = out.join(versions::versioned_name("a.txt", vs[1].modified_ms));
    assert!(
        dest.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("a (versão ")
    );
    let got = shim::save(
        e.mem.as_ref(),
        &e.st(),
        &e.pair,
        "a.txt",
        &vs[1].id,
        Some(&dest),
        std::slice::from_ref(&e.pair),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&got).unwrap(), b"v1 original");
    assert_eq!(
        std::fs::read(e.root().join("a.txt")).unwrap(),
        b"v2 editado",
        "o atual não muda"
    );

    // Destino existente: recusado sem mexer nele.
    let err = shim::save(
        e.mem.as_ref(),
        &e.st(),
        &e.pair,
        "a.txt",
        &vs[1].id,
        Some(&dest),
        std::slice::from_ref(&e.pair),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("já existe"), "{err}");

    // Dentro do par, inclusive por link simbólico.
    std::os::unix::fs::symlink(e.root(), e.dir.path().join("atalho")).unwrap();
    let err = shim::save(
        e.mem.as_ref(),
        &e.st(),
        &e.pair,
        "a.txt",
        &vs[1].id,
        Some(&e.dir.path().join("atalho/copia.txt")),
        std::slice::from_ref(&e.pair),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("dentro do par"), "{err}");

    // Hash divergente: nada fica no destino.
    e.mem.corrupt_download.store(true, Ordering::SeqCst);
    let ruim = out.join("ruim.txt");
    assert!(
        shim::save(
            e.mem.as_ref(),
            &e.st(),
            &e.pair,
            "a.txt",
            &vs[1].id,
            Some(&ruim),
            std::slice::from_ref(&e.pair)
        )
        .await
        .is_err()
    );
    let restos: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|d| d.unwrap().file_name())
        .collect();
    assert_eq!(restos.len(), 1, "só a cópia boa: {restos:?}");
}

/// Resolve o caminho e chama o núcleo (que recebe o item já resolvido).
mod shim {
    use std::path::{Path, PathBuf};

    use anyhow::Result;
    use omarchy_drive_core::config::SyncPair;
    use omarchy_drive_core::locate::{Located, resolve};
    use omarchy_drive_core::provider::Provider;
    use omarchy_drive_core::state::State;
    use omarchy_drive_core::versions;
    use omarchy_drive_core::{FileVersion, RemoteItem};

    fn loc(p: &dyn Provider, st: &State, pair: &SyncPair, rel: &str) -> Result<Located> {
        resolve(st, pair, rel, p.hash_kind())
    }

    pub async fn list(
        p: &dyn Provider,
        st: &State,
        pair: &SyncPair,
        rel: &str,
    ) -> Result<(Located, Vec<FileVersion>)> {
        let l = loc(p, st, pair, rel)?;
        let vs = versions::list(p, &l).await?;
        Ok((l, vs))
    }

    pub async fn restore(
        p: &dyn Provider,
        st: &State,
        pair: &SyncPair,
        rel: &str,
        id: &str,
        expect: Option<&str>,
    ) -> Result<RemoteItem> {
        let l = loc(p, st, pair, rel)?;
        versions::restore(p, pair, &l, id, expect).await
    }

    pub async fn save(
        p: &dyn Provider,
        st: &State,
        pair: &SyncPair,
        rel: &str,
        id: &str,
        dest: Option<&Path>,
        all: &[SyncPair],
    ) -> Result<PathBuf> {
        let l = loc(p, st, pair, rel)?;
        versions::save(p, &l, id, dest, all).await
    }
}
