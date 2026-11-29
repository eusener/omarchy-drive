//! Testes ponta a ponta do motor com um provedor em memória.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime};

mod common;

use common::MemProvider;
use omarchy_drive_core::config::{Settings, SyncPair};
use omarchy_drive_core::engine::PairEngine;
use omarchy_drive_core::oauth::is_auth_expired;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::{PairState, StatusHub};
use omarchy_drive_core::{Provider, shortcut};

// ---------------------------------------------------------------------------

static MTIME: AtomicI64 = AtomicI64::new(0);

/// Grava com mtime no passado (o scanner ignora arquivos "ainda sendo escritos").
fn write_local(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, data).unwrap();
    let n = MTIME.fetch_add(1, Ordering::SeqCst);
    let t = SystemTime::now() - Duration::from_secs(3600) + Duration::from_secs(n as u64);
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn read_local(root: &Path, rel: &str) -> Option<Vec<u8>> {
    std::fs::read(root.join(rel)).ok()
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    mem: Arc<MemProvider>,
    engine: PairEngine,
    status: Arc<StatusHub>,
}

fn env(max_deletes: usize) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Drive");
    std::fs::create_dir_all(&root).unwrap();
    let mem = MemProvider::new();
    let pair = SyncPair {
        name: "t".into(),
        account: "a".into(),
        local: root.clone(),
        remote: "".into(),
        include: vec![],
        ignore: vec![],
        download_only: false,
        full_scan_only: false,
        paused: false,
        mode: Default::default(),
        cache_max_bytes: None,
    };
    let settings = Settings {
        max_deletes_without_confirm: max_deletes,
        ..Default::default()
    };
    let status = Arc::new(StatusHub::new(None));
    let engine = PairEngine::new(
        pair,
        mem.clone(),
        State::open(&dir.path().join("state.sqlite")).unwrap(),
        settings,
        status.clone(),
    )
    .unwrap()
    .with_trash_dir(dir.path().join("Trash"));
    Env {
        _dir: dir,
        root,
        mem,
        engine,
        status,
    }
}

impl Env {
    async fn sync(&self) -> omarchy_drive_core::engine::CycleReport {
        let r = self.engine.sync_once(false).await.unwrap();
        assert_eq!(r.failed, 0, "ações falharam: {r:?}");
        r
    }
    /// Sincroniza até estabilizar (conflitos pedem um ciclo extra).
    async fn settle(&self) {
        for _ in 0..4 {
            let r = self.sync().await;
            if r.executed == 0 {
                return;
            }
        }
        panic!("não estabilizou");
    }
}

#[tokio::test]
async fn initial_sync_merges_both_sides_and_is_idempotent() {
    let e = env(50);
    write_local(&e.root, "local.txt", b"L");
    write_local(&e.root, "Pasta/sub/x.txt", b"X");
    e.mem.remote_write("remoto.txt", b"R");
    e.mem.remote_write("Docs/a.md", b"A");

    e.settle().await;
    assert_eq!(read_local(&e.root, "remoto.txt").unwrap(), b"R");
    assert_eq!(read_local(&e.root, "Docs/a.md").unwrap(), b"A");
    assert_eq!(e.mem.remote_read("local.txt").unwrap(), b"L");
    assert_eq!(e.mem.remote_read("Pasta/sub/x.txt").unwrap(), b"X");

    let r = e.sync().await;
    assert_eq!(r.executed, 0, "segundo ciclo deveria ser vazio");
}

#[tokio::test]
async fn contadores_de_transferencia_acumulam_entre_ciclos() {
    let e = env(50);
    write_local(&e.root, "a.txt", b"v1");
    e.mem.remote_write("b.txt", b"v1");
    e.settle().await;
    let p = e.status.snapshot().pairs["t"].clone();
    assert_eq!((p.uploaded, p.downloaded), (1, 1));

    write_local(&e.root, "a.txt", b"v2 local");
    e.mem.remote_write("b.txt", b"v2 remoto");
    e.settle().await;
    let p = e.status.snapshot().pairs["t"].clone();
    assert_eq!((p.uploaded, p.downloaded), (2, 2));

    // Conflito: a versão remota é baixada e a cópia local sobe.
    write_local(&e.root, "a.txt", b"v3 local");
    e.mem.remote_write("a.txt", b"v3 remoto");
    e.settle().await;
    let p = e.status.snapshot().pairs["t"].clone();
    assert_eq!((p.uploaded, p.downloaded), (3, 3));
}

#[tokio::test]
async fn edits_propagate_in_both_directions() {
    let e = env(50);
    write_local(&e.root, "a.txt", b"v1");
    e.mem.remote_write("b.txt", b"v1");
    e.settle().await;

    write_local(&e.root, "a.txt", b"v2 local");
    e.mem.remote_write("b.txt", b"v2 remoto");
    e.settle().await;
    assert_eq!(e.mem.remote_read("a.txt").unwrap(), b"v2 local");
    assert_eq!(read_local(&e.root, "b.txt").unwrap(), b"v2 remoto");
}

#[tokio::test]
async fn conflict_keeps_both_versions_everywhere() {
    let e = env(50);
    write_local(&e.root, "doc.txt", b"base");
    e.settle().await;

    write_local(&e.root, "doc.txt", b"edicao local");
    e.mem.remote_write("doc.txt", b"edicao remota");
    e.settle().await;

    assert_eq!(read_local(&e.root, "doc.txt").unwrap(), b"edicao remota");
    let copies: Vec<_> = std::fs::read_dir(&e.root)
        .unwrap()
        .flatten()
        .map(|d| d.file_name().into_string().unwrap())
        .filter(|n| n.contains("conflito"))
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(read_local(&e.root, &copies[0]).unwrap(), b"edicao local");
    assert_eq!(e.mem.remote_read(&copies[0]).unwrap(), b"edicao local");
}

#[tokio::test]
async fn remote_rename_is_applied_without_redownload() {
    let e = env(50);
    e.mem.remote_write("Fotos/praia.jpg", b"jpeg");
    e.settle().await;
    let before = e.mem.downloads.load(Ordering::SeqCst);

    e.mem.remote_rename("Fotos", "Viagem");
    e.settle().await;
    assert_eq!(read_local(&e.root, "Viagem/praia.jpg").unwrap(), b"jpeg");
    assert!(!e.root.join("Fotos").exists());
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn remote_file_rename_with_rev_bump_and_local_edit() {
    let e = env(50);
    e.mem.remote_write("a.txt", b"v1");
    e.mem.remote_write("b.txt", b"v1");
    e.settle().await;

    e.mem.remote_rename("a.txt", "a2.txt");
    e.mem.remote_rename("b.txt", "b2.txt");
    write_local(&e.root, "b.txt", b"v2 local");
    e.settle().await;
    assert_eq!(read_local(&e.root, "a2.txt").unwrap(), b"v1");
    assert_eq!(e.mem.remote_read("b2.txt").unwrap(), b"v2 local");
    assert_eq!(read_local(&e.root, "b2.txt").unwrap(), b"v2 local");
}

#[tokio::test]
async fn local_rename_is_applied_without_reupload() {
    let e = env(50);
    write_local(&e.root, "Projetos/plano.txt", b"plano");
    e.settle().await;
    let before = e.mem.uploads.load(Ordering::SeqCst);

    std::fs::rename(e.root.join("Projetos"), e.root.join("Arquivo")).unwrap();
    e.settle().await;
    assert_eq!(e.mem.remote_read("Arquivo/plano.txt").unwrap(), b"plano");
    assert!(e.mem.remote_read("Projetos").is_none());
    assert_eq!(e.mem.uploads.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn deletes_propagate_to_trash() {
    let e = env(50);
    write_local(&e.root, "apagar-local.txt", b"1");
    e.mem.remote_write("apagar-remoto.txt", b"2");
    e.settle().await;

    std::fs::remove_file(e.root.join("apagar-local.txt")).unwrap();
    e.mem
        .trash(&{
            let g = e.mem.inner.lock().unwrap();
            MemProvider::find(&g, "apagar-remoto.txt").unwrap()
        })
        .await
        .unwrap();
    e.settle().await;
    assert!(e.mem.remote_read("apagar-local.txt").is_none());
    assert!(!e.root.join("apagar-remoto.txt").exists());
}

#[tokio::test]
async fn mass_delete_is_held_until_confirmed() {
    let e = env(3);
    for i in 0..10 {
        write_local(&e.root, &format!("f{i}.txt"), b"x");
    }
    e.settle().await;
    for i in 0..10 {
        std::fs::remove_file(e.root.join(format!("f{i}.txt"))).unwrap();
    }
    let r = e.sync().await;
    assert_eq!(r.held_deletes, 10);
    assert_eq!(e.mem.remote_names().len(), 10, "nada pode ter sido apagado");

    let r = e.engine.sync_once(true).await.unwrap();
    assert_eq!(r.executed, 10);
    assert!(e.mem.remote_names().is_empty());
}

#[tokio::test]
async fn missing_local_root_never_deletes_remote() {
    let e = env(50);
    write_local(&e.root, "importante.txt", b"!");
    e.settle().await;
    std::fs::rename(&e.root, e.root.with_file_name("Drive-desmontado")).unwrap();
    assert!(e.engine.sync_once(true).await.is_err());
    assert_eq!(e.mem.remote_read("importante.txt").unwrap(), b"!");
}

#[tokio::test]
async fn login_expirado_deixa_o_par_em_auth_expired() {
    let e = env(50);
    write_local(&e.root, "a.txt", b"A");
    e.settle().await;

    e.mem.auth_expired.store(true, Ordering::SeqCst);
    let err = e.engine.sync_once(false).await.unwrap_err();
    assert!(is_auth_expired(&err), "{err:#}");
    let st = e.status.snapshot().pairs["t"].clone();
    assert_eq!(st.state, PairState::AuthExpired);
    assert!(st.last_error.unwrap().contains("login expirado"));
    // Nada foi apagado ou alterado por causa da falha.
    assert_eq!(read_local(&e.root, "a.txt").unwrap(), b"A");

    // Depois de reautorizar, o ciclo volta ao normal.
    e.mem.auth_expired.store(false, Ordering::SeqCst);
    e.sync().await;
    assert_eq!(e.status.snapshot().pairs["t"].state, PairState::Idle);
}

#[tokio::test]
async fn documento_nativo_vira_atalho_sem_download() {
    let e = env(50);
    e.mem.remote_native_doc("Relatório");
    e.settle().await;
    let local = read_local(&e.root, "Relatório.gdoc").expect("atalho criado");
    assert!(
        shortcut::url_from(&local)
            .unwrap()
            .starts_with("https://docs.google.com/document/d/")
    );
    assert_eq!(
        e.mem.downloads.load(Ordering::SeqCst),
        0,
        "documento nativo não pode ser baixado"
    );

    // Edição local do atalho: nada sobe, o conteúdo é restaurado.
    write_local(&e.root, "Relatório.gdoc", b"editado");
    e.settle().await;
    assert_eq!(read_local(&e.root, "Relatório.gdoc").unwrap(), local);
    assert_eq!(e.mem.uploads.load(Ordering::SeqCst), 0);

    // Rename local renomeia o documento (sem a extensão no Drive).
    std::fs::rename(e.root.join("Relatório.gdoc"), e.root.join("Final.gdoc")).unwrap();
    e.settle().await;
    assert_eq!(e.mem.remote_names(), vec!["Final.gdoc".to_string()]);

    // Exclusão local manda o documento para a lixeira.
    std::fs::remove_file(e.root.join("Final.gdoc")).unwrap();
    e.settle().await;
    assert!(e.mem.remote_names().is_empty());
    assert_eq!(e.mem.uploads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn atalho_copiado_de_fora_nao_sobe() {
    let e = env(50);
    write_local(
        &e.root,
        "Alheio.gdoc",
        &shortcut::content("ID-DE-OUTRA-CONTA", "Alheio.gdoc"),
    );
    e.settle().await;
    assert_eq!(e.mem.uploads.load(Ordering::SeqCst), 0);
    assert!(
        e.status.snapshot().pairs["t"]
            .warnings
            .iter()
            .any(|w| w.contains("Alheio.gdoc"))
    );
}

#[tokio::test]
async fn varredura_incremental_usa_so_os_caminhos_sujos() {
    use omarchy_drive_core::engine::ScanScope;
    use std::collections::HashSet;
    let paths =
        |v: &[&str]| ScanScope::Paths(v.iter().map(|s| s.to_string()).collect::<HashSet<_>>());
    let e = env(50);
    write_local(&e.root, "a.txt", b"A");
    e.settle().await; // primeira varredura: completa

    // Ciclo só do remoto não lê o disco: arquivo novo sem evento fica para depois.
    write_local(&e.root, "sem-evento.txt", b"S");
    let r = e.engine.sync_scoped(false, paths(&[])).await.unwrap();
    assert_eq!(r.executed, 0);
    assert!(e.mem.remote_read("sem-evento.txt").is_none());

    // Com o evento, sobe.
    let r = e
        .engine
        .sync_scoped(false, paths(&["sem-evento.txt"]))
        .await
        .unwrap();
    assert_eq!(r.executed, 1);
    assert_eq!(e.mem.remote_read("sem-evento.txt").unwrap(), b"S");

    // Mudança remota baixada; o motor marca o caminho e o ciclo seguinte fica ocioso.
    e.mem.remote_write("Docs/r.md", b"R");
    let r = e.engine.sync_scoped(false, paths(&[])).await.unwrap();
    assert!(r.executed >= 1);
    assert_eq!(read_local(&e.root, "Docs/r.md").unwrap(), b"R");
    let r = e.engine.sync_scoped(false, paths(&[])).await.unwrap();
    assert_eq!(r.executed, 0, "{r:?}");

    // Exclusão local com evento propaga; sem confirmação no disco não propagaria.
    std::fs::remove_file(e.root.join("a.txt")).unwrap();
    e.engine
        .sync_scoped(false, paths(&["a.txt"]))
        .await
        .unwrap();
    assert!(e.mem.remote_read("a.txt").is_none());

    // Uma completa depois de tudo não encontra diferença.
    assert_eq!(e.engine.sync_once(false).await.unwrap().executed, 0);
}

#[tokio::test]
async fn cursor_invalidado_relista_sem_exclusoes_falsas() {
    let e = env(50);
    for (p, d) in [
        ("a.txt", "A"),
        ("Docs/b.txt", "B"),
        ("Docs/Sub/c.txt", "C"),
        ("vai-sumir.txt", "X"),
    ] {
        write_local(&e.root, p, d.as_bytes());
    }
    e.settle().await;
    let (up, down) = (
        e.mem.uploads.load(Ordering::SeqCst),
        e.mem.downloads.load(Ordering::SeqCst),
    );

    // Cursor invalidado com a árvore inalterada: relista e não faz nada.
    let listings = e.mem.listings.load(Ordering::SeqCst);
    e.mem.reset_next.store(true, Ordering::SeqCst);
    let r = e.sync().await;
    assert_eq!(
        e.mem.listings.load(Ordering::SeqCst),
        listings + 1,
        "deveria relistar o drive"
    );
    assert_eq!(r.executed, 0, "{r:?}");
    assert_eq!(e.mem.uploads.load(Ordering::SeqCst), up);
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), down);
    for p in ["a.txt", "Docs/b.txt", "Docs/Sub/c.txt", "vai-sumir.txt"] {
        assert!(read_local(&e.root, p).is_some(), "{p} sumiu");
    }

    // Mudanças feitas enquanto o cursor estava inválido chegam pela listagem:
    // só o que sumiu de verdade é apagado.
    e.mem.remote_write("novo.txt", b"N");
    {
        let id = {
            let g = e.mem.inner.lock().unwrap();
            MemProvider::find(&g, "vai-sumir.txt").unwrap()
        };
        e.mem.trash(&id).await.unwrap();
    }
    e.mem.reset_next.store(true, Ordering::SeqCst);
    e.settle().await;
    assert_eq!(read_local(&e.root, "novo.txt").unwrap(), b"N");
    assert!(read_local(&e.root, "vai-sumir.txt").is_none());
    for p in ["a.txt", "Docs/b.txt", "Docs/Sub/c.txt"] {
        assert!(read_local(&e.root, p).is_some(), "{p} sumiu");
        assert!(e.mem.remote_read(p).is_some(), "{p} sumiu do remoto");
    }
    // O cursor novo vale: o ciclo seguinte é incremental e ocioso.
    let listings = e.mem.listings.load(Ordering::SeqCst);
    assert_eq!(e.sync().await.executed, 0);
    assert_eq!(e.mem.listings.load(Ordering::SeqCst), listings);
}

#[tokio::test]
async fn nome_recusado_pelo_provedor_vira_aviso() {
    let e = env(50);
    e.mem.strict_names.store(true, Ordering::SeqCst);
    write_local(&e.root, "relatório: final.txt", b"R");
    write_local(&e.root, "ok.txt", b"O");
    e.settle().await;
    assert_eq!(e.mem.remote_names(), vec!["ok.txt".to_string()]);
    assert_eq!(
        read_local(&e.root, "relatório: final.txt").unwrap(),
        b"R",
        "o arquivo local fica intacto"
    );
    let st = e.status.snapshot().pairs["t"].clone();
    assert!(
        st.warnings
            .iter()
            .any(|w| w.contains("relatório: final.txt")),
        "{:?}",
        st.warnings
    );
    assert!(st.last_error.is_none());
    // Ciclos seguintes: nada a fazer, aviso mantido.
    assert_eq!(e.sync().await.executed, 0);
    assert!(
        e.status.snapshot().pairs["t"]
            .warnings
            .iter()
            .any(|w| w.contains("relatório: final.txt"))
    );
    // Renomeado para um nome aceito, sobe e o aviso some.
    std::fs::rename(
        e.root.join("relatório: final.txt"),
        e.root.join("relatório final.txt"),
    )
    .unwrap();
    e.settle().await;
    assert!(e.mem.remote_read("relatório final.txt").is_some());
    assert!(e.status.snapshot().pairs["t"].warnings.is_empty());
}

#[tokio::test]
async fn ciclo_sem_mudancas_nao_replaneja() {
    use omarchy_drive_core::engine::ScanScope;
    let nada = || ScanScope::Paths(Default::default());
    let e = env(50);
    write_local(&e.root, "a.txt", b"A");
    e.settle().await;

    let r = e.engine.sync_scoped(false, nada()).await.unwrap();
    assert!(r.idle, "{r:?}");
    assert_eq!(e.status.snapshot().pairs["t"].state, PairState::Idle);

    // Mudança remota tira do ócio; depois do download o ciclo seguinte
    // ainda confere o caminho baixado e só então volta a ficar ocioso.
    e.mem.remote_write("b.txt", b"B");
    let r = e.engine.sync_scoped(false, nada()).await.unwrap();
    assert!(!r.idle);
    assert_eq!(read_local(&e.root, "b.txt").unwrap(), b"B");
    let r = e.engine.sync_scoped(false, nada()).await.unwrap();
    assert!(!r.idle && r.executed == 0, "{r:?}");
    assert!(e.engine.sync_scoped(false, nada()).await.unwrap().idle);

    // Caminho local sujo (evento do inotify) também.
    write_local(&e.root, "c.txt", b"C");
    let r = e
        .engine
        .sync_scoped(false, ScanScope::Paths(["c.txt".to_string()].into()))
        .await
        .unwrap();
    assert!(!r.idle);
    assert_eq!(e.mem.remote_read("c.txt").unwrap(), b"C");

    // Varredura completa pedida nunca é ociosa.
    e.engine.sync_scoped(false, nada()).await.unwrap();
    assert!(!e.engine.sync_once(false).await.unwrap().idle);
}

#[tokio::test]
async fn acao_que_falha_espera_antes_de_tentar_de_novo() {
    use omarchy_drive_core::engine::ScanScope;
    let nada = || ScanScope::Paths(Default::default());
    let e = env(50);
    *e.mem.refuse_download.lock().unwrap() = Some("virus.exe".into());
    e.mem.remote_write("virus.exe", b"MZ");
    e.mem.remote_write("ok.txt", b"OK");

    let r = e.engine.sync_once(false).await.unwrap();
    assert_eq!(r.failed, 1);
    assert_eq!(read_local(&e.root, "ok.txt").unwrap(), b"OK");
    assert_eq!(e.mem.download_attempts.load(Ordering::SeqCst), 2);

    // Ciclos seguintes não insistem no arquivo recusado e logo ficam ociosos.
    for _ in 0..3 {
        let r = e.engine.sync_scoped(false, nada()).await.unwrap();
        assert_eq!(r.failed, 0, "{r:?}");
    }
    assert!(e.engine.sync_scoped(false, nada()).await.unwrap().idle);
    assert_eq!(e.mem.download_attempts.load(Ordering::SeqCst), 2);
    let st = e.status.snapshot().pairs["t"].clone();
    assert!(
        st.warnings
            .iter()
            .any(|w| w.starts_with("virus.exe: HTTP 403")
                && w.contains("nova tentativa em")
                && !w.contains('\n')),
        "{:?}",
        st.warnings
    );
    assert!(read_local(&e.root, "virus.exe").is_none());

    // "Sincronizar agora" tenta de novo na hora; liberado, o arquivo baixa.
    *e.mem.refuse_download.lock().unwrap() = None;
    e.engine.retry_failed_now();
    let r = e.engine.sync_once(false).await.unwrap();
    assert_eq!(r.failed, 0, "{r:?}");
    assert_eq!(read_local(&e.root, "virus.exe").unwrap(), b"MZ");
    assert!(e.status.snapshot().pairs["t"].warnings.is_empty());
}

#[tokio::test]
async fn motor_espelho_recusa_par_sob_demanda() {
    let dir = tempfile::tempdir().unwrap();
    let pair = SyncPair {
        name: "od".into(),
        account: "a".into(),
        local: dir.path().join("Od"),
        remote: "".into(),
        include: vec![],
        ignore: vec![],
        download_only: false,
        full_scan_only: false,
        paused: false,
        mode: omarchy_drive_core::config::PairMode::OnDemand,
        cache_max_bytes: None,
    };
    let r = PairEngine::new(
        pair,
        MemProvider::new(),
        State::open(&dir.path().join("s.sqlite")).unwrap(),
        Settings::default(),
        Arc::new(StatusHub::new(None)),
    );
    assert!(
        r.is_err(),
        "par sob demanda não pode rodar no motor espelho"
    );
}

#[tokio::test]
async fn primeira_listagem_do_espelho_limpa_o_progresso_ao_terminar() {
    let e = env(50);
    for i in 0..30 {
        e.mem.remote_write(&format!("f{i}.txt"), b"x");
    }
    e.mem
        .list_page
        .store(10, std::sync::atomic::Ordering::SeqCst);
    e.settle().await;
    let p = e.status.snapshot().pairs["t"].clone();
    assert_eq!(p.listing, None);
    assert_eq!(read_local(&e.root, "f29.txt").unwrap(), b"x");
}
