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
