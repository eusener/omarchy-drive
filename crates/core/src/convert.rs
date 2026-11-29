//! Troca de modo de um par existente, reaproveitando o que já está no disco.
//!
//! - Espelho → sob demanda: os arquivos sincronizados (os da `base`) viram o
//!   cache, por `rename`; o que sobrar na pasta vai para `sobras/`.
//! - Sob demanda → espelho: o cache volta para os caminhos da visão, com a
//!   `base` preenchida, e o espelho baixa só o que falta.
//!
//! As duas direções gravam `kv.converting` antes de mexer em arquivos e só o
//! apagam no fim: uma conversão interrompida é refeita na partida seguinte
//! (os passos são idempotentes). O par precisa estar parado.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tracing::{info, warn};

use crate::config::PairMode;
use crate::engine::mtime_ns;
use crate::hash::hash_file;
use crate::ignore::Ignore;
use crate::model::{BaseEntry, HashKind};
use crate::ondemand::store::CacheEntry;
use crate::ondemand::{journal, pair::build_view};
use crate::remote_sync::KV_ROOT;
use crate::state::State;

/// Chave do `kv` com a conversão em andamento.
pub const KV_CONVERTING: &str = "converting";
/// Folga exigida no espaço livre ao trocar para espelho.
pub const FREE_MARGIN: f64 = 0.10;

/// Estimativa (e resumo) de uma troca de modo.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Estimate {
    pub to: String,
    /// Arquivos e bytes aproveitados do disco (sem download).
    pub reuse_files: usize,
    pub reuse_bytes: u64,
    /// O que precisa ser baixado depois (só na troca para espelho).
    pub download_files: usize,
    pub download_bytes: u64,
    /// Espaço livre no disco da pasta do par.
    pub free_bytes: u64,
    /// Espaço exigido: o download mais a folga.
    pub needed_bytes: u64,
    pub fits: bool,
}

/// Resultado de uma conversão.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub moved_files: usize,
    pub moved_bytes: u64,
    /// Arquivos que não eram da base (ignorados ou alterados), guardados em `sobras`.
    pub leftovers: usize,
    pub leftovers_dir: Option<PathBuf>,
}

/// Espaço livre (em bytes) no sistema de arquivos de `path`.
pub fn free_space(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `c` é uma string C válida e `st` é escrito pela chamada.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    if r != 0 {
        return Err(std::io::Error::last_os_error()).context("statvfs");
    }
    Ok(st.f_bavail as u64 * st.f_frsize as u64)
}

/// Pasta acima da pasta do par (a do par pode ser uma montagem FUSE, cujo
/// `statvfs` é a cota do provedor, não o disco).
fn disk_of(local_root: &Path) -> PathBuf {
    local_root
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"))
}

// ---------------------------------------------------------------------------
// Estimativas e pré-condições
// ---------------------------------------------------------------------------

/// Espelho → sob demanda: tudo o que está na base é aproveitado.
pub fn estimate_to_on_demand(st: &State, local_root: &Path) -> Result<Estimate> {
    let base = st.load_base()?;
    let files: Vec<&BaseEntry> = base.values().filter(|b| !b.is_dir).collect();
    let free = free_space(&disk_of(local_root)).unwrap_or(0);
    Ok(Estimate {
        to: "on-demand".into(),
        reuse_files: files.len(),
        reuse_bytes: files.iter().map(|b| b.size).sum(),
        free_bytes: free,
        fits: true,
        ..Default::default()
    })
}

/// Sob demanda → espelho: o cache em dia é aproveitado; o resto (respeitando
/// o sync seletivo) precisa ser baixado e caber no disco com folga.
pub fn estimate_to_mirror(
    st: &State,
    cache_dir: &Path,
    local_root: &Path,
    ignore: &Ignore,
) -> Result<Estimate> {
    let view = build_view(st)?;
    let facts = crate::ondemand::availability::Facts::load(st, cache_dir)?;
    let mut e = Estimate {
        to: "mirror".into(),
        ..Default::default()
    };
    for ino in view.files_under(crate::ondemand::ROOT_INO) {
        let Some(n) = view.get(ino) else { continue };
        if n.native {
            continue;
        }
        let path = view.path_of(ino).unwrap_or_default();
        if ignore.is_ignored(&path) {
            continue;
        }
        let cached = facts
            .cache
            .get(&ino)
            .is_some_and(|c| !c.dirty && crate::ondemand::cache::same_content(c, n));
        if cached {
            e.reuse_files += 1;
            e.reuse_bytes += n.size;
        } else {
            e.download_files += 1;
            e.download_bytes += n.size;
        }
    }
    e.free_bytes = free_space(&disk_of(local_root)).unwrap_or(0);
    e.needed_bytes = (e.download_bytes as f64 * (1.0 + FREE_MARGIN)) as u64;
    e.fits = e.free_bytes >= e.needed_bytes;
    Ok(e)
}

/// Sob demanda pronto para trocar: nada no diário.
pub fn check_on_demand_idle(st: &State) -> Result<()> {
    let ops = journal::load(st)?;
    let held = ops.iter().filter(|o| o.held).count();
    if held > 0 {
        bail!(
            "há {held} exclusão(ões) retida(s) aguardando confirmação; confirme ou desfaça antes"
        );
    }
    if !ops.is_empty() {
        bail!(
            "há {} alteração(ões) aguardando envio; espere o envio terminar",
            ops.len()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Movimentação de arquivos
// ---------------------------------------------------------------------------

/// Move `from` para `to`; entre sistemas de arquivos, copia, confere o hash e
/// só então apaga a origem.
fn move_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            let tmp = to.with_extension("omarchy-drive-copia");
            std::fs::copy(from, &tmp)?;
            if hash_file(HashKind::Sha256, from)? != hash_file(HashKind::Sha256, &tmp)? {
                let _ = std::fs::remove_file(&tmp);
                bail!("cópia de {} não confere", from.display());
            }
            std::fs::rename(&tmp, to)?;
            let md = std::fs::metadata(from)?;
            let f = std::fs::File::options().write(true).open(to)?;
            f.set_modified(md.modified()?)?;
            std::fs::remove_file(from)?;
            Ok(())
        }
        Err(e) => Err(e).with_context(|| format!("movendo {}", from.display())),
    }
}

/// Remove as pastas vazias abaixo de `root` (mantém `root`).
fn prune_empty_dirs(root: &Path) -> Result<()> {
    fn walk(d: &Path) -> Result<bool> {
        let mut empty = true;
        for e in std::fs::read_dir(d)? {
            let e = e?;
            let ft = e.file_type()?;
            if ft.is_dir() && !ft.is_symlink() {
                if walk(&e.path())? {
                    std::fs::remove_dir(e.path())?;
                } else {
                    empty = false;
                }
            } else {
                empty = false;
            }
        }
        Ok(empty)
    }
    walk(root).map(|_| ())
}

/// Todos os arquivos (não pastas) abaixo de `root`, relativos a ele.
fn files_below(root: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)? {
            let e = e?;
            let ft = e.file_type()?;
            if ft.is_dir() && !ft.is_symlink() {
                stack.push(e.path());
            } else {
                out.push(e.path().strip_prefix(root)?.to_path_buf());
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Conversões
// ---------------------------------------------------------------------------

/// Espelho → sob demanda. `stop_after` interrompe depois de N arquivos (para
/// testar a retomada); `None` no uso normal.
pub fn mirror_to_on_demand(
    st: &State,
    local_root: &Path,
    cache_dir: &Path,
    leftovers_root: &Path,
    stop_after: Option<usize>,
) -> Result<Report> {
    let root_id = st
        .get(KV_ROOT)?
        .context("raiz remota desconhecida; sincronize o par antes de trocar")?;
    st.set(KV_CONVERTING, "to-on-demand")?;
    st.enable_on_demand(&root_id)?;
    std::fs::create_dir_all(cache_dir)?;
    let mut r = Report::default();
    let mut moved = 0usize;
    for b in st.load_base()?.into_values().filter(|b| !b.is_dir) {
        let local = local_root.join(&b.path);
        let Ok(md) = std::fs::symlink_metadata(&local) else {
            continue; // já movido (retomada) ou apagado
        };
        if !md.is_file() || md.len() != b.size || mtime_ns(&md) != b.local_mtime_ns {
            continue; // alterado fora: vai para as sobras
        }
        let remote = st.remote_item(&b.remote_id)?;
        if remote.as_ref().is_some_and(|i| i.native) {
            // Atalho de documento nativo: o sob demanda gera sozinho.
            std::fs::remove_file(&local)?;
            continue;
        }
        if stop_after.is_some_and(|n| moved >= n) {
            bail!("interrompido (teste)");
        }
        let ino = st.ino_for_remote(&b.remote_id)?;
        move_file(&local, &cache_dir.join(ino.to_string()))?;
        st.cache_put(&CacheEntry {
            ino,
            rev: Some(
                remote
                    .as_ref()
                    .map(|i| i.rev.clone())
                    .unwrap_or_else(|| b.remote_rev.clone()),
            ),
            hash: b.hash.clone(),
            size: b.size,
            last_access: md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
            dirty: false,
            base_rev: None,
        })?;
        st.forget_base(&b.path)?;
        moved += 1;
        r.moved_files += 1;
        r.moved_bytes += b.size;
    }
    // O que sobrou (ignorados, alterados fora) nunca é apagado.
    let rest = files_below(local_root)?;
    if !rest.is_empty() {
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let dir = leftovers_root.join(stamp);
        for rel in &rest {
            move_file(&local_root.join(rel), &dir.join(rel))?;
        }
        warn!(n = rest.len(), dir = %dir.display(), "arquivos fora da base guardados para revisão");
        r.leftovers = rest.len();
        r.leftovers_dir = Some(dir);
    }
    prune_empty_dirs(local_root)?;
    st.clear_base()?;
    st.del(KV_CONVERTING)?;
    info!(arquivos = r.moved_files, "par convertido para sob demanda");
    Ok(r)
}

/// Sob demanda → espelho. A pasta local precisa estar vazia (desmontada).
pub fn on_demand_to_mirror(
    st: &State,
    local_root: &Path,
    cache_dir: &Path,
    ignore: &Ignore,
    stop_after: Option<usize>,
) -> Result<Report> {
    st.set(KV_CONVERTING, "to-mirror")?;
    let view = build_view(st)?;
    std::fs::create_dir_all(local_root)?;
    let mut r = Report::default();
    let mut moved = 0usize;
    for e in st.cache_all_by_access()? {
        let src = cache_dir.join(e.ino.to_string());
        let Some(n) = view.get(e.ino) else { continue };
        if e.dirty || n.native || !src.exists() {
            continue;
        }
        let Some(rel) = view.path_of(e.ino) else {
            continue;
        };
        if ignore.is_ignored(&rel) || !crate::ondemand::cache::same_content(&e, n) {
            continue;
        }
        if stop_after.is_some_and(|k| moved >= k) {
            bail!("interrompido (teste)");
        }
        let dst = local_root.join(&rel);
        move_file(&src, &dst)?;
        if n.mtime_ms > 0 {
            let f = std::fs::File::options().write(true).open(&dst)?;
            f.set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_millis(n.mtime_ms as u64),
            )?;
        }
        let md = std::fs::metadata(&dst)?;
        st.put_base(&BaseEntry {
            path: rel.clone(),
            is_dir: false,
            remote_id: n.remote_id.clone().unwrap_or_default(),
            remote_rev: n.rev.clone().unwrap_or_default(),
            hash: e.hash.clone().or(n.hash.clone()),
            size: md.len(),
            local_mtime_ns: mtime_ns(&md),
            inode: std::os::unix::fs::MetadataExt::ino(&md),
        })?;
        st.cache_remove(e.ino)?;
        moved += 1;
        r.moved_files += 1;
        r.moved_bytes += md.len();
    }
    st.disable_on_demand()?;
    let _ = std::fs::remove_dir_all(cache_dir);
    st.del(KV_CONVERTING)?;
    info!(arquivos = r.moved_files, "par convertido para espelho");
    Ok(r)
}

/// Conversão interrompida antes? Refaz até o fim.
pub fn resume(
    st: &State,
    local_root: &Path,
    cache_dir: &Path,
    leftovers_root: &Path,
    ignore: &Ignore,
) -> Result<Option<(PairMode, Report)>> {
    match st.get(KV_CONVERTING)?.as_deref() {
        None => Ok(None),
        Some("to-on-demand") => {
            warn!("retomando conversão para sob demanda interrompida");
            let r = mirror_to_on_demand(st, local_root, cache_dir, leftovers_root, None)?;
            Ok(Some((PairMode::OnDemand, r)))
        }
        Some("to-mirror") => {
            warn!("retomando conversão para espelho interrompida");
            let r = on_demand_to_mirror(st, local_root, cache_dir, ignore, None)?;
            Ok(Some((PairMode::Mirror, r)))
        }
        Some(other) => bail!("conversão desconhecida em andamento: {other}"),
    }
}
