//! Caminho → item remoto (versões e links) nos dois modos.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::MemProvider;
use omarchy_drive_core::HashKind;
use omarchy_drive_core::config::{Config, PairMode, Settings, SyncPair};
use omarchy_drive_core::convert::mirror_to_on_demand;
use omarchy_drive_core::engine::PairEngine;
use omarchy_drive_core::locate::{LocateError, canonical, find_pair, resolve};
use omarchy_drive_core::ondemand::journal;
use omarchy_drive_core::ondemand::view::ViewOp;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::StatusHub;

struct Env {
    dir: tempfile::TempDir,
    pair: SyncPair,
}

impl Env {
    fn db(&self) -> PathBuf {
        self.dir.path().join("par.sqlite")
    }
    fn root(&self) -> &Path {
        &self.pair.local
    }
    fn err(&self, rel: &str) -> LocateError {
        let st = State::open(&self.db()).unwrap();
        let e = resolve(&st, &self.pair, rel, HashKind::Md5).unwrap_err();
        e.downcast::<LocateError>().unwrap()
    }
}

async fn mirror_env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Drive");
    std::fs::create_dir_all(&root).unwrap();
    let mem = MemProvider::new();
    mem.remote_write("a.txt", b"conteudo a");
    mem.remote_write("Docs/b.txt", b"conteudo b");
    mem.remote_native_doc("Relatorio");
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
    let engine = PairEngine::new(
        pair.clone(),
        mem.clone(),
        State::open(&dir.path().join("par.sqlite")).unwrap(),
        Settings::default(),
        Arc::new(StatusHub::new(None)),
    )
    .unwrap()
    .with_trash_dir(dir.path().join("Trash"));
    for _ in 0..4 {
        if engine.sync_once(false).await.unwrap().executed == 0 {
            break;
        }
    }
    Env { dir, pair }
}

fn age(path: &Path, secs: u64) {
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

#[tokio::test]
async fn espelho_resolve_e_confere_pendencia_pelo_conteudo() {
    let e = mirror_env().await;
    let st = State::open(&e.db()).unwrap();
    let a = resolve(&st, &e.pair, "a.txt", HashKind::Md5).unwrap();
    assert!(!a.pending);
    assert_eq!(a.item.name, "a.txt");

    // Edição que preserva tamanho e data: só o hash denuncia.
    let p = e.root().join("a.txt");
    let mtime = std::fs::metadata(&p).unwrap().modified().unwrap();
    std::fs::write(&p, b"CONTEUDO A").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert!(
        resolve(&st, &e.pair, "a.txt", HashKind::Md5)
            .unwrap()
            .pending
    );

    // Arquivo sendo escrito agora conta como pendente.
    std::fs::write(&p, b"conteudo a").unwrap();
    assert!(
        resolve(&st, &e.pair, "a.txt", HashKind::Md5)
            .unwrap()
            .pending
    );
    age(&p, 60);
    assert!(
        !resolve(&st, &e.pair, "a.txt", HashKind::Md5)
            .unwrap()
            .pending
    );
}

#[tokio::test]
async fn espelho_recusas() {
    let e = mirror_env().await;
    std::fs::write(e.root().join("novo.txt"), b"x").unwrap();
    age(&e.root().join("novo.txt"), 60);
    assert_eq!(e.err("novo.txt"), LocateError::NotUploaded);
    assert_eq!(e.err("Relatorio.gdoc"), LocateError::Native);
    assert_eq!(e.err("Docs"), LocateError::Folder);
    assert_eq!(e.err("nao-existe.txt"), LocateError::NotFound);
    // Renomeado localmente, ainda não propagado.
    std::fs::rename(e.root().join("Docs/b.txt"), e.root().join("Docs/c.txt")).unwrap();
    assert_eq!(e.err("Docs/c.txt"), LocateError::NotUploaded);
}

#[tokio::test]
async fn sob_demanda_resolve_pelo_id_e_ve_pendencias_no_diario() {
    let mut e = mirror_env().await;
    let st = State::open(&e.db()).unwrap();
    mirror_to_on_demand(
        &st,
        e.root(),
        &e.dir.path().join("cache"),
        &e.dir.path().join("sobras"),
        None,
    )
    .unwrap();
    e.pair.mode = PairMode::OnDemand;
    let a = resolve(&st, &e.pair, "a.txt", HashKind::Md5).unwrap();
    assert!(!a.pending);
    let id = a.item.id.clone();
    let ino = st.ino_of_remote(&id).unwrap().unwrap();

    // Rename ainda no diário: o caminho novo resolve para o mesmo item.
    journal::push(
        &st,
        ino,
        ViewOp::Move {
            parent: 1,
            name: "renomeado.txt".into(),
        },
        None,
        0,
        0,
    )
    .unwrap();
    let r = resolve(&st, &e.pair, "renomeado.txt", HashKind::Md5).unwrap();
    assert_eq!(r.item.id, id);
    assert!(r.pending, "o move ainda não subiu");
    assert_eq!(e.err("Relatorio.gdoc"), LocateError::Native);
    assert_eq!(e.err("Docs"), LocateError::Folder);
}

#[test]
fn par_certo_mesmo_por_link_simbolico() {
    let d = tempfile::tempdir().unwrap();
    let real = d.path().join("OneDrive");
    std::fs::create_dir_all(real.join("P")).unwrap();
    std::os::unix::fs::symlink(&real, d.path().join("atalho")).unwrap();
    let mut cfg = Config::default();
    cfg.pairs.push(SyncPair {
        name: "od".into(),
        account: "a".into(),
        local: real.clone(),
        remote: "".into(),
        include: vec![],
        ignore: vec![],
        download_only: false,
        full_scan_only: false,
        paused: false,
        mode: PairMode::OnDemand,
        cache_max_bytes: None,
    });
    let abs = canonical(&d.path().join("atalho/P/../P/arquivo novo.txt"));
    let (p, rel) = find_pair(&cfg, &abs).unwrap();
    assert_eq!(
        (p.name.as_str(), rel.as_str()),
        ("od", "P/arquivo novo.txt")
    );
    assert!(find_pair(&cfg, &canonical(&d.path().join("outro"))).is_err());
}

fn states(l: &omarchy_drive_core::ondemand::availability::Listing) -> Vec<(String, String)> {
    l.items
        .iter()
        .map(|i| (i.name.clone(), i.state.as_str().to_string()))
        .collect()
}

#[tokio::test]
async fn listagem_do_espelho_com_estados() {
    use omarchy_drive_core::locate::list_mirror;
    let e = mirror_env().await;
    let st = State::open(&e.db()).unwrap();
    let l = list_mirror(&st, &e.pair, "", HashKind::Md5, 500).unwrap();
    assert_eq!(
        states(&l),
        vec![
            ("Docs".into(), "synced".into()),
            ("a.txt".into(), "synced".into()),
            ("Relatorio.gdoc".into(), "synced".into()),
        ]
    );
    // Editado (mesmo tamanho, outra data) e novo: enviando; ignorado: some.
    std::fs::write(e.root().join("a.txt"), b"CONTEUDO A").unwrap();
    age(&e.root().join("a.txt"), 60);
    std::fs::write(e.root().join("novo.txt"), b"n").unwrap();
    age(&e.root().join("novo.txt"), 60);
    std::fs::write(e.root().join("rascunho.tmp"), b"t").unwrap();
    let l = list_mirror(&st, &e.pair, "", HashKind::Md5, 500).unwrap();
    let s = states(&l);
    assert!(s.contains(&("a.txt".into(), "syncing".into())), "{s:?}");
    assert!(s.contains(&("novo.txt".into(), "syncing".into())), "{s:?}");
    assert!(
        !s.iter().any(|(n, _)| n == "rascunho.tmp"),
        "ignorado não aparece"
    );
    // Limite e total.
    let l = list_mirror(&st, &e.pair, "", HashKind::Md5, 2).unwrap();
    assert_eq!((l.items.len(), l.total), (2, 4));
}

#[tokio::test]
async fn listagem_do_espelho_com_sync_seletivo_e_antes_da_primeira_sync() {
    use omarchy_drive_core::locate::list_mirror;
    let mut e = mirror_env().await;
    e.pair.include = vec!["Docs".into()];
    let st = State::open(&e.db()).unwrap();
    let names: Vec<String> = list_mirror(&st, &e.pair, "", HashKind::Md5, 500)
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, vec!["Docs"], "só o que o sync seletivo inclui");

    // Par recém-criado: nada na base, tudo enviando.
    let d = tempfile::tempdir().unwrap();
    let mut novo = e.pair.clone();
    novo.include.clear();
    novo.local = d.path().join("Novo");
    std::fs::create_dir_all(&novo.local).unwrap();
    std::fs::write(novo.local.join("x.txt"), b"x").unwrap();
    age(&novo.local.join("x.txt"), 60);
    let vazio = State::open(&d.path().join("s.sqlite")).unwrap();
    let l = list_mirror(&vazio, &novo, "", HashKind::Md5, 500).unwrap();
    assert_eq!(states(&l), vec![("x.txt".into(), "syncing".into())]);
}
