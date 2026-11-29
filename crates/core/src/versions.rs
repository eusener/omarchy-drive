//! Versões de um arquivo de um par: listar, restaurar (com as pré-condições
//! que protegem edições) e salvar uma versão antiga fora dos pares.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::config::SyncPair;
use crate::locate::{Located, canonical, resolve};
use crate::model::{FileVersion, HashKind, RemoteItem, validate_version_id};
use crate::provider::Provider;
use crate::state::State;

/// Item resolvido e as versões guardadas pelo provedor.
pub async fn list(
    provider: &dyn Provider,
    st: &State,
    pair: &SyncPair,
    rel: &str,
) -> Result<(Located, Vec<FileVersion>)> {
    let loc = resolve(st, pair, rel, provider.hash_kind())?;
    let vs = provider.versions(&loc.item).await?;
    Ok((loc, vs))
}

/// Restaura a versão `version_id`. `expect_current` é a versão atual que o
/// usuário viu na listagem; se a atual do provedor for outra (alguém editou
/// nesse meio tempo), a restauração é recusada.
pub async fn restore(
    provider: &dyn Provider,
    st: &State,
    pair: &SyncPair,
    rel: &str,
    version_id: &str,
    expect_current: Option<&str>,
) -> Result<RemoteItem> {
    validate_version_id(version_id).map_err(anyhow::Error::msg)?;
    if let Some(e) = expect_current {
        validate_version_id(e).map_err(anyhow::Error::msg)?;
    }
    if pair.download_only {
        bail!(
            "o par {} é somente download: restaurar alteraria o provedor",
            pair.name
        );
    }
    let (loc, vs) = list(provider, st, pair, rel).await?;
    if loc.pending {
        bail!(
            "o arquivo tem uma edição local ainda não enviada; espere o envio antes de restaurar"
        );
    }
    let target = vs
        .iter()
        .find(|v| v.id == version_id)
        .context("versão não encontrada")?;
    if target.current {
        bail!("essa já é a versão atual");
    }
    let current = vs.iter().find(|v| v.current).map(|v| v.id.as_str());
    if let Some(exp) = expect_current
        && current != Some(exp)
    {
        bail!("o arquivo mudou no provedor desde a listagem; liste as versões de novo");
    }
    provider.restore_version(&loc.item, version_id).await
}

/// `plano.md` + versão de 10/11 14h30 (hora local) → `plano (versão 2026-11-10 14-30).md`.
pub fn versioned_name(name: &str, modified_ms: i64) -> String {
    let stamp = chrono::DateTime::from_timestamp_millis(modified_ms)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H-%M")
                .to_string()
        })
        .unwrap_or_else(|| "sem data".into());
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} (versão {stamp}){}", &name[..i], &name[i..]),
        _ => format!("{name} (versão {stamp})"),
    }
}

/// Pasta de downloads do usuário (fallback `~/Downloads`).
pub fn downloads_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(Path::to_path_buf))
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("Downloads"))
}

/// Grava a versão `version_id` em `dest` (padrão: downloads, nome datado),
/// sem sobrescrever nada e nunca dentro de um par. Devolve o caminho gravado.
pub async fn save(
    provider: &dyn Provider,
    st: &State,
    pair: &SyncPair,
    rel: &str,
    version_id: &str,
    dest: Option<&Path>,
    all_pairs: &[SyncPair],
) -> Result<PathBuf> {
    validate_version_id(version_id).map_err(anyhow::Error::msg)?;
    let (loc, vs) = list(provider, st, pair, rel).await?;
    let v = vs
        .iter()
        .find(|v| v.id == version_id)
        .context("versão não encontrada")?;
    let target = match dest {
        Some(d) => d.to_path_buf(),
        None => downloads_dir().join(versioned_name(&loc.item.name, v.modified_ms)),
    };
    let target = canonical(&target);
    for p in all_pairs {
        if target.starts_with(canonical(&p.local)) {
            bail!(
                "o destino fica dentro do par {}: a cópia seria sincronizada como arquivo novo",
                p.name
            );
        }
    }
    if target.exists() {
        bail!("{} já existe; escolha outro destino", target.display());
    }
    let dir = target.parent().context("destino sem pasta")?.to_path_buf();
    std::fs::create_dir_all(&dir)?;
    let kind = provider.hash_kind();
    crate::fsutil::with_temp_file(&dir, |tmp| async move {
        provider
            .download_version(&loc.item, version_id, &tmp)
            .await?;
        check_content(&tmp, v, kind)?;
        // Hard link: falha se o destino aparecer no meio (nunca sobrescreve).
        std::fs::hard_link(&tmp, &target)
            .with_context(|| format!("gravando {}", target.display()))?;
        Ok(target.clone())
    })
    .await
}

/// Confere o conteúdo baixado pelo hash da versão ou, sem hash, pelo tamanho.
fn check_content(path: &Path, v: &FileVersion, kind: HashKind) -> Result<()> {
    if let Some(h) = &v.hash {
        let got = crate::hash::hash_file(kind, path)?;
        if &got != h {
            bail!("conteúdo da versão não confere com o hash do provedor");
        }
    } else if let Some(size) = v.size {
        let got = std::fs::metadata(path)?.len();
        if got != size {
            bail!("conteúdo da versão incompleto ({got} de {size} bytes)");
        }
    }
    Ok(())
}
