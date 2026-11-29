//! Modo sob demanda sem FUSE: cache, hidratação, fixados e invalidação, com o
//! provedor em memória.

mod common;

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use common::MemProvider;
use omarchy_drive_core::Provider;
use omarchy_drive_core::ondemand::ROOT_INO;
use omarchy_drive_core::ondemand::cache::ContentCache;
use omarchy_drive_core::ondemand::store::CacheEntry;
use omarchy_drive_core::ondemand::view::View;
use omarchy_drive_core::state::State;

struct Env {
    _dir: tempfile::TempDir,
    mem: Arc<MemProvider>,
    state: Arc<Mutex<State>>,
    cache: Arc<ContentCache>,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let mem = MemProvider::new();
    let state = State::open(&dir.path().join("s.sqlite")).unwrap();
    state.enable_on_demand("root").unwrap();
    let state = Arc::new(Mutex::new(state));
    let cache =
        Arc::new(ContentCache::new(dir.path().join("cache"), mem.clone(), state.clone()).unwrap());
    Env {
        _dir: dir,
        mem,
        state,
        cache,
    }
}

impl Env {
    /// Visão atual da árvore remota (sem operações pendentes).
    async fn view(&self) -> View {
        let items = self.mem.list_tree("root").await.unwrap();
        let s = self.state.lock().unwrap();
        let with_ino = items
            .into_iter()
            .map(|i| (s.ino_for_remote(&i.id).unwrap(), i))
            .collect();
        View::build("root", with_ino, &[])
    }

    async fn ino(&self, path: &str) -> u64 {
        self.view().await.resolve(path).unwrap()
    }
}

#[tokio::test]
async fn aberturas_simultaneas_baixam_uma_vez() {
    let e = env();
    e.mem.remote_write("grande.bin", &vec![7u8; 100_000]);
    e.mem.download_delay_ms.store(150, Ordering::SeqCst);
    let v = e.view().await;
    let n = v.get(e.ino("grande.bin").await).unwrap().clone();

    let (a, b) = tokio::join!(e.cache.hydrate(&n), e.cache.hydrate(&n));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a, b);
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read(&a).unwrap(), vec![7u8; 100_000]);
    assert_eq!(e.cache.used().unwrap(), 100_000);

    // Segunda abertura com a mesma revisão: nenhum download.
    e.cache.hydrate(&n).await.unwrap();
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn hash_divergente_nao_deixa_nada_no_cache() {
    let e = env();
    e.mem.remote_write("a.txt", b"conteudo");
    e.mem.corrupt_download.store(true, Ordering::SeqCst);
    let v = e.view().await;
    let n = v.get(e.ino("a.txt").await).unwrap().clone();

    let err = e.cache.hydrate(&n).await.unwrap_err();
    assert!(format!("{err:#}").contains("hash"), "{err:#}");
    assert!(!e.cache.path(n.ino).exists());
    assert_eq!(e.cache.used().unwrap(), 0);
    let sobras: Vec<_> = std::fs::read_dir(e.cache.path(n.ino).parent().unwrap())
        .unwrap()
        .filter_map(|d| d.ok())
        .filter(|d| d.file_name() != "natives")
        .collect();
    assert!(sobras.is_empty(), "temporários deixados: {sobras:?}");

    // A próxima abertura tenta de novo.
    e.mem.corrupt_download.store(false, Ordering::SeqCst);
    e.cache.hydrate(&n).await.unwrap();
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn documento_nativo_e_gerado_sem_rede_e_fora_do_cache() {
    let e = env();
    e.mem.remote_native_doc("Relatório");
    e.mem.offline.store(true, Ordering::SeqCst);
    let v = e.view().await;
    let n = v.get(e.ino("Relatório.gdoc").await).unwrap().clone();

    let p = e.cache.hydrate(&n).await.unwrap();
    let txt = std::fs::read_to_string(p).unwrap();
    assert!(txt.contains("docs.google.com"), "{txt}");
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 0);
    assert_eq!(e.cache.used().unwrap(), 0);
}

fn put(e: &Env, ino: u64, size: u64, last_access: i64, dirty: bool) {
    std::fs::write(e.cache.path(ino), vec![0u8; size as usize]).unwrap();
    e.state
        .lock()
        .unwrap()
        .cache_put(&CacheEntry {
            ino,
            rev: Some("r".into()),
            hash: None,
            size,
            last_access,
            dirty,
            base_rev: None,
        })
        .unwrap();
}

#[test]
fn despejo_remove_os_usados_ha_mais_tempo() {
    let e = env();
    put(&e, 10, 40, 1, false);
    put(&e, 11, 40, 2, false);
    put(&e, 12, 40, 3, false);

    let r = e.cache.evict(80, &HashSet::new()).unwrap();
    assert_eq!(r.evicted, vec![10]);
    assert_eq!(r.used, 80);
    assert!(!r.over_limit);
    assert!(!e.cache.path(10).exists());
    assert!(e.cache.path(11).exists());
}

#[test]
fn despejo_nunca_remove_itens_protegidos() {
    let e = env();
    put(&e, 10, 40, 1, true); // edição pendente
    put(&e, 11, 40, 2, false); // fixado
    put(&e, 12, 40, 3, false); // aberto
    e.cache.opened(12);

    let r = e.cache.evict(10, &HashSet::from([11])).unwrap();
    assert!(r.evicted.is_empty());
    assert_eq!(r.used, 120);
    assert!(r.over_limit, "deve avisar que o cache passou do limite");
    for i in [10, 11, 12] {
        assert!(e.cache.path(i).exists());
    }

    e.cache.closed(12);
    let r = e.cache.evict(10, &HashSet::from([11])).unwrap();
    assert_eq!(r.evicted, vec![12]);
}

#[tokio::test]
async fn pasta_fixada_baixa_arquivos_novos() {
    let e = env();
    e.mem.remote_write("Projetos/a.txt", b"a");
    let pasta = e.ino("Projetos").await;
    e.cache.set_pinned(pasta, true).unwrap();

    let (done, failed) = e.cache.sync_pins(&e.view().await).await.unwrap();
    assert_eq!(done, vec![e.ino("Projetos/a.txt").await]);
    assert!(failed.is_empty());

    // Arquivo criado depois no remoto dentro da pasta fixada.
    e.mem.remote_write("Projetos/b.txt", b"b");
    let v = e.view().await;
    let (done, _) = e.cache.sync_pins(&v).await.unwrap();
    assert_eq!(done, vec![e.ino("Projetos/b.txt").await]);
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 2);

    // Fixados ficam protegidos do despejo.
    let prot = e.cache.pinned_files(&v).unwrap();
    assert_eq!(prot.len(), 2);
    assert!(e.cache.evict(0, &prot).unwrap().evicted.is_empty());

    // Desafixar: continuam no cache, mas voltam a poder sair.
    e.cache.set_pinned(pasta, false).unwrap();
    assert!(e.cache.pinned_files(&v).unwrap().is_empty());
    assert_eq!(e.cache.used().unwrap(), 2);
    assert_eq!(e.cache.evict(0, &HashSet::new()).unwrap().evicted.len(), 2);
    let _ = ROOT_INO;
}

#[tokio::test]
async fn revisao_remota_nova_invalida_copia_limpa() {
    let e = env();
    e.mem.remote_write("a.txt", b"v1");
    e.mem.remote_write("b.txt", b"b");
    let v = e.view().await;
    let a = v.get(e.ino("a.txt").await).unwrap().clone();
    let b = v.get(e.ino("b.txt").await).unwrap().clone();
    e.cache.hydrate(&a).await.unwrap();
    e.cache.hydrate(&b).await.unwrap();
    // `b` tem edição local pendente: não pode ser descartado.
    {
        let s = e.state.lock().unwrap();
        let mut c = s.cache_get(b.ino).unwrap().unwrap();
        c.dirty = true;
        s.cache_put(&c).unwrap();
    }

    e.mem.remote_write("a.txt", b"v2 remoto");
    e.mem.remote_write("b.txt", b"b2 remoto");
    let v = e.view().await;
    assert_eq!(e.cache.invalidate_stale(&v).unwrap(), vec![a.ino]);
    assert!(!e.cache.path(a.ino).exists());
    assert!(e.cache.path(b.ino).exists());

    let p = e.cache.hydrate(v.get(a.ino).unwrap()).await.unwrap();
    assert_eq!(std::fs::read(p).unwrap(), b"v2 remoto");
}

// ---------------------------------------------------------------------------
// Diário e envio
// ---------------------------------------------------------------------------

use omarchy_drive_core::ondemand::journal;
use omarchy_drive_core::ondemand::view::ViewOp;
use omarchy_drive_core::ondemand::writeback::{Writeback, recover_orphans};
use omarchy_drive_core::remote_sync::RemoteSync;

impl Env {
    fn writeback(&self, parallel: usize) -> Writeback {
        Writeback {
            provider: self.mem.clone(),
            state: self.state.clone(),
            cache: self.cache.clone(),
            pair: "t".into(),
            remote_path: "".into(),
            parallel,
        }
    }

    /// Aplica o cursor remoto à árvore salva (como o laço do par faz).
    async fn refresh(&self) {
        let rs = RemoteSync {
            provider: self.mem.as_ref(),
            state: &self.state,
            pair: "t",
            remote_path: "",
        };
        let root = rs.root_id().await.unwrap();
        rs.refresh(&root).await.unwrap();
    }

    /// Visão da montagem: árvore remota salva + diário.
    fn mount_view(&self) -> View {
        let s = self.state.lock().unwrap();
        let items = s.load_remote().unwrap();
        let with_ino = items
            .into_iter()
            .filter(|i| i.id != "root")
            .map(|i| (s.ino_for_remote(&i.id).unwrap(), i))
            .collect();
        View::build("root", with_ino, &journal::view_ops(&s).unwrap())
    }

    /// Edição feita na montagem: conteúdo novo no cache e `Write` no diário.
    async fn local_edit(&self, path: &str, data: &[u8]) -> u64 {
        let v = self.mount_view();
        let n = v.get(v.resolve(path).unwrap()).unwrap().clone();
        let p = self.cache.hydrate(&n).await.unwrap();
        std::fs::write(&p, data).unwrap();
        let s = self.state.lock().unwrap();
        let mut c = s.cache_get(n.ino).unwrap().unwrap();
        c.dirty = true;
        c.base_rev = n.rev.clone();
        c.size = data.len() as u64;
        s.cache_put(&c).unwrap();
        journal::push(
            &s,
            n.ino,
            ViewOp::Write {
                size: data.len() as u64,
                mtime_ms: 5_000,
            },
            n.rev.as_deref(),
            0,
            0,
        )
        .unwrap();
        n.ino
    }

    fn pending(&self) -> usize {
        journal::load(&self.state.lock().unwrap()).unwrap().len()
    }
}

#[tokio::test]
async fn edicoes_offline_sao_enviadas_na_ordem_depois_de_reiniciar() {
    let e = env();
    for f in ["a.txt", "b.txt", "c.txt"] {
        e.mem.remote_write(f, b"v1");
    }
    e.refresh().await;
    for f in ["a.txt", "b.txt", "c.txt"] {
        e.local_edit(f, format!("{f} editado").as_bytes()).await;
    }
    e.mem.offline.store(true, Ordering::SeqCst);
    let r = e.writeback(1).run_round().await.unwrap();
    assert!(r.offline);
    assert_eq!((r.done, r.failed), (0, 0));
    assert_eq!(e.pending(), 3);

    // "Reinício": nada fica marcado como em execução.
    recover_orphans(&e.state.lock().unwrap()).unwrap();
    e.mem.offline.store(false, Ordering::SeqCst);
    let before = e.mem.inner.lock().unwrap().log.len();
    let r = e.writeback(1).run_round().await.unwrap();
    assert_eq!((r.done, r.failed, r.offline), (3, 0, false));
    assert_eq!(e.pending(), 0);
    for f in ["a.txt", "b.txt", "c.txt"] {
        assert_eq!(
            e.mem.remote_read(f).unwrap(),
            format!("{f} editado").as_bytes()
        );
    }
    let g = e.mem.inner.lock().unwrap();
    let names: Vec<String> = g.log[before..]
        .iter()
        .map(|id| g.items[id].0.name.clone())
        .collect();
    assert_eq!(names, vec!["a.txt", "b.txt", "c.txt"]);
}

#[tokio::test]
async fn falha_permanente_nao_trava_os_demais() {
    let e = env();
    for f in ["a.txt", "b.txt", "c.txt"] {
        e.mem.remote_write(f, b"v1");
    }
    e.refresh().await;
    for f in ["a.txt", "b.txt", "c.txt"] {
        e.local_edit(f, b"novo").await;
    }
    *e.mem.refuse_upload.lock().unwrap() = Some("b.txt".into());
    let r = e.writeback(4).run_round().await.unwrap();
    assert_eq!((r.done, r.failed), (2, 1));
    assert!(r.last_error.unwrap().contains("recusado"));
    let ops = journal::load(&e.state.lock().unwrap()).unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].attempts, 1);
    assert!(ops[0].next_try > 0);

    // Em espera: a rodada seguinte não tenta de novo antes do recuo.
    let r = e.writeback(4).run_round().await.unwrap();
    assert_eq!((r.done, r.failed), (0, 0));
}

#[tokio::test]
async fn criar_pasta_e_arquivo_dentro_respeita_a_ordem() {
    let e = env();
    e.refresh().await;
    let (pasta, nota) = {
        let s = e.state.lock().unwrap();
        let pasta = s.ino_for_pending("p").unwrap();
        let nota = s.ino_for_pending("n").unwrap();
        journal::push(
            &s,
            pasta,
            ViewOp::Create {
                parent: ROOT_INO,
                name: "Notas".into(),
                is_dir: true,
                size: 0,
                mtime_ms: 1,
            },
            None,
            0,
            0,
        )
        .unwrap();
        journal::push(
            &s,
            nota,
            ViewOp::Create {
                parent: pasta,
                name: "n.md".into(),
                is_dir: false,
                size: 3,
                mtime_ms: 1,
            },
            None,
            0,
            0,
        )
        .unwrap();
        (pasta, nota)
    };
    std::fs::write(e.cache.path(nota), b"abc").unwrap();
    let wb = e.writeback(4);
    // A nota depende da pasta: primeira rodada só cria a pasta.
    assert_eq!(wb.run_round().await.unwrap().done, 1);
    assert_eq!(wb.run_round().await.unwrap().done, 1);
    assert_eq!(e.mem.remote_read("Notas/n.md").unwrap(), b"abc");
    let s = e.state.lock().unwrap();
    assert!(s.remote_of_ino(pasta).unwrap().is_some());
    assert!(s.remote_of_ino(nota).unwrap().is_some());
    assert!(!s.cache_get(nota).unwrap().unwrap().dirty);
}

#[tokio::test]
async fn edicao_dupla_mantem_as_duas_versoes() {
    let e = env();
    e.mem.remote_write("plano.md", b"v1");
    e.refresh().await;
    let ino = e.local_edit("plano.md", b"versao local").await;
    e.mem.remote_write("plano.md", b"versao remota");

    let r = e.writeback(1).run_round().await.unwrap();
    assert_eq!(r.done, 1);
    assert_eq!(e.mem.remote_read("plano.md").unwrap(), b"versao remota");
    let copia = e
        .mem
        .remote_names()
        .into_iter()
        .find(|n| n.starts_with("plano (conflito "))
        .expect("cópia de conflito no remoto");
    assert_eq!(e.mem.remote_read(&copia).unwrap(), b"versao local");

    // Na montagem: o original mostra a versão remota (cache descartado) e a
    // cópia aparece com o conteúdo local já em cache.
    e.refresh().await;
    let v = e.mount_view();
    let orig = v.get(ino).unwrap();
    assert!(!e.cache.is_fresh(orig).unwrap());
    let c = v.get(v.resolve(&copia).unwrap()).unwrap();
    assert!(e.cache.is_fresh(c).unwrap());
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn editado_aqui_e_apagado_no_remoto_a_edicao_vence() {
    let e = env();
    e.mem.remote_write("a.txt", b"v1");
    e.refresh().await;
    let ino = e.local_edit("a.txt", b"editado").await;
    let old_id = e.state.lock().unwrap().remote_of_ino(ino).unwrap().unwrap();
    e.mem.trash(&old_id).await.unwrap();

    let r = e.writeback(1).run_round().await.unwrap();
    assert_eq!(r.done, 1);
    assert_eq!(e.mem.remote_read("a.txt").unwrap(), b"editado");
    let new_id = e.state.lock().unwrap().remote_of_ino(ino).unwrap().unwrap();
    assert_ne!(new_id, old_id);
}

async fn pasta_com(e: &Env, n: usize) -> u64 {
    for i in 0..n {
        e.mem.remote_write(&format!("P/f{i}.txt"), b"x");
    }
    e.refresh().await;
    e.mount_view().resolve("P").unwrap()
}

#[tokio::test]
async fn exclusao_em_massa_fica_retida_ate_confirmar() {
    let e = env();
    let p = pasta_com(&e, 300).await;
    let files = e.mount_view().files_under(p).len() as u64;
    let held =
        journal::push_delete(&e.state.lock().unwrap(), p, ROOT_INO, "P", files, 1_000, 50).unwrap();
    assert_eq!(held, 300);
    // Some da montagem mesmo retida.
    assert_eq!(e.mount_view().resolve("P"), None);

    let r = e.writeback(4).run_round().await.unwrap();
    assert_eq!(r.done, 0);
    assert_eq!(e.mem.trashed.load(Ordering::SeqCst), 0);

    assert_eq!(
        journal::release_held(&e.state.lock().unwrap()).unwrap(),
        300
    );
    let r = e.writeback(4).run_round().await.unwrap();
    assert_eq!(r.done, 1);
    assert_eq!(e.mem.trashed.load(Ordering::SeqCst), 1);
    assert!(e.mem.remote_read("P/f0.txt").is_none());
}

#[tokio::test]
async fn desfazer_exclusao_retida_devolve_os_itens() {
    let e = env();
    let p = pasta_com(&e, 300).await;
    journal::push_delete(&e.state.lock().unwrap(), p, ROOT_INO, "P", 300, 1_000, 50).unwrap();
    assert_eq!(
        journal::undo_held(&e.state.lock().unwrap()).unwrap(),
        vec![p]
    );
    let v = e.mount_view();
    assert_eq!(v.files_under(v.resolve("P").unwrap()).len(), 300);
    e.writeback(4).run_round().await.unwrap();
    assert_eq!(e.mem.trashed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn poucas_exclusoes_seguem_sem_confirmacao() {
    let e = env();
    pasta_com(&e, 3).await;
    let v = e.mount_view();
    for i in 0..3 {
        let ino = v.resolve(&format!("P/f{i}.txt")).unwrap();
        let held = journal::push_delete(
            &e.state.lock().unwrap(),
            ino,
            v.resolve("P").unwrap(),
            &format!("f{i}.txt"),
            1,
            1_000,
            50,
        )
        .unwrap();
        assert_eq!(held, 0);
    }
    assert_eq!(e.writeback(4).run_round().await.unwrap().done, 3);
    assert_eq!(e.mem.trashed.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn edicao_orfa_da_queda_vira_conflito() {
    let e = env();
    e.mem.remote_write("a.txt", b"remoto");
    e.refresh().await;
    // Queda entre a gravação e o release: cache sujo, nada no diário.
    let ino = e.local_edit("a.txt", b"meio salvo").await;
    {
        let s = e.state.lock().unwrap();
        for o in journal::load(&s).unwrap() {
            s.op_remove(o.seq).unwrap();
        }
    }
    let rec = recover_orphans(&e.state.lock().unwrap()).unwrap();
    assert_eq!(rec, vec![ino]);
    e.writeback(1).run_round().await.unwrap();
    // O remoto não foi sobrescrito; a versão local virou cópia de conflito.
    assert_eq!(e.mem.remote_read("a.txt").unwrap(), b"remoto");
    let copia = e
        .mem
        .remote_names()
        .into_iter()
        .find(|n| n.starts_with("a (conflito "))
        .expect("cópia de conflito");
    assert_eq!(e.mem.remote_read(&copia).unwrap(), b"meio salvo");
}

#[tokio::test]
async fn arquivo_movido_para_pasta_nova_espera_a_pasta() {
    let e = env();
    e.refresh().await;
    let (arq, pasta) = {
        let s = e.state.lock().unwrap();
        let arq = s.ino_for_pending("a").unwrap();
        let pasta = s.ino_for_pending("p").unwrap();
        // O arquivo foi criado primeiro e só depois movido para a pasta nova:
        // a criação dele (anterior no diário) aponta para a pasta.
        journal::push(
            &s,
            arq,
            ViewOp::Create {
                parent: ROOT_INO,
                name: "n.txt".into(),
                is_dir: false,
                size: 1,
                mtime_ms: 1,
            },
            None,
            0,
            0,
        )
        .unwrap();
        journal::push(
            &s,
            pasta,
            ViewOp::Create {
                parent: ROOT_INO,
                name: "Nova".into(),
                is_dir: true,
                size: 0,
                mtime_ms: 1,
            },
            None,
            0,
            0,
        )
        .unwrap();
        journal::push(
            &s,
            arq,
            ViewOp::Move {
                parent: pasta,
                name: "n.txt".into(),
            },
            None,
            0,
            0,
        )
        .unwrap();
        (arq, pasta)
    };
    std::fs::write(e.cache.path(arq), b"x").unwrap();
    let wb = e.writeback(4);
    let r = wb.run_round().await.unwrap();
    assert_eq!((r.done, r.failed), (1, 0), "só a pasta pode ir primeiro");
    let r = wb.run_round().await.unwrap();
    assert_eq!((r.done, r.failed), (1, 0));
    assert_eq!(e.mem.remote_read("Nova/n.txt").unwrap(), b"x");
    let _ = pasta;
}

#[tokio::test]
async fn rm_r_de_muitos_arquivos_um_a_um_fica_retido() {
    let e = env();
    pasta_com(&e, 60).await;
    let v = e.mount_view();
    let p = v.resolve("P").unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let mut held = 0;
    for i in 0..60 {
        let ino = v.resolve(&format!("P/f{i}.txt")).unwrap();
        held = journal::push_delete(
            &e.state.lock().unwrap(),
            ino,
            p,
            &format!("f{i}.txt"),
            1,
            now,
            50,
        )
        .unwrap();
    }
    held = held
        .max(journal::push_delete(&e.state.lock().unwrap(), p, ROOT_INO, "P", 1, now, 50).unwrap());
    assert_eq!(held, 61);
    assert_eq!(e.writeback(4).run_round().await.unwrap().done, 0);
    assert_eq!(e.mem.trashed.load(Ordering::SeqCst), 0);
}

/// Regressão: o worker rodando no meio de um `rm -r` lento executava as
/// primeiras exclusões, que saíam da conta, e a proteção nunca disparava.
#[tokio::test]
async fn worker_no_meio_do_rm_r_nao_escapa_da_protecao() {
    let e = env();
    pasta_com(&e, 60).await;
    let v = e.mount_view();
    let p = v.resolve("P").unwrap();
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
    };
    let wb = e.writeback(4);
    let mut held = 0;
    for i in 0..60 {
        let ino = v.resolve(&format!("P/f{i}.txt")).unwrap();
        held = journal::push_delete(
            &e.state.lock().unwrap(),
            ino,
            p,
            &format!("f{i}.txt"),
            1,
            now(),
            50,
        )
        .unwrap();
        if i == 29 {
            // Rodada do worker no meio; "sincronizar agora" também não pode
            // adiantar exclusões recentes.
            e.state.lock().unwrap().ops_expedite().unwrap();
            assert_eq!(wb.run_round().await.unwrap().done, 0);
        }
    }
    assert_eq!(held, 60);
    assert_eq!(wb.run_round().await.unwrap().done, 0);
    assert_eq!(e.mem.trashed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn download_ao_abrir_avisa_inicio_e_fim_uma_vez() {
    use omarchy_drive_core::ondemand::pair::{OnDemandPair, Transfer};
    let e = env();
    e.mem.remote_write("Docs/grande.bin", &vec![1u8; 1000]);
    e.refresh().await;
    let od = OnDemandPair::new(
        "t".into(),
        e.mem.clone(),
        e.state.clone(),
        e.cache.clone(),
        "root".into(),
        false,
        50,
        1 << 30,
    )
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    *od.on_transfer.lock().unwrap() = Some(Box::new(move |t| s2.lock().unwrap().push(t)));
    let ino = od.view().resolve("Docs/grande.bin").unwrap();
    od.open_read(ino, true).await.unwrap();
    od.open_read(ino, true).await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            Transfer::Started {
                path: "Docs/grande.bin".into(),
                size: 1000
            },
            Transfer::Finished {
                path: "Docs/grande.bin".into()
            },
        ]
    );
}

fn od_pair(e: &Env) -> omarchy_drive_core::ondemand::pair::OnDemandPair {
    omarchy_drive_core::ondemand::pair::OnDemandPair::new(
        "t".into(),
        e.mem.clone(),
        e.state.clone(),
        e.cache.clone(),
        "root".into(),
        false,
        50,
        1 << 30,
    )
    .unwrap()
}

/// Regressão: o feed de mudanças do Drive trouxe revisão nova com o hash
/// antigo; a abertura falhava com EIO em vez de reler o remoto.
#[tokio::test]
async fn metadado_atrasado_rele_o_remoto_e_abre() {
    let e = env();
    e.mem.remote_write("a.txt", b"v1");
    e.refresh().await;
    let od = od_pair(&e);
    let ino = od.view().resolve("a.txt").unwrap();
    // O remoto mudou e a árvore salva ainda tem a revisão e o hash antigos.
    e.mem.remote_write("a.txt", b"v2 remoto");
    let p = od.open_read(ino, true).await.unwrap();
    assert_eq!(std::fs::read(p).unwrap(), b"v2 remoto");
}

/// Regressão: criar e apagar antes do envio deixava o conteúdo no cache,
/// marcado como edição pendente, para sempre.
#[tokio::test]
async fn criar_e_apagar_antes_do_envio_nao_deixa_cache() {
    let e = env();
    e.refresh().await;
    let od = od_pair(&e);
    let n = od.create(ROOT_INO, "tmp.txt", false).unwrap();
    std::fs::write(e.cache.path(n.ino), b"rascunho").unwrap();
    od.content_changed(n.ino).unwrap();
    od.unlink(ROOT_INO, "tmp.txt").unwrap();
    assert!(!e.cache.path(n.ino).exists());
    let s = e.state.lock().unwrap();
    assert!(s.cache_get(n.ino).unwrap().is_none());
    assert!(journal::load(&s).unwrap().is_empty());
}

#[tokio::test]
async fn offline_conhecido_falha_na_hora_e_cache_continua_legivel() {
    let e = env();
    e.mem.remote_write("em-cache.txt", b"c");
    e.mem.remote_write("fora.txt", b"f");
    e.refresh().await;
    let od = od_pair(&e);
    let c = od.view().resolve("em-cache.txt").unwrap();
    let f = od.view().resolve("fora.txt").unwrap();
    od.open_read(c, true).await.unwrap();
    od.offline.store(true, std::sync::atomic::Ordering::Relaxed);
    e.mem.offline.store(true, Ordering::SeqCst);
    let t = std::time::Instant::now();
    assert!(od.open_read(f, true).await.is_err());
    assert!(t.elapsed() < std::time::Duration::from_millis(200));
    assert_eq!(e.mem.download_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read(od.open_read(c, true).await.unwrap()).unwrap(),
        b"c"
    );
}

/// Regressão: o Drive troca a versão depois de processar um envio, sem mudar
/// o conteúdo; a cópia em cache era descartada e baixada de novo.
#[tokio::test]
async fn revisao_nova_com_mesmo_conteudo_mantem_o_cache() {
    let e = env();
    e.mem.remote_write("a.txt", b"igual");
    e.refresh().await;
    let v = e.mount_view();
    let n = v.get(v.resolve("a.txt").unwrap()).unwrap().clone();
    e.cache.hydrate(&n).await.unwrap();
    {
        let mut g = e.mem.inner.lock().unwrap();
        let id = n.remote_id.clone().unwrap();
        let it = &mut g.items.get_mut(&id).unwrap().0;
        it.rev = (it.rev.parse::<u64>().unwrap() + 5).to_string();
        g.log.push(id);
    }
    e.refresh().await;
    let v = e.mount_view();
    assert!(e.cache.invalidate_stale(&v).unwrap().is_empty());
    assert!(e.cache.is_fresh(v.get(n.ino).unwrap()).unwrap());
    e.cache.hydrate(v.get(n.ino).unwrap()).await.unwrap();
    assert_eq!(e.mem.downloads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn primeira_listagem_mostra_progresso_e_preenche_a_pasta_aos_poucos() {
    let e = env();
    for i in 0..2500 {
        e.mem.remote_write(&format!("f{i:04}.txt"), b"x");
    }
    e.mem.list_page.store(500, Ordering::SeqCst);
    // Par recém-montado: ainda sem árvore salva (a raiz já é conhecida).
    let od = Arc::new(od_pair(&e));
    assert!(od.children(ROOT_INO).is_empty());
    let seen: Arc<Mutex<Vec<(u64, usize)>>> = Arc::default();
    let (s2, od2) = (seen.clone(), od.clone());
    od.refresh_remote("", &move |n| {
        // Itens já visíveis na montagem quando o lote `n` chega.
        s2.lock().unwrap().push((n, od2.children(ROOT_INO).len()));
    })
    .await
    .unwrap();
    let seen = seen.lock().unwrap().clone();
    let counts: Vec<u64> = seen.iter().map(|(n, _)| *n).collect();
    assert_eq!(counts, vec![500, 1000, 1500, 2000, 2500]);
    // A partir do segundo lote, os itens do primeiro já aparecem.
    assert!(seen[1].1 >= 500, "pasta vazia durante a listagem: {seen:?}");
    od.rebuild_view().unwrap();
    assert_eq!(od.children(ROOT_INO).len(), 2500);
}

#[tokio::test]
async fn liberar_espaco_respeita_editados_e_abertos() {
    let e = env();
    e.mem.remote_write("P/limpo.txt", &vec![1u8; 1000]);
    e.mem.remote_write("P/editado.txt", &vec![2u8; 300]);
    e.mem.remote_write("P/aberto.txt", &vec![3u8; 500]);
    e.refresh().await;
    let od = od_pair(&e);
    let p = od.view().resolve("P").unwrap();
    let ino = |n: &str| od.view().resolve(&format!("P/{n}")).unwrap();
    for n in ["limpo.txt", "editado.txt", "aberto.txt"] {
        od.open_read(ino(n), true).await.unwrap();
    }
    od.keep_offline(p).unwrap();
    // Edição pendente em um, outro aberto por um programa.
    od.begin_write(ino("editado.txt")).unwrap();
    e.cache.opened(ino("aberto.txt"));
    let antes = e.cache.used().unwrap();

    let r = od.free(p).unwrap();
    assert_eq!((r.freed_files, r.freed_bytes), (1, 1000));
    assert_eq!((r.on_close, r.kept_dirty), (1, 1));
    assert!(e.state.lock().unwrap().pinned().unwrap().is_empty());
    assert_eq!(e.cache.used().unwrap(), antes - 1000);
    assert!(!e.cache.path(ino("limpo.txt")).exists());
    assert!(e.cache.path(ino("editado.txt")).exists());
    // O aberto continua até ser fechado.
    assert!(e.cache.path(ino("aberto.txt")).exists());
    e.cache.closed(ino("aberto.txt"));
    assert!(!e.cache.path(ino("aberto.txt")).exists());
    assert_eq!(e.cache.used().unwrap(), 300);
}

/// O Drive sobe a revisão sozinho logo depois do envio, sem mudar o conteúdo.
/// Uma segunda edição baseada na resposta do envio não pode virar conflito; só
/// conteúdo remoto diferente da base conta como edição do outro lado.
#[tokio::test]
async fn revisao_que_sobe_sozinha_depois_do_envio_nao_vira_conflito() {
    use omarchy_drive_core::ondemand::pair::OnDemandPair;
    let e = env();
    e.mem.remote_write("plano.md", b"v1");
    e.refresh().await;
    e.mem.bump_rev_after_upload.store(true, Ordering::SeqCst);
    let od = OnDemandPair::new(
        "t".into(),
        e.mem.clone(),
        e.state.clone(),
        e.cache.clone(),
        "root".into(),
        false,
        50,
        1 << 30,
    )
    .unwrap();
    let ino = od.view().resolve("plano.md").unwrap();
    // Edição pelo caminho da montagem: abre para escrita, grava e fecha.
    let edit = |data: &[u8]| {
        od.begin_write(ino).unwrap();
        std::fs::write(e.cache.path(ino), data).unwrap();
        od.content_changed(ino).unwrap();
        e.state.lock().unwrap().ops_expedite_all().unwrap();
    };
    let node = od.view().get(ino).unwrap().clone();
    e.cache.hydrate(&node).await.unwrap();
    edit(b"v2");
    assert_eq!(e.writeback(1).run_round().await.unwrap().done, 1);
    assert_eq!(e.mem.remote_read("plano.md").unwrap(), b"v2");
    // Segunda edição antes de o remoto ser relido (base = revisão da resposta).
    od.rebuild_view().unwrap();
    edit(b"v3");
    assert_eq!(e.writeback(1).run_round().await.unwrap().done, 1);
    assert_eq!(e.mem.remote_read("plano.md").unwrap(), b"v3");
    assert!(
        !e.mem.remote_names().iter().any(|n| n.contains("conflito")),
        "conflito falso: {:?}",
        e.mem.remote_names()
    );

    // Edição remota de verdade (conteúdo diferente) continua virando conflito.
    od.rebuild_view().unwrap();
    edit(b"v4 local");
    e.mem.remote_write("plano.md", b"v4 remoto");
    assert_eq!(e.writeback(1).run_round().await.unwrap().done, 1);
    assert_eq!(e.mem.remote_read("plano.md").unwrap(), b"v4 remoto");
    assert!(
        e.mem
            .remote_names()
            .iter()
            .any(|n| n.starts_with("plano (conflito "))
    );
}
