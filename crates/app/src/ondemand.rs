//! Laço de um par sob demanda no daemon: monta a pasta, aplica o cursor
//! remoto, avisa o kernel do que mudou, baixa os fixados e roda o worker do
//! diário. Sem inotify nem varredura local: o que está na montagem é a árvore
//! remota mais as alterações pendentes.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use omarchy_drive_core::config::{Dirs, Settings, SyncPair};
use omarchy_drive_core::http::looks_offline;
use omarchy_drive_core::oauth::is_auth_expired;
use omarchy_drive_core::ondemand::cache::ContentCache;
use omarchy_drive_core::ondemand::journal;
use omarchy_drive_core::ondemand::pair::{OnDemandPair, Transfer};
use omarchy_drive_core::ondemand::writeback::{Writeback, recover_orphans};
use omarchy_drive_core::provider::Provider;
use omarchy_drive_core::remote_sync::RemoteSync;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::{AuthState, PairState, StatusHub};
use omarchy_drive_core::token_store::is_keyring_locked;
use omarchy_drive_fuse::fs::{DEFAULT_BACKGROUND_READERS, OnDemandFs};
use omarchy_drive_fuse::{Mounted, mount, mount_config};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::daemon::{PairCmd, notify_desktop};

const QUOTA_EVERY: Duration = Duration::from_secs(600);
/// Com operações no diário, o laço volta logo (estabilidade de 2 s).
const BUSY_TICK: Duration = Duration::from_secs(2);

/// Desfaz uma montagem órfã (daemon morto sem desmontar): `stat` responde
/// "Transport endpoint is not connected".
fn clear_stale_mount(dir: &Path) {
    if let Err(e) = std::fs::metadata(dir)
        && e.raw_os_error() == Some(libc::ENOTCONN)
    {
        info!(dir = %dir.display(), "desfazendo montagem órfã");
        let _ = std::process::Command::new("fusermount3")
            .arg("-uz")
            .arg(dir)
            .status();
    }
}

fn is_mountpoint(dir: &Path) -> bool {
    let Ok(m) = std::fs::read_to_string("/proc/self/mounts") else {
        return false;
    };
    let Some(d) = dir.to_str() else { return false };
    m.lines().any(|l| l.split(' ').nth(1) == Some(d))
}

struct Running {
    od: Arc<OnDemandPair>,
    wb: Writeback,
    mounted: Mounted,
}

/// Prepara o estado, o cache e a montagem do par.
async fn start(
    pair: &SyncPair,
    dirs: &Dirs,
    settings: &Settings,
    provider: Arc<dyn Provider>,
) -> Result<Running> {
    clear_stale_mount(&pair.local);
    std::fs::create_dir_all(&pair.local)?;
    if is_mountpoint(&pair.local) {
        bail!("{} já está montada (outro processo?)", pair.local.display());
    }
    if std::fs::read_dir(&pair.local)?.next().is_some() {
        bail!(
            "a pasta {} não está vazia; o conteúdo ficaria escondido sob a montagem",
            pair.local.display()
        );
    }
    let state = Arc::new(std::sync::Mutex::new(State::open(
        &dirs.pair_db(&pair.name),
    )?));
    let root_id = RemoteSync {
        provider: provider.as_ref(),
        state: &state,
        pair: &pair.name,
        remote_path: &pair.remote,
    }
    .root_id()
    .await?;
    {
        let s = state.lock().unwrap();
        s.enable_on_demand(&root_id)?;
        let rec = recover_orphans(&s)?;
        if !rec.is_empty() {
            warn!(pair = %pair.name, n = rec.len(), "edições locais sem registro (queda?) serão enviadas como conflito");
        }
    }
    let cache = Arc::new(ContentCache::new(
        dirs.state.join("cache").join(&pair.name),
        provider.clone(),
        state.clone(),
    )?);
    let od = Arc::new(OnDemandPair::new(
        pair.name.clone(),
        provider.clone(),
        state.clone(),
        cache.clone(),
        root_id,
        pair.download_only,
        settings.max_deletes_without_confirm,
        pair.cache_limit(settings),
    )?);
    let readers = DEFAULT_BACKGROUND_READERS
        .iter()
        .map(|s| s.to_string())
        .chain(settings.ondemand_background_readers.iter().cloned())
        .collect();
    let fs = OnDemandFs::new(od.clone(), tokio::runtime::Handle::current(), readers);
    let local = pair.local.clone();
    let cfg = mount_config(&pair.name, pair.download_only);
    let mounted = tokio::task::spawn_blocking(move || mount(fs, &local, &cfg)).await??;
    info!(pair = %pair.name, dir = %pair.local.display(), "pasta montada (sob demanda)");
    let wb = Writeback {
        provider,
        state,
        cache,
        pair: pair.name.clone(),
        remote_path: pair.remote.clone(),
        parallel: settings.parallel_transfers,
    };
    Ok(Running { od, wb, mounted })
}

/// Downloads ao abrir acima disto avisam por notificação (a abertura espera).
const BIG_DOWNLOAD: u64 = 50 * 1024 * 1024;

/// Liga os eventos de download do par ao status (lista "em transferência") e
/// às notificações de desktop.
fn hook_transfers(od: &OnDemandPair, name: String, status: Arc<StatusHub>, settings: Settings) {
    *od.on_transfer.lock().unwrap() = Some(Box::new(move |t| match t {
        Transfer::Started { path, size } => {
            status.update(&name, |s| {
                if !s.active.contains(&path) {
                    s.active.push(path.clone());
                }
            });
            if size > BIG_DOWNLOAD {
                let mb = size / (1024 * 1024);
                notify_desktop(
                    &settings,
                    "Baixando arquivo grande",
                    &format!("{path} ({mb} MB): abre quando o download terminar"),
                );
            }
        }
        Transfer::Finished { path } => {
            status.update(&name, |s| s.active.retain(|p| *p != path));
        }
    }));
}

/// Campos do status que não dependem de rede (cache e fila), para o painel
/// mostrar a fila mesmo offline ou com erro.
fn local_status(od: &OnDemandPair, name: &str, status: &StatusHub) {
    let pending = od.pending().unwrap_or(0);
    let held = od.held_deletes().unwrap_or(0);
    let used = od.cache.used().unwrap_or(0);
    status.update(name, |s| {
        s.mode = Some("on-demand".into());
        s.pending_uploads = Some(pending);
        s.pending_deletes = held as usize;
        s.cache_used = Some(used);
        s.cache_limit = Some(od.cache_limit());
    });
}

/// Uma passada: cursor remoto, invalidação, fixados e diário. Devolve se
/// ainda há operações no diário.
async fn tick(r: &Running, pair: &SyncPair, status: &StatusHub) -> Result<bool> {
    let od = &r.od;
    let changes = od
        .refresh_remote(&pair.remote, &|n| {
            status.update(&pair.name, |s| s.listing = Some(n));
        })
        .await;
    status.update(&pair.name, |s| s.listing = None);
    let changes = changes?;
    let notifier = r.mounted.notifier();
    let inval = |inos: &[u64]| {
        if let Some(n) = &notifier {
            for i in inos {
                let _ = n.inval_inode(omarchy_drive_fuse::fuser::INodeNo(*i), 0, 0);
            }
        }
    };
    if changes.any() {
        od.rebuild_view()?;
        let stale = od.cache.invalidate_stale(&od.view())?;
        inval(&stale);
        let changed: Vec<u64> = {
            let s = od.state.lock().unwrap();
            changes
                .upserted
                .iter()
                .filter_map(|id| s.ino_of_remote(id).ok().flatten())
                .collect()
        };
        inval(&changed);
    }

    let (pulled, failed) = {
        let v = od.view().clone();
        od.cache.sync_pins(&v).await?
    };
    if !pulled.is_empty() {
        info!(pair = %pair.name, n = pulled.len(), "fixados baixados");
    }
    for (ino, e) in &failed {
        warn!(pair = %pair.name, ino, "fixado não baixado: {e}");
    }

    let round = r.wb.run_round().await?;
    if round.done > 0 {
        od.rebuild_view()?;
        inval(&round.changed);
    }
    if round.offline {
        bail!("error sending request: sem rede (envios pendentes aguardando)");
    }
    let pending = od.pending()?;
    let held = od.held_deletes()?;
    let used = od.cache.used()?;
    status.update(&pair.name, |s| {
        s.state = if held > 0 {
            PairState::NeedsConfirm
        } else if pending > 0 {
            PairState::Syncing
        } else {
            PairState::Idle
        };
        s.last_error = round.last_error.clone();
        s.last_sync = Some(chrono::Utc::now());
        s.pending_deletes = held as usize;
        s.pending_uploads = Some(pending);
        s.cache_used = Some(used);
        s.cache_limit = Some(od.cache_limit());
        s.mode = Some("on-demand".into());
        s.warnings = od
            .view()
            .dups
            .iter()
            .map(|d| format!("nomes duplicados no remoto: {d}"))
            .collect();
        if od.cache_over_limit.load(Ordering::Relaxed) {
            s.warnings.push(
                "cache acima do limite: só restam itens fixados, abertos ou com edição pendente"
                    .into(),
            );
        }
    });
    Ok(pending > 0)
}

/// Laço do par sob demanda até receber `Stop` (ou o canal fechar).
pub async fn pair_loop(
    pair: SyncPair,
    dirs: Dirs,
    provider: Arc<dyn Provider>,
    mut rx: mpsc::Receiver<PairCmd>,
    settings: Settings,
    status: Arc<StatusHub>,
    published: tokio::sync::watch::Sender<Option<Arc<OnDemandPair>>>,
) {
    let name = pair.name.clone();
    status.update(&name, |s| {
        s.mode = Some("on-demand".into());
        s.state = PairState::Syncing;
    });
    // Monta (com novas tentativas: sem rede na partida não há raiz conhecida).
    let mut wait = Duration::from_secs(5);
    let running = loop {
        match start(&pair, &dirs, &settings, provider.clone()).await {
            Ok(r) => break r,
            Err(e) => {
                warn!(pair = %name, "não foi possível montar: {e:#}");
                let offline = looks_offline(&e) || is_keyring_locked(&e);
                status.update(&name, |s| {
                    s.state = if is_auth_expired(&e) {
                        PairState::AuthExpired
                    } else if offline {
                        PairState::Offline
                    } else {
                        PairState::Error
                    };
                    s.last_error = Some(format!("{e:#}"));
                });
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    cmd = rx.recv() => match cmd {
                        Some(PairCmd::Stop) | None => return,
                        _ => {}
                    },
                }
                wait = (wait * 2).min(Duration::from_secs(300));
            }
        }
    };

    hook_transfers(&running.od, name.clone(), status.clone(), settings.clone());
    let _ = published.send(Some(running.od.clone()));
    local_status(&running.od, &name, &status);
    let mut last_quota: Option<Instant> = None;
    let mut idle_streak: u32 = 0;
    let mut notified_hold = false;
    'main: loop {
        if last_quota.is_none_or(|t| t.elapsed() >= QUOTA_EVERY)
            && let Ok(q) = running.od.provider.quota().await
        {
            status.update(&name, |s| {
                s.quota_used = Some(q.used);
                s.quota_total = q.total;
            });
            *running.od.quota.lock().unwrap() = Some(q);
            last_quota = Some(Instant::now());
        }
        let busy = match tick(&running, &pair, &status).await {
            Ok(busy) => {
                running.od.offline.store(false, Ordering::Relaxed);
                status.set_account_auth(&pair.account, AuthState::Ok);
                let held = running.od.held_deletes().unwrap_or(0);
                if held > 0 && !notified_hold {
                    notified_hold = true;
                    notify_desktop(
                        &settings,
                        "Exclusão em massa retida",
                        &format!(
                            "{name}: {held} itens seriam apagados. Confirme com `omarchy-drive confirm {name}` ou desfaça com `--undo`"
                        ),
                    );
                } else if held == 0 {
                    notified_hold = false;
                }
                busy
            }
            Err(e) => {
                let offline = looks_offline(&e) || is_keyring_locked(&e);
                running
                    .od
                    .offline
                    .store(looks_offline(&e), Ordering::Relaxed);
                warn!(pair = %name, "passada falhou: {e:#}");
                if is_auth_expired(&e) {
                    status.set_account_auth(&pair.account, AuthState::Expired);
                }
                status.update(&name, |s| {
                    s.state = if is_auth_expired(&e) {
                        PairState::AuthExpired
                    } else if offline {
                        PairState::Offline
                    } else {
                        PairState::Error
                    };
                    s.last_error = Some(format!("{e:#}"));
                });
                local_status(&running.od, &name, &status);
                false
            }
        };
        idle_streak = if busy {
            0
        } else {
            idle_streak.saturating_add(1)
        };
        let wait = if busy {
            BUSY_TICK
        } else {
            crate::daemon::poll_wait(&settings, idle_streak.saturating_sub(1))
        };
        let until = tokio::time::Instant::now() + wait;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => {}
                _ = running.od.journal_changed.notified() => {
                    // Junta uma rajada de operações (um `rm -r`, uma cópia) numa
                    // passada só.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    idle_streak = 0;
                }
                cmd = rx.recv() => match cmd {
                    Some(PairCmd::SyncNow) => {
                        let _ = running.od.state.lock().unwrap().ops_expedite();
                        idle_streak = 0;
                    }
                    Some(PairCmd::ConfirmDeletes) => {
                        let n = journal::release_held(&running.od.state.lock().unwrap()).unwrap_or(0);
                        info!(pair = %name, n, "exclusões retidas confirmadas");
                    }
                    Some(PairCmd::UndoDeletes) => {
                        let r = journal::undo_held(&running.od.state.lock().unwrap());
                        if let Ok(inos) = r {
                            info!(pair = %name, n = inos.len(), "exclusões retidas desfeitas");
                            let _ = running.od.rebuild_view();
                        }
                    }
                    // Entre passadas; só a restauração antecipa a próxima, que
                    // relê o remoto e descarta a cópia velha do cache.
                    Some(PairCmd::File(c)) => {
                        if !c.run(running.od.provider.as_ref(), &pair).await {
                            continue;
                        }
                        idle_streak = 0;
                    }
                    Some(PairCmd::Stop) | None => break 'main,
                },
            }
            break;
        }
    }
    let _ = published.send(None);
    // A operação em curso já terminou (o worker roda dentro de `tick`).
    let local = pair.local.clone();
    let res = tokio::task::spawn_blocking(move || running.mounted.unmount()).await;
    match res {
        Ok(Ok(())) => info!(pair = %name, dir = %local.display(), "pasta desmontada"),
        Ok(Err(e)) => warn!(pair = %name, "desmontando: {e:#}"),
        Err(e) => warn!(pair = %name, "desmontando: {e}"),
    }
}
