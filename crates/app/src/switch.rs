//! Troca de modo de um par (espelho ↔ sob demanda): pré-condições,
//! estimativa e conversão, usadas pelo daemon e pela CLI sem daemon. Quem
//! chama garante o par parado antes de converter.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use omarchy_drive_core::config::{Config, Dirs, PairMode, SyncPair};
use omarchy_drive_core::convert::{self, Estimate, Report};
use omarchy_drive_core::engine::PairEngine;
use omarchy_drive_core::ignore::Ignore;
use omarchy_drive_core::provider::Provider;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::StatusHub;

pub fn cache_dir(dirs: &Dirs, pair: &str) -> std::path::PathBuf {
    dirs.state.join("cache").join(pair)
}

pub fn leftovers_dir(dirs: &Dirs, pair: &str) -> std::path::PathBuf {
    dirs.state.join("sobras").join(pair)
}

pub fn parse_mode(s: &str) -> Result<PairMode> {
    match s {
        "mirror" | "espelho" => Ok(PairMode::Mirror),
        "on-demand" | "sob-demanda" => Ok(PairMode::OnDemand),
        other => bail!("modo desconhecido: {other} (use mirror ou on-demand)"),
    }
}

/// Estimativa da troca, sem alterar nada. Funciona com o par rodando.
pub fn estimate(dirs: &Dirs, pair: &SyncPair, to: PairMode) -> Result<Estimate> {
    if pair.mode == to {
        bail!("o par {} já está nesse modo", pair.name);
    }
    let st = State::open(&dirs.pair_db(&pair.name))?;
    match to {
        PairMode::OnDemand => convert::estimate_to_on_demand(&st, &pair.local),
        PairMode::Mirror => {
            let ignore = Ignore::new(&pair.ignore, &pair.include)?;
            convert::estimate_to_mirror(&st, &cache_dir(dirs, &pair.name), &pair.local, &ignore)
        }
    }
}

/// Pré-condições com o par parado. Num espelho, roda um ciclo completo: ele
/// precisa terminar sem nada a fazer, sem exclusões retidas e sem falhas.
pub async fn check_ready(
    dirs: &Dirs,
    cfg: &Config,
    pair: &SyncPair,
    to: PairMode,
    provider: Arc<dyn Provider>,
) -> Result<Estimate> {
    let est = estimate(dirs, pair, to)?;
    match to {
        PairMode::Mirror => {
            let st = State::open(&dirs.pair_db(&pair.name))?;
            convert::check_on_demand_idle(&st)?;
            if !est.fits {
                bail!(
                    "espaço insuficiente: é preciso {:.1} GB livres (download mais 10%), há {:.1} GB",
                    est.needed_bytes as f64 / 1e9,
                    est.free_bytes as f64 / 1e9
                );
            }
        }
        PairMode::OnDemand => {
            let engine = PairEngine::new(
                pair.clone(),
                provider,
                State::open(&dirs.pair_db(&pair.name))?,
                cfg.settings.clone(),
                Arc::new(StatusHub::new(None)),
            )?;
            let mut last = engine.sync_once(false).await?;
            if last.executed > 0 {
                last = engine.sync_once(false).await?;
            }
            if last.held_deletes > 0 {
                bail!(
                    "há {} exclusão(ões) retida(s); confirme ou desfaça antes de trocar",
                    last.held_deletes
                );
            }
            if last.failed > 0 {
                bail!(
                    "{} item(ns) falharam no último ciclo; resolva antes de trocar",
                    last.failed
                );
            }
            if last.executed > 0 {
                bail!("o par ainda tem mudanças para sincronizar; tente de novo em instantes");
            }
        }
    }
    // Estimativa de novo: o ciclo do espelho pode ter mudado a base.
    estimate(dirs, pair, to)
}

/// Converte (bloqueante; o par precisa estar parado e a pasta, livre).
pub fn convert(dirs: &Dirs, pair: &SyncPair, to: PairMode) -> Result<Report> {
    let st = State::open(&dirs.pair_db(&pair.name))?;
    let cache = cache_dir(dirs, &pair.name);
    match to {
        PairMode::OnDemand => convert::mirror_to_on_demand(
            &st,
            &pair.local,
            &cache,
            &leftovers_dir(dirs, &pair.name),
            None,
        ),
        PairMode::Mirror => {
            let ignore = Ignore::new(&pair.ignore, &pair.include)?;
            convert::on_demand_to_mirror(&st, &pair.local, &cache, &ignore, None)
        }
    }
}

/// Conversão interrompida antes (queda no meio)? Termina e devolve o modo em
/// que o par ficou, para a configuração acompanhar.
pub fn resume(dirs: &Dirs, pair: &SyncPair) -> Result<Option<PairMode>> {
    let db = dirs.pair_db(&pair.name);
    if !db.exists() {
        return Ok(None);
    }
    let st = State::open(&db)?;
    let ignore = Ignore::new(&pair.ignore, &pair.include)?;
    let r = convert::resume(
        &st,
        &pair.local,
        &cache_dir(dirs, &pair.name),
        &leftovers_dir(dirs, &pair.name),
        &ignore,
    )
    .with_context(|| format!("retomando a troca de modo de {}", pair.name))?;
    Ok(r.map(|(mode, _)| mode))
}
