//! Montagem real de um par sob demanda sobre o provedor em memória (pulada
//! sem /dev/fuse).

#[path = "../../core/tests/common/mod.rs"]
mod common;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::MemProvider;
use omarchy_drive_core::ondemand::cache::ContentCache;
use omarchy_drive_core::ondemand::journal;
use omarchy_drive_core::ondemand::pair::OnDemandPair;
use omarchy_drive_core::ondemand::writeback::Writeback;
use omarchy_drive_core::remote_sync::RemoteSync;
use omarchy_drive_core::state::State;
use omarchy_drive_fuse::fs::OnDemandFs;
use omarchy_drive_fuse::{Mounted, fuse_available, mount, mount_config};

struct Env {
    mounted: Option<Mounted>,
    mnt: PathBuf,
    mem: Arc<MemProvider>,
    pair: Arc<OnDemandPair>,
    state: Arc<Mutex<State>>,
    rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(m) = self.mounted.take() {
            let _ = m.unmount();
        }
    }
}

fn env(setup: impl FnOnce(&MemProvider), readers: Vec<String>, download_only: bool) -> Option<Env> {
    if !fuse_available() {
        eprintln!("aviso: /dev/fuse ou fusermount3 indisponível; teste pulado");
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    let mnt = dir.path().join("mnt");
    std::fs::create_dir(&mnt).unwrap();
    let mem = MemProvider::new();
    setup(&mem);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let state = State::open(&dir.path().join("s.sqlite")).unwrap();
    state.enable_on_demand("root").unwrap();
    let state = Arc::new(Mutex::new(state));
    rt.block_on(async {
        let rs = RemoteSync {
            provider: mem.as_ref(),
            state: &state,
            pair: "t",
            remote_path: "",
        };
        let root = rs.root_id().await.unwrap();
        rs.refresh(&root).await.unwrap();
    });
    let cache =
        Arc::new(ContentCache::new(dir.path().join("cache"), mem.clone(), state.clone()).unwrap());
    let pair = Arc::new(
        OnDemandPair::new(
            "t".into(),
            mem.clone(),
            state.clone(),
            cache,
            "root".into(),
            download_only,
            50,
            1 << 30,
        )
        .unwrap(),
    );
    let fs = OnDemandFs::new(pair.clone(), rt.handle().clone(), readers);
    let mounted = mount(fs, &mnt, &mount_config("t", download_only)).unwrap();
    Some(Env {
        mounted: Some(mounted),
        mnt,
        mem,
        pair,
        state,
        rt,
        _dir: dir,
    })
}

impl Env {
    fn p(&self, rel: &str) -> PathBuf {
        self.mnt.join(rel)
    }

    /// Envia tudo o que está no diário (sem esperar a estabilidade).
    fn flush(&self) {
        let wb = Writeback {
            provider: self.mem.clone(),
            state: self.state.clone(),
            cache: self.pair.cache.clone(),
            pair: "t".into(),
            remote_path: "".into(),
            parallel: 4,
        };
        for _ in 0..10 {
            self.state.lock().unwrap().ops_expedite_all().unwrap();
            let before = journal::load(&self.state.lock().unwrap()).unwrap();
            let r = self.rt.block_on(wb.run_round()).unwrap();
            assert_eq!(
                r.failed, 0,
                "envio falhou: {:?}\ndiário: {before:#?}",
                r.last_error
            );
            if journal::load(&self.state.lock().unwrap())
                .unwrap()
                .is_empty()
            {
                self.pair.rebuild_view().unwrap();
                return;
            }
        }
        panic!(
            "diário não esvaziou: {:?}",
            journal::load(&self.state.lock().unwrap()).unwrap()
        );
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

#[test]
fn lista_cinco_mil_itens_sem_baixar_nada() {
    let Some(e) = env(
        |m| {
            for i in 0..5000 {
                m.remote_write(&format!("f{i:04}.txt"), b"conteudo");
            }
        },
        vec![],
        false,
    ) else {
        return;
    };
    assert_eq!(std::fs::read_dir(&e.mnt).unwrap().count(), 5000);
    let md = std::fs::metadata(e.p("f0042.txt")).unwrap();
    assert_eq!(md.len(), 8);
    assert_eq!(
        std::os::unix::fs::MetadataExt::blocks(&md),
        0,
        "fora do cache não ocupa disco"
    );
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 0);
}

#[test]
fn cat_de_arquivo_grande_nao_bloqueia_ls() {
    let Some(e) = env(
        |m| {
            m.remote_write("grande.bin", &vec![9u8; 2_000_000]);
            m.remote_write("outro.txt", b"x");
        },
        vec![],
        false,
    ) else {
        return;
    };
    e.mem.download_delay_ms.store(1500, Ordering::SeqCst);
    let path = e.p("grande.bin");
    let t = std::thread::spawn(move || std::fs::read(path).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    let start = Instant::now();
    let n = names(&e.mnt);
    let took = start.elapsed();
    assert_eq!(n, vec!["grande.bin", "outro.txt"]);
    assert!(
        took < Duration::from_millis(800),
        "ls esperou o download: {took:?}"
    );
    let data = t.join().unwrap();
    assert_eq!(data.len(), 2_000_000);
    assert!(data.iter().all(|b| *b == 9));
    // Segunda leitura vem do cache.
    std::fs::read(e.p("grande.bin")).unwrap();
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 1);
}

#[test]
fn operacoes_comuns_chegam_ao_provedor() {
    let Some(e) = env(
        |m| {
            m.remote_write("Docs/a.txt", b"documento a");
            m.remote_write("Docs/sub/z.txt", b"z");
            m.remote_write("b.txt", b"original");
        },
        vec![],
        false,
    ) else {
        return;
    };
    // Criar, gravar e fechar.
    std::fs::write(e.p("novo.txt"), b"nota nova").unwrap();
    assert_eq!(std::fs::read(e.p("novo.txt")).unwrap(), b"nota nova");
    // Pasta nova, cópia com `cp`, move com rename.
    std::fs::create_dir(e.p("Pasta")).unwrap();
    let st = std::process::Command::new("cp")
        .arg(e.p("Docs/a.txt"))
        .arg(e.p("Pasta/copia.txt"))
        .status()
        .unwrap();
    assert!(st.success());
    std::fs::rename(e.p("novo.txt"), e.p("Pasta/renomeado.txt")).unwrap();
    // Padrão de editor: grava temporário e renomeia por cima do original.
    {
        let mut f = std::fs::File::create(e.p(".b.txt.tmp")).unwrap();
        f.write_all(b"editado pelo editor").unwrap();
    }
    std::fs::rename(e.p(".b.txt.tmp"), e.p("b.txt")).unwrap();
    assert_eq!(std::fs::read(e.p("b.txt")).unwrap(), b"editado pelo editor");
    let b_id = e.mem.remote_names().contains(&"b.txt".to_string());
    assert!(b_id);
    // `rm -r` de uma pasta com subpasta.
    let st = std::process::Command::new("rm")
        .arg("-r")
        .arg(e.p("Docs"))
        .status()
        .unwrap();
    assert!(st.success());
    assert_eq!(names(&e.mnt), vec!["Pasta", "b.txt"]);

    let b_before = e
        .state
        .lock()
        .unwrap()
        .load_remote()
        .unwrap()
        .into_iter()
        .find(|i| i.name == "b.txt")
        .unwrap()
        .id;
    e.flush();
    assert_eq!(
        e.mem.remote_read("Pasta/renomeado.txt").unwrap(),
        b"nota nova"
    );
    assert_eq!(
        e.mem.remote_read("Pasta/copia.txt").unwrap(),
        b"documento a"
    );
    assert_eq!(e.mem.remote_read("b.txt").unwrap(), b"editado pelo editor");
    assert!(e.mem.remote_read("Docs/a.txt").is_none());
    assert!(e.mem.trashed.load(Ordering::SeqCst) >= 1);
    // O original manteve o id (histórico de versões no provedor).
    let b_after = e
        .state
        .lock()
        .unwrap()
        .load_remote()
        .unwrap()
        .into_iter()
        .find(|i| i.name == "b.txt")
        .unwrap()
        .id;
    assert_eq!(b_before, b_after);
    assert!(
        !e.mem
            .remote_names()
            .iter()
            .any(|n| n.contains(".b.txt.tmp")),
        "temporário do editor não pode subir"
    );
    // A montagem continua igual depois do envio.
    assert_eq!(names(&e.mnt), vec!["Pasta", "b.txt"]);
    assert_eq!(names(&e.p("Pasta")), vec!["copia.txt", "renomeado.txt"]);
}

#[test]
fn nome_recusado_pelo_provedor_falha_na_criacao() {
    let Some(e) = env(|_| {}, vec![], false) else {
        return;
    };
    e.mem.strict_names.store(true, Ordering::SeqCst);
    let err = std::fs::File::create(e.p("relatório: final.txt")).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::EINVAL));
    assert!(names(&e.mnt).is_empty());
    assert!(journal::load(&e.state.lock().unwrap()).unwrap().is_empty());
}

#[test]
fn par_somente_download_e_somente_leitura() {
    let Some(e) = env(|m| m.remote_write("a.txt", b"a"), vec![], true) else {
        return;
    };
    assert_eq!(std::fs::read(e.p("a.txt")).unwrap(), b"a");
    let err = std::fs::write(e.p("a.txt"), b"mudou").unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::EROFS));
    let err = std::fs::write(e.p("novo.txt"), b"x").unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::EROFS));
    assert_eq!(e.mem.remote_read("a.txt").unwrap(), b"a");
}

#[test]
fn leitor_em_segundo_plano_nao_baixa() {
    let me = std::fs::read_to_string("/proc/self/comm")
        .unwrap()
        .trim()
        .to_string();
    let Some(e) = env(
        |m| {
            m.remote_write("foto.jpg", b"imagem");
            m.remote_write("em-cache.jpg", b"ja baixada");
        },
        vec![me],
        false,
    ) else {
        return;
    };
    // `em-cache.jpg` já foi aberta antes por um programa comum.
    let ino = e.pair.view().resolve("em-cache.jpg").unwrap();
    e.rt.block_on(e.pair.open_read(ino, true)).unwrap();

    let err = std::fs::read(e.p("foto.jpg")).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::EACCES));
    let mut s = String::new();
    std::fs::File::open(e.p("em-cache.jpg"))
        .unwrap()
        .read_to_string(&mut s)
        .unwrap();
    assert_eq!(s, "ja baixada");
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 1);
}

#[test]
fn sobrescrever_arquivo_fora_do_cache_nao_baixa() {
    let Some(e) = env(
        |m| m.remote_write("a.txt", b"conteudo antigo"),
        vec![],
        false,
    ) else {
        return;
    };
    std::fs::write(e.p("a.txt"), b"novo").unwrap();
    assert_eq!(std::fs::read(e.p("a.txt")).unwrap(), b"novo");
    assert_eq!(
        e.mem.downloads.load(Ordering::SeqCst),
        0,
        "salvar por cima não deve baixar o conteúdo antigo"
    );
    e.flush();
    assert_eq!(e.mem.remote_read("a.txt").unwrap(), b"novo");
}

fn get_xattr(p: &Path, name: &str) -> Result<String, i32> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
    let name = std::ffi::CString::new(name).unwrap();
    let mut buf = vec![0u8; 64];
    // SAFETY: ponteiros válidos durante a chamada; o tamanho é o do buffer.
    let n = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n < 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap());
    }
    buf.truncate(n as usize);
    Ok(String::from_utf8(buf).unwrap())
}

#[test]
fn estado_no_atributo_estendido_somente_leitura() {
    let Some(e) = env(
        |m| {
            m.remote_write("aberto.txt", b"a");
            m.remote_write("nuvem.txt", b"n");
        },
        vec![],
        false,
    ) else {
        return;
    };
    std::fs::read(e.p("aberto.txt")).unwrap();
    let attr = omarchy_drive_fuse::fs::STATE_XATTR;
    assert_eq!(get_xattr(&e.p("aberto.txt"), attr).unwrap(), "offline");
    assert_eq!(get_xattr(&e.p("nuvem.txt"), attr).unwrap(), "cloud");
    assert_eq!(get_xattr(&e.mnt, attr).unwrap(), "cloud");
    assert_eq!(
        get_xattr(&e.p("nuvem.txt"), "user.outro"),
        Err(libc::ENODATA)
    );
    // listxattr anuncia o nome.
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(e.p("nuvem.txt").as_os_str().as_bytes()).unwrap();
    let mut buf = vec![0u8; 128];
    // SAFETY: ponteiros válidos durante a chamada.
    let n = unsafe { libc::listxattr(path.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    assert!(n > 0);
    assert!(String::from_utf8_lossy(&buf[..n as usize]).contains(attr));
    // Gravar falha sem mudar nada.
    let name = std::ffi::CString::new(attr).unwrap();
    // SAFETY: ponteiros válidos durante a chamada.
    let r = unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            b"pinned".as_ptr().cast(),
            6,
            0,
        )
    };
    assert_eq!(r, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );
    assert_eq!(get_xattr(&e.p("nuvem.txt"), attr).unwrap(), "cloud");
}
