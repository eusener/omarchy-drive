//! Daemon: um laço por par (inotify + consulta periódica de mudanças
//! remotas), socket de controle e notificações de desktop.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use notify::{RecursiveMode, Watcher};
use omarchy_drive_core::config::{Config, Dirs, PairMode, Settings, SyncPair};
use omarchy_drive_core::engine::{PairEngine, ScanScope};
use omarchy_drive_core::oauth::is_auth_expired;
use omarchy_drive_core::ondemand::pair::OnDemandPair;
use omarchy_drive_core::state::State;
use omarchy_drive_core::status::{AuthState, PairState, StatusHub};
use omarchy_drive_core::token_store::{self, TokenStore, is_keyring_locked};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use crate::ipc::{Request, Response};
use crate::providers;

pub(crate) enum PairCmd {
    SyncNow,
    ConfirmDeletes,
    /// Desiste das exclusões retidas (só sob demanda).
    UndoDeletes,
    /// Para o par depois da operação em curso (sob demanda desmonta a pasta).
    Stop,
    /// Versões e link de um arquivo, entre duas passadas.
    File(crate::fileops::FileOpCmd),
}

struct PairHandle {
    tx: mpsc::Sender<PairCmd>,
    task: JoinHandle<()>,
    /// Par sob demanda montado (publicado pela tarefa do par ao montar).
    od: Option<tokio::sync::watch::Receiver<Option<Arc<OnDemandPair>>>>,
}

struct Supervisor {
    dirs: Dirs,
    status: Arc<StatusHub>,
    tokens: Arc<dyn TokenStore>,
    cfg: Config,
    pairs: HashMap<String, PairHandle>,
}

pub fn notify_desktop(settings: &Settings, title: &str, body: &str) {
    if !settings.notifications {
        return;
    }
    let child = std::process::Command::new("notify-send")
        .args(["-a", "omarchy-drive", "-i", "folder-remote", title, body])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    // Espera o processo numa thread: sem o `wait`, cada notificação deixava
    // um processo zumbi até o daemon encerrar.
    if let Ok(mut c) = child {
        std::thread::spawn(move || {
            let _ = c.wait();
        });
    }
}

/// O servidor de notificações aceita botões de ação?
async fn notifications_support_actions() -> bool {
    let out = tokio::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.GetCapabilities",
        ])
        .output()
        .await;
    matches!(out, Ok(o) if o.status.success() && String::from_utf8_lossy(&o.stdout).contains("'actions'"))
}

/// Notificação única de login expirado. Com suporte a ações, o botão
/// "Reautorizar" dispara `account reauth` (que abre o navegador); sem ele, o
/// texto aponta para o painel.
fn notify_auth_expired(settings: &Settings, account: String, label: String) {
    if !settings.notifications {
        return;
    }
    tokio::spawn(async move {
        let who = if label.is_empty() {
            account.clone()
        } else {
            label
        };
        let title = "Login do Drive expirado";
        if !notifications_support_actions().await {
            let body = format!("{who}: abra o painel do Drive Sync na barra para reautorizar.");
            let _ = tokio::process::Command::new("notify-send")
                .args([
                    "-a",
                    "omarchy-drive",
                    "-i",
                    "dialog-password",
                    "-u",
                    "critical",
                    title,
                    &body,
                ])
                .status()
                .await;
            return;
        }
        let body = format!("{who}: a sincronização está parada até você entrar de novo.");
        let out = tokio::process::Command::new("notify-send")
            .args([
                "-a",
                "omarchy-drive",
                "-i",
                "dialog-password",
                "-u",
                "critical",
            ])
            .args(["--action=reauth=Reautorizar", title, &body])
            .output()
            .await;
        if let Ok(o) = out
            && String::from_utf8_lossy(&o.stdout).trim() == "reauth"
            && let Ok(exe) = std::env::current_exe()
        {
            info!(account = %account, "reautorização pedida pela notificação");
            let _ = tokio::process::Command::new(exe)
                .args(["account", "reauth", &account])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    });
}

fn looks_offline(e: &anyhow::Error) -> bool {
    omarchy_drive_core::http::looks_offline(e)
}

impl Supervisor {
    fn new(dirs: Dirs, status: Arc<StatusHub>, tokens: Arc<dyn TokenStore>) -> Result<Self> {
        let cfg = Config::load(&dirs.config_file())?;
        Ok(Self {
            dirs,
            status,
            tokens,
            cfg,
            pairs: HashMap::new(),
        })
    }

    fn start_all(&mut self) {
        self.status.set_accounts(
            self.cfg
                .accounts
                .iter()
                .map(|a| (a.name.clone(), a.provider.to_string(), a.label.clone())),
        );
        for mut pair in self.cfg.pairs.clone() {
            // Já rodando com a mesma configuração (recarga parcial).
            if self.pairs.contains_key(&pair.name) {
                continue;
            }
            // Troca de modo interrompida (queda no meio): termina antes de
            // iniciar, e a configuração passa a refletir o modo em que ficou.
            match crate::switch::resume(&self.dirs, &pair) {
                Ok(Some(mode)) if mode != pair.mode => {
                    pair.mode = mode;
                    if let Some(p) = self.cfg.pairs.iter_mut().find(|p| p.name == pair.name) {
                        p.mode = mode;
                    }
                    if let Err(e) = self.cfg.save(&self.dirs.config_file()) {
                        error!(pair = %pair.name, "gravando o modo retomado: {e:#}");
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    error!(pair = %pair.name, "{e:#}");
                    self.status.update(&pair.name, |s| {
                        s.state = PairState::Error;
                        s.last_error = Some(format!("{e:#}"));
                    });
                    continue;
                }
            }
            let account = self.cfg.account(&pair.account).cloned();
            self.status.update(&pair.name, |s| {
                s.account = pair.account.clone();
                s.provider = account
                    .as_ref()
                    .map(|a| a.provider.to_string())
                    .unwrap_or_default();
                s.local = pair.local.display().to_string();
                s.remote = pair.remote.clone();
                if pair.mode == PairMode::OnDemand {
                    s.mode = Some("on-demand".into());
                } else {
                    s.mode = None;
                    s.cache_used = None;
                    s.cache_limit = None;
                    s.pending_uploads = None;
                }
                s.state = if pair.paused {
                    PairState::Paused
                } else {
                    PairState::Idle
                };
            });
            if pair.paused {
                continue;
            }
            match self.spawn_pair(&pair) {
                Ok(h) => {
                    self.pairs.insert(pair.name.clone(), h);
                }
                Err(e) => {
                    error!(pair = %pair.name, "não foi possível iniciar: {e:#}");
                    self.status.update(&pair.name, |s| {
                        s.state = PairState::Error;
                        s.last_error = Some(format!("{e:#}"));
                    });
                }
            }
        }
    }

    /// Para todos os pares (encerramento do daemon).
    async fn stop_all(&mut self) {
        let handles: Vec<PairHandle> = self.pairs.drain().map(|(_, h)| h).collect();
        stop_handles(handles).await;
    }

    /// Recarrega a configuração reiniciando só os pares cuja configuração
    /// (par, conta ou ajustes gerais) mudou: um par sob demanda reiniciado
    /// desmonta a pasta, e programas com arquivos abertos nela perderiam o acesso.
    async fn reload(&mut self) -> Result<()> {
        let new = Config::load(&self.dirs.config_file())?;
        let snap = self.status.snapshot();
        let stale: Vec<String> = self
            .pairs
            .iter()
            .filter(|(name, h)| {
                // Login expirado (reauth acabou de gravar tokens novos), erro ou
                // tarefa encerrada: reinicia mesmo sem mudança na configuração.
                let stuck = h.task.is_finished()
                    || snap.pairs.get(*name).is_some_and(|p| {
                        matches!(p.state, PairState::AuthExpired | PairState::Error)
                    });
                stuck || config_changed(&self.cfg, &new, name)
            })
            .map(|(name, _)| name.clone())
            .collect();
        let mut stopping = Vec::new();
        for name in &stale {
            if let Some(h) = self.pairs.remove(name) {
                stopping.push(h);
            }
        }
        stop_handles(stopping).await;
        for name in self.status.snapshot().pairs.into_keys() {
            if new.pair(&name).is_none() {
                self.status.remove(&name);
            }
        }
        self.cfg = new;
        // Pares que continuam rodando recebem o limite do cache atual.
        for (name, h) in &self.pairs {
            let od = h.od.as_ref().and_then(|w| w.borrow().clone());
            if let (Some(od), Some(p)) = (od, self.cfg.pair(name)) {
                od.set_cache_limit(p.cache_limit(&self.cfg.settings));
            }
        }
        self.start_all();
        Ok(())
    }

    /// Troca o modo de um par: confere, para, converte, grava e reinicia.
    async fn switch_mode(&mut self, name: &str, mode: &str, dry_run: bool) -> Result<String> {
        let to = crate::switch::parse_mode(mode)?;
        let pair = self
            .cfg
            .pair(name)
            .cloned()
            .with_context(|| format!("par {name} não encontrado"))?;
        if dry_run {
            let est = crate::switch::estimate(&self.dirs, &pair, to)?;
            return Ok(serde_json::to_string(&est)?);
        }
        if pair.mode == to {
            anyhow::bail!("o par {name} já está nesse modo");
        }
        if self
            .status
            .snapshot()
            .pairs
            .get(name)
            .is_some_and(|p| p.listing.is_some())
        {
            anyhow::bail!("o par {name} ainda está listando o drive; tente quando terminar");
        }
        let account = self
            .cfg
            .account(&pair.account)
            .cloned()
            .with_context(|| format!("conta {} não existe", pair.account))?;
        let provider = providers::build(&self.cfg, &self.tokens, &account)?;
        let target = if to == PairMode::OnDemand {
            "on-demand"
        } else {
            "mirror"
        };
        self.status
            .update(name, |s| s.switching = Some(target.to_string()));
        if let Some(h) = self.pairs.remove(name) {
            stop_handles(vec![h]).await;
        }
        info!(pair = %name, modo = target, "trocando o modo do par");
        let res = async {
            let est =
                crate::switch::check_ready(&self.dirs, &self.cfg, &pair, to, provider).await?;
            let (dirs, p) = (self.dirs.clone(), pair.clone());
            let report = tokio::task::spawn_blocking(move || crate::switch::convert(&dirs, &p, to))
                .await??;
            Ok::<_, anyhow::Error>((est, report))
        }
        .await;
        self.status.update(name, |s| s.switching = None);
        match res {
            Ok((est, report)) => {
                if let Some(p) = self.cfg.pairs.iter_mut().find(|p| p.name == name) {
                    p.mode = to;
                }
                self.cfg.save(&self.dirs.config_file())?;
                self.start_all();
                Ok(serde_json::to_string(
                    &serde_json::json!({ "estimate": est, "report": report }),
                )?)
            }
            Err(e) => {
                warn!(pair = %name, "troca de modo recusada: {e:#}");
                // Volta a rodar no modo em que ficou (uma conversão
                // interrompida é retomada aqui).
                self.start_all();
                Err(e)
            }
        }
    }

    /// Par sob demanda montado que contém o caminho absoluto `path`, com o
    /// caminho relativo dentro dele.
    fn resolve_ondemand(&self, path: &str) -> Result<(String, Arc<OnDemandPair>, String)> {
        let abs = std::path::Path::new(path);
        let pair = self
            .cfg
            .pairs
            .iter()
            .filter(|p| p.mode == PairMode::OnDemand)
            .find(|p| abs.starts_with(&p.local))
            .with_context(|| format!("{path} não está num par sob demanda"))?;
        let od = self
            .pairs
            .get(&pair.name)
            .and_then(|h| h.od.as_ref())
            .and_then(|w| w.borrow().clone())
            .with_context(|| format!("o par {} ainda não está montado", pair.name))?;
        let rel = abs
            .strip_prefix(&pair.local)?
            .to_string_lossy()
            .trim_matches('/')
            .to_string();
        Ok((pair.name.clone(), od, rel))
    }

    fn spawn_pair(&self, pair: &omarchy_drive_core::config::SyncPair) -> Result<PairHandle> {
        let account = self
            .cfg
            .account(&pair.account)
            .with_context(|| format!("conta {} não existe", pair.account))?;
        let provider = providers::build(&self.cfg, &self.tokens, account)?;
        if pair.mode == PairMode::OnDemand {
            let (tx, rx) = mpsc::channel(16);
            let (pub_tx, pub_rx) = tokio::sync::watch::channel(None);
            let task = tokio::spawn(crate::ondemand::pair_loop(
                pair.clone(),
                self.dirs.clone(),
                provider,
                rx,
                self.cfg.settings.clone(),
                self.status.clone(),
                pub_tx,
            ));
            return Ok(PairHandle {
                tx,
                task,
                od: Some(pub_rx),
            });
        }
        let state = State::open(&self.dirs.pair_db(&pair.name))?;
        let engine = PairEngine::new(
            pair.clone(),
            provider,
            state,
            self.cfg.settings.clone(),
            self.status.clone(),
        )?;
        let (tx, rx) = mpsc::channel(16);
        let settings = self.cfg.settings.clone();
        let status = self.status.clone();
        let task = tokio::spawn(pair_loop(engine, rx, settings, status));
        Ok(PairHandle { tx, task, od: None })
    }

    async fn set_paused(&mut self, pair: Option<&str>, paused: bool) -> Result<String> {
        let mut n = 0;
        for p in self.cfg.pairs.iter_mut() {
            if pair.is_none_or(|x| x == p.name) {
                p.paused = paused;
                n += 1;
            }
        }
        anyhow::ensure!(n > 0, "par não encontrado");
        self.cfg.save(&self.dirs.config_file())?;
        self.reload().await?;
        Ok(format!(
            "{n} par(es) {}",
            if paused { "pausado(s)" } else { "retomado(s)" }
        ))
    }

    async fn send(&self, pair: Option<&str>, cmd: impl Fn() -> PairCmd) -> Result<String> {
        let mut n = 0;
        for (name, h) in &self.pairs {
            if pair.is_none_or(|x| x == name) {
                let _ = h.tx.send(cmd()).await;
                n += 1;
            }
        }
        anyhow::ensure!(n > 0, "nenhum par ativo correspondente");
        Ok(format!("enviado para {n} par(es)"))
    }

    /// Põe uma operação de arquivo na fila do par dono do caminho. A resposta
    /// chega pelo canal devolvido (quem chama espera fora do laço do socket).
    fn file_op(
        &self,
        path: &str,
        op: crate::fileops::FileOp,
    ) -> Result<tokio::sync::oneshot::Receiver<crate::fileops::Reply>> {
        use omarchy_drive_core::locate::{canonical, find_pair};
        let abs = canonical(std::path::Path::new(path));
        let (pair, rel) = find_pair(&self.cfg, &abs)?;
        let h = self
            .pairs
            .get(&pair.name)
            .with_context(|| format!("o par {} não está ativo", pair.name))?;
        let (reply, rx) = tokio::sync::oneshot::channel();
        let cmd = crate::fileops::FileOpCmd {
            op: op.with_rel(rel),
            db: self.dirs.pair_db(&pair.name),
            all_pairs: self.cfg.pairs.clone(),
            deadline: tokio::time::Instant::now() + crate::fileops::QUEUE_WAIT,
            reply,
        };
        h.tx.try_send(PairCmd::File(cmd))
            .map_err(|_| anyhow::anyhow!("par ocupado; tente de novo em instantes"))?;
        Ok(rx)
    }

    async fn handle(&mut self, req: Request) -> Result<String> {
        match req {
            Request::Versions { .. }
            | Request::Restore { .. }
            | Request::SaveVersion { .. }
            | Request::Link { .. } => {
                anyhow::bail!("operação de arquivo fora da fila do par")
            }
            Request::SyncNow { pair } => self.send(pair.as_deref(), || PairCmd::SyncNow).await,
            Request::ConfirmDeletes { pair } => {
                self.send(Some(&pair), || PairCmd::ConfirmDeletes).await
            }
            Request::UndoDeletes { pair } => self.send(Some(&pair), || PairCmd::UndoDeletes).await,
            Request::Pause { pair } => self.set_paused(pair.as_deref(), true).await,
            Request::Resume { pair } => self.set_paused(pair.as_deref(), false).await,
            Request::ClearConflicts { pair } => {
                for name in self.status.snapshot().pairs.keys() {
                    if pair.as_deref().is_none_or(|x| x == name) {
                        self.status.update(name, |s| s.conflicts.clear());
                    }
                }
                Ok("conflitos limpos".into())
            }
            Request::ListDir { path, limit } => {
                let (name, od, rel) = self.resolve_ondemand(&path)?;
                let ino = od
                    .view()
                    .resolve(&rel)
                    .with_context(|| format!("{rel} não existe no par {name}"))?;
                let listing = od
                    .list_dir(ino, limit.clamp(1, 5000))?
                    .with_context(|| format!("{path} não é uma pasta"))?;
                Ok(serde_json::to_string(&serde_json::json!({
                    "pair": name,
                    "mode": "on-demand",
                    "listing": listing,
                }))?)
            }
            Request::Availability { path, action } => {
                let (name, od, rel) = self.resolve_ondemand(&path)?;
                let ino = od
                    .view()
                    .resolve(&rel)
                    .with_context(|| format!("{rel} não existe no par {name}"))?;
                let r = match action.as_str() {
                    "pin" => od.keep_offline(ino).map(|_| "fixado".to_string()),
                    "unpin" => od.set_pinned(ino, false).map(|_| "desafixado".to_string()),
                    "free" => od
                        .free(ino)
                        .map(|r| serde_json::to_string(&r).unwrap_or_default()),
                    other => anyhow::bail!("ação desconhecida: {other}"),
                };
                r.map_err(|e| anyhow::anyhow!("{e}"))
            }
            Request::SwitchMode {
                pair,
                mode,
                dry_run,
            } => self.switch_mode(&pair, &mode, dry_run).await,
            Request::SetCacheLimit { pair, bytes } => {
                let p = self
                    .cfg
                    .pairs
                    .iter_mut()
                    .find(|p| p.name == pair)
                    .with_context(|| format!("par {pair} não encontrado"))?;
                anyhow::ensure!(
                    p.mode == PairMode::OnDemand,
                    "o limite do cache só vale para pares sob demanda"
                );
                p.cache_max_bytes = Some(bytes);
                self.cfg.save(&self.dirs.config_file())?;
                if let Some(od) = self
                    .pairs
                    .get(&pair)
                    .and_then(|h| h.od.as_ref())
                    .and_then(|w| w.borrow().clone())
                {
                    od.set_cache_limit(bytes);
                    od.journal_changed.notify_one();
                }
                Ok(format!("limite do cache de {pair}: {bytes} bytes"))
            }
            Request::Reload => self
                .reload()
                .await
                .map(|_| "configuração recarregada".into()),
        }
    }
}

/// A configuração do par mudou de um jeito que exige reiniciá-lo? Ajustes
/// gerais, o próprio par (sem contar o limite do cache, aplicado em memória)
/// ou a conta dele.
fn config_changed(old: &Config, new: &Config, name: &str) -> bool {
    if new.settings != old.settings || new.oauth != old.oauth {
        return true;
    }
    let norm = |p: Option<&SyncPair>| {
        p.cloned().map(|mut p| {
            p.cache_max_bytes = None;
            p
        })
    };
    let (old_p, new_p) = (norm(old.pair(name)), norm(new.pair(name)));
    let account = |c: &Config, p: Option<&SyncPair>| p.and_then(|p| c.account(&p.account)).cloned();
    new_p.is_none()
        || old_p != new_p
        || account(old, old_p.as_ref()) != account(new, new_p.as_ref())
}

/// Pede parada aos pares e espera até 10 s (um envio ou uma desmontagem em
/// curso termina); só então aborta.
async fn stop_handles(handles: Vec<PairHandle>) {
    for h in &handles {
        let _ = h.tx.try_send(PairCmd::Stop);
    }
    for mut h in handles {
        if tokio::time::timeout(Duration::from_secs(10), &mut h.task)
            .await
            .is_err()
        {
            warn!("par não parou em 10 s; abortando");
            h.task.abort();
        }
    }
}

/// Só mudanças de conteúdo/estrutura disparam um ciclo. Eventos de acesso
/// (a própria varredura abre pastas e arquivos) e de metadados criariam um
/// laço de ciclos vazios.
/// Caminhos mudados desde o último ciclo (relativos à pasta do par).
#[derive(Default)]
struct Pending {
    paths: std::collections::HashSet<String>,
    rescan: bool,
}

fn is_relevant(ev: &notify::Event) -> bool {
    use notify::EventKind;
    use notify::event::ModifyKind;
    let kind_ok = match ev.kind {
        EventKind::Create(_) | EventKind::Remove(_) => true,
        EventKind::Modify(ModifyKind::Metadata(_)) => false,
        EventKind::Modify(_) => true,
        EventKind::Access(_) | EventKind::Any | EventKind::Other => false,
    };
    kind_ok
        && !ev
            .paths
            .iter()
            .all(|p| p.to_string_lossy().contains(".omarchy-drive"))
}

async fn pair_loop(
    engine: PairEngine,
    mut rx: mpsc::Receiver<PairCmd>,
    settings: Settings,
    status: Arc<StatusHub>,
) {
    let name = engine.pair.name.clone();
    // Observador do sistema de arquivos (inotify). Os caminhos mudados vão
    // para `pending`; o canal só acorda o laço.
    let pending = Arc::new(std::sync::Mutex::new(Pending::default()));
    let (ev_tx, mut ev_rx) = mpsc::channel::<()>(1);
    let root = engine.pair.local.clone();
    let pend = pending.clone();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let wake = {
            let mut p = pend.lock().unwrap();
            match res {
                // Erro do observador (ex.: fila do kernel estourou): estado incerto.
                Err(_) => {
                    p.rescan = true;
                    true
                }
                Ok(ev) if ev.need_rescan() => {
                    p.rescan = true;
                    true
                }
                Ok(ev) if is_relevant(&ev) => {
                    for path in &ev.paths {
                        if let Ok(rel) = path.strip_prefix(&root)
                            && let Some(rel) = rel.to_str()
                            && !rel.contains(".omarchy-drive")
                        {
                            p.paths.insert(rel.to_string());
                        }
                    }
                    true
                }
                Ok(_) => false,
            }
        };
        if wake {
            let _ = ev_tx.try_send(());
        }
    });
    let _watcher = match watcher {
        Ok(mut w) => match w.watch(&engine.pair.local, RecursiveMode::Recursive) {
            Ok(()) => Some(w),
            Err(e) => {
                warn!(pair = %name, "inotify indisponível ({e}); só consulta periódica");
                None
            }
        },
        Err(e) => {
            warn!(pair = %name, "inotify indisponível ({e})");
            None
        }
    };
    // Sem inotify, só a varredura completa enxerga mudanças locais.
    let inotify_ok = _watcher.is_some();

    let mut confirm = false;
    // Primeira varredura (partida) e "sincronizar agora" são completas.
    let mut force_full = true;
    let mut last_mono = std::time::Instant::now();
    let mut last_wall = std::time::SystemTime::now();
    let mut backoff = Duration::ZERO;
    let mut was_error = false;
    let mut notified_hold = false;
    // Ciclos ociosos seguidos: alongam a espera até a próxima consulta remota.
    let mut idle_streak: u32 = 0;
    loop {
        // Volta da suspensão: o relógio de parede andou e o monotônico não.
        let wall = last_wall.elapsed().unwrap_or_default();
        if wall > last_mono.elapsed() + Duration::from_secs(60) {
            info!(pair = %name, "salto de relógio (suspensão?); varredura completa");
            force_full = true;
        }
        let scope = {
            let mut p = pending.lock().unwrap();
            let full =
                std::mem::take(&mut force_full) || std::mem::take(&mut p.rescan) || !inotify_ok;
            let paths = std::mem::take(&mut p.paths);
            if full {
                ScanScope::Full
            } else {
                ScanScope::Paths(paths)
            }
        };
        let res = engine.sync_scoped(confirm, scope).await;
        if !matches!(&res, Ok(r) if r.idle) {
            trim_heap();
        }
        last_mono = std::time::Instant::now();
        last_wall = std::time::SystemTime::now();
        confirm = false;
        let mut rerun = false;
        match res {
            Ok(rep) => {
                status.set_account_auth(&engine.pair.account, AuthState::Ok);
                backoff = Duration::ZERO;
                was_error = false;
                for c in &rep.conflicts {
                    notify_desktop(
                        &settings,
                        "Conflito de sincronização",
                        &format!("{c}: as duas versões foram mantidas"),
                    );
                }
                if rep.held_deletes > 0 && !notified_hold {
                    notified_hold = true;
                    notify_desktop(
                        &settings,
                        "Exclusão em massa retida",
                        &format!(
                            "{name}: {} itens seriam apagados. Confirme com `omarchy-drive confirm {name}`",
                            rep.held_deletes
                        ),
                    );
                } else if rep.held_deletes == 0 {
                    notified_hold = false;
                }
                rerun = rep.rerun;
                idle_streak = if rep.idle {
                    idle_streak.saturating_add(1)
                } else {
                    0
                };
            }
            Err(e) if is_auth_expired(&e) => {
                // O motor já marcou o par; aqui marca a conta e para de ciclar
                // até um Reload (reauth/connect) ou um "sincronizar agora".
                warn!(pair = %name, "{e:#}");
                let account = engine.pair.account.clone();
                // Só a primeira transição ok → expirado notifica (vários pares
                // da mesma conta geram uma única notificação).
                if status.set_account_auth(&account, AuthState::Expired) == Some(AuthState::Ok) {
                    let label = status
                        .snapshot()
                        .accounts
                        .get(&account)
                        .map(|a| a.label.clone())
                        .unwrap_or_default();
                    notify_auth_expired(&settings, account, label);
                }
                loop {
                    match rx.recv().await {
                        Some(PairCmd::SyncNow) => {
                            force_full = true;
                            engine.retry_failed_now();
                        }
                        Some(PairCmd::ConfirmDeletes) => confirm = true,
                        Some(PairCmd::UndoDeletes) => {}
                        // Responde (com o erro de autenticação) sem novo ciclo.
                        Some(PairCmd::File(c)) => {
                            c.run(engine.provider().as_ref(), &engine.pair).await;
                            continue;
                        }
                        Some(PairCmd::Stop) | None => return,
                    }
                    break;
                }
                continue;
            }
            Err(e) => {
                // Keyring bloqueado: espera o desbloqueio sem notificar nem pedir senha.
                let offline = looks_offline(&e) || is_keyring_locked(&e);
                warn!(pair = %name, "ciclo falhou: {e:#}");
                status.update(&name, |s| {
                    s.state = if offline {
                        PairState::Offline
                    } else {
                        PairState::Error
                    };
                    s.last_error = Some(format!("{e:#}"));
                    s.active.clear();
                });
                if !was_error && !offline {
                    notify_desktop(
                        &settings,
                        "Erro de sincronização",
                        &format!("{name}: {e:#}"),
                    );
                }
                was_error = true;
                backoff = (backoff * 2).clamp(Duration::from_secs(5), Duration::from_secs(300));
            }
        }
        if rerun {
            continue;
        }

        let wait = if was_error {
            backoff
        } else {
            poll_wait(&settings, idle_streak)
        };
        // Espera a próxima passada. Os comandos são atendidos também enquanto
        // o disco "assenta" (ainda entre passadas): versões e links respondem
        // sem esperar o envio, e a edição em andamento conta como pendente.
        let until = tokio::time::Instant::now() + wait;
        let mut settling: Option<(tokio::time::Instant, tokio::time::Instant)> = None;
        loop {
            let quiet = settling.map(|(_, q)| q);
            tokio::select! {
                _ = tokio::time::sleep_until(until), if settling.is_none() => break,
                // 2,5 s sem eventos (máx. 30 s desde o primeiro).
                _ = tokio::time::sleep_until(quiet.unwrap_or(until)), if settling.is_some() => break,
                Some(()) = ev_rx.recv() => {
                    let now = tokio::time::Instant::now();
                    let start = settling.map_or(now, |(s, _)| s);
                    if now.duration_since(start) > Duration::from_secs(30) {
                        break;
                    }
                    settling = Some((start, now + Duration::from_millis(2500)));
                }
                cmd = rx.recv() => match cmd {
                    Some(PairCmd::SyncNow) => {
                        force_full = true;
                        engine.retry_failed_now();
                        break;
                    }
                    Some(PairCmd::ConfirmDeletes) => {
                        confirm = true;
                        break;
                    }
                    Some(PairCmd::UndoDeletes) => break,
                    // Entre passadas, nunca no meio de uma. Só a restauração
                    // antecipa a próxima passada (para baixar a versão).
                    Some(PairCmd::File(c)) => {
                        if c.run(engine.provider().as_ref(), &engine.pair).await {
                            break;
                        }
                    }
                    Some(PairCmd::Stop) | None => return,
                },
            }
        }
    }
}

/// Devolve ao sistema a memória livre do alocador. Um ciclo que replaneja
/// aloca e solta dezenas de MB por thread; sem isso a glibc segura tudo e o
/// daemon ocioso fica com centenas de MB, empurrando o compositor para o swap.
fn trim_heap() {
    #[cfg(target_env = "gnu")]
    // SAFETY: malloc_trim só reorganiza o heap da glibc; sem pré-condições.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Espera até a próxima consulta remota: o intervalo base dobra a cada ciclo
/// ocioso seguido, até `poll_interval_max_secs`.
pub(crate) fn poll_wait(settings: &Settings, idle_streak: u32) -> Duration {
    let base = settings.poll_interval_secs.max(1);
    let max = settings.poll_interval_max_secs.max(base);
    Duration::from_secs(base.saturating_mul(1 << idle_streak.min(16)).min(max))
}

pub async fn run(dirs: Dirs) -> Result<()> {
    std::fs::create_dir_all(&dirs.runtime)?;
    std::fs::set_permissions(&dirs.runtime, std::fs::Permissions::from_mode(0o700))?;
    let socket = dirs.socket();
    let status_file = dirs.status_file();
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).context("abrindo socket de controle")?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;

    let status = Arc::new(StatusHub::new(Some(status_file.clone())));
    let tokens = token_store::detect(&dirs.tokens_dir()).await;
    info!(armazenamento = tokens.kind(), "tokens");
    if tokens.kind() == "arquivo" {
        status.set_notices(vec![
            "tokens guardados em arquivo (sem Secret Service na sessão); instale e ative o gnome-keyring para usar o chaveiro"
                .into(),
        ]);
    }
    status.flush();
    let mut sup = Supervisor::new(dirs, status, tokens)?;
    sup.start_all();
    info!(pares = sup.cfg.pairs.len(), "omarchy-drive iniciado");

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    loop {
        tokio::select! {
            conn = listener.accept() => {
                let Ok((stream, _)) = conn else { continue };
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                // Uma requisição por conexão; tratada aqui para ter &mut sup.
                let line = match tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await {
                    Ok(Ok(Some(l))) => l,
                    _ => continue,
                };
                let req = serde_json::from_str::<Request>(&line);
                // Versões e links esperam a vez na fila do par (até 60 s) numa
                // tarefa à parte, sem travar o socket.
                if let Ok(r) = &req
                    && let Some((path, op)) = r.file_op()
                {
                    let queued = sup.file_op(path, op);
                    tokio::spawn(async move {
                        let resp = match queued {
                            Err(e) => Response { ok: false, message: format!("{e:#}") },
                            Ok(rx) => match tokio::time::timeout(crate::fileops::QUEUE_WAIT, rx).await {
                                Ok(Ok(Ok(m))) => Response { ok: true, message: m },
                                Ok(Ok(Err(m))) => Response { ok: false, message: m },
                                Ok(Err(_)) => Response {
                                    ok: false,
                                    message: "o par não atendeu (montando, offline ou parando); tente de novo".into(),
                                },
                                Err(_) => Response {
                                    ok: false,
                                    message: "par ocupado; tente de novo em instantes".into(),
                                },
                            },
                        };
                        if let Ok(mut out) = serde_json::to_string(&resp) {
                            out.push('\n');
                            let _ = w.write_all(out.as_bytes()).await;
                        }
                    });
                    continue;
                }
                let resp = match req {
                    Ok(req) => match sup.handle(req).await {
                        Ok(m) => Response { ok: true, message: m },
                        Err(e) => Response { ok: false, message: format!("{e:#}") },
                    },
                    Err(e) => Response { ok: false, message: format!("requisição inválida: {e}") },
                };
                let mut out = serde_json::to_string(&resp)?;
                out.push('\n');
                let _ = w.write_all(out.as_bytes()).await;
            }
            _ = hup.recv() => {
                if let Err(e) = sup.reload().await { error!("reload falhou: {e:#}"); }
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = term.recv() => break,
        }
    }
    info!("encerrando");
    sup.stop_all().await;
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(&status_file);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_com_par(cache: Option<u64>) -> Config {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("config.toml");
        std::fs::write(
            &f,
            format!(
                r#"
            [[account]]
            name = "a"
            provider = "onedrive"
            [[pair]]
            name = "od"
            account = "a"
            local = "/tmp/od"
            mode = "on-demand"
            {}
            "#,
                cache
                    .map(|c| format!("cache_max_bytes = {c}"))
                    .unwrap_or_default()
            ),
        )
        .unwrap();
        Config::load(&f).unwrap()
    }

    #[test]
    fn limite_do_cache_nao_reinicia_o_par() {
        let antes = cfg_com_par(None);
        assert!(!config_changed(&antes, &cfg_com_par(Some(20 << 30)), "od"));
        let mut pausado = cfg_com_par(None);
        pausado.pairs[0].paused = true;
        assert!(config_changed(&antes, &pausado, "od"));
        let mut outro_modo = cfg_com_par(None);
        outro_modo.pairs[0].mode = PairMode::Mirror;
        assert!(config_changed(&antes, &outro_modo, "od"));
        let mut sem_par = cfg_com_par(None);
        sem_par.pairs.clear();
        assert!(config_changed(&antes, &sem_par, "od"));
    }

    #[test]
    fn intervalo_dobra_nos_ciclos_ociosos_ate_o_teto() {
        let s = Settings::default(); // 30 s, teto 300 s
        let w: Vec<u64> = (0..7).map(|n| poll_wait(&s, n).as_secs()).collect();
        assert_eq!(w, [30, 60, 120, 240, 300, 300, 300]);
        let fixo = Settings {
            poll_interval_max_secs: 0,
            ..Settings::default()
        };
        assert_eq!(poll_wait(&fixo, 5).as_secs(), 30);
    }
}

#[cfg(test)]
mod file_op_tests {
    use std::sync::atomic::Ordering;

    use omarchy_drive_core::config::SyncPair;
    use tokio::sync::oneshot;

    use super::*;
    use crate::common::MemProvider;
    use crate::fileops::{FileOp, FileOpCmd, Reply};

    struct Env {
        dir: tempfile::TempDir,
        mem: Arc<MemProvider>,
        pair: SyncPair,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Drive");
        std::fs::create_dir_all(&root).unwrap();
        let mem = MemProvider::new();
        mem.remote_write("a.txt", b"v1 original");
        mem.remote_write("a.txt", b"v2 editado");
        for i in 0..4 {
            mem.remote_write(&format!("lento{i}.bin"), b"x");
        }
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
        Env { dir, mem, pair }
    }

    impl Env {
        fn db(&self) -> std::path::PathBuf {
            self.dir.path().join("par.sqlite")
        }

        /// Sobe o laço do par (espelho) com o MemProvider.
        fn spawn(&self) -> (mpsc::Sender<PairCmd>, JoinHandle<()>) {
            let engine = PairEngine::new(
                self.pair.clone(),
                self.mem.clone(),
                State::open(&self.db()).unwrap(),
                Settings::default(),
                Arc::new(StatusHub::new(None)),
            )
            .unwrap()
            .with_trash_dir(self.dir.path().join("Trash"));
            let (tx, rx) = mpsc::channel(16);
            let task = tokio::spawn(pair_loop(
                engine,
                rx,
                Settings::default(),
                Arc::new(StatusHub::new(None)),
            ));
            (tx, task)
        }

        fn cmd(&self, op: FileOp, wait: Duration) -> (PairCmd, oneshot::Receiver<Reply>) {
            let (reply, rx) = oneshot::channel();
            let c = FileOpCmd {
                op,
                db: self.db(),
                all_pairs: vec![self.pair.clone()],
                deadline: tokio::time::Instant::now() + wait,
                reply,
            };
            (PairCmd::File(c), rx)
        }

        fn versions(&self) -> usize {
            self.mem
                .inner
                .lock()
                .unwrap()
                .history
                .values()
                .map(Vec::len)
                .sum()
        }
    }

    fn restore(version: &str) -> FileOp {
        FileOp::Restore {
            rel: "a.txt".into(),
            version: version.into(),
            expect: None,
        }
    }

    /// A restauração espera a passada em curso: quando responde, a passada
    /// inicial (lenta) já baixou tudo, e o par baixa a versão restaurada logo
    /// em seguida.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restauracao_espera_a_passada_e_dispara_outra() {
        let e = env();
        e.mem.download_delay_ms.store(300, Ordering::SeqCst);
        let (tx, task) = e.spawn();
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Primeira versão do a.txt (a antiga) no MemProvider tem id "1".
        let (cmd, rx) = e.cmd(restore("1"), Duration::from_secs(30));
        tx.send(cmd).await.unwrap();
        let r = rx.await.unwrap();
        assert!(r.is_ok(), "{r:?}");
        for i in 0..4 {
            assert!(
                e.pair.local.join(format!("lento{i}.bin")).exists(),
                "a restauração rodou antes de a passada terminar"
            );
        }
        e.mem.download_delay_ms.store(0, Ordering::SeqCst);
        let a = e.pair.local.join("a.txt");
        for _ in 0..50 {
            if std::fs::read(&a).ok().as_deref() == Some(b"v1 original") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(std::fs::read(&a).unwrap(), b"v1 original");
        let _ = tx.send(PairCmd::Stop).await;
        task.await.unwrap();
    }

    /// Arquivo em escrita: o pedido é atendido enquanto o disco "assenta"
    /// (sem esperar a passada que enviaria a edição) e recusado como pendente.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn edicao_em_andamento_recusa_sem_esperar_o_envio() {
        let e = env();
        let (tx, task) = e.spawn();
        let a = e.pair.local.join("a.txt");
        for _ in 0..50 {
            if a.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let writer = {
            let a = a.clone();
            std::thread::spawn(move || {
                for i in 0..15 {
                    std::fs::write(&a, format!("editando {i}")).unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                }
            })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        let t0 = tokio::time::Instant::now();
        let (cmd, rx) = e.cmd(restore("1"), Duration::from_secs(30));
        tx.send(cmd).await.unwrap();
        let r = rx.await.unwrap();
        assert!(
            r.as_ref().is_err_and(|m| m.contains("edição local")),
            "{r:?}"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "esperou o disco assentar"
        );
        writer.join().unwrap();
        let _ = tx.send(PairCmd::Stop).await;
        task.await.unwrap();
    }

    /// Pedido que venceu na fila (par ocupado) é descartado sem executar.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pedido_vencido_na_fila_nao_restaura() {
        let e = env();
        e.mem.download_delay_ms.store(300, Ordering::SeqCst);
        let (tx, task) = e.spawn();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let before = e.versions();
        let (cmd, rx) = e.cmd(restore("1"), Duration::from_millis(200));
        tx.send(cmd).await.unwrap();
        // Quem pediu desiste no prazo (é o que o socket faz) e recebe erro.
        let got = tokio::time::timeout(Duration::from_millis(200), rx).await;
        assert!(got.is_err(), "o par respondeu no meio da passada");
        // A passada termina e o pedido vencido é descartado.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(
            e.versions(),
            before,
            "a restauração não pode acontecer depois"
        );
        assert_eq!(
            std::fs::read(e.pair.local.join("a.txt")).unwrap(),
            b"v2 editado"
        );
        let _ = tx.send(PairCmd::Stop).await;
        task.await.unwrap();
    }
}
