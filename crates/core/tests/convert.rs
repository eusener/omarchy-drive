//! Troca de modo de um par (espelho ↔ sob demanda) com o motor real e o
//! provedor em memória.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use common::MemProvider;
use omarchy_drive_core::config::{PairMode, Settings, SyncPair};
use omarchy_drive_core::convert::{
    KV_CONVERTING, check_on_demand_idle, estimate_to_mirror, estimate_to_on_demand,
    mirror_to_on_demand, on_demand_to_mirror, resume,
};
use omarchy_drive_core::engine::PairEngine;
use omarchy_drive_core::ignore::Ignore;
use omarchy_drive_core::ondemand::cache::ContentCache;
use omarchy_drive_core::ondemand::journal;
use omarchy_drive_core::ondemand::pair::OnDemandPair;
use omarchy_drive_core::ondemand::view::ViewOp;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::StatusHub;

struct Env {
    dir: tempfile::TempDir,
    mem: Arc<MemProvider>,
}

impl Env {
    fn root(&self) -> PathBuf {
        self.dir.path().join("Drive")
    }
    fn db(&self) -> PathBuf {
        self.dir.path().join("par.sqlite")
    }
    fn cache_dir(&self) -> PathBuf {
        self.dir.path().join("cache")
    }
    fn leftovers(&self) -> PathBuf {
        self.dir.path().join("sobras")
    }

    fn mirror(&self) -> PairEngine {
        let pair = SyncPair {
            name: "t".into(),
            account: "a".into(),
            local: self.root(),
            remote: "".into(),
            include: vec![],
            ignore: vec![],
            download_only: false,
            full_scan_only: false,
            paused: false,
            mode: PairMode::Mirror,
            cache_max_bytes: None,
        };
        PairEngine::new(
            pair,
            self.mem.clone(),
            State::open(&self.db()).unwrap(),
            Settings::default(),
            Arc::new(StatusHub::new(None)),
        )
        .unwrap()
        .with_trash_dir(self.dir.path().join("Trash"))
    }

    async fn settle(&self, e: &PairEngine) {
        for _ in 0..5 {
            let r = e.sync_once(false).await.unwrap();
            assert_eq!(r.failed, 0, "{r:?}");
            if r.executed == 0 {
                return;
            }
        }
        panic!("espelho não estabilizou");
    }

    fn od(&self) -> OnDemandPair {
        let st = Arc::new(Mutex::new(State::open(&self.db()).unwrap()));
        let root = st
            .lock()
            .unwrap()
            .get(omarchy_drive_core::remote_sync::KV_ROOT)
            .unwrap()
            .unwrap();
        let cache =
            Arc::new(ContentCache::new(self.cache_dir(), self.mem.clone(), st.clone()).unwrap());
        OnDemandPair::new(
            "t".into(),
            self.mem.clone(),
            st,
            cache,
            root,
            false,
            50,
            1 << 30,
        )
        .unwrap()
    }
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Drive")).unwrap();
    let mem = MemProvider::new();
    mem.remote_write("a.txt", b"conteudo a");
    mem.remote_write("Docs/b.txt", b"conteudo b");
    mem.remote_native_doc("Relatorio");
    Env { dir, mem }
}

fn files(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = walk(root)
        .into_iter()
        .map(|p| p.strip_prefix(root).unwrap().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn walk(d: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(d).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// Grava com mtime no passado (o espelho ignora arquivos "ainda sendo escritos").
fn write_old(path: &Path, data: &[u8]) {
    std::fs::write(path, data).unwrap();
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
}

#[tokio::test]
async fn espelho_vira_sob_demanda_sem_baixar_nada() {
    let e = env();
    let m = e.mirror();
    e.settle(&m).await;
    drop(m);
    assert_eq!(
        files(&e.root()),
        vec!["Docs/b.txt", "Relatorio.gdoc", "a.txt"]
    );
    // Arquivo ignorado pelo espelho (não está na base): vai para as sobras.
    write_old(&e.root().join("rascunho.tmp"), b"x");
    let downloads = e.mem.downloads.load(Ordering::SeqCst);

    let st = State::open(&e.db()).unwrap();
    let est = estimate_to_on_demand(&st, &e.root()).unwrap();
    assert_eq!(est.reuse_files, 3);
    assert_eq!(est.download_bytes, 0);
    let r = mirror_to_on_demand(&st, &e.root(), &e.cache_dir(), &e.leftovers(), None).unwrap();
    assert_eq!(
        r.moved_files, 2,
        "dois arquivos de conteúdo; o atalho é gerado de novo"
    );
    assert_eq!(r.leftovers, 1);
    assert!(
        files(&e.root()).is_empty(),
        "a pasta precisa ficar vazia para a montagem"
    );
    assert!(st.load_base().unwrap().is_empty());
    assert_eq!(st.get(KV_CONVERTING).unwrap(), None);
    drop(st);

    let od = e.od();
    for p in ["a.txt", "Docs/b.txt", "Relatorio.gdoc"] {
        let ino = od
            .view()
            .resolve(p)
            .unwrap_or_else(|| panic!("{p} sumiu da visão"));
        let got = od.open_read(ino, true).await.unwrap();
        assert!(got.exists());
    }
    let a = od.view().resolve("a.txt").unwrap();
    assert_eq!(
        std::fs::read(od.open_read(a, true).await.unwrap()).unwrap(),
        b"conteudo a"
    );
    assert_eq!(
        e.mem.downloads.load(Ordering::SeqCst),
        downloads,
        "nenhum download"
    );
    assert_eq!(e.mem.trashed.load(Ordering::SeqCst), 0);
    let sobra = walk(&e.leftovers());
    assert_eq!(sobra.len(), 1);
    assert!(sobra[0].ends_with("rascunho.tmp"));
}

#[tokio::test]
async fn sob_demanda_vira_espelho_e_baixa_so_o_que_falta() {
    let e = env();
    let m = e.mirror();
    e.settle(&m).await;
    drop(m);
    let st = State::open(&e.db()).unwrap();
    mirror_to_on_demand(&st, &e.root(), &e.cache_dir(), &e.leftovers(), None).unwrap();
    drop(st);
    // Arquivo novo no remoto, fora do cache.
    e.mem.remote_write("Docs/novo.txt", b"novo remoto");
    let od = e.od();
    od.refresh_remote("", &|_| {}).await.unwrap();
    od.rebuild_view().unwrap();
    drop(od);

    let st = State::open(&e.db()).unwrap();
    let ignore = Ignore::new(&[], &[]).unwrap();
    check_on_demand_idle(&st).unwrap();
    let est = estimate_to_mirror(&st, &e.cache_dir(), &e.root(), &ignore).unwrap();
    assert_eq!((est.reuse_files, est.download_files), (2, 1));
    assert_eq!(est.download_bytes, 11);
    assert!(est.fits);
    let r = on_demand_to_mirror(&st, &e.root(), &e.cache_dir(), &ignore, None).unwrap();
    assert_eq!(r.moved_files, 2);
    assert!(!e.cache_dir().exists());
    drop(st);

    let (downloads, uploads) = (
        e.mem.downloads.load(Ordering::SeqCst),
        e.mem.uploads.load(Ordering::SeqCst),
    );
    let m = e.mirror();
    e.settle(&m).await;
    assert_eq!(
        e.mem.downloads.load(Ordering::SeqCst) - downloads,
        1,
        "só o arquivo fora do cache"
    );
    assert_eq!(
        e.mem.uploads.load(Ordering::SeqCst),
        uploads,
        "nenhum envio"
    );
    assert_eq!(
        files(&e.root()),
        vec!["Docs/b.txt", "Docs/novo.txt", "Relatorio.gdoc", "a.txt"]
    );
    assert!(
        !e.mem.remote_names().iter().any(|n| n.contains("conflito")),
        "conversão não pode gerar conflito"
    );
}

#[tokio::test]
async fn conversao_interrompida_e_retomada_na_partida() {
    let e = env();
    for i in 0..5 {
        e.mem
            .remote_write(&format!("f{i}.txt"), format!("arquivo {i}").as_bytes());
    }
    let m = e.mirror();
    e.settle(&m).await;
    drop(m);
    let ignore = Ignore::new(&[], &[]).unwrap();
    let st = State::open(&e.db()).unwrap();
    assert!(mirror_to_on_demand(&st, &e.root(), &e.cache_dir(), &e.leftovers(), Some(2)).is_err());
    assert_eq!(
        st.get(KV_CONVERTING).unwrap().as_deref(),
        Some("to-on-demand")
    );
    // Partida seguinte: termina a conversão sem perder nada.
    let (mode, _) = resume(&st, &e.root(), &e.cache_dir(), &e.leftovers(), &ignore)
        .unwrap()
        .unwrap();
    assert_eq!(mode, PairMode::OnDemand);
    assert!(files(&e.root()).is_empty());
    assert_eq!(
        walk(&e.cache_dir()).iter().filter(|p| p.is_file()).count(),
        7
    );

    // E de volta, também interrompida.
    assert!(on_demand_to_mirror(&st, &e.root(), &e.cache_dir(), &ignore, Some(3)).is_err());
    let (mode, _) = resume(&st, &e.root(), &e.cache_dir(), &e.leftovers(), &ignore)
        .unwrap()
        .unwrap();
    assert_eq!(mode, PairMode::Mirror);
    assert_eq!(
        files(&e.root()).len(),
        7,
        "7 arquivos de conteúdo (o atalho volta no ciclo)"
    );
    assert!(
        resume(&st, &e.root(), &e.cache_dir(), &e.leftovers(), &ignore)
            .unwrap()
            .is_none()
    );
    drop(st);
    let d = e.mem.downloads.load(Ordering::SeqCst);
    let m = e.mirror();
    e.settle(&m).await;
    // O atalho nativo é regenerado sem rede; nada é baixado de novo.
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), d);
}

#[tokio::test]
async fn estimativa_respeita_sync_seletivo_e_recusa_pendencias() {
    let e = env();
    let m = e.mirror();
    e.settle(&m).await;
    drop(m);
    let st = State::open(&e.db()).unwrap();
    mirror_to_on_demand(&st, &e.root(), &e.cache_dir(), &e.leftovers(), None).unwrap();
    // Tira tudo do cache: a troca para espelho baixaria tudo.
    for c in st.cache_all_by_access().unwrap() {
        st.cache_remove(c.ino).unwrap();
    }
    let so_docs = Ignore::new(&[], &["Docs".into()]).unwrap();
    let est = estimate_to_mirror(&st, &e.cache_dir(), &e.root(), &so_docs).unwrap();
    assert_eq!((est.download_files, est.download_bytes), (1, 10));
    assert_eq!(est.needed_bytes, 11, "download mais 10% de folga");

    // Envio pendente: troca recusada.
    let ino = st.ino_for_pending("p").unwrap();
    journal::push(
        &st,
        ino,
        ViewOp::Create {
            parent: 1,
            name: "n.txt".into(),
            is_dir: false,
            size: 0,
            mtime_ms: 1,
        },
        None,
        0,
        0,
    )
    .unwrap();
    let err = check_on_demand_idle(&st).unwrap_err();
    assert!(err.to_string().contains("aguardando envio"), "{err}");
}
