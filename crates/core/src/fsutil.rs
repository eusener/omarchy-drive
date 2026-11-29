//! Utilidades de arquivo compartilhadas pelos provedores e pelo núcleo.

use std::future::Future;
use std::path::{Path, PathBuf};

use anyhow::Result;

/// Roda `f` com um caminho de arquivo temporário em `dir` e apaga o arquivo
/// ao terminar, com sucesso ou erro (nada fica órfão se a operação falhar no
/// meio).
pub async fn with_temp_file<T, F, Fut>(dir: &Path, f: F) -> Result<T>
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!(
        ".omarchy-drive-{}.tmp",
        crate::engine::tmp_suffix()
    ));
    let r = f(path.clone()).await;
    let _ = std::fs::remove_file(&path);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn temporario_some_com_sucesso_e_com_erro() {
        let d = tempfile::tempdir().unwrap();
        let ok: Result<u8> = with_temp_file(d.path(), |p| async move {
            std::fs::write(&p, b"x")?;
            Ok(1)
        })
        .await;
        assert_eq!(ok.unwrap(), 1);
        let err: Result<u8> = with_temp_file(d.path(), |p| async move {
            std::fs::write(&p, b"meio baixado")?;
            anyhow::bail!("falha no envio")
        })
        .await;
        assert!(err.is_err());
        assert_eq!(
            std::fs::read_dir(d.path()).unwrap().count(),
            0,
            "nada órfão"
        );
    }
}
